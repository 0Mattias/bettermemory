//! Every row of `hook_host.jsonl` against `hook_host`:
//! `origin_for_over` (`hook._origin_for(cwd)`) and `capture_root_over`
//! (`origin.capture_caller(cwd).worktree_root`) over scripted reads that
//! log as the generator's do, through the process's origin cache, cleared
//! before each row; `HookRecorder` over a store double that logs each
//! `record_event` call and raises on the row the fixture names, through
//! `try_record` (the calls stop at the first raise, as the reference's
//! raise leaves its caller) and again through the infallible `record`
//! (nothing written after the kept raise, which `take_error` gives back);
//! and `recall_settle::settle_shown`, `settle_unused` and
//! `review_unanswered` over `common::settle`'s fakes with that recorder.
//! One test: the process cache is shared by every test of this binary.

mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use bettermemory_core::config;
use bettermemory_core::event_hook::HookScope;
use bettermemory_core::event_recorder::{EventActor, EventSink, PyException};
use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::{Flavour, OsError, PyErr};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::githead::signature::{First, Signature};
use bettermemory_core::handler_host::raised;
use bettermemory_core::hook_host::{capture_root_over, origin_for_over, HookRecorder, Kept};
use bettermemory_core::identity::Published;
use bettermemory_core::origin_cache::CaptureSignature;
use bettermemory_core::origin_capture::{clear_origin_cache, CaptureReads, Error};
use bettermemory_core::origin_git::{self, Remote, Root};
use bettermemory_core::origin_gitfiles::root::RootFault;
use bettermemory_core::origin_model::CapturedOrigin;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall_settle::{
    self as rs, Key, Recorder as _, RecorderSpec, Sessions, SettleError, Shown,
};
use bettermemory_core::unicode::cps;
use common::parity::Ledger;
use common::settle::{dt, plain, Fakes, Proxy, REPLY, T};
use serde_json::{json, Value};

/// The native error the generator's `VARIANTS` names.
fn variant(name: &str) -> Error {
    use origin_git::Error as G;
    match name {
        "Declaration.RuntimeError" => Error::Declaration(config::no_home()),
        "Run.ReadDeadline" => Error::Git(G::Run(RunRaised::ReadDeadline)),
        "Run.AssertionError" => Error::Git(G::Run(RunRaised::AssertionError)),
        "Files.Value" => Error::Git(G::Files(Failure::Value)),
        "Files.Os.PermissionError" => Error::Git(G::Files(Failure::Os(OsError::new(
            PyErr::Permission,
            "EACCES",
        )))),
        "Resolve.Value" => Error::Git(G::Resolve(Unresolved::Raised(PyErr::Value))),
        "RefusedRoot.Value" => Error::Git(G::RefusedRoot(RootFault::Value)),
        other => panic!("no variant {other}"),
    }
}

fn opt(value: &Value) -> Option<PyStr> {
    value.as_str().map(cps)
}

/// A text as the generator writes it, astral code points whole.
fn out(text: &Option<PyStr>) -> Value {
    match text {
        Some(t) => json!(t
            .iter()
            .map(|&c| char::from_u32(c).unwrap_or_else(|| panic!("a lone surrogate in {t:?}")))
            .collect::<String>()),
        None => Value::Null,
    }
}

/// The call of `origin.capture` one capture made, as its reads show it
/// (`golden_handler_host::call_of`).
fn call_of(reads: &[Value], answered: Option<Value>, want: &Value) -> Value {
    let first = reads.first().expect("a capture reads");
    if *first == json!(["decl"]) {
        return json!([null, want[1]]);
    }
    assert_eq!(first[0], "resolved", "{reads:?}");
    json!([first[1], answered.unwrap_or_else(|| want[1].clone())])
}

/// One step's reads, each logged as the generator logs it.
struct Script {
    step: Value,
    log: Vec<Value>,
}

impl Script {
    fn new(defaults: &Value, step: &Value) -> Script {
        let mut merged = defaults.clone();
        for (k, v) in step.as_object().unwrap() {
            merged[k] = v.clone();
        }
        Script {
            step: merged,
            log: Vec::new(),
        }
    }

    fn raise(&self, read: &str) -> Result<(), Error> {
        match self.step.get("err") {
            Some(err) if err[0] == read => Err(variant(err[1].as_str().unwrap())),
            _ => Ok(()),
        }
    }
}

