//! The runner of `handler_show.jsonl` and `handler_show_posix.jsonl`
//! (`gen_handler_show._run`): the scripted store, objections, caller
//! (its anchoring, admission and origin), passes, path-drift read, clock
//! and recorder, each logging its reads as the generator's do, and one
//! case's answers. The clock stands still, as the generator's does.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use bettermemory_core::admission::DriftScope;
use bettermemory_core::attestation_paths::PathRefs;
use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::commit_legs::{Admit, Leg, LegAnchoring, LegError, Passes};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::{self, Progresses, Scope};
use bettermemory_core::handlers::show::{
    memory_show, Budget, Show, ShowCaller, ShowError, ShowLinks, ShowObjections, ShowStore,
};
use bettermemory_core::in_force::{Inbound, LinkReader, RecordView};
use bettermemory_core::json::loads;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Memory, MemoryLink, Origin};
use bettermemory_core::response_history::Read;
use bettermemory_core::session::SessionState;
use bettermemory_core::standing::{ReadError, StandingRow, StandingStore};
use bettermemory_core::store::provenance::TrustRow;
use bettermemory_core::unicode::{self, cps};
use bettermemory_core::verdict::VerdictAnchoring;
use bettermemory_core::verdict::VerdictMemory;
use bettermemory_core::verify_anchoring::anchor::ClaimAnchor;
use bettermemory_core::verify_anchoring::report::PathDriftReport;
use bettermemory_core::verify_candidates::scan::UserHome;
use serde_json::{json, Value};

use super::commit_legs::{Anchors, Log, Pass, Scripted};
use super::session::Fx;
use super::use_tokens::Rec;

/// A fixture value read as the generator's `json.loads` reads it.
pub fn py(v: &Value) -> PyValue {
    loads(&cps(&v.to_string())).expect("a JSON value")
}

fn text(t: &[u32]) -> String {
    unicode::to_string(t).expect("text")
}

/// The stored record, its `_cps` origin fields as text.
pub fn memory(m: &Value) -> Memory {
    let mut payload = match &py(m) {
        PyValue::Dict(d) => d.clone(),
        other => panic!("a record, got {other:?}"),
    };
    for (key, value) in &mut payload {
        if *key != PyValue::str("origin") {
            continue;
        }
        let PyValue::Dict(origin) = value else {
            continue;
        };
        for (k, v) in origin.iter_mut() {
            let PyValue::Str(name) = &*k else {
                continue;
            };
            let name = text(name);
            if let Some(field) = name.strip_suffix("_cps") {
                *k = PyValue::str(field);
                let PyValue::List(points) = &*v else {
                    panic!("code points")
                };
                let points: PyStr = points
                    .iter()
                    .map(|p| match p {
                        PyValue::Int(n) => n.parse::<u32>().expect("a code point"),
                        other => panic!("a code point, got {other:?}"),
                    })
                    .collect();
                *v = PyValue::Str(points);
            }
        }
    }
    Memory::from_payload(&PyValue::Dict(payload)).expect("a valid memory")
}

/// `gen_handler_show._Store`.
pub struct Store {
    pub case: Value,
    pub log: Log,
}

impl Store {
    fn note(&self, entry: Value) {
        self.log.borrow_mut().push(entry);
    }
}

impl ShowStore for Store {
    type Error = &'static str;
    fn load_one(&mut self, id: &[u32]) -> Result<Memory, &'static str> {
        let id = text(id);
        self.note(json!(["load_one", id]));
        if self.case.get("removed").and_then(Value::as_str) == Some(id.as_str()) {
            return Err("TombstonedError");
        }
        if self.case["m"]["id"].as_str() != Some(id.as_str()) {
            return Err("MemoryNotFoundError");
        }
        Ok(memory(&self.case["m"]))
    }
    fn links_with_status(&mut self, id: &str) -> Result<ShowLinks, &'static str> {
        self.note(json!(["links_with_status", id]));
        let trust = self
            .case
            .get("trust")
            .filter(|t| !t.is_null())
            .map(|t| TrustRow {
                label: t[0].as_str().expect("a label").to_owned(),
                verified_at: t[1].as_str().map(str::to_owned),
            });
        let inbound = self.case.get("inbound").and_then(Value::as_array);
        let inbound = inbound.into_iter().flatten();
        Ok(ShowLinks {
            inbound: inbound.map(|r| (py(&r[0]), py(&r[1]), py(&r[2]))).collect(),
            trust,
        })
    }
    fn can_verify(&mut self) -> bool {
        self.note(json!(["can_verify"]));
        self.case
            .get("key")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }
}

