//! Every case of `membership_migrate_leaves_posix.jsonl` (POSIX only:
//! links on disk) against `membership_migrate::remote_keys`: file URLs
//! and local paths, relative ones taken from the root, resolved through
//! `realpath` in a fresh scratch folder written `@`, as the generator's
//! trees and scrub (`gen_location_leaves`) make them.
//! `membership_migrate_leaves_not_posix` records the gap off POSIX.

#![cfg(unix)]

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::membership_migrate::{remote_keys, Record};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "membership_migrate_leaves_posix.jsonl";

fn scratch(i: usize) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bm-mmleaves-{}-{i}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(&dir).unwrap()
}

/// The generator's `_build`.
fn build(root: &str, tree: &Value) {
    for entry in tree.as_array().unwrap() {
        let at = Path::new(root).join(entry[1].as_str().unwrap());
        match entry[0].as_str().unwrap() {
            "d" => std::fs::create_dir_all(&at).unwrap(),
            kind => {
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                let body = entry[2].as_str().unwrap().replace('@', root);
                if kind == "f" {
                    std::fs::write(&at, body).unwrap();
                } else {
                    std::os::unix::fs::symlink(body, &at).unwrap();
                }
            }
        }
    }
}

/// The generator's `_scrubbed`: `@` in each text value made the root.
fn scrubbed(v: &PyValue, root: &str) -> PyValue {
    match v {
        PyValue::Str(s) => {
            let text = to_string(s).expect("a text").replace('@', root);
            PyValue::Str(cps(&text))
        }
        PyValue::Dict(items) => PyValue::Dict(
            items
                .iter()
                .map(|(k, x)| (k.clone(), scrubbed(x, root)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn check(i: usize, row: &Value) {
    let dir = scratch(i);
    let root = dir.to_str().unwrap().to_string();
    build(&root, &row["tree"]);
    let recs: Vec<Record> = row["origins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| {
            let origin = match &scrubbed(&common::neutral(o), &root) {
                PyValue::None => None,
                PyValue::Dict(items) => Some(items.clone()),
                other => panic!("not an origin: {other:?}"),
            };
            Record::new(
                cps("M1"),
                cps("memory"),
                cps("memories"),
                origin,
                cps("t1"),
                cps("t2"),
            )
        })
        .collect();
    let at = cps(&row["root"].as_str().unwrap().replace('@', &root));
    let got: BTreeSet<PyStr> =
        remote_keys(&StdFs, Flavour::Posix, root.as_bytes(), &recs, &at).expect("a POSIX key");
    let mut spelled: Vec<String> = got
        .iter()
        .map(|k| to_string(k).expect("a key").replace(&root, "@"))
        .collect();
    spelled.sort();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(json!(spelled), row["o"], "case {i}: {row}");
}

#[test]
fn local_keys_through_realpath() {
    let all = common::jsonl(FILE);
    let header = &all[0];
    let mut ledger = Ledger::new("golden_membership_migrate_leaves_posix", FILE);
    for (i, row) in all[1..].iter().enumerate() {
        assert_eq!(row["k"], "remote_keys");
        ledger.case(format!("{i} {}", row["origins"]), || check(i, row));
    }
    assert_eq!(
        header["cases"].as_u64().unwrap() as usize,
        all.len() - 1,
        "{FILE}: the header's count"
    );
    ledger.finish(all.len() - 1);
}
