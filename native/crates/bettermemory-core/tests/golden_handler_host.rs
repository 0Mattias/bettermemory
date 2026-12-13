//! Every case of `handler_host.jsonl` and `handler_host_python.jsonl`
//! against `handler_host`:
//! `capture_origin_over` (`_handlers.capture_origin()`),
//! `capture_caller_over` (`origin.capture_caller(cwd)`) and the recorder's
//! capture closure (`worktree_of`, `Recorder::worktree_for_request` and a
//! measurement row's `record`) over scripted reads that log as the
//! generator's do, through the process's origin cache, cleared before each
//! row; each raise through `raised`. One test: the process cache is shared
//! by every test of this binary.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::config;
use bettermemory_core::event_hook::HookScope;
use bettermemory_core::event_recorder::{EventActor, EventSink, PyException, Recorder};
use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::{Flavour, OsError, PyErr};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::githead::signature::{First, Signature};
use bettermemory_core::handler_host::{
    capture_caller_over, capture_origin_over, raised, worktree_of,
};
use bettermemory_core::identity::Published;
use bettermemory_core::origin_cache::CaptureSignature;
use bettermemory_core::origin_capture::{clear_origin_cache, CaptureReads, Error};
use bettermemory_core::origin_git::{self, Remote, Root};
use bettermemory_core::origin_gitfiles::root::RootFault;
use bettermemory_core::origin_model::CapturedOrigin;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::parity::Ledger;
use serde_json::{json, Value};

