//! Every case of `handlers_verify_handler.jsonl` (class i, every
//! platform) against `handlers::verify::handler::memory_verify`: each
//! step is the generator's stub (`tests/contract/gen_handlers_verify.py`),
//! so a case holds the order of the steps and what each was given.

mod common;

use bettermemory_core::attestation_paths::{Mode, Targets};
use bettermemory_core::handlers::verify::handler::{
    memory_verify, Args, Evidence, Outcome, Refusal, Site, Stamp, Steps,
};
use bettermemory_core::handlers::verify::Arg;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "handlers_verify_handler.jsonl";

fn s(p: &[u32]) -> String {
    to_string(p).expect("text")
}

fn opt(p: Option<&[u32]>) -> Value {
    p.map_or(Value::Null, |p| json!(s(p)))
}

fn list(p: &[PyStr]) -> Value {
    Value::Array(p.iter().map(|x| json!(s(x))).collect())
}

fn opt_list(p: Option<&[PyStr]>) -> Value {
    p.map_or(Value::Null, list)
}

fn pairs(t: Option<&Targets>) -> Value {
    t.map_or(Value::Null, |t| {
        Value::Array(
            t.iter()
                .map(|(k, v)| json!([s(k), opt(v.as_deref())]))
                .collect(),
        )
    })
}

fn texts(v: &Value) -> Option<Vec<PyStr>> {
    Some(
        v.as_array()?
            .iter()
            .map(|x| cps(x.as_str().expect("a string")))
            .collect(),
    )
}

/// The generator's stubs.
struct Stubs<'c> {
    case: &'c Value,
    calls: Vec<Value>,
}

impl Stubs<'_> {
    fn said(&mut self, name: &str, given: Vec<Value>) -> Result<(), String> {
        let mut call = vec![json!(name)];
        call.extend(given);
        self.calls.push(Value::Array(call));
        if self.case["raise"].as_str() == Some(name) {
            return Err(format!("refused at {name}"));
        }
        Ok(())
    }
}

struct Failed(String);

impl From<Refusal> for Failed {
    fn from(r: Refusal) -> Self {
        Failed(s(&r.0))
    }
}

impl From<String> for Failed {
    fn from(text: String) -> Self {
        Failed(text)
    }
}