impl CaptureReads for Script {
    fn declaration(&mut self) -> Result<Option<(PyStr, PyStr)>, Error> {
        self.log.push(json!(["decl"]));
        self.raise("decl")?;
        let decl = &self.step["decl"];
        Ok((!decl.is_null()).then(|| (opt(&decl[0]).unwrap(), opt(&decl[1]).unwrap())))
    }
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error> {
        Ok(opt(&self.step["pcwd"]))
    }
    fn realpath(&mut self, path: &[u32]) -> Result<Option<PyStr>, Error> {
        self.log
            .push(json!(["resolved", out(&Some(path.to_vec()))]));
        Ok(Some(path.to_vec()))
    }
    fn flavour(&self) -> Flavour {
        Flavour::Posix
    }
    fn monotonic(&mut self) -> f64 {
        100.0
    }
    fn wall(&mut self) -> f64 {
        1000.0
    }
    fn signature(&mut self, _: &[u32], reuse: bool) -> Result<CaptureSignature, Error> {
        self.log.push(json!(["sig", reuse]));
        self.raise("sig")?;
        Ok(CaptureSignature {
            base: Signature {
                first: First::GitDir(self.step["sig"].as_str().unwrap().as_bytes().to_vec()),
                head: None,
                config: None,
                head_file: None,
                refs: None,
                packed: None,
                git_dir: None,
                git_work_tree: None,
                ceilings: None,
            },
            extra: None,
        })
    }
    fn unanswered(&mut self) -> u64 {
        0
    }
    fn probe_worktree_root(&mut self, cwd: &[u32]) -> Result<Root, Error> {
        self.log.push(json!(["root"]));
        self.raise("root")?;
        let r = &self.step["root"];
        let root = if r[0] == "@" {
            Some(cwd.to_vec())
        } else {
            opt(&r[0])
        };
        Ok((root, r[1].as_bool().unwrap(), opt(&r[2])))
    }
    fn remote_url_and_alternates(&mut self, _: &[u32]) -> Result<Remote, Error> {
        self.log.push(json!(["remote"]));
        self.raise("remote")?;
        let r = &self.step["remote"];
        let alternates = r[1]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| opt(a).unwrap())
            .collect();
        Ok((opt(&r[0]), alternates, r[2].as_bool().unwrap()))
    }
    fn branch(&mut self, _: &[u32]) -> Result<Option<PyStr>, Error> {
        self.log.push(json!(["branch"]));
        self.raise("branch")?;
        Ok(opt(&self.step["branch"]))
    }
}

fn origin_of(found: &CapturedOrigin) -> Value {
    let o = &found.origin;
    json!([
        out(&o.cwd),
        out(&o.repo),
        out(&o.branch),
        out(&o.worktree_root),
        out(&o.source),
        found.git_indeterminate
    ])
}

/// What the header says of texts that follow the host or the release.
struct Texts {
    host: Vec<Value>,
    release: Vec<Value>,
    class_only: Vec<Value>,
}

impl Texts {
    /// `[class, text]`, the text null where the fixture leaves it out.
    fn raise_of(&self, e: &PyException, variant: Option<&Value>) -> Value {
        let class = json!(e.class);
        if self.host.contains(&class) {
            assert!(e.message.is_empty(), "{e:?} carries no host text");
            return json!([e.class, null]);
        }
        if self.class_only.contains(&class) || variant.is_some_and(|v| self.release.contains(v)) {
            return json!([e.class, null]);
        }
        json!([e.class, out(&Some(e.message.clone()))])
    }
}