impl LinkReader for Store {
    fn inbound_links(&mut self, _: &[String], _: &[&str]) -> HashMap<String, Vec<Inbound>> {
        panic!("the show reads no inbound links through the standing reads")
    }
    fn held_ids(&mut self, _: &[String]) -> HashSet<String> {
        panic!("the show reads held ids through `standing.out_of_force`")
    }
}

fn opt(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

impl StandingStore for Store {
    fn body_of(&mut self, id: &str) -> Option<PyStr> {
        self.note(json!(["body_of", id]));
        let m = &self.case["m"];
        (m["id"].as_str() == Some(id)).then(|| cps(m["body"].as_str().expect("a body")))
    }
    fn standing_rows(&mut self, ids: Option<&[String]>) -> Vec<StandingRow> {
        let ids = ids.expect("ids").to_vec();
        self.note(json!(["standing_rows", ids]));
        let rows = self.case.get("standing").and_then(Value::as_array);
        rows.into_iter()
            .flatten()
            .filter(|r| ids.iter().any(|i| r["id"].as_str() == Some(i)))
            .map(|r| StandingRow {
                id: r["id"].as_str().expect("an id").to_owned(),
                category: opt(&r["category"]),
                updated: r["updated"].as_str().expect("updated").to_owned(),
                scopes: r["scopes"]
                    .as_array()
                    .expect("scopes")
                    .iter()
                    .map(|s| cps(s.as_str().expect("a scope")))
                    .collect(),
                recorded: r["recorded"].as_str().map(cps),
                log_mac: opt(&r["log_mac"]),
                probability: r["probability"].as_f64(),
                body_sha256: opt(&r["body_sha256"]),
            })
            .collect()
    }
    fn digest_unanswered_ids(&mut self) -> Option<Vec<String>> {
        panic!("not read by the show")
    }
    fn returned_rows(&mut self, ids: Option<&[String]>) -> Vec<(String, String)> {
        let ids = ids.expect("ids").to_vec();
        self.note(json!(["returned_rows", ids]));
        let marked = self.case.get("returned").and_then(Value::as_array);
        let via = self.case.get("via").and_then(Value::as_str).unwrap_or("v");
        marked
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|m| ids.iter().any(|i| i == m))
            .map(|m| (m.to_owned(), via.to_owned()))
            .collect()
    }
    fn standing_candidate_ids(&mut self, _: Option<f64>) -> Option<Vec<String>> {
        panic!("not read by the show")
    }
    fn get_many(&mut self, _: &[String]) -> Vec<Memory> {
        panic!("not read by the show")
    }
    fn tombstone_links(&mut self, _: &str) -> Result<Vec<MemoryLink>, ReadError> {
        panic!("not read by the show")
    }
}

/// The caller's LINKS admission (`gen_handler_show._Counting`): one
/// object, its clones sharing the log and the ids it denies.
#[derive(Clone)]
pub struct Admission {
    pub deny: Rc<HashSet<String>>,
    pub log: Log,
    /// Which handle this is, to show the objections read the legs' one.
    pub handle: Rc<()>,
}

impl DriftScope for Admission {
    fn prime(&mut self, ids: &[String]) {
        self.log.borrow_mut().push(json!(["adm_prime", ids]));
    }
    fn drift_counts(&mut self, id: &str) -> bool {
        self.log.borrow_mut().push(json!(["admit", id]));
        !self.deny.contains(id)
    }
}

impl RecordView for Admission {
    fn prime(&mut self, _: &[String]) {
        panic!("the show's own reads admit nothing")
    }
    fn admits_id(&mut self, _: &str) -> bool {
        panic!("the show's own reads admit nothing")
    }
}

/// `gen_commit_legs._ScriptedAnchoring` as one shared object.
#[derive(Clone)]
pub struct Anchoring(pub Rc<RefCell<Anchors>>);

impl VerdictAnchoring for Anchoring {
    type Anchor = ClaimAnchor;
    fn prime(&mut self, ids: &[String]) {
        self.0.borrow_mut().prime(ids);
    }
    fn for_record(&mut self, id: &str, origin_root: Option<&[u32]>) -> Option<ClaimAnchor> {
        self.0.borrow_mut().for_record(id, origin_root)
    }
}

impl LegAnchoring for Anchoring {
    fn commit_root(
        &mut self,
        anchor: &ClaimAnchor,
        commit: Option<&str>,
    ) -> (Option<String>, String) {
        self.0.borrow_mut().commit_root(anchor, commit)
    }
}

