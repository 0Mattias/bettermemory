//! The machine, the histories and the ladder of
//! `membership_migrate_probe.jsonl` (`gen_membership_migrate_run._Fakes`)
//! as doubles of `membership_migrate::probe`'s traits: the machine's reads
//! answered from a case's tables and logged, the histories and the ladder
//! logging each call in order. `membership_migrate_roots.jsonl` runs over
//! the same doubles, its histories also answering `holds`.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bettermemory_core::capture::location::Location;
use bettermemory_core::capture::{Capture, Kind, Stamp, State};
use bettermemory_core::fsdata::PyErr;
use bettermemory_core::gitfile_rule::probe::{Errno, Raised as StatError};
use bettermemory_core::membership::{Error, Membership, Result2};
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::membership_migrate::{
    read_probe, Found, History, MigrationHistory, MigrationLadder, MigrationMachine, Plan, Probe,
    ProbeBoard, ProbeRead, ProbeReads, Run,
};
use bettermemory_core::membership_records::records::{
    Checkout, HistoryReader, IndependentReader, View,
};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::store::write::WriteError;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

pub type Log = Arc<Mutex<Vec<Value>>>;
pub type Calls = Rc<RefCell<Vec<Value>>>;

/// A text, a code point that is no character (a lone surrogate) spelled
/// `\u{..}`.
pub fn t(s: &[u32]) -> String {
    to_string(s).unwrap_or_else(|| {
        s.iter()
            .map(|&c| char::from_u32(c).map_or_else(|| format!("\\u{{{c:x}}}"), String::from))
            .collect()
    })
}

fn opt(s: &Option<PyStr>) -> Value {
    s.as_ref().map_or(Value::Null, |v| json!(t(v)))
}

fn raised(class: &'static str) -> Raised {
    Raised {
        class,
        message: String::new(),
    }
}

/// A board on the process's monotonic clock, at the reference's limits.
pub fn board() -> ProbeBoard {
    let start = Instant::now();
    ProbeBoard::new(Arc::new(move || start.elapsed().as_secs_f64()))
}

/// `_cap_spec(cap)`.
pub fn cap_spec(cap: &Capture) -> Value {
    json!({
        "cwd": t(&cap.cwd),
        "s": cap.state.as_str(),
        "kind": cap.kind.map(Kind::as_str),
        "root": opt(&cap.root),
        "common": opt(&cap.common_dir),
        "ev": cap.evicted,
        "ts": t(&cap.token_status),
    })
}

/// `_probe_spec(probe)`.
pub fn probe_spec(p: &Probe) -> Value {
    json!({"state": t(&p.state), "capture": p.capture.as_ref().map_or(Value::Null, cap_spec)})
}

/// A capture from its spec, its cwd `path` where the spec names none.
pub fn capture_of(spec: &Value, path: &str) -> Capture {
    let state = State::ALL
        .into_iter()
        .find(|s| s.as_str() == spec["s"].as_str().expect("a state"))
        .expect("a known state");
    let mut cap = Capture::new(cps(spec["cwd"].as_str().unwrap_or(path)), state);
    cap.kind = spec["kind"].as_str().map(|k| {
        Kind::ALL
            .into_iter()
            .find(|x| x.as_str() == k)
            .expect("a kind")
    });
    cap.root = spec["root"].as_str().map(cps);
    cap.common_dir = spec["common"].as_str().map(cps);
    cap.head = spec["head"].as_str().map(cps);
    let remotes = spec["remotes"].as_array().into_iter().flatten();
    cap.remote_keys = remotes.map(|k| cps(k.as_str().expect("a key"))).collect();
    let number = |v: &Value| v.as_i64().expect("a number").to_string();
    let key = |name: &str| {
        let parts = spec[name].as_array()?;
        let part = |i: usize| parts[i].as_str().map(cps);
        Some((
            part(0).expect("a device"),
            part(1).expect("an inode"),
            part(2),
        ))
    };
    cap.object_key = key("key");
    cap.common_object_key = key("ckey");
    let stamps = spec["stamps"].as_array().into_iter().flatten();
    cap.stamps = stamps
        .map(|x| Stamp {
            name: cps(x[0].as_str().expect("a name")),
            numbers: [number(&x[1]), number(&x[2]), number(&x[3]), number(&x[4])],
        })
        .collect();
    cap.shallow = spec["shallow"].as_bool().unwrap_or(false);
    cap.evicted = spec["ev"].as_bool().unwrap_or(false);
    cap.token_status = cps(spec["ts"].as_str().unwrap_or("n/a"));
    cap
}

