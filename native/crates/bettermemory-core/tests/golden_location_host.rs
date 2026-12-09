//! `location_host.jsonl`: `_git` and `_asked_branch` through the host's
//! runner (`_git.run_git` over a scripted process), `RepositoryHistory`'s
//! questions where the runner raises, the capture's raise kept past
//! `location_cache` and handed back, and `_caches.clear_all` emptying the
//! process's capture cache and above-cache.

mod common;

use std::cell::RefCell;
use std::sync::Mutex;

use bettermemory_core::caches;
use bettermemory_core::capture::{Capture, State};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitconfig::tree::Branch;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::location_cache::{
    self as lc, Asked, Cache, CwdPart, Declined, Effects, Entry, Signature,
};
use bettermemory_core::location_git::{self, CLEAR_ABOVE_KEY};
use bettermemory_core::location_host::{
    asked_branch_live, cache, CaptureError, Kept, CLEAR_CACHE_KEY,
};
use bettermemory_core::membership::Error;
use bettermemory_core::membership_records::records::HistoryReader;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::repository_history::{git, HistoryError, Objects, RepositoryHistory};
use bettermemory_core::repository_history_readers::{run_raised, SPAWN};
use bettermemory_core::unicode::cps;
use common::location_host::{environ, text, with_host};
use common::parity::Ledger;
use common::repository_history_readers::Declined as Model;
use serde_json::{json, Value};

const FILE: &str = "location_host.jsonl";

/// The generator's incomplete reader that holds nothing.
struct Empty;