/// The caller as the generator patches it: `caller_anchoring` answers the
/// scripted anchoring, `Admission.of` the case's admission, and
/// `capture_origin` the case's caller, each logged.
pub struct Caller {
    pub anchoring: Anchoring,
    pub admission: Admission,
    pub origin: Option<Origin>,
    pub log: Log,
}

impl ShowCaller<&'static str> for Caller {
    type Anchoring = Anchoring;
    type Admission = Admission;
    fn resolve(&mut self) -> Result<(Anchoring, Admission), &'static str> {
        self.log.borrow_mut().push(json!(["caller_anchoring"]));
        self.log.borrow_mut().push(json!(["admission_of"]));
        Ok((self.anchoring.clone(), self.admission.clone()))
    }
    fn capture_origin(&mut self) -> Option<Origin> {
        self.log.borrow_mut().push(json!(["capture_origin"]));
        self.origin.clone()
    }
}

/// The scripted passes as one show builds them: the caller's pass is
/// opened under the admission the show resolved (the generator's `scope
/// is admission`), which is the case's one object.
pub struct ShowPasses<'x> {
    pub inner: &'x mut Scripted,
    pub admission: Admission,
    pub expected: Rc<()>,
}

impl Passes for ShowPasses<'_> {
    type Pass = Pass;
    type Error = &'static str;
    fn open(
        &mut self,
        scope: &mut Scope,
        cwd: PyStr,
        caller_repo: &[u32],
        admit: Admit,
    ) -> Read<Pass, &'static str> {
        if admit == Admit::Caller {
            assert!(
                Rc::ptr_eq(&self.admission.handle, &self.expected),
                "the caller's pass reads the show's admission"
            );
        }
        self.inner.open(scope, cwd, caller_repo, admit)
    }
    fn cwd(pass: &Pass) -> &[u32] {
        Scripted::cwd(pass)
    }
    fn lookup(
        &mut self,
        pass: &mut Pass,
        scope: &mut Scope,
        memory: &VerdictMemory,
        since: &DateTime,
        resolve: bool,
        anchor_paths: &[PyStr],
    ) -> Read<(bool, Leg), &'static str> {
        self.inner
            .lookup(pass, scope, memory, since, resolve, anchor_paths)
    }
    fn timestamps(&mut self, pass: &mut Pass, scope: &mut Scope) -> Read<bool, &'static str> {
        self.inner.timestamps(pass, scope)
    }
    fn history_applies(&mut self, pass: &mut Pass, scope: &mut Scope) -> Read<bool, &'static str> {
        self.inner.history_applies(pass, scope)
    }
    fn store(&mut self, pass: &mut Pass, scope: &mut Scope) -> Read<bool, &'static str> {
        self.inner.store(pass, scope)
    }
    fn home(&mut self) -> Option<PyStr> {
        self.inner.home()
    }
    fn user_home(&mut self, name: &[u32]) -> UserHome {
        self.inner.user_home(name)
    }
    fn path_host(&mut self) -> PathHost {
        self.inner.path_host()
    }
}

/// The scripted objections.
pub struct Objections {
    pub case: Value,
    pub log: Log,
    /// The admission handle the legs were given.
    pub legs_handle: Rc<()>,
}

