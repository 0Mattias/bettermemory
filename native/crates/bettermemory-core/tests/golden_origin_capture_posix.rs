//! Every row of `origin_capture_posix.jsonl`: `capture` and
//! `capture_caller` over reads scripted as the generator scripts the
//! reference's, each read and registration logged in order, the
//! returned origin with its private fields, and the cache after each
//! step, every key a step named looked up on both sides. A step with a
//! tree resolves through `host_realpath` over that tree, as the
//! reference's `posixpath.realpath` walks it. POSIX only: the
//! reference's `Path` spells the paths.
#![cfg(unix)]

mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use bettermemory_core::config::Raised;
use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::{Flavour, MemFs, Node, PyErr};
use bettermemory_core::gitfile_rule::follow::fsencode;
use bettermemory_core::githead::signature::{First, Signature};
use bettermemory_core::origin_cache::{
    CaptureSignature, OriginCache, OriginEntry, SignatureError, ORIGIN_CACHE_CAP,
    ORIGIN_CACHE_SECONDS,
};
use bettermemory_core::origin_capture::{
    capture, capture_caller, host_realpath, CaptureReads, Error, Registry,
};
use bettermemory_core::origin_git::{self, Remote, Root};
use bettermemory_core::origin_match::OriginMatcher;
use bettermemory_core::origin_model::CapturedOrigin;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "origin_capture_posix.jsonl";

/// A text as the generator's `_t` writes it, null for None.
fn text(value: &Value) -> Option<PyStr> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(cps(s)),
        other => Some(common::cps_of(&other["cps"])),
    }
}

fn out(text: &[u32]) -> Value {
    if text.iter().any(|c| (0xD800..=0xDFFF).contains(c)) {
        return json!({ "cps": text });
    }
    Value::String(text.iter().map(|&c| char::from_u32(c).unwrap()).collect())
}

fn opt(text: &Option<PyStr>) -> Value {
    text.as_deref().map_or(Value::Null, out)
}

fn origin8(found: &CapturedOrigin) -> Value {
    let o = &found.origin;
    json!([
        opt(&o.cwd),
        opt(&o.repo),
        opt(&o.branch),
        opt(&o.worktree_root),
        opt(&o.source),
        found
            .repo_url_alternates
            .iter()
            .map(|a| out(a))
            .collect::<Vec<_>>(),
        found.git_indeterminate,
        opt(&found.git_refusal),
    ])
}

/// A scripted signature: its token is the git directory's text.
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

fn token(sig: &CaptureSignature) -> String {
    match &sig.base.first {
        First::GitDir(bytes) => String::from_utf8(bytes.clone()).unwrap(),
        other => panic!("not a scripted signature: {other:?}"),
    }
}

/// A step's scripted tree: `[path, kind]` or `[path, "l", target]`.
fn tree_of(tree: &Value) -> MemFs {
    let mut fs = MemFs::new(Flavour::Posix);
    let bytes = |v: &Value| fsencode(&text(v).unwrap()).unwrap();
    for entry in tree.as_array().unwrap() {
        let node = match entry[1].as_str().unwrap() {
            "d" => Node::Dir,
            "f" => Node::File(Vec::new()),
            "l" => Node::Link(bytes(&entry[2])),
            other => panic!("not a node: {other}"),
        };
        fs.insert(&bytes(&entry[0]), node);
    }
    fs
}

fn leaked(name: &str) -> &'static str {
    Box::leak(name.to_owned().into_boxed_str())
}

fn class_of(error: &Error) -> String {
    match error {
        Error::Declaration(raised) => raised.class.to_owned(),
        Error::Git(origin_git::Error::Resolve(Unresolved::Raised(PyErr::Value))) => {
            "ValueError".to_owned()
        }
        Error::Signature(SignatureError::Discovery(class)) => (*class).to_owned(),
        other => panic!("not a scripted raise: {other:?}"),
    }
}

/// One step's answers, each read logged.
struct Script<'a> {
    step: &'a Value,
    defaults: &'a Value,
    log: &'a RefCell<Vec<Value>>,
    count: u64,
    sigs: Vec<Value>,
}

impl Script<'_> {
    fn get(&self, key: &str) -> &Value {
        self.step.get(key).unwrap_or(&self.defaults[key])
    }
    fn note(&self, entry: Value) {
        self.log.borrow_mut().push(entry);
    }
    fn moved(&mut self, probe: &str) {
        if self.step.get("move").and_then(Value::as_str) == Some(probe) {
            self.count += 1;
        }
    }
    fn clock(&self, at: usize) -> f64 {
        self.get("t")[at].as_str().unwrap().parse().unwrap()
    }
}