impl Objects for Empty {
    type Raised = String;
    fn complete(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    fn name_length(&mut self) -> Result<Option<usize>, String> {
        Ok(Some(40))
    }
    fn has_many(&mut self, _: &[String]) -> Result<std::collections::HashSet<String>, String> {
        Ok(Default::default())
    }
    fn resolve(&mut self, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn read(&mut self, _: &str) -> Result<Option<(String, Vec<u8>)>, String> {
        Ok(None)
    }
    fn commit(&mut self, _: &str) -> Result<Option<bettermemory_core::gitobjects::Commit>, String> {
        Ok(None)
    }
    fn tree(
        &mut self,
        _: &str,
    ) -> Result<Option<Vec<bettermemory_core::gitobjects::TreeEntry>>, String> {
        Ok(None)
    }
    fn header(&mut self, _: &str) -> Result<Option<(String, u64)>, String> {
        Ok(None)
    }
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().map(|s| s.as_str().unwrap().to_owned()).collect())
        .unwrap_or_default()
}

fn class(r: RunRaised) -> Value {
    json!({ "raised": run_raised(r, SPAWN).0 })
}

fn history_raised(e: HistoryError<String>) -> Value {
    match e {
        HistoryError::Run(r) => class(r),
        HistoryError::Reader(e) => panic!("the empty reader raised {e}"),
    }
}

/// One `git` row's answer over the host's runner.
fn question(row: &Value, run: &mut bettermemory_core::location_host::HostRun<'_>) -> Value {
    let gd = row["gd"].as_str().unwrap();
    let ids = strs(&row["ids"]);
    let made = |_: &str| -> Result<Empty, String> { Ok(Empty) };
    match row["op"].as_str().unwrap() {
        "git" => {
            let stdin = row["in"].as_str().map(common::unhex);
            match git(run, gd, &strs(&row["a"]), stdin.as_deref()) {
                Ok(out) => json!(out.map(|o| common::hex(&o))),
                Err(r) => class(r),
            }
        }
        "branch" => match asked_branch_live(run, &cps(gd)) {
            Ok(Branch::Name(n)) => json!({ "name": common::hex(&n) }),
            Ok(Branch::Elsewhere) => json!("elsewhere"),
            Ok(Branch::Unsettled) => json!("unsettled"),
            Ok(Branch::Unasked) => json!("unasked"),
            Err(r) => class(r),
        },
        "expand" => {
            let h = RepositoryHistory::new(gd, made, run);
            match h.expand_typed(&ids) {
                Ok(found) => json!(found
                    .into_iter()
                    .map(|(g, (f, k))| json!([g, f, k]))
                    .collect::<Vec<_>>()),
                Err(e) => history_raised(e),
            }
        }
        // Through the tally's reader: the runner's raise as its class.
        "holds" => {
            let h = RepositoryHistory::new(gd, made, run);
            let ids: Vec<PyStr> = ids.iter().map(|i| cps(i)).collect();
            match HistoryReader::<Model>::holds(&h, &ids) {
                Ok(found) => json!(found.iter().map(|f| text(f)).collect::<Vec<_>>()),
                Err(Error::Raised(r)) => json!({ "raised": r.class }),
                Err(other) => panic!("holds: {other:?}"),
            }
        }
        "independent" => {
            let h = RepositoryHistory::new(gd, made, run);
            match h.independent(&ids) {
                Ok(found) => json!(found),
                Err(r) => class(r),
            }
        }
        other => panic!("op {other}"),
    }
}

fn git_row(row: &Value, env: &bettermemory_core::gitsystem::ask::Env) -> Vec<String> {
    let (ans, left) = with_host(row, env, |run| question(row, run));
    let mut failures = Vec::new();
    for (key, got) in [
        ("ans", ans),
        ("spawn", left.spawn),
        ("moved", left.moved),
        ("log", left.log),
        ("n", json!(left.n)),
    ] {
        if row[key] != got {
            failures.push(format!(
                "{} {key}: native {got} reference {}",
                row["op"], row[key]
            ));
        }
    }
    if left.unspent != 0 {
        failures.push(format!("{}: {} spawns unspent", row["op"], left.unspent));
    }
    failures
}

// ---------------------------------------------------------------------------
// The capture's raise.

/// A raise the generator scripts: the uncached capture's class and text.
type Thrown = (String, String);

fn sig_of(label: &str) -> Signature {
    Signature::Outside {
        cwd: CwdPart {
            path: label.as_bytes().to_vec(),
            id: Some((1, 1)),
        },
        project: None,
    }
}

fn label_of(sig: &Signature) -> String {
    match sig {
        Signature::Outside { cwd, .. } => String::from_utf8(cwd.path.clone()).unwrap(),
        Signature::Repo(_) => panic!("a scripted signature"),
    }
}

fn opt_str(v: &Value) -> Option<PyStr> {
    v.as_str().map(cps)
}

fn made(cwd: &[u8], spec: &Value) -> Capture {
    let mut cap = Capture::new(cps(std::str::from_utf8(cwd).unwrap()), State::Repo);
    cap.detail = cps(spec["tag"].as_str().unwrap());
    cap.kept_apart = spec["ka"].as_bool().unwrap_or(false);
    cap.git_dir = opt_str(&spec["gd"]);
    cap.root = opt_str(&spec["root"]);
    cap
}

fn opt(v: &Option<PyStr>) -> Value {
    v.as_ref().map_or(Value::Null, |t| json!(text(t)))
}

fn shown(cap: &Capture) -> Value {
    json!([
        text(&cap.detail),
        opt(&cap.token),
        opt(&cap.token_written),
        text(&cap.token_status),
        cap.tree_recorded
    ])
}

fn cache_of(cache: &Cache) -> Value {
    json!(cache
        .entries()
        .iter()
        .map(|((cwd, wt, mf), e)| json!([
            String::from_utf8(cwd.clone()).unwrap(),
            wt,
            mf,
            text(&e.capture.detail),
            label_of(&e.signature),
            e.monotonic,
            e.wall
        ]))
        .collect::<Vec<_>>())
}

fn raise_of(spec: &Value) -> Option<Vec<String>> {
    spec.get("raise").map(|r| {
        r.as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_owned())
            .collect()
    })
}

