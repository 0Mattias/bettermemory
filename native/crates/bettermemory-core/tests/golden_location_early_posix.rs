//! Every case of `location_early_posix.jsonl` (class i) on disk:
//! `_earlier_tree` with the real `earliest_naming` (`earliest_naming_text`
//! over the file system) choosing among views of which one may not encode,
//! the record keeping the spelling of the view it names, and the live
//! `view_path` of texts spelled otherwise than their bytes decode, through
//! links. Each case is built in a fresh scratch folder, `@` in the file.
//!
//! POSIX only: the tree holds links; `location_early_not_posix.rs`
//! records the gap elsewhere.

#![cfg(unix)]

mod common;
mod location_early_support;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitfile_rule::gitdir::{Ctx, Failure};
use bettermemory_core::location_early::{earlier_tree, earliest_naming_text, view_path_live};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use common::jsonl;
use common::parity::Ledger;
use location_early_support::{capture, checkout, t, tj, Fail, Log, Pins};
use serde_json::{json, Value};

/// The generator's `_TREE`.
const TREE: &[(&str, &str, &str)] = &[
    ("f", "sep.git/HEAD", "ref: refs/heads/main\n"),
    ("d", "sep.git/objects", ""),
    ("d", "sep.git/refs", ""),
    (
        "f",
        "sep.git/config",
        "[core]\n\trepositoryformatversion = 0\n",
    ),
    ("f", "fine/.git", "gitdir: @/sep.git\n"),
    ("f", "w/.git", "gitdir: @/sep.git\n"),
    ("f", "\u{e9}/.git", "gitdir: @/sep.git\n"),
    ("f", "real/\u{e9}/.git", "gitdir: @/sep.git\n"),
    ("d", "other", ""),
    ("l", "lnk", "@/real"),
    ("l", "elink", "\u{e9}"),
];

fn scratch(i: usize) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bm-locearly-{}-{i}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(&dir).unwrap()
}

fn build(root: &str) {
    for (kind, path, body) in TREE {
        let at = Path::new(root).join(path);
        if *kind == "d" {
            std::fs::create_dir_all(&at).unwrap();
            continue;
        }
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        let body = body.replace('@', root);
        if *kind == "f" {
            std::fs::write(&at, body).unwrap();
        } else {
            std::os::unix::fs::symlink(body, &at).unwrap();
        }
    }
}

/// `text` with each `@` the scratch folder.
fn at(text: &[u32], root: &[u32]) -> PyStr {
    let mut out = Vec::with_capacity(text.len() + root.len());
    for &c in text {
        if c == u32::from(b'@') {
            out.extend_from_slice(root);
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` with the scratch folder written `@` (the generator's `_back`).
fn back_text(text: &[u32], root: &[u32]) -> PyStr {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if !root.is_empty() && text[i..].starts_with(root) {
            out.push(u32::from(b'@'));
            i += root.len();
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    out
}

fn back(v: &Value, root: &[u32]) -> Value {
    match v {
        Value::String(_) => tj(&back_text(&t(v), root)),
        Value::Object(o) if o.contains_key("cps") => tj(&back_text(&t(v), root)),
        Value::Array(a) => Value::Array(a.iter().map(|x| back(x, root)).collect()),
        other => other.clone(),
    }
}

fn earlier(row: &Value, root: &str) -> Value {
    let r = cps(root);
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let pins = Pins {
        log: log.clone(),
        pin: None,
        put: true,
    };
    let views: Vec<Value> = row["v"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, v)| json!(["m1", tj(&at(&t(v), &r)), "2026", i]))
        .collect();
    let held = vec![checkout(0, &json!({"key": ["5", "100", null], "v": views}))];
    let cap = capture(&json!({
        "tr": true,
        "g": format!("{root}/sep.git"),
        "key": ["5", "100", null],
        "root": format!("{root}/w"),
    }));
    let ctx = Ctx {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: root.as_bytes(),
    };
    let l = log.clone();
    let got: Result<bool, Fail> = earlier_tree(
        || {
            l.borrow_mut().push(json!(["checkouts"]));
            Ok(held)
        },
        &cps("m1"),
        &cap,
        |v: &[PyStr], tree: Option<&[u32]>, g: &[u32]| -> Result<_, Failure> {
            earliest_naming_text(&ctx, &StdFs, v, tree, g)
        },
        &pins,
    );
    let calls = back(&Value::Array(log.borrow().clone()), &r);
    json!({"calls": calls, "a": got.expect("an answer")})
}

fn view_path(row: &Value, root: &str) -> Value {
    let r = cps(root);
    let path = at(&t(&row["p"]), &r);
    let got =
        view_path_live(&StdFs, Flavour::Posix, Some(root.as_bytes()), &path).expect("an answer");
    tj(&back_text(&got, &r))
}

#[test]
fn location_early_posix_every_case() {
    let file = "location_early_posix.jsonl";
    let lines = jsonl(file);
    let header = &lines[0];
    let cases = &lines[1..];
    assert_eq!(header["cases"].as_u64(), Some(cases.len() as u64));
    assert!(!cases.is_empty(), "{file}: no case");
    let mut ledger = Ledger::new("location_early_posix_every_case", file);
    for (i, c) in cases.iter().enumerate() {
        let dir = scratch(i);
        let root = dir.to_str().unwrap().to_owned();
        build(&root);
        ledger.case(format!("#{i}"), || {
            let got = match c["k"].as_str().unwrap() {
                "earlier" => earlier(c, &root),
                "view_path" => view_path(c, &root),
                other => panic!("unknown kind {other}"),
            };
            assert_eq!(got, c["r"], "#{i}: {c}");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
    ledger.finish(cases.len());
}