impl ShowObjections<Admission> for Objections {
    type Error = &'static str;
    fn contradicting_ids(
        &mut self,
        id: &str,
        admission: &mut Admission,
        excluded: &BTreeSet<PyStr>,
    ) -> Result<Vec<PyValue>, &'static str> {
        assert!(Rc::ptr_eq(&admission.handle, &self.legs_handle));
        let excluded: Vec<String> = excluded.iter().map(|s| text(s)).collect();
        self.log
            .borrow_mut()
            .push(json!(["contradicting", [id], excluded]));
        let ids = self.case.get("contra").and_then(Value::as_array);
        Ok(ids.into_iter().flatten().map(py).collect())
    }
    fn superseding_ids(
        &mut self,
        id: &str,
        admission: &mut Admission,
        excluded: &BTreeSet<PyStr>,
    ) -> Result<Vec<PyValue>, &'static str> {
        assert!(Rc::ptr_eq(&admission.handle, &self.legs_handle));
        let excluded: Vec<String> = excluded.iter().map(|s| text(s)).collect();
        self.log
            .borrow_mut()
            .push(json!(["superseding", [id], excluded]));
        let ids = self.case.get("by").and_then(Value::as_array);
        Ok(ids.into_iter().flatten().map(py).collect())
    }
    fn disputing(
        &mut self,
        id: &str,
        admission: &mut Admission,
        excluded: &BTreeSet<PyStr>,
    ) -> Result<Vec<PyValue>, &'static str> {
        assert!(Rc::ptr_eq(&admission.handle, &self.legs_handle));
        let excluded: Vec<String> = excluded.iter().map(|s| text(s)).collect();
        self.log
            .borrow_mut()
            .push(json!(["disputing", [id], excluded]));
        let pairs = self.case.get("pairs").and_then(Value::as_array);
        Ok(pairs.into_iter().flatten().map(py).collect())
    }
    fn partly_superseding(
        &mut self,
        id: &str,
        admission: &mut Admission,
        excluded: &BTreeSet<PyStr>,
    ) -> Result<Vec<PyValue>, &'static str> {
        assert!(Rc::ptr_eq(&admission.handle, &self.legs_handle));
        let excluded: Vec<String> = excluded.iter().map(|s| text(s)).collect();
        self.log.borrow_mut().push(json!(["partly", id, excluded]));
        let ids = self.case.get("partly").and_then(Value::as_array);
        Ok(ids.into_iter().flatten().map(py).collect())
    }
    fn contradicted_at(&mut self, id: &str) -> Result<Option<DateTime>, &'static str> {
        self.log.borrow_mut().push(json!(["contradicted_at", [id]]));
        let marked = self.case.get("marked").and_then(Value::as_str);
        Ok(marked.map(|t| DateTime::from_isoformat(&cps(t)).expect("a mark")))
    }
}

/// The drift report a case scripts.
pub fn report(d: &Value) -> PathDriftReport {
    let s = |k: &str| -> Vec<String> {
        d.get(k)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|v| v.as_str().expect("a path").to_owned())
            .collect()
    };
    PathDriftReport {
        checked: s("checked"),
        missing: s("missing"),
        verified: s("verified"),
        expected_absent: s("expected_absent"),
        dropped_as_route: s("dropped_as_route"),
        claim_anchored_missing: s("claim_anchored_missing"),
        unconfirmed: s("unconfirmed"),
        unconfirmed_reasons: s("unconfirmed_reasons"),
        present_but_attested_absent: s("present_but_attested_absent"),
        anchor: d.get("anchor").and_then(Value::as_str).map(str::to_owned),
        failed: d["failed"].as_str().map(str::to_owned),
        root: None,
    }
}

/// A value as `gen_response_render._ordered` writes it.
pub fn spell(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(t) => serde_json::from_str(t).expect("an int"),
        PyValue::Float(f) => json!(f),
        PyValue::Str(s) => json!(text(s)),
        PyValue::List(a) | PyValue::Tuple(a) => Value::Array(a.iter().map(spell).collect()),
        PyValue::Dict(d) => json!({
            "d": d.iter().map(|(k, v)| json!([spell(k), spell(v)])).collect::<Vec<_>>()
        }),
        other => panic!("unexpected {other:?}"),
    }
}

/// An error as the generator spells a raise.
pub fn raised(e: &ShowError<&'static str, &'static str, &'static str>) -> Value {
    let class = match e {
        ShowError::Store(c) | ShowError::Caller(c) | ShowError::Objections(c) => (*c).to_owned(),
        ShowError::Legs(LegError::Pass(c)) => (*c).to_owned(),
        ShowError::Legs(LegError::Deadline) => "ReadDeadline".to_owned(),
        ShowError::Verdict(v) => match v {
            bettermemory_core::verdict::VerdictError::Unanswered => "AssertionError",
            bettermemory_core::verdict::VerdictError::NaiveAwareMix => "TypeError",
        }
        .to_owned(),
        ShowError::Start(_) | ShowError::Drift(_) => "ValueError".to_owned(),
        ShowError::Render(f) => format!("{f:?}"),
        ShowError::Recorder(e) => e.exception.class.clone(),
        other => format!("{other:?}"),
    };
    json!({ "raise": class })
}

/// The clock, which stands still.
pub fn clock(header: &Value) -> DateTime {
    DateTime::from_isoformat(&cps(header["clock"].as_str().expect("the clock"))).expect("a time")
}