/// A capture row: every step through `origin_for_over`, then again from
/// a cleared cache through `capture_root_over`.
fn capture_row(row: &Value, defaults: &Value, texts: &Texts) -> Vec<Value> {
    let steps = row["s"].as_array().unwrap();
    let wants = row["o"].as_array().unwrap();
    let mut got = Vec::new();
    clear_origin_cache();
    for (step, want) in steps.iter().zip(wants) {
        let mut script = Script::new(defaults, step);
        let cwd = opt(&step["cwd"]);
        let found = origin_for_over(cwd.as_deref(), &mut script);
        // The source of a capture that raised reaches no output: the
        // fixture's own is taken (`call_of`).
        let answered = found.as_ref().ok().map(|f| out(&f.origin.source));
        let fallback = want["args"].get(0).cloned().unwrap_or(json!([null, null]));
        let mut one = serde_json::Map::new();
        one.insert(
            "args".into(),
            json!([call_of(&script.log, answered, &fallback)]),
        );
        one.insert("calls".into(), Value::Array(script.log.clone()));
        match found {
            Ok(found) => one.insert("origin".into(), origin_of(&found)),
            Err(e) => one.insert(
                "raise".into(),
                texts.raise_of(&e, script.step.get("err").map(|e| &e[1])),
            ),
        };
        got.push(Value::Object(one));
    }
    clear_origin_cache();
    for (step, want) in steps.iter().zip(wants) {
        let mut script = Script::new(defaults, step);
        let cwd = opt(&step["cwd"]);
        let root = capture_root_over(cwd.as_deref(), &mut script);
        assert_eq!(json!(script.log), want["calls"], "{}", row["n"]);
        match root {
            Ok(root) => assert_eq!(out(&root), want["origin"][3], "{}", row["n"]),
            Err(e) => assert_eq!(
                texts.raise_of(&e, script.step.get("err").map(|e| &e[1])),
                want["raise"],
                "{}",
                row["n"]
            ),
        }
    }
    got
}

fn list(items: Vec<PyValue>) -> PyValue {
    PyValue::List(items)
}

fn kw(name: &str, value: PyValue) -> (PyValue, PyValue) {
    (PyValue::str(name), value)
}

/// `record_event(kind, **kw)` as the generator's double logs it: the
/// keywords in the order Python binds them.
#[allow(clippy::too_many_arguments)]
fn call_value(
    tag: Option<&str>,
    kind: &[u32],
    session: PyValue,
    actor: EventActor,
    best_effort: Option<bool>,
    attempts: Option<u32>,
    deadline: Option<f64>,
    fields: Vec<(PyStr, PyValue)>,
) -> PyValue {
    let actor = match actor {
        EventActor::None => PyValue::None,
        EventActor::Given(v) => v,
        EventActor::Published(a) => panic!("no fixture publishes an actor: {a:?}"),
    };
    let mut d = vec![kw("session", session), kw("actor", actor)];
    if let Some(b) = best_effort {
        d.push(kw("best_effort", PyValue::Bool(b)));
    }
    if let Some(a) = attempts {
        d.push(kw("attempts", PyValue::int(i128::from(a))));
    }
    if let Some(at) = deadline {
        d.push(kw("deadline", PyValue::Float(at)));
    }
    d.extend(fields.into_iter().map(|(k, v)| (PyValue::Str(k), v)));
    let mut entry: Vec<PyValue> = tag.map(PyValue::str).into_iter().collect();
    entry.extend([PyValue::Str(kind.to_vec()), PyValue::Dict(d)]);
    list(entry)
}

/// The store double: each call pushed through `push`, the `fail` call
/// raising `OperationalError('database is locked')`.
struct Double<P: FnMut(PyValue)> {
    tag: Option<&'static str>,
    fail: Option<(PyStr, usize)>,
    seen: BTreeMap<PyStr, usize>,
    locked: PyStr,
    push: P,
}

impl<P: FnMut(PyValue)> EventSink for Double<P> {
    fn record_event(
        &mut self,
        kind: &[u32],
        session: PyValue,
        actor: EventActor,
        best_effort: Option<bool>,
        attempts: Option<u32>,
        deadline: Option<f64>,
        fields: Vec<(PyStr, PyValue)>,
    ) -> Result<(), PyException> {
        (self.push)(call_value(
            self.tag,
            kind,
            session,
            actor,
            best_effort,
            attempts,
            deadline,
            fields,
        ));
        let n = self.seen.entry(kind.to_vec()).or_insert(0);
        *n += 1;
        match &self.fail {
            Some((k, at)) if k == kind && *at == *n => Err(PyException {
                class: "OperationalError".into(),
                message: self.locked.clone(),
            }),
            _ => Ok(()),
        }
    }
}

fn fail_of(x: &Value) -> Option<(PyStr, usize)> {
    x.get("fail")
        .filter(|f| !f.is_null())
        .map(|f| (opt(&f[0]).unwrap(), f[1].as_u64().unwrap() as usize))
}