/// The native error the generator's `VARIANTS` names.
pub fn variant(name: &str) -> Error {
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

fn s(value: &Value) -> PyStr {
    cps(value.as_str().unwrap())
}

fn opt(value: &Value) -> Option<PyStr> {
    value.as_str().map(cps)
}

/// A text as the generator writes it: every code point, astral ones
/// whole. No row holds a lone surrogate (the generator writes plain
/// strings, which serde_json would refuse with one); a text holding one
/// is a fault of the test's input, not an answer to compare.
fn out(text: &Option<PyStr>) -> Value {
    match text {
        Some(t) => json!(t
            .iter()
            .map(|&c| char::from_u32(c)
                .unwrap_or_else(|| panic!("a lone surrogate {c:#x} in {t:?}")))
            .collect::<String>()),
        None => Value::Null,
    }
}

/// The call of `origin.capture` one capture made, as its reads show it:
/// no cwd where its first read is the declaration (a capture reads it
/// only when given none), else the directory its first `resolved` read
/// was given. The source a capture given a cwd was passed is the
/// origin's (`answered`); where it raised, or where no cwd was given
/// (the declaration or `process-cwd` labels the origin), the source
/// reaches no output and the fixture's own is taken (`want`).
fn call_of(reads: &[Value], answered: Option<Value>, want: &Value) -> Value {
    let first = reads.first().expect("a capture reads");
    if *first == json!(["decl"]) {
        return json!([null, want[1]]);
    }
    assert_eq!(first[0], "resolved", "{reads:?}");
    json!([first[1], answered.unwrap_or_else(|| want[1].clone())])
}

fn signature(token: &str) -> CaptureSignature {
    CaptureSignature {
        base: Signature {
            first: First::GitDir(token.as_bytes().to_vec()),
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
    }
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
        Ok((!decl.is_null()).then(|| (s(&decl[0]), s(&decl[1]))))
    }
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error> {
        Ok(Some(s(&self.step["pcwd"])))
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
        Ok(signature(self.step["sig"].as_str().unwrap()))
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
        let alternates = r[1].as_array().unwrap().iter().map(s).collect();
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

/// `[class, text]`, the text null for a class whose text follows the host.
fn raise_of(e: &PyException, host_text: &[Value]) -> Value {
    let text = if host_text.iter().any(|c| c == e.class.as_str()) {
        assert!(e.message.is_empty(), "{e:?} carries no host text");
        Value::Null
    } else {
        out(&Some(e.message.clone()))
    };
    json!([e.class, text])
}

/// The worktree root of each row a recorder wrote.
struct Sink(Rc<RefCell<Vec<Value>>>);

impl EventSink for Sink {
    fn record_event(
        &mut self,
        _: &[u32],
        _: PyValue,
        _: EventActor,
        _: Option<bool>,
        _: Option<u32>,
        _: Option<f64>,
        fields: Vec<(PyStr, PyValue)>,
    ) -> Result<(), PyException> {
        let root = fields.iter().find(|(k, _)| *k == cps("worktree_root"));
        self.0.borrow_mut().push(match root {
            Some((_, PyValue::Str(t))) => out(&Some(t.clone())),
            Some(other) => panic!("a root that is no text: {other:?}"),
            None => Value::Null,
        });
        Ok(())
    }
}

/// A recorder step: its answer, the reads it made and the reads of each
/// capture the closure made. The declaration and the capture closure
/// read the one script.
fn recorder_step(
    script: Script,
    kind: &str,
    published: &Published,
) -> (Value, Vec<Value>, Vec<Vec<Value>>) {
    let step = script.step.clone();
    let script = Rc::new(RefCell::new(script));
    let captures = Rc::new(RefCell::new(Vec::new()));
    let (d, c, n) = (script.clone(), script.clone(), captures.clone());
    let rows = Rc::new(RefCell::new(Vec::new()));
    let mut recorder = Recorder {
        store: Sink(rows.clone()),
        session_id: cps("s"),
        enabled: true,
        worktree_root: opt(&step["own"]),
        attribution: vec![],
        triggered_from: vec![],
        secret_spans: Box::new(|_| Vec::new()),
        declaration: Box::new(move |_: &Published| {
            d.borrow_mut().declaration().map_err(|e| raised(&e))
        }),
        capture_worktree: worktree_of(move |_: &Published| {
            let start = c.borrow().log.len();
            let found = capture_origin_over(&mut *c.borrow_mut());
            n.borrow_mut().push(c.borrow().log[start..].to_vec());
            found
        }),
        warn: Box::new(|w| panic!("a warning: {w:?}")),
    };
    let host_text: Vec<Value> = vec![json!("PermissionError")];
    let answer = if step.get("record") == Some(&json!(true)) {
        recorder
            .record(
                &HookScope::new(),
                published,
                &cps(kind),
                vec![(cps("query"), PyValue::str("q"))],
            )
            .map(|()| Value::Array(rows.borrow().clone()))
    } else {
        recorder
            .worktree_for_request(published)
            .map(|root| out(&root))
    };
    let answer = match answer {
        Ok(v) => json!({"answer": v}),
        Err(e) => json!({"raise": raise_of(&e, &host_text)}),
    };
    let log = script.borrow().log.clone();
    let captures = captures.borrow().clone();
    (answer, log, captures)
}

/// Every step of `file`, each compared under the file's gates.
fn every_case(file: &str, variants: usize) {
    let rows = common::jsonl(file);
    let header = &rows[0];
    let defaults = &header["defaults"];
    let host_text = header["host_text"].as_array().unwrap().clone();
    let kind = header["kind"].as_str().unwrap();
    let published = Published::default();
    let mut ledger = Ledger::new("handler_host_every_case", file);
    for row in &rows[1..] {
        let name = row["n"].as_str().unwrap();
        clear_origin_cache();
        let steps = row["s"].as_array().unwrap();
        let outcomes = row["o"].as_array().unwrap();
        assert_eq!(steps.len(), outcomes.len(), "{name}");
        for (step, want) in steps.iter().zip(outcomes) {
            let mut script = Script::new(defaults, step);
            let got = match row["k"].as_str().unwrap() {
                "recorder" => {
                    let (answer, log, captures) = recorder_step(script, kind, &published);
                    let mut got = answer.as_object().unwrap().clone();
                    got.insert("calls".to_owned(), Value::Array(log));
                    let wanted = want["args"].as_array().unwrap();
                    let args = captures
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
                    got.insert("args".to_owned(), Value::Array(args));
                    Value::Object(got)
                }
                k => {
                    // The one call `capture` receives, as its reads show
                    // it (`call_of`).
                    let found = match k {
                        "origin" => capture_origin_over(&mut script),
                        "caller" => {
                            let cwd = opt(&step["cwd"]);
                            capture_caller_over(cwd.as_deref(), &mut script)
                        }
                        other => panic!("no kind {other}"),
                    };
                    let answered = found.as_ref().ok().map(|f| out(&f.origin.source));
                    let wanted = want["args"].get(0).cloned().unwrap_or(json!([null, null]));
                    let args = json!([call_of(&script.log, answered, &wanted)]);
                    let mut got = serde_json::Map::new();
                    got.insert("args".to_owned(), args);
                    got.insert("calls".to_owned(), Value::Array(script.log.clone()));
                    match found {
                        Ok(found) => got.insert("origin".to_owned(), origin_of(&found)),
                        Err(e) => got.insert("raise".to_owned(), raise_of(&raised(&e), &host_text)),
                    };
                    Value::Object(got)
                }
            };
            ledger.case(name, || assert_eq!(got, *want, "{name}"));
        }
    }
    let in_file: usize = rows[1..]
        .iter()
        .map(|r| r["o"].as_array().unwrap().len())
        .sum();
    assert_eq!(header["variants"].as_array().unwrap().len(), variants);
    ledger.finish(in_file);
}

/// Both files in one test: the process cache is shared by every test of
/// this binary.
#[test]
fn handler_host_every_case() {
    every_case("handler_host.jsonl", 7);
    // `os.lstat`'s text for a NUL follows the release (Python-gated).
    every_case("handler_host_python.jsonl", 7);
}
