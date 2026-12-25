//! What the top-hit expansion tests share: the rows in the fixtures'
//! ordered form (`{"d": pairs}`, a long text `{"x": i}` into the header's
//! `texts`, an odd float `{"float": repr}`), the scripted store and the scripted verdict
//! `gen_handler_search_expand.py` puts in place of `load_one` and
//! `memory_verdict`, and the run of one case.

#![allow(dead_code)]

use std::cell::RefCell;
use std::rc::Rc;

use crate::common::commit_legs::{memory, since, text, Anchors, Counting, Log};
use bettermemory_core::attestation_paths::PathRefs;
use bettermemory_core::commit_legs::{CommitLegUnchecked, LegError};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::float_repr::repr;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::handlers::search_request::expand::LegVerdict;
use bettermemory_core::handlers::search_request::expand::{
    caught, expand_top_hit, ExpandError, LegVerdictError, Shown, TopStore, TopVerdict,
};
use bettermemory_core::handlers::search_request::TopExpansion;
use bettermemory_core::origin_history::HistoryUnread;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::Origin;
use bettermemory_core::response_reason::Raised;
use bettermemory_core::response_trust::Row;
use bettermemory_core::store::record_reads::ReadError;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verdict::{MemoryVerdict, VerdictError, VerdictMemory};
use bettermemory_core::verify::status::CommitDriftStatus;
use bettermemory_core::verify_anchoring::anchor::ClaimAnchor;
use bettermemory_core::verify_anchoring::report::PathDriftReport;
use bettermemory_core::verify_status::{Status, VerificationStatus};
use serde_json::{json, Value};

pub const TOP: &str = "01JAAAAAAAAAAAAAAAAAAAAAAA";

/// The value a fixture spells, long texts expanded.
pub fn py(v: &Value, texts: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) if n.is_f64() => PyValue::Float(n.as_f64().unwrap()),
        Value::Number(n) => PyValue::Int(n.to_string()),
        Value::String(s) => PyValue::str(s),
        Value::Array(a) => PyValue::List(a.iter().map(|x| py(x, texts)).collect()),
        Value::Object(m) if m.contains_key("int") => {
            PyValue::Int(m["int"].as_str().unwrap().to_owned())
        }
        Value::Object(m) if m.contains_key("x") => {
            PyValue::str(texts[m["x"].as_u64().unwrap() as usize].as_str().unwrap())
        }
        Value::Object(m) if m.contains_key("float") => {
            PyValue::Float(m["float"].as_str().unwrap().parse().expect("a float"))
        }
        Value::Object(m) => PyValue::Dict(
            m["d"]
                .as_array()
                .expect("pairs")
                .iter()
                .map(|p| (py(&p[0], texts), py(&p[1], texts)))
                .collect(),
        ),
    }
}

/// `gen_handler_search_expand._odd_float`: not finite, or not spelled
/// exactly by 15 significant digits.
fn odd_float(f: f64) -> bool {
    !f.is_finite() || format!("{f:.14e}").parse::<f64>() != Ok(f)
}

/// A value in the fixture's form, texts in full.
pub fn js(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(t) if t.trim_start_matches('-').len() > 15 => json!({"int": t}),
        PyValue::Int(t) => serde_json::from_str(t).unwrap(),
        PyValue::Float(f) if odd_float(*f) => json!({"float": repr(*f)}),
        PyValue::Float(f) => json!(f),
        PyValue::Str(s) => json!(to_string(s).unwrap()),
        PyValue::List(a) | PyValue::Tuple(a) => Value::Array(a.iter().map(js).collect()),
        PyValue::Dict(d) => {
            json!({"d": d.iter().map(|(k, v)| json!([js(k), js(v)])).collect::<Vec<_>>()})
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// `want` with each `{"x": i}` replaced by its text.
pub fn expand_texts(v: &Value, texts: &Value) -> Value {
    match v {
        Value::Object(m) if m.len() == 1 && m.contains_key("x") => {
            texts[m["x"].as_u64().unwrap() as usize].clone()
        }
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| (k.clone(), expand_texts(x, texts)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|x| expand_texts(x, texts)).collect()),
        other => other.clone(),
    }
}

pub fn rows(v: &Value, texts: &Value) -> Vec<Row> {
    v.as_array()
        .expect("rows")
        .iter()
        .map(|r| match &py(r, texts) {
            PyValue::Dict(d) => d.clone(),
            other => panic!("a row, got {other:?}"),
        })
        .collect()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|s| s.as_str().expect("a text").to_owned())
        .collect()
}