/// An error `os.stat` raised, from its class and errno names.
pub fn stat_error(spec: &Value) -> StatError {
    let class = spec[0].as_str().expect("a class");
    if class == "ValueError" {
        return StatError::Value;
    }
    let class = match class {
        "FileNotFoundError" => PyErr::FileNotFound,
        "NotADirectoryError" => PyErr::NotADirectory,
        "PermissionError" => PyErr::Permission,
        "OSError" => PyErr::Os,
        other => panic!("a class {other}"),
    };
    let errno = match spec[1].as_str() {
        Some("ENOENT") => Errno::Enoent,
        Some("ENOTDIR") => Errno::Enotdir,
        Some("ELOOP") => Errno::Eloop,
        Some("ENAMETOOLONG") => Errno::Enametoolong,
        _ => Errno::Other,
    };
    StatError::Os {
        class,
        errno,
        winerror: None,
    }
}

/// A case's machine tables: `stat`, `capture`, `realpath`.
#[derive(Clone)]
pub struct Tables {
    pub stat: BTreeMap<String, Value>,
    pub capture: BTreeMap<String, Value>,
    pub realpath: BTreeMap<String, String>,
    /// How long a `hang` capture holds its read.
    pub hang: Duration,
}

fn map(v: &Value) -> BTreeMap<String, Value> {
    v.as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

impl Tables {
    pub fn of(case: &Value) -> Tables {
        Tables {
            stat: map(&case["stat"]),
            capture: map(&case["capture"]),
            realpath: map(&case["realpath"])
                .into_iter()
                .map(|(k, v)| (k, v.as_str().expect("a path").to_owned()))
                .collect(),
            hang: Duration::from_secs(3),
        }
    }
}

/// The reads of one probe, answered from the tables and logged.
pub struct Reads {
    pub tables: Arc<Tables>,
    pub log: Log,
}

impl Reads {
    fn note(&self, what: &str, path: &[u32]) -> String {
        let p = t(path);
        self.log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(json!([what, p]));
        p
    }
}

impl ProbeReads for Reads {
    fn stat(&self, path: &[u32]) -> Result<(), StatError> {
        let p = self.note("stat", path);
        match self.tables.stat.get(&p) {
            Some(e) if !e.is_null() => Err(stat_error(e)),
            _ => Ok(()),
        }
    }

    fn capture(&self, path: &[u32]) -> Result<Capture, Raised> {
        let p = self.note("capture", path);
        match self.tables.capture.get(&p) {
            Some(Value::String(s)) if s == "raise" => Err(raised("RuntimeError")),
            Some(Value::String(s)) if s == "raise_lookup" => Err(raised("LookupError")),
            Some(Value::String(s)) if s == "hang" => {
                std::thread::sleep(self.tables.hang);
                Ok(capture_of(&json!({"s": "outside"}), &p))
            }
            Some(spec) => {
                if let Some(ms) = spec["hold_ms"].as_u64() {
                    std::thread::sleep(Duration::from_millis(ms));
                }
                Ok(capture_of(spec, &p))
            }
            None => Ok(capture_of(&json!({"s": "outside"}), &p)),
        }
    }

    fn realpath(&self, path: &[u32]) -> Result<PyStr, Raised> {
        let p = self.note("realpath", path);
        Ok(cps(self.tables.realpath.get(&p).unwrap_or(&p)))
    }
}

/// A history of the case's `histories`, logging each call.
pub struct StubHistory {
    pub common: String,
    pub spec: Value,
    pub calls: Calls,
}

impl StubHistory {
    fn note(&self, v: Value) {
        self.calls.borrow_mut().push(v);
    }
}

impl<E> HistoryReader<E> for StubHistory {
    /// The commits of `commits` the case's `holds` list names, the call
    /// logged (`_gone_root`'s holders ask it); a RuntimeError where the
    /// case's `raise_holds` says so.
    fn holds(&self, commits: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        let asked: Vec<String> = commits.iter().map(|c| t(c)).collect();
        self.note(json!(["holds", self.common, asked]));
        if self.spec["raise_holds"].as_bool() == Some(true) {
            return Err(Error::Raised(raised("RuntimeError")));
        }
        let held = self.spec["holds"].as_array().cloned().unwrap_or_default();
        Ok(commits
            .iter()
            .filter(|c| held.contains(&json!(t(c))))
            .cloned()
            .collect())
    }
    fn holds_objects(&self, _ids: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        panic!("the run asks no objects")
    }
    fn fingerprint(&self, commit: &[u32]) -> Result2<Option<PyStr>, E> {
        Ok({
            self.note(json!(["fingerprint", self.common, t(commit)]));
            self.spec["fingerprint"][t(commit)].as_str().map(cps)
        })
    }
    fn parents(&self, _commit: &[u32]) -> Result2<Vec<PyStr>, E> {
        panic!("the run asks no parents")
    }
    fn reachable_among(
        &self,
        _commits: &[PyStr],
    ) -> Result2<(BTreeMap<PyStr, BTreeSet<PyStr>>, Option<bool>), E> {
        panic!("the run asks no reach")
    }
    fn blobs(&self, commit: &[u32]) -> Result2<Vec<PyStr>, E> {
        Ok({
            self.note(json!(["blobs", self.common, t(commit)]));
            self.spec["blobs"][t(commit)]
                .as_array()
                .map(|a| a.iter().map(|b| cps(b.as_str().expect("a blob"))).collect())
                .unwrap_or_default()
        })
    }
}

impl<E> IndependentReader<E> for StubHistory {
    fn independent(&self, _commits: &[PyStr]) -> Result2<Option<BTreeSet<PyStr>>, E> {
        panic!("the roots ask no independent commits")
    }
}

impl<E> MigrationHistory<E> for StubHistory {
    fn expand(&self, ids: &[PyStr]) -> Result2<Vec<(PyStr, PyStr)>, E> {
        let ids: Vec<String> = ids.iter().map(|i| t(i)).collect();
        self.note(json!(["expand", self.common, ids]));
        if self.spec["raise"].as_bool() == Some(true) {
            return Err(Error::Raised(raised("RuntimeError")));
        }
        Ok(ids
            .iter()
            .filter_map(|i| {
                self.spec["expand"][i]
                    .as_str()
                    .map(|full| (cps(i), cps(full)))
            })
            .collect())
    }
}

/// The case's machine.
pub struct Machine {
    pub tables: Arc<Tables>,
    pub log: Log,
    pub histories: Value,
    pub calls: Calls,
    /// Each history made, by its address, and its common directory.
    pub made: RefCell<Vec<(*const (), String)>>,
    /// Every path handed to a read, in the order the reads were made.
    pub handed: RefCell<Vec<(String, bool)>>,
}

impl Machine {
    pub fn of(case: &Value, calls: Calls) -> Machine {
        Machine {
            tables: Arc::new(Tables::of(case)),
            log: Arc::new(Mutex::new(Vec::new())),
            histories: case["histories"].clone(),
            calls,
            made: RefCell::new(Vec::new()),
            handed: RefCell::new(Vec::new()),
        }
    }

    /// The common directory of a history this machine made: the newest
    /// made at its address, which a history freed earlier may have held.
    pub fn common_of<E>(&self, h: &History<E>) -> Value {
        let at = Rc::as_ptr(h) as *const ();
        self.made
            .borrow()
            .iter()
            .rev()
            .find(|(p, _)| *p == at)
            .map_or(Value::Null, |(_, c)| json!(c))
    }

    /// The reads logged since the last call, sorted, as the generator
    /// sorts them.
    pub fn drain(&self) -> Vec<Value> {
        let mut out = std::mem::take(&mut *self.log.lock().unwrap_or_else(|e| e.into_inner()));
        let key = |v: &Value| (v[0].as_str().map(cps), v[1].as_str().map(cps));
        out.sort_by_key(key);
        out
    }
}

impl<E> MigrationMachine<E> for Machine {
    fn probe_read(&self, path: &[u32], at_root: bool) -> ProbeRead {
        self.handed.borrow_mut().push((t(path), at_root));
        let reads = Reads {
            tables: Arc::clone(&self.tables),
            log: Arc::clone(&self.log),
        };
        let path = path.to_vec();
        Box::new(move || read_probe(&reads, &path, at_root))
    }

    fn history(&self, common_dir: &[u32]) -> Option<History<E>> {
        let common = t(common_dir);
        self.calls.borrow_mut().push(json!(["history", common]));
        let h: History<E> = Rc::new(StubHistory {
            common: common.clone(),
            spec: self.histories.get(&common).cloned().unwrap_or(json!({})),
            calls: Rc::clone(&self.calls),
        });
        self.made
            .borrow_mut()
            .push((Rc::as_ptr(&h) as *const (), common));
        Some(h)
    }
}

/// `_Fakes.loc(loc)`.
pub fn loc_spec(loc: &Location, history: bool) -> Value {
    json!([
        t(&loc.cwd),
        loc.state.as_str(),
        loc.kind.map(Kind::as_str),
        opt(&loc.root),
        t(&loc.token_status),
        history,
    ])
}

/// The case's ladder.
pub struct Ladder {
    pub spec: Value,
    pub calls: Calls,
}

type Model = Membership<MembershipBinding>;

impl MigrationLadder<MembershipBinding> for Ladder {
    fn resolve(
        &mut self,
        _model: &mut Model,
        loc: &Location,
        history: Option<&dyn MigrationHistory<WriteError>>,
        strict: bool,
    ) -> Result2<Resolution, WriteError> {
        self.calls
            .borrow_mut()
            .push(json!(["resolve", loc_spec(loc, history.is_some()), strict]));
        let spec = &self.spec["resolve"][t(&loc.cwd)];
        if spec == "raise" {
            return Err(Error::Raised(raised("LookupError")));
        }
        let made =
            |outcome: &str, p: Option<PyStr>, k: Option<PyStr>, rule: &str, remint| Resolution {
                outcome: cps(outcome),
                project: p,
                checkout: k,
                rule: cps(rule),
                proposal: None,
                candidates: Vec::new(),
                witnesses: Vec::new(),
                chain: Vec::new(),
                tenant: None,
                lines: Vec::new(),
                rows: Vec::new(),
                remint_token: remint,
            };
        if spec.is_null() {
            return Ok(made("indeterminate", None, None, "none", false));
        }
        Ok(made(
            "silent",
            spec[0].as_str().map(cps),
            spec[1].as_str().map(cps),
            spec[2].as_str().expect("a rule"),
            spec[3].as_bool().expect("remint"),
        ))
    }

    fn liveness_plan(
        &mut self,
        model: &mut Model,
        loc: &Location,
        history: Option<&dyn MigrationHistory<WriteError>>,
    ) -> Result2<Plan, WriteError> {
        self.calls
            .borrow_mut()
            .push(json!(["plan", loc_spec(loc, history.is_some())]));
        let spec = &self.spec["plan"][t(&loc.cwd)];
        if spec == "raise" {
            return Err(Error::Raised(raised("LookupError")));
        }
        let mut out = Vec::new();
        for pair in spec.as_array().into_iter().flatten() {
            let k = model.checkout(&cps(pair[0].as_str().expect("a checkout")))?;
            let path = cps(pair[1].as_str().expect("a path"));
            let v = k
                .views
                .iter()
                .find(|v| v.path == path)
                .expect("a view")
                .clone();
            out.push((k, v));
        }
        Ok(out)
    }

    fn prefetch(
        &mut self,
        _model: &mut Model,
        found: &[Found<WriteError>],
        plan: &[(Checkout, View)],
    ) -> Result2<(), WriteError> {
        let found: Vec<Value> = found
            .iter()
            .map(|(l, h)| loc_spec(l, h.is_some()))
            .collect();
        self.calls.borrow_mut().push(json!(["declared", found]));
        let plan: Vec<Value> = plan
            .iter()
            .map(|(k, v)| json!([t(&k.id), t(&v.path)]))
            .collect();
        self.calls.borrow_mut().push(json!(["liveness", plan]));
        Ok(())
    }
}

/// `_probed(run)`.
pub fn probed(run: &Run<MembershipBinding>) -> Vec<Value> {
    let mut out: Vec<(PyStr, bool, Value)> = run
        .probed
        .iter()
        .map(|((p, a), probe)| (p.clone(), *a, probe_spec(probe)))
        .collect();
    out.sort_by(|x, y| (&x.0, x.1).cmp(&(&y.0, y.1)));
    out.into_iter()
        .map(|(p, a, s)| json!([t(&p), a, s]))
        .collect()
}

/// `_live_rows(run)`.
pub fn live_rows(run: &Run<MembershipBinding>, machine: &Machine) -> Value {
    Value::Array(
        run.live
            .iter()
            .map(|(k, l)| {
                json!([
                    t(k),
                    t(&l.checkout),
                    t(&l.path),
                    l.history
                        .as_ref()
                        .map_or(Value::Null, |h| machine.common_of(h)),
                ])
            })
            .collect(),
    )
}

/// `_run_state(run, was)`.
pub fn run_state(run: &Run<MembershipBinding>, machine: &Machine, was: &[Value]) -> Value {
    let probed: Vec<Value> = probed(run)
        .into_iter()
        .filter(|p| !was.contains(p))
        .collect();
    json!({
        "probed": probed,
        "live": live_rows(run, machine),
        "decided": run.decided.iter().map(|(r, d)| json!([
            t(r), t(&d.path), t(&d.state), t(&d.project), opt(&d.checkout), t(&d.rule), d.recorded,
        ])).collect::<Vec<_>>(),
        "remint": run.remint.iter().map(|k| t(k)).collect::<Vec<_>>(),
        "live_complete": run.live_complete,
    })
}

/// What a run step raised, by class.
pub fn class_of(e: &Error<WriteError>) -> String {
    match e {
        Error::Raised(r) => r.class.to_owned(),
        Error::Store(_) => "store".to_owned(),
    }
}

/// A run over a store opened as the fixture's are, at machine `M1`
/// with `now` pinned and the case's liveness, write_token and strict.
pub struct Opened {
    pub at: super::membership_model::Opened,
    pub clocks: super::membership_model::Shared,
    pub binding: MembershipBinding,
    pub run: Run<MembershipBinding>,
}

pub fn open_run(header: &Value, name: &str, case: &Value) -> Opened {
    use bettermemory_core::membership::LivenessSeam;
    let now = super::common::written::instant(header["now"].as_str().expect("now"));
    let (at, store) = super::membership_model::created(header, name);
    let clocks = super::membership_model::Shared::new();
    let binding = MembershipBinding::new(store, Box::new(clocks.clone()));
    let liveness: BTreeMap<String, String> = case["liveness"]
        .as_object()
        .map(|o| {
            o.iter()
                .map(|(k, v)| (k.clone(), v.as_str().expect("a state").to_owned()))
                .collect()
        })
        .unwrap_or_default();
    let run = Run::open(
        binding.clone(),
        super::migrate_run::identity("M1"),
        Rc::new(move || now),
        LivenessSeam::Given(Box::new(move |_, v| {
            cps(liveness.get(&t(&v.path)).map_or("missing", String::as_str))
        })),
        case["write_token"].as_bool().unwrap_or(false),
        case["strict"].as_bool().unwrap_or(false),
    )
    .unwrap_or_else(|_| panic!("the run"));
    Opened {
        at,
        clocks,
        binding,
        run,
    }
}
