//! Every case of `claims_oracle_posix.jsonl` (class i), POSIX only: the
//! tree, with its links, FIFO and mode-000 file and directory, written
//! to a scratch directory and read through `StdFs`; the module read is
//! replayed from the reference's by the text's digest.
//! `claims_oracle_not_posix.rs` records the gap elsewhere.

#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use bettermemory_core::fsdata::{Flavour, StdFs};
use common::claims_oracle::{run, Replay, READS};
use common::jsonl;
use common::parity::Ledger;
use common::symbols::content;
use serde_json::Value;

const FILE: &str = "claims_oracle_posix.jsonl";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fresh_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bm-claims-oracle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).expect("a new scratch directory");
    std::fs::canonicalize(&dir).expect("a resolved scratch directory")
}

fn write_tree(case: &Value, here: &Path) {
    for (rel, spec) in case["f"].as_object().unwrap() {
        let path = here.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content(spec)).unwrap();
    }
    if let Some(Value::Object(links)) = case.get("l") {
        for (rel, target) in links {
            let target = target.as_str().unwrap();
            let target = match target.strip_prefix('@') {
                Some(rest) => format!("{}{rest}", here.display()),
                None => target.to_owned(),
            };
            let path = here.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(target, path).unwrap();
        }
    }
    if let Some(Value::Array(fifos)) = case.get("p") {
        for rel in fifos {
            let status = std::process::Command::new("mkfifo")
                .arg(here.join(rel.as_str().unwrap()))
                .status()
                .expect("mkfifo runs");
            assert!(status.success());
        }
    }
    for (rel, mode) in modes(case) {
        std::fs::set_permissions(here.join(rel), std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

/// The modes to set, a path under another after it.
fn modes(case: &Value) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = match case.get("m") {
        Some(Value::Object(modes)) => modes
            .iter()
            .map(|(rel, mode)| {
                let mode = u32::from_str_radix(mode.as_str().unwrap(), 8).unwrap();
                (rel.clone(), mode)
            })
            .collect(),
        _ => Vec::new(),
    };
    out.sort_by_key(|(rel, _)| std::cmp::Reverse(rel.len()));
    out
}

fn unlock(case: &Value, here: &Path) {
    for (rel, _) in modes(case).iter().rev() {
        let _ = std::fs::set_permissions(here.join(rel), std::fs::Permissions::from_mode(0o700));
    }
}

#[test]
fn claims_oracle_posix_every_case() {
    let lines = jsonl(FILE);
    let cases = &lines[1..];
    assert_eq!(lines[0]["cases"].as_u64(), Some(cases.len() as u64));
    assert!(!cases.is_empty());
    let ledger = Ledger::new("golden_claims_oracle_posix", FILE);
    let mut failures = Vec::new();
    let mut total = 0;
    let base = Scratch(fresh_dir());
    for (i, case) in cases.iter().enumerate() {
        let dir = base.0.join(i.to_string());
        std::fs::create_dir(&dir).unwrap();
        write_tree(case, &dir);
        let here = dir.to_str().unwrap().to_owned();
        let modules = Replay::of(case);
        for (key, annotated) in READS {
            let got = run(case, &StdFs, Flavour::Posix, &here, &modules, annotated);
            let want = case[key].as_array().expect("the answers");
            assert_eq!(got.len(), want.len());
            for (j, (got, want)) in got.iter().zip(want).enumerate() {
                total += 1;
                if got.as_ref() != Ok(want) {
                    failures.push(format!(
                        "#{i} {key} {}: native {got:?} reference {want}",
                        case["q"][j]
                    ));
                }
            }
        }
        unlock(case, &dir);
        assert_eq!(*modules.misses.borrow(), 0, "#{i}: a text no file holds");
    }
    ledger.settle(total, &failures);
}