impl Steps for Stubs<'_> {
    type Snapshot = ();
    type Anchoring = ();
    type Caller = ();
    /// The anchor's root.
    type Anchor = Option<PyStr>;
    type Symbols = ();
    type Stamped = ();
    type Error = Failed;

    fn advance_turn(&mut self) -> Result<(), Failed> {
        Ok(self.said("advance_turn", vec![])?)
    }

    fn check_args(&mut self, note: Arg<&[u32]>, lists: [Arg<&[PyStr]>; 4]) -> Result<(), Failed> {
        // The typed handler passes each argument as given or absent.
        fn given<T>(arg: Arg<T>) -> Option<T> {
            match arg {
                Arg::Given(v) => Some(v),
                Arg::Absent => None,
                Arg::WrongType => panic!("a typed argument of another type"),
            }
        }
        let [paths, commits, versions, absent] = lists;
        Ok(self.said(
            "check_args",
            vec![
                opt(given(note)),
                opt_list(given(paths)),
                opt_list(given(commits)),
                opt_list(given(versions)),
                opt_list(given(absent)),
            ],
        )?)
    }

    fn load(&mut self, id: &[u32]) -> Result<(), Failed> {
        Ok(self.said("load", vec![json!(s(id))])?)
    }

    fn read_site(&mut self, id: &[u32], (): &()) -> Result<Site<(), (), Option<PyStr>>, Failed> {
        self.said("read_site", vec![json!(s(id))])?;
        let site = &self.case["site"];
        let anchoring = site["anchoring"].as_bool().expect("anchoring");
        Ok(Site {
            origin_root: site["origin_root"].as_str().map(cps),
            anchoring: anchoring.then_some(()),
            caller: anchoring.then_some(()),
            anchor: site["anchor"]
                .as_array()
                .map(|root| root[0].as_str().map(cps)),
            live_root: site["live_root"].as_str().map(cps),
        })
    }

    fn anchor_root(&self, anchor: &Option<PyStr>) -> Option<PyStr> {
        anchor.clone()
    }

    fn compile_targets(
        &mut self,
        values: &[PyStr],
        root: Option<&[u32]>,
        mode: Mode,
        absent: bool,
    ) -> Result<(Vec<PyStr>, Targets), Failed> {
        let name = match mode {
            Mode::Auto => "auto",
            Mode::Literal => "literal",
            Mode::Reference => "reference",
        };
        self.said(
            "compile",
            vec![list(values), opt(root), json!(name), json!(absent)],
        )?;
        let tick = u32::from('`');
        let legacy = values
            .iter()
            .filter(|v| v.first() != Some(&tick))
            .cloned()
            .collect();
        // A dict: a repeated value keeps its first place.
        let mut targets: Targets = Vec::new();
        for v in values {
            let target = (v.first() != Some(&u32::from('?'))).then(|| cps(s(v).trim_matches('`')));
            match targets.iter_mut().find(|(k, _)| k == v) {
                Some(held) => held.1 = target,
                None => targets.push((v.clone(), target)),
            }
        }
        Ok((legacy, targets))
    }

    fn refuse_unseen(
        &mut self,
        checked: Option<&[PyStr]>,
        (): &(),
        origin_root: Option<&[u32]>,
        _: Option<&Option<PyStr>>,
        live_root: Option<&[u32]>,
    ) -> Result<(), Failed> {
        Ok(self.said(
            "unseen",
            vec![opt_list(checked), opt(origin_root), opt(live_root)],
        )?)
    }

    fn verify_claims(
        &mut self,
        claims: Option<&[PyStr]>,
        (): &(),
        origin_root: Option<&[u32]>,
        _: Option<&Option<PyStr>>,
    ) -> Result<Option<Vec<PyStr>>, Failed> {
        self.said("claims", vec![opt_list(claims), opt(origin_root)])?;
        Ok(claims.map(|c| c.iter().map(|c| cps(&format!("n:{}", s(c)))).collect()))
    }

    fn stores_paths(&mut self, (): &(), absent: bool) -> Result<bool, Failed> {
        self.said("record_paths", vec![json!(absent)])?;
        let name = if absent { "stored_absent" } else { "stored" };
        Ok(!self.case[name].as_array().expect("stored").is_empty())
    }

    fn stores_claims(&mut self, (): &()) -> bool {
        !self.case["stored_claims"]
            .as_array()
            .expect("stored claims")
            .is_empty()
    }

    fn refuse_evidence_free(
        &mut self,
        id: &[u32],
        (): &(),
        origin_root: Option<&[u32]>,
        e: Evidence,
        _: Option<&Option<PyStr>>,
    ) -> Result<(), Failed> {
        Ok(self.said(
            "evidence",
            vec![
                json!(s(id)),
                opt(origin_root),
                json!(e.attests_paths),
                json!(e.attests_absence),
                json!(e.declares_claims),
            ],
        )?)
    }

    fn symbols(
        &mut self,
        (): &(),
        origin_root: Option<&[u32]>,
        _: Option<&Option<PyStr>>,
    ) -> Result<(), Failed> {
        Ok(self.said("symbols", vec![opt(origin_root)])?)
    }

    fn verified_head(
        &mut self,
        (): &(),
        anchoring: Option<&()>,
        _: Option<&Option<PyStr>>,
        origin_root: Option<&[u32]>,
    ) -> Result<Option<PyStr>, Failed> {
        self.said("head", vec![json!(anchoring.is_some()), opt(origin_root)])?;
        Ok(self.case["head"].as_str().map(cps))
    }

    fn stamp_or_stale(
        &mut self,
        id: &[u32],
        (): &(),
        st: Stamp<'_, (), (), Option<PyStr>>,
    ) -> Result<Outcome<()>, Failed> {
        self.said(
            "stamp",
            vec![
                json!(s(id)),
                json!(st.caller.is_some()),
                json!(st.anchoring.is_some()),
                opt(st.live_root),
                opt_list(st.verified_paths.as_deref()),
                opt_list(st.verified_commits),
                opt_list(st.verified_versions),
                opt_list(st.verified_absent_paths.as_deref()),
                pairs(st.verified_path_targets.as_ref()),
                pairs(st.verified_absent_path_targets.as_ref()),
                opt_list(st.claims.as_deref()),
                opt(st.verified_head.as_deref()),
            ],
        )?;
        Ok(if self.case["stale"].as_bool().expect("stale") {
            Outcome::Stale(PyValue::str("stale"))
        } else {
            Outcome::Stamped(())
        })
    }

    fn respond(&mut self, (): (), note: Option<&[u32]>, (): ()) -> Result<PyValue, Failed> {
        self.said("respond", vec![opt(note)])?;
        Ok(PyValue::str("response"))
    }
}

fn answer(case: &Value) -> (Value, Value) {
    let a = &case["args"];
    let note = a["note"].as_str().map(cps);
    let (paths, commits) = (texts(&a["paths"]), texts(&a["commits"]));
    let (versions, absent) = (texts(&a["versions"]), texts(&a["absent"]));
    let claims = texts(&a["claims"]);
    let mode = cps(a["mode"].as_str().expect("a mode"));
    let mut stubs = Stubs {
        case,
        calls: Vec::new(),
    };
    let out = memory_verify(
        &mut stubs,
        &cps("m1"),
        Args {
            note: note.as_deref(),
            verified_paths: paths.as_deref(),
            verified_commits: commits.as_deref(),
            verified_versions: versions.as_deref(),
            verified_absent_paths: absent.as_deref(),
            claims: claims.as_deref(),
            path_mode: &mode,
        },
    );
    let o = match &out {
        Ok(PyValue::Str(which)) => json!(s(which)),
        Ok(other) => panic!("no such answer {other:?}"),
        Err(Failed(message)) => json!({ "refused": message }),
    };
    (o, Value::Array(stubs.calls))
}

#[test]
fn golden_handlers_verify_handler() {
    let lines = common::jsonl(FILE);
    let count = lines[0]["count"].as_u64().expect("a count") as usize;
    let mut ledger = Ledger::new("golden_handlers_verify_handler", FILE);
    for (i, case) in lines[1..].iter().enumerate() {
        let (o, calls) = answer(case);
        let label = format!("line {}", i + 2);
        let same = o == case["o"] && calls == case["calls"];
        assert!(
            !ledger.differs_fatally(&label, same),
            "{label}: got {o} {calls}, reference {} {}",
            case["o"],
            case["calls"]
        );
    }
    assert_eq!(lines.len() - 1, count);
    assert!(count > 0);
    ledger.finish(count);
}