/// Every show of one case: each answer, the recorder's rows and the log.
pub fn run(header: &Value, case: &Value, flavour: Flavour) -> (Vec<Value>, Vec<Value>, Vec<Value>) {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut store = Store {
        case: case.clone(),
        log: log.clone(),
    };
    let deny = case.get("deny").and_then(Value::as_array);
    let admission = Admission {
        deny: Rc::new(
            deny.into_iter()
                .flatten()
                .map(|d| d.as_str().expect("an id").to_owned())
                .collect(),
        ),
        log: log.clone(),
        handle: Rc::new(()),
    };
    let mut objections = Objections {
        case: case.clone(),
        log: log.clone(),
        legs_handle: admission.handle.clone(),
    };
    let anchoring = Anchoring(Rc::new(RefCell::new(Anchors {
        table: case.get("anc").cloned().unwrap_or(json!({})),
        log: log.clone(),
    })));
    let caller = case.get("caller").filter(|c| !c.is_null()).map(|c| Origin {
        cwd: c["cwd"].as_str().map(cps),
        repo: c["repo"].as_str().map(cps),
        ..Origin::default()
    });
    let mut passes = Scripted::new(case.get("passes").unwrap_or(&json!({})), log.clone());
    let mut fx = Fx {
        now: 1000.0,
        n: 0,
        reads: 0,
        draws: 0,
    };
    let sid = header["sid"].as_str().expect("a session id");
    let mut rec = Rec::new(sid);
    // A kind whose row the store refuses as locked (no golden case sets it).
    rec.fail = case
        .get("fail")
        .and_then(Value::as_str)
        .map(|kind| (kind.to_owned(), super::handler_log::store_error("locked")));
    let state = SessionState::new(&mut fx);
    for scope in case
        .get("disabled")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        state.lock().disable(cps(scope.as_str().expect("a scope")));
    }
    let shows = case["shows"].as_array().expect("shows");
    let drift = report(case.get("drift").unwrap_or(&json!({})));
    let stale = header["stale_days"].as_i64().expect("days");
    let tau_set = case.get("tau").and_then(Value::as_bool).unwrap_or(false);
    let progresses: Progresses<u8> = Progresses::default();
    let keyed = git_read_budget::Store::Keyed(0u8);
    let mut answers = Vec::new();
    for (i, shown) in shows.iter().enumerate() {
        if let Some(at) = case.get("at") {
            fx.now = at[i].as_f64().expect("a time");
        }
        let mut scope = Scope::default();
        let drift_log = log.clone();
        let drift = drift.clone();
        let mut path_drift = move |_: &PyStr,
                                   _: &PathRefs<'_>,
                                   _: &PathRefs<'_>,
                                   root: Option<&[u32]>,
                                   anchor: Option<&ClaimAnchor>| {
            drift_log.borrow_mut().push(json!([
                "path_drift",
                root.map(text),
                anchor.map(|a| a.rule.clone())
            ]));
            drift.clone()
        };
        let mut now = || clock(header);
        let expected = admission.handle.clone();
        let scripted = &mut passes;
        let call = Show {
            state: &state,
            fx: &mut fx,
            log: &mut rec,
            caller: Caller {
                anchoring: anchoring.clone(),
                admission: admission.clone(),
                origin: caller.clone(),
                log: log.clone(),
            },
            passes: move |admission| ShowPasses {
                inner: scripted,
                admission,
                expected,
            },
            flavour,
            path_drift: &mut path_drift,
            now: &mut now,
            stale_after_days: stale,
            tau_set,
            start: case.get("start").and_then(Value::as_i64).unwrap_or(0),
        };
        let budget = Budget {
            scope: &mut scope,
            progresses: &progresses,
            store: &keyed,
        };
        let id = cps(shown.as_str().expect("an id"));
        let found = memory_show(budget, call, &mut store, &mut objections, &id);
        answers.push(match found {
            Ok(row) => spell(&PyValue::Dict(row)),
            Err(e) => raised(&e),
        });
    }
    let logged = log.borrow().clone();
    (answers, rec.w, logged)
}

/// Compares every case of `file`, returning how many were checked.
pub fn check_file(file: &str, flavour: Flavour) -> usize {
    let rows = super::jsonl(file);
    let header = &rows[0];
    assert_eq!(header["k"], "header");
    let mut checked = 0;
    for case in &rows[1..] {
        let (o, w, logged) = run(header, case, flavour);
        let name = case["n"].as_str().unwrap();
        assert_eq!(Value::Array(o), case["o"], "{file}: {name}: the answers");
        assert_eq!(
            Value::Array(w),
            case["w"],
            "{file}: {name}: the recorder's rows"
        );
        assert_eq!(
            Value::Array(logged),
            case["log"],
            "{file}: {name}: the reads"
        );
        checked += 1;
    }
    assert_eq!(
        checked,
        header["count"].as_u64().unwrap() as usize,
        "{file}: the count"
    );
    assert!(checked > 0, "{file}: no case checked");
    checked
}