/// One step of `capture` over `cache`, the effects scripted and every
/// raise kept as the host keeps it (`Kept`).
fn cap_step(cache: &Mutex<Cache>, step: &Value) -> Value {
    let n = RefCell::new([0u64; 5]);
    let u = RefCell::new(Vec::new());
    let kept: Kept<Thrown> = Kept::default();
    let mut signature = |_: &[u8]| {
        let i = n.borrow()[0] as usize;
        n.borrow_mut()[0] += 1;
        Ok(step["sig"][i].as_str().map(sig_of))
    };
    let mut clocks = || {
        let i = n.borrow()[1] as usize;
        n.borrow_mut()[1] += 1;
        let p = &step["clk"][i];
        (p[0].as_f64().unwrap(), p[1].as_f64().unwrap())
    };
    let mut unchanged = |_: &Capture| -> Result<bool, Declined> {
        let i = n.borrow()[2] as usize;
        n.borrow_mut()[2] += 1;
        Ok(step["cu"][i].as_bool().unwrap())
    };
    let mut uncached = |cwd: &[u8], wt: bool, budget: f64, mf: bool| {
        let i = u.borrow().len();
        u.borrow_mut().push(json!([
            String::from_utf8(cwd.to_vec()).unwrap(),
            wt,
            budget,
            mf
        ]));
        let spec = &step["un"][i];
        match raise_of(spec) {
            Some(r) => Err(kept.keep(CaptureError::Uncached((r[0].clone(), r[1].clone())))),
            None => Ok(made(cwd, spec)),
        }
    };
    let mut record = |_: &PyStr, _: &PyStr| {
        n.borrow_mut()[3] += 1;
        let rec = &step["rec"];
        match raise_of(rec) {
            Some(r) => {
                assert_eq!(r[0], "RuntimeError");
                Err(kept.keep(CaptureError::Failure(Failure::Raised("RuntimeError"))))
            }
            None => Ok(rec.as_str().unwrap().to_owned()),
        }
    };
    let mut fx = Effects {
        signature: &mut signature,
        clocks: &mut clocks,
        config_unchanged: &mut unchanged,
        uncached: &mut uncached,
        record_working_tree: &mut record,
    };
    let cwd = step["cwd"].as_str().unwrap_or("/w").as_bytes();
    let got = lc::capture(cache, &mut fx, cwd, Asked::new(false));
    let a = match kept.settle(got) {
        Ok(cap) => shown(&cap),
        Err(CaptureError::Uncached((c, t))) => json!({ "raised": [c, t] }),
        Err(CaptureError::Failure(Failure::Raised(c))) => json!({ "raised": [c] }),
        Err(other) => panic!("a decline: {other:?}"),
    };
    let c = cache_of(&cache.lock().unwrap());
    json!({"a": a, "n": *n.borrow(), "u": *u.borrow(), "c": c})
}

fn cap_row(row: &Value) -> (usize, Vec<String>) {
    let cache = Mutex::new(Cache::default());
    let mut failures = Vec::new();
    let steps = row["s"].as_array().unwrap();
    for (j, step) in steps.iter().enumerate() {
        let got = cap_step(&cache, step);
        for (key, value) in got.as_object().unwrap() {
            if step[key] != *value {
                failures.push(format!(
                    "cap step {j} {key}: native {value} reference {}",
                    step[key]
                ));
            }
        }
    }
    (steps.len(), failures)
}

/// `_caches.clear_all()` empties the process's capture cache and the
/// above-cache, both registered on first use.
fn clear_row(row: &Value) -> Vec<String> {
    let entry = Entry {
        capture: made(b"/w", &json!({"tag": "k"})),
        signature: sig_of("A"),
        monotonic: 1.0,
        wall: 1.0,
    };
    let _ = location_git::above();
    {
        let mut held = cache().lock().unwrap();
        held.clear();
        for i in 0..3 {
            held.put((format!("/w{i}").into_bytes(), false, true), entry.clone());
        }
    }
    let keys = caches::keys();
    let mut failures = Vec::new();
    for key in [CLEAR_CACHE_KEY, CLEAR_ABOVE_KEY] {
        if !keys.contains(&key) {
            failures.push(format!("clear: {key} is not registered"));
        }
    }
    let before = cache().lock().unwrap().entries().len();
    caches::clear_all();
    let after = [
        cache().lock().unwrap().entries().len(),
        location_git::above().keys().len(),
    ];
    if json!(before) != row["before"][0] || json!(after) != row["after"] {
        failures.push(format!("clear: native {before} {after:?} reference {row}"));
    }
    failures
}

#[test]
fn location_host_every_case() {
    let lines = common::jsonl(FILE);
    assert_eq!(lines[0]["cases"].as_u64(), Some(lines.len() as u64 - 1));
    let env = environ(&lines[0]);
    let rows = &lines[1..];
    assert!(!rows.is_empty());
    let ledger = Ledger::new("golden_location_host", FILE);
    let mut failures = Vec::new();
    let (mut gits, mut steps, mut clears) = (0, 0, 0);
    for row in rows {
        match row["k"].as_str().unwrap() {
            "git" => {
                gits += 1;
                failures.extend(git_row(row, &env));
            }
            "cap" => {
                let (n, f) = cap_row(row);
                steps += n;
                failures.extend(f);
            }
            "clear" => {
                clears += 1;
                failures.extend(clear_row(row));
            }
            other => panic!("row kind {other}"),
        }
    }
    assert!(
        gits > 30 && steps > 8 && clears == 1,
        "{gits} {steps} {clears}"
    );
    ledger.settle(rows.len(), &failures);
}