/// Each warning against the fixture's `[prefix, text]`.
fn check_warnings(said: &[PyStr], want: &Value, name: &str) {
    let want = want.as_array().unwrap();
    assert_eq!(said.len(), want.len(), "{name}: {said:?}");
    for (s, w) in said.iter().zip(want) {
        let mut prefix = cps(w[0].as_str().unwrap());
        match w[1].as_str() {
            Some(text) => {
                prefix.extend(cps(text));
                assert_eq!(*s, prefix, "{name}");
            }
            None => assert!(s.starts_with(&prefix), "{name}: {s:?}"),
        }
    }
}

fn scope_of(x: &Value) -> HookScope {
    let mut scope = HookScope::new();
    if x["suppressed"] == json!(true) {
        scope.suppressed(|inner| *inner)
    } else {
        scope
    }
}

fn fields_of(pairs: &Value) -> Vec<(PyValue, PyValue)> {
    pairs
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (plain(&p[0]), plain(&p[1])))
        .collect()
}

/// A recorder row, through `try_record` (`infallible` false) or the
/// infallible `record`: results, rows, warnings, the reads and the
/// captures' calls.
fn recorder_row(
    row: &Value,
    defaults: &Value,
    texts: &Texts,
    locked: &PyStr,
    infallible: bool,
) -> Value {
    let x = &row["x"];
    let name = row["n"].as_str().unwrap();
    clear_origin_cache();
    let script = Rc::new(RefCell::new(Script::new(defaults, x)));
    let captures: Rc<RefCell<Vec<Vec<Value>>>> = Rc::default();
    let rows: Rc<RefCell<Vec<PyValue>>> = Rc::default();
    let said: Rc<RefCell<Vec<PyStr>>> = Rc::default();
    let (d, c, n, r, w) = (
        script.clone(),
        script.clone(),
        captures.clone(),
        rows.clone(),
        said.clone(),
    );
    let published = Published::default();
    let own = opt(&x["own"]);
    let tf = opt(&x["tf"]).unwrap_or_default();
    let spec = RecorderSpec {
        session_id: &cps("S"),
        enabled: x.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        worktree_root: own.as_deref(),
        triggered_from: &tf,
    };
    let kept = Kept::new();
    let mut recorder = HookRecorder::new(
        &spec,
        Double {
            tag: None,
            fail: fail_of(x),
            seen: BTreeMap::new(),
            locked: locked.clone(),
            push: move |v| r.borrow_mut().push(v),
        },
        Box::new(move |_: &Published| d.borrow_mut().declaration().map_err(|e| raised(&e))),
        move |_: &Published| {
            let start = c.borrow().log.len();
            let found = capture_root_over(None, &mut *c.borrow_mut());
            n.borrow_mut().push(c.borrow().log[start..].to_vec());
            found
        },
        scope_of(x),
        &published,
        Box::new(move |m| {
            w.borrow_mut().push(m);
            Ok(())
        }),
        kept.clone(),
    );
    assert_eq!(recorder.suppressed(), x["suppressed"] == json!(true));
    let err = script.borrow().step.get("err").map(|e| e[1].clone());
    let mut results = Vec::new();
    for call in x["calls"].as_array().unwrap() {
        let kind = call[0].as_str().unwrap();
        if infallible {
            recorder.record(kind, fields_of(&call[1]));
            continue;
        }
        match recorder.try_record(kind, fields_of(&call[1])) {
            Ok(()) => results.push(Value::Null),
            Err(e) => {
                results.push(texts.raise_of(&e, err.as_ref()));
                break;
            }
        }
    }
    let first = recorder.take_error();
    if infallible {
        // `record` kept the raise `try_record` let out: the results are
        // the calls up to it.
        let want = row["o"]["results"].as_array().unwrap();
        results = want.iter().map(|_| Value::Null).collect();
        if let Some(e) = &first {
            *results.last_mut().unwrap() = texts.raise_of(e, err.as_ref());
        }
        assert!(
            recorder.take_error().is_none(),
            "{name}: the raise is taken once"
        );
    } else {
        // `try_record`'s raise is the one kept, and nothing is taken twice.
        let raised_last = results.last().is_some_and(|r| !r.is_null());
        assert_eq!(first.is_some(), raised_last, "{name}");
    }
    drop(recorder);
    check_warnings(&said.borrow(), &row["o"]["warnings"], name);
    let wanted = row["o"]["args"].as_array().unwrap();
    let args: Vec<Value> = captures
        .borrow()
        .iter()
        .enumerate()
        .map(|(i, reads)| {
            call_of(
                reads,
                None,
                &wanted.get(i).cloned().unwrap_or(json!([null, null])),
            )
        })
        .collect();
    assert_eq!(
        list(rows.borrow().clone()),
        plain(&row["o"]["rows"]),
        "{name}"
    );
    let calls = script.borrow().log.clone();
    json!({
        "results": results,
        "rows": row["o"]["rows"],
        "warnings": row["o"]["warnings"],
        "args": args,
        "calls": calls,
    })
}