impl CaptureReads for Script<'_> {
    fn declaration(&mut self) -> Result<Option<(PyStr, PyStr)>, Error> {
        self.note(json!(["decl"]));
        let decl = self.get("decl");
        if let Some(class) = decl.get("raise") {
            return Err(Error::Declaration(Raised {
                class: leaked(class.as_str().unwrap()),
                message: "scripted".to_owned(),
            }));
        }
        Ok((!decl.is_null()).then(|| (text(&decl[0]).unwrap(), text(&decl[1]).unwrap())))
    }
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error> {
        self.note(json!(["cwd"]));
        Ok(text(self.get("pcwd")))
    }
    fn realpath(&mut self, path: &[u32]) -> Result<Option<PyStr>, Error> {
        self.note(json!(["real", out(path)]));
        if let Some(tree) = self.step.get("tree") {
            let pcwd = text(self.get("pcwd"));
            return host_realpath(&tree_of(tree), Flavour::Posix, path, &mut || pcwd.clone());
        }
        Ok(match self.step.get("real") {
            None => Some(path.to_vec()),
            Some(answer) if answer.get("raise").is_some() => None,
            Some(answer) => text(answer),
        })
    }
    fn flavour(&self) -> Flavour {
        Flavour::Posix
    }
    fn monotonic(&mut self) -> f64 {
        self.note(json!(["mono"]));
        self.clock(0)
    }
    fn wall(&mut self) -> f64 {
        self.note(json!(["wall"]));
        self.clock(1)
    }
    fn signature(&mut self, start: &[u32], reuse: bool) -> Result<CaptureSignature, Error> {
        self.note(json!(["sig", out(start), reuse]));
        let answer = if self.sigs.len() > 1 {
            self.sigs.remove(0)
        } else {
            self.sigs[0].clone()
        };
        if let Some(class) = answer.get("raise") {
            let class = leaked(class.as_str().unwrap());
            return Err(Error::Signature(SignatureError::Discovery(class)));
        }
        Ok(signature(answer.as_str().unwrap()))
    }
    fn unanswered(&mut self) -> u64 {
        self.note(json!(["count"]));
        self.count
    }
    fn probe_worktree_root(&mut self, cwd: &[u32]) -> Result<Root, Error> {
        self.note(json!(["root", out(cwd)]));
        let answer = self.get("root").clone();
        if answer.get("raise").is_some() {
            let raised = origin_git::Error::Resolve(Unresolved::Raised(PyErr::Value));
            return Err(Error::Git(raised));
        }
        self.moved("root");
        let root = match &answer[0] {
            Value::String(at) if at == "@" => Some(cwd.to_vec()),
            other => text(other),
        };
        Ok((root, answer[1].as_bool().unwrap(), text(&answer[2])))
    }
    fn remote_url_and_alternates(&mut self, cwd: &[u32]) -> Result<Remote, Error> {
        self.note(json!(["remote", out(cwd)]));
        self.moved("remote");
        let answer = self.get("remote");
        let alternates = answer[1]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| text(a).unwrap())
            .collect();
        Ok((text(&answer[0]), alternates, answer[2].as_bool().unwrap()))
    }
    fn branch(&mut self, cwd: &[u32]) -> Result<Option<PyStr>, Error> {
        self.note(json!(["branch", out(cwd)]));
        self.moved("branch");
        Ok(text(self.get("branch")))
    }
}

/// `_register_caller_alternates`, each call logged beside the reads.
struct Logged<'a> {
    log: &'a RefCell<Vec<Value>>,
    matcher: OriginMatcher,
}

impl Registry for Logged<'_> {
    fn register(&self, repo: PyStr, alternates: Vec<PyStr>) {
        let spelled: Vec<Value> = alternates.iter().map(|a| out(a)).collect();
        self.log
            .borrow_mut()
            .push(json!(["reg", out(&repo), spelled]));
        self.matcher.register_caller_alternates(repo, alternates);
    }
}

/// `value` with each `"@"` written as `key`.
fn subst(value: &Value, key: &[u32]) -> Value {
    match value {
        Value::String(s) if s == "@" => out(key),
        Value::Array(items) => Value::Array(items.iter().map(|v| subst(v, key)).collect()),
        other => other.clone(),
    }
}

/// An entry as the file writes it after the key, its clocks read back.
fn kept(entry: &OriginEntry) -> Value {
    json!([
        entry.captured_at,
        entry.captured_wall,
        entry.alternates.iter().map(|a| out(a)).collect::<Vec<_>>(),
        token(&entry.signature),
        origin8(&entry.origin),
    ])
}

fn expected_entry(written: &[Value]) -> Value {
    let clock = |v: &Value| json!(v.as_str().unwrap().parse::<f64>().unwrap());
    json!([
        clock(&written[0]),
        clock(&written[1]),
        written[2],
        written[3],
        written[4]
    ])
}