/// The `PathDriftReport` a fixture's `pd` spells.
pub fn report(pd: &Value) -> PathDriftReport {
    PathDriftReport {
        checked: strings(&pd["checked"]),
        missing: strings(&pd["missing"]),
        verified: strings(&pd["verified"]),
        expected_absent: strings(&pd["expected_absent"]),
        dropped_as_route: strings(&pd["dropped_as_route"]),
        claim_anchored_missing: strings(&pd["claim_anchored_missing"]),
        unconfirmed: strings(&pd["unconfirmed"]),
        unconfirmed_reasons: strings(&pd["unconfirmed_reasons"]),
        present_but_attested_absent: strings(&pd["present_but_attested_absent"]),
        anchor: pd["anchor"].as_str().map(str::to_owned),
        failed: pd["failed"].as_str().map(str::to_owned),
        root: None,
    }
}

/// The scripted verdict of `a.v`.
pub fn shown(v: &Value, texts: &Value) -> Shown {
    let text = |x: &Value| match &py(x, texts) {
        PyValue::Str(s) => Some(to_string(s).unwrap()),
        _ => None,
    };
    let commit = v
        .get("cd")
        .filter(|c| !c.is_null())
        .map(|cd| CommitDriftStatus {
            status: cd[0].as_str().unwrap().to_owned(),
            commits_since_verify: cd[1].as_i64().unwrap(),
            recommendation: text(&cd[2]).map(|t| cps(&t)),
            claims_checked: cd[3].as_i64().unwrap(),
            claims_drifted: cd[4]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| cps(c.as_str().unwrap()))
                .collect(),
            basis: cd[5].as_str().unwrap().to_owned(),
        });
    MemoryVerdict {
        id: TOP.to_owned(),
        verification: VerificationStatus {
            status: Status::Fresh,
            last_verified_at: None,
            age_days: None,
            recommendation: v.get("rec").and_then(text),
            stale_after_days: 30,
        },
        path_drift: report(v.get("pd").unwrap_or(&Value::Null)),
        commit_drift: commit,
        staleness_verdict: v
            .get("sv")
            .and_then(Value::as_str)
            .unwrap_or("fresh")
            .to_owned(),
        commit_drift_unread: v
            .get("u")
            .and_then(Value::as_str)
            .map(|u| HistoryUnread::from_value(u).expect("a why")),
        commit_drift_unchecked: v
            .get("c")
            .and_then(Value::as_str)
            .map(CommitLegUnchecked::new),
    }
}

/// `load_one` answering `a.load`: a raise is decided by `caught`, as the
/// store's own implementation decides it.
pub struct Store {
    pub load: Value,
    pub memory: VerdictMemory,
    pub asked: Vec<PyStr>,
}

impl TopStore for Store {
    type Error = String;
    fn load_one(&mut self, id: &[u32]) -> Result<Option<VerdictMemory>, String> {
        self.asked.push(id.to_vec());
        let Some(class) = self.load.get("raise").and_then(Value::as_str) else {
            return Ok(Some(self.memory.clone()));
        };
        let e = ReadError::Raised {
            class: Box::leak(class.to_owned().into_boxed_str()),
            message: id.to_vec(),
        };
        if caught(&e) {
            Ok(None)
        } else {
            Err(class.to_owned())
        }
    }
}

/// `memory_verdict` answering `a.v`.
pub struct Scripted {
    pub v: Value,
    pub texts: Value,
    pub asked: Vec<String>,
}

impl TopVerdict for Scripted {
    type Error = String;
    fn verdict(&mut self, memory: &VerdictMemory) -> Result<Shown, String> {
        self.asked.push(memory.id.clone());
        match self.v.get("raise").and_then(Value::as_str) {
            Some(class) => Err(class.to_owned()),
            None => Ok(shown(&self.v, &self.texts)),
        }
    }
}

pub fn raised(r: Raised) -> &'static str {
    match r {
        Raised::TypeError => "TypeError",
        Raised::KeyError => "KeyError",
        Raised::AttributeError => "AttributeError",
        Raised::IndexError => "IndexError",
    }
}

/// The class a legs verdict's error raises in the reference.
pub fn leg_class(e: &LegVerdictError<&'static str>) -> String {
    match e {
        LegVerdictError::Legs(LegError::Pass(name)) => (*name).to_owned(),
        LegVerdictError::Legs(LegError::Deadline) => "ReadDeadline".to_owned(),
        LegVerdictError::Legs(other) => format!("{other:?}"),
        LegVerdictError::Verdict(VerdictError::NaiveAwareMix) => "TypeError".to_owned(),
        LegVerdictError::Verdict(VerdictError::Unanswered) => "AssertionError".to_owned(),
    }
}