/// `joined_sessions`, logged into the fakes' log.
struct Joins<'r, 'a>(&'r RefCell<Fakes<'a>>);

impl Sessions for Joins<'_, '_> {
    fn joined_sessions(
        &mut self,
        events: &[PyValue],
        harness_session: &[u32],
        worktree_root: Option<&[u32]>,
    ) -> BTreeSet<PyStr> {
        let mut f = self.0.borrow_mut();
        f.log.push(list(vec![
            PyValue::str("joined"),
            PyValue::int(events.len() as i128),
            PyValue::Str(harness_session.to_vec()),
            worktree_root.map_or(PyValue::None, |w| PyValue::Str(w.to_vec())),
        ]));
        f.case["joined"]
            .as_array()
            .map(|a| a.iter().map(|s| opt(s).unwrap()).collect())
            .unwrap_or_default()
    }
}

fn strs(v: &Value) -> Vec<PyStr> {
    v.as_array()
        .map(|a| a.iter().map(|s| opt(s).unwrap()).collect())
        .unwrap_or_default()
}

/// A settle row: the answer (or the kept raise), the fakes' log with each
/// `record_event` call, and the warnings.
fn settle_row(row: &Value, texts: &Texts, locked: &PyStr) {
    let name = row["n"].as_str().unwrap();
    let (case, x) = (&row["c"], &row["x"]);
    let shared = RefCell::new(Fakes::new(case));
    let said: Rc<RefCell<Vec<PyStr>>> = Rc::default();
    let published = Published::default();
    let kept = Kept::new();
    let now = dt(case["now"].as_str().unwrap_or(T));
    let sid = opt(&case["sid"]).unwrap_or_else(|| cps("S"));
    let harness = opt(&case["h"]);
    let wt = opt(&x["wt"]);
    let tel = x.get("tel").and_then(Value::as_bool).unwrap_or(true);
    let make = |spec: &RecorderSpec<'_>| {
        let w = said.clone();
        HookRecorder::new(
            spec,
            Double {
                tag: Some("rev"),
                fail: fail_of(x),
                seen: BTreeMap::new(),
                locked: locked.clone(),
                push: |v| shared.borrow_mut().log.push(v),
            },
            Box::new(|_: &Published| Ok(None)),
            |_: &Published| -> Result<Option<PyStr>, PyException> { panic!("no declaration") },
            HookScope::new(),
            &published,
            Box::new(move |m| {
                w.borrow_mut().push(m);
                Ok(())
            }),
            kept.clone(),
        )
    };
    let own_tf = opt(&x["tf"]).unwrap_or_default();
    let own = RecorderSpec {
        session_id: &sid,
        enabled: tel,
        worktree_root: wt.as_deref(),
        triggered_from: &own_tf,
    };
    let answer = match row["k"].as_str().unwrap() {
        "shown" => {
            let reply = opt(&case["reply"]).unwrap_or_else(|| cps(REPLY));
            let (sessions, exclude) = (strs(&case["ss"]), strs(&case["ex"]));
            let (pid, cm) = (opt(&case["pid"]), opt(&case["cm"]));
            let mut recorder = make(&own);
            rs::settle_shown(
                &mut Proxy(&shared),
                &mut recorder,
                &mut Proxy(&shared),
                &Shown {
                    session_id: &sid,
                    assistant_response: &reply,
                    sessions: &sessions,
                    harness: harness.as_deref(),
                    exclude: &exclude,
                    prompt_id: pid.as_deref(),
                    client_model: cm.as_deref(),
                    now: &now,
                },
            )
        }
        "unused" => {
            let k = strs(&case["key"]);
            let key: Key = if k.is_empty() {
                (cps("claude-code"), cps("S"))
            } else {
                (k[0].clone(), k[1].clone())
            };
            let tf = opt(&x["tf"]).unwrap_or_else(|| cps("stop_hook"));
            rs::settle_unused(
                &mut Proxy(&shared),
                &mut Proxy(&shared),
                &mut Joins(&shared),
                &key,
                &now,
                wt.as_deref(),
                &tf,
                tel,
                |spec| {
                    shared.borrow_mut().log.push(list(vec![
                        PyValue::str("recorder"),
                        PyValue::Str(spec.session_id.to_vec()),
                        PyValue::Bool(spec.enabled),
                        spec.worktree_root
                            .map_or(PyValue::None, |w| PyValue::Str(w.to_vec())),
                        PyValue::Str(spec.triggered_from.to_vec()),
                    ]));
                    make(spec)
                },
            )
        }
        "review" => {
            let sessions: BTreeSet<PyStr> = if case.get("ss").is_some() {
                strs(&case["ss"]).into_iter().collect()
            } else {
                [cps("S")].into_iter().collect()
            };
            let since = dt(case["since"].as_str().unwrap_or(T));
            let mut recorder = make(&own);
            rs::review_unanswered(
                &mut Proxy(&shared),
                &mut recorder,
                &mut Proxy(&shared),
                &sid,
                &sessions,
                &since,
                harness.as_deref(),
                &now,
                |root| {
                    shared.borrow_mut().log.push(list(vec![
                        PyValue::str("chain"),
                        PyValue::Str(root.clone()),
                    ]));
                    (true, false)
                },
            )
        }
        other => panic!("no settle kind {other}"),
    };
    let got = match answer {
        Ok(ids) => json!(ids
            .iter()
            .map(|i| out(&Some(i.clone())))
            .collect::<Vec<_>>()),
        Err(SettleError::Recorded) => {
            let e = kept.take().expect("the recorder kept the raise");
            json!({"raise": texts.raise_of(&e, None)})
        }
        Err(e) => panic!("{name}: {e:?}"),
    };
    assert_eq!(got, row["o"], "{name}");
    assert!(kept.take().is_none(), "{name}: one raise");
    let log = std::mem::take(&mut shared.borrow_mut().log);
    assert_eq!(list(log), plain(&row["log"]), "{name}");
    check_warnings(&said.borrow(), &row["warnings"], name);
}