struct Model {
    entries: BTreeMap<PyStr, Value>,
    seen: BTreeSet<PyStr>,
}

impl Model {
    fn check(&self, cache: &Mutex<OriginCache>) {
        let cache = cache.lock().unwrap();
        for key in &self.seen {
            let found = cache.lookup(key).map(kept);
            assert_eq!(
                found,
                self.entries.get(key).cloned(),
                "the entry of {key:?}"
            );
        }
    }
    /// Every key the step could have kept a capture under: its cwd, the
    /// declared and process directories, each path a read was asked, and
    /// the origin's cwd. Each is checked after the step, so an entry the
    /// port keeps where the reference keeps none fails.
    fn named(&mut self, step: &Value, outcome: &Value, log: &[Value]) {
        let mut add = |v: Option<&Value>| {
            if let Some(key) = v.and_then(text) {
                self.seen.insert(key);
            }
        };
        add(step.get("cwd"));
        add(step.get("pcwd"));
        add(step.get("decl").and_then(|d| d.get(0)));
        add(outcome.get("origin").and_then(|o| o.get(0)));
        for call in log {
            add(call.get(1).filter(|_| call[0] != "reg"));
        }
    }
    fn apply(&mut self, outcome: &Value) {
        for entry in outcome
            .get("put")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let key = text(&entry[0]).unwrap();
            self.entries
                .insert(key.clone(), expected_entry(&entry.as_array().unwrap()[1..]));
            self.seen.insert(key);
        }
        for key in outcome
            .get("gone")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            assert!(self.entries.remove(&text(key).unwrap()).is_some());
        }
    }
}

fn run_row(row: &Value, defaults: &Value) {
    let cache = Mutex::new(OriginCache::default());
    let log = RefCell::new(Vec::new());
    let registry = Logged {
        log: &log,
        matcher: OriginMatcher::new(),
    };
    let mut model = Model {
        entries: BTreeMap::new(),
        seen: BTreeSet::new(),
    };
    let steps = row["s"].as_array().unwrap();
    let outcomes = row["o"].as_array().unwrap();
    assert_eq!(steps.len(), outcomes.len());
    for (step, outcome) in steps.iter().zip(outcomes) {
        let mut script = Script {
            step,
            defaults,
            log: &log,
            count: 0,
            sigs: Vec::new(),
        };
        let mut once = |cwd: Option<&[u32]>| {
            script.count = 0;
            script.sigs = script.get("sig").as_array().unwrap().clone();
            log.borrow_mut().clear();
            if step.get("caller").is_some() {
                capture_caller(cwd, &mut script, &cache, &registry)
            } else {
                let source = step.get("src").and_then(text);
                capture(cwd, source, &mut script, &cache, &registry)
            }
        };
        if let Some(n) = step.get("bulk").and_then(Value::as_u64) {
            let keys: Vec<PyStr> = (0..n).map(|i| cps(&format!("/w/d{i}"))).collect();
            for key in &keys {
                let found = once(Some(key)).unwrap();
                assert_eq!(origin8(&found), subst(&outcome["origin"], key));
                model.seen.insert(key.clone());
            }
            let range = outcome["range"].as_array().unwrap();
            let (first, end) = (range[0].as_u64().unwrap(), range[1].as_u64().unwrap());
            let written = outcome["entry"].as_array().unwrap();
            for key in &keys[first as usize..end as usize] {
                let entry: Vec<Value> = written.iter().map(|v| subst(v, key)).collect();
                model.entries.insert(key.clone(), expected_entry(&entry));
            }
            model.apply(&json!({ "gone": outcome.get("gone").cloned().unwrap_or(json!([])) }));
        } else {
            let cwd = step.get("cwd").and_then(text);
            let answer = once(cwd.as_deref());
            match answer {
                Ok(found) => assert_eq!(origin8(&found), outcome["origin"]),
                Err(error) => assert_eq!(json!(class_of(&error)), outcome["raise"]),
            }
            assert_eq!(Value::Array(log.borrow().clone()), outcome["calls"]);
            model.named(step, outcome, &log.borrow());
            model.apply(outcome);
        }
        model.check(&cache);
    }
}

#[test]
fn origin_capture_every_row() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["cache_seconds"].as_f64(), Some(ORIGIN_CACHE_SECONDS));
    assert_eq!(header["cap"].as_u64(), Some(ORIGIN_CACHE_CAP as u64));
    let defaults = &header["defaults"];
    let mut ledger = Ledger::new("golden_origin_capture_posix", FILE);
    for row in &lines[1..] {
        ledger.case(row["n"].as_str().unwrap(), || run_row(row, defaults));
    }
    ledger.finish(header["rows"].as_u64().unwrap() as usize);
}
