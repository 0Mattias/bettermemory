//! The doubles of `gen_location_git_once.py` for `location_git`'s unit
//! locgitonce: git's answer to `symbolic-ref`, the asks of
//! `gitsystem.sources`, and the project files put into `_ABOVE`.

#![allow(dead_code)]

use std::cell::{Cell, RefCell};

use bettermemory_core::caches;
use bettermemory_core::float_repr;
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::git_run::{Call, Completed, Out};
use bettermemory_core::gitconfig::tree::Branch;
use bettermemory_core::location::capture::{walk_files, Declined, ProjectFiles, Walk};
use bettermemory_core::location_git::{
    above, asked_branch, clear_above, SourcesOnce, CLEAR_ABOVE_KEY,
};
use bettermemory_core::project_file::Above;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode;
use serde_json::{json, Value};

pub fn t(v: &Value) -> PyStr {
    match v {
        Value::String(s) => unicode::cps(s),
        Value::Object(o) => o["cps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| u32::try_from(c.as_u64().unwrap()).unwrap())
            .collect(),
        other => panic!("no text: {other}"),
    }
}

pub fn tj(p: &[u32]) -> Value {
    match unicode::to_string(p) {
        Some(s) => json!(s),
        None => json!({ "cps": p }),
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

pub fn branch_json(got: &Result<Branch, RunRaised>) -> Value {
    match got {
        Ok(Branch::Unsettled) => json!("unsettled"),
        Ok(Branch::Elsewhere) => json!("elsewhere"),
        Ok(Branch::Name(n)) => json!({ "name": hex(n) }),
        Ok(Branch::Unasked) => json!("unasked"),
        Err(_) => json!("raised"),
    }
}

/// What `run_git` answers in a case: null, `"raise"`, or `[rc, hex]`.
pub fn answer(run: &Value, call: &Call<'_>) -> Result<Option<Completed>, RunRaised> {
    match run {
        Value::Null => Ok(None),
        Value::String(s) if s == "raise" => Err(RunRaised::ReadDeadline),
        Value::Array(a) => Ok(Some(Completed {
            args: call.args.to_vec(),
            returncode: a[0].as_i64().unwrap(),
            stdout: Out::Bytes(unhex(a[1].as_str().unwrap())),
            stderr: Out::Bytes(Vec::new()),
        })),
        other => panic!("no run: {other}"),
    }
}

pub fn run_branch(c: &Value) -> Value {
    let git_dir = t(&c["git_dir"]);
    let seen: RefCell<Option<Value>> = RefCell::new(None);
    let got = asked_branch(&git_dir, |call| {
        *seen.borrow_mut() = Some(json!({
            "args": call.args.iter().map(|a| tj(a)).collect::<Vec<_>>(),
            "git_dir": call.git_dir.map(tj),
            "timeout": float_repr::repr(call.timeout),
            "text": call.text,
        }));
        answer(&c["run"], call)
    });
    let call = seen.borrow().clone().expect("git asked");
    json!({"call": call, "a": branch_json(&got)})
}

pub fn run_sources(c: &Value) -> Value {
    let mut answers: Vec<Value> = c["answers"].as_array().unwrap().clone();
    answers.reverse();
    let asks = Cell::new(0u64);
    let mut once = SourcesOnce::new(|| {
        asks.set(asks.get() + 1);
        match answers.pop().unwrap() {
            Value::Null => Err(()),
            v => Ok(v.as_str().unwrap().to_owned()),
        }
    });
    let mut reads = Vec::new();
    for _ in 0..c["reads"].as_u64().unwrap() {
        reads.push(match once.sources() {
            Ok(s) => json!(s),
            Err(()) => json!("raised"),
        });
    }
    json!({"reads": reads, "asks": asks.get()})
}

/// Project files that find nothing and start the walk above at the root.
pub struct Nothing;

impl ProjectFiles for Nothing {
    type Above = Above;
    fn above_start(&mut self, _cwd: &[u32], root: &[u32]) -> Result<Option<PyStr>, Declined> {
        Ok(Some(root.to_vec()))
    }
    fn find(
        &mut self,
        _: &[u32],
        _: Option<&[u32]>,
        _: Option<&Above>,
    ) -> Result<Walk<Above>, Declined> {
        Ok(Walk {
            files: vec![],
            errors: vec![],
            above: Above {
                start: None,
                items: vec![],
            },
            folder: None,
            root: None,
        })
    }
}

/// Puts `key` into the process's `_ABOVE`.
pub fn put_above(key: &[u32]) {
    let _ = walk_files(
        &mut Nothing,
        above(),
        &mut || (1e9, 1e9),
        &mut |_| Ok(None),
        &unicode::cps("/x"),
        Some(key),
    );
}

pub fn run_above(c: &Value) -> Value {
    clear_above();
    for k in c["keys"].as_array().unwrap() {
        put_above(&t(k));
    }
    let before: Vec<Value> = above().keys().iter().map(|k| tj(k)).collect();
    let registered = caches::keys().contains(&CLEAR_ABOVE_KEY);
    caches::clear_all();
    let after: Vec<Value> = above().keys().iter().map(|k| tj(k)).collect();
    json!({"registered": registered, "before": before, "after": after})
}