#[test]
fn hook_host_every_case() {
    let rows = common::jsonl("hook_host.jsonl");
    let header = &rows[0];
    let defaults = &header["defaults"];
    let arr = |k: &str| header[k].as_array().unwrap().clone();
    let texts = Texts {
        host: arr("host_text"),
        release: arr("release_text"),
        class_only: arr("class_only"),
    };
    let locked = cps(header["locked"].as_str().unwrap());
    assert_eq!(arr("variants").len(), 7);
    let mut ledger = Ledger::new("hook_host_every_case", "hook_host.jsonl");
    let mut kinds = BTreeMap::new();
    for row in &rows[1..] {
        let name = row["n"].as_str().unwrap();
        let kind = row["k"].as_str().unwrap();
        *kinds.entry(kind.to_owned()).or_insert(0) += 1;
        match kind {
            "hook" | "caller" => {
                let got = capture_row(row, defaults, &texts);
                ledger.case(name, || assert_eq!(Value::Array(got), row["o"], "{name}"));
            }
            "recorder" => {
                let got = recorder_row(row, defaults, &texts, &locked, false);
                let kept = recorder_row(row, defaults, &texts, &locked, true);
                ledger.case(name, || {
                    assert_eq!(got, row["o"], "{name}");
                    assert_eq!(kept, row["o"], "{name}: through record");
                });
            }
            _ => ledger.case(name, || settle_row(row, &texts, &locked)),
        }
    }
    assert_eq!(header["rows"].as_u64().unwrap() as usize, rows.len() - 1);
    for k in ["hook", "caller", "recorder", "shown", "unused", "review"] {
        assert!(kinds.contains_key(k), "no {k} row");
    }
    ledger.finish(rows.len() - 1);
}