pub fn class<L, V>(
    e: &ExpandError<L, V>,
    load: impl Fn(&L) -> String,
    verdict: impl Fn(&V) -> String,
) -> String {
    match e {
        ExpandError::Row(r) => raised(*r).to_owned(),
        ExpandError::Load(l) => load(l),
        ExpandError::Verdict(v) => verdict(v),
        ExpandError::Drift(_) => "ValueError".to_owned(),
        ExpandError::Overflow => "OverflowError".to_owned(),
    }
}

pub fn te(t: &TopExpansion) -> Value {
    let s = |x: &Option<PyStr>| x.as_ref().map(|s| to_string(s).unwrap());
    let n = |x: &str| serde_json::from_str::<Value>(x).unwrap();
    json!([
        s(&t.expanded_id),
        n(&t.drift_missing),
        s(&t.commit_drift_status),
        t.commits_since_verify.as_deref().map(n)
    ])
}

/// One case over a given store and verdict: `{"out", "te"}` or `{"out",
/// "raise"}` as the fixture spells the answer.
pub fn outcome<S: TopStore, V: TopVerdict>(
    a: &Value,
    texts: &Value,
    store: &mut S,
    verdict: &mut V,
    load: impl Fn(&S::Error) -> String,
    shown: impl Fn(&V::Error) -> String,
) -> Value {
    let mut out = rows(&a["out"], texts);
    let ids: Vec<PyStr> = a["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| cps(i.as_str().unwrap()))
        .collect();
    let got = expand_top_hit(
        store,
        verdict,
        &mut out,
        ids.first().map(Vec::as_slice),
        a["et"].as_bool().unwrap(),
    );
    let out: Vec<Value> = out.iter().map(|r| js(&PyValue::Dict(r.clone()))).collect();
    match got {
        Ok(t) => json!({"out": out, "te": te(&t)}),
        Err(e) => json!({"out": out, "raise": class(&e, load, shown)}),
    }
}

/// The record a scripted store answers for `a.load` (ungated file).
pub fn loaded(load: &Value) -> VerdictMemory {
    VerdictMemory {
        id: load["id"].as_str().unwrap_or(TOP).to_owned(),
        body: cps(load["body"].as_str().unwrap_or("")),
        ..VerdictMemory::default()
    }
}

pub fn now() -> DateTime {
    DateTime::from_isoformat(&cps("2026-01-09T03:04:05+00:00")).unwrap()
}

/// One case of the legs file over `LegVerdict`: `{"out", "te" |
/// "raise", "log"}`.
pub fn legs_outcome(a: &Value, texts: &Value) -> Value {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut passes = crate::common::commit_legs::Scripted::new(&a["passes"], log.clone());
    let admission = a["adm"].as_array().map(|deny| Counting {
        deny: deny
            .iter()
            .map(|d| d.as_str().unwrap().to_owned())
            .collect(),
        log: log.clone(),
    });
    let mut anchors = (!a["anc"].is_null()).then(|| Anchors {
        table: a["anc"].clone(),
        log: log.clone(),
    });
    let caller = (!a["caller"].is_null()).then(|| Origin {
        cwd: a["caller"]["cwd"].as_str().map(cps),
        repo: a["caller"]["repo"].as_str().map(cps),
        ..Origin::default()
    });
    let mut record = memory(TOP, &a["rec"]);
    if !a["unstamped"].as_bool().unwrap() {
        record.last_verified_at = Some(since());
    }
    let mut store = Store {
        load: a["load"].clone(),
        memory: record,
        asked: Vec::new(),
    };
    let pd_log = log.clone();
    let pd = a["pd"].clone();
    let mut detect = move |body: &PyStr,
                           _: &PathRefs<'_>,
                           _: &PathRefs<'_>,
                           root: Option<&[u32]>,
                           anchor: Option<&ClaimAnchor>| {
        pd_log.borrow_mut().push(json!([
            "pd",
            text(body),
            root.map(text),
            anchor.map(|c| c.rule.clone())
        ]));
        report(&pd)
    };
    let mut scope = Scope::default();
    let mut verdict = LegVerdict {
        passes: &mut passes,
        scope: &mut scope,
        flavour: Flavour::Posix,
        caller_origin: caller,
        admission,
        anchoring: anchors.as_mut(),
        now: now(),
        stale_after_days: 30,
        path_drift: &mut detect,
    };
    let mut got = outcome(a, texts, &mut store, &mut verdict, String::clone, leg_class);
    got["log"] = Value::Array(log.borrow().clone());
    got
}
