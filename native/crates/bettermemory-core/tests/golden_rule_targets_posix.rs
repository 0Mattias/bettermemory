//! Every case of `rule_targets_posix.jsonl` (POSIX only) against
//! `rule_targets`: `write_targets` with the home `/h`, `needs_check`, and
//! `worktree_of` and `checked_targets` over a scratch tree of `.git`
//! folders, files and links, the working directory its root.

#![cfg(unix)]

mod common;

use bettermemory_core::fsdata::StdFs;
use bettermemory_core::rule_targets::{
    checked_targets, needs_check, worktree_of, write_targets, Host,
};
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_candidates::scan::UserHome;
use common::capture_hook::{py, Scratch};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "rule_targets_posix.jsonl";

fn texts(list: &[Vec<u32>], root: &str) -> Value {
    json!(list
        .iter()
        .map(|t| to_string(t).expect("UTF-8").replace(root, "<root>"))
        .collect::<Vec<_>>())
}

fn opt(v: &Value, root: &str) -> Option<Vec<u32>> {
    v.as_str().map(|s| cps(&s.replace("<root>", root)))
}

fn tree(root: &std::path::Path) {
    use std::os::unix::fs::symlink;
    std::fs::create_dir_all(root.join("repo/.git")).unwrap();
    std::fs::create_dir_all(root.join("repo/sub/deep")).unwrap();
    std::fs::create_dir_all(root.join("wt/inner")).unwrap();
    std::fs::write(root.join("wt/.git"), b"gitdir: x\n").unwrap();
    std::fs::create_dir_all(root.join("plain/x")).unwrap();
    symlink(root.join("repo/.git"), root.join("linked.git")).unwrap();
    std::fs::create_dir_all(root.join("lk")).unwrap();
    symlink(root.join("repo/.git"), root.join("lk/.git")).unwrap();
    std::fs::create_dir_all(root.join("dangling")).unwrap();
    symlink(root.join("nowhere"), root.join("dangling/.git")).unwrap();
}

#[test]
fn rule_targets_posix_every_case() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    let cases = &rows[1..];
    assert_eq!(header["cases"].as_u64().unwrap() as usize, cases.len());
    // Outside the checkout: `worktree_of` walks every parent folder.
    let base = std::env::temp_dir().join(format!("rule-targets-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let dir = Scratch(std::fs::canonicalize(&base).unwrap());
    tree(&dir.0);
    // The only test of this binary: the relative rows read from the root.
    std::env::set_current_dir(&dir.0).unwrap();
    let root = dir.0.to_str().unwrap().to_owned();
    let home = cps("/h");
    let lookup = |_: &[u32]| UserHome::Unknown;
    let host = Host {
        fs: &StdFs,
        home: Some(&home),
        lookup: &lookup,
    };
    let mut ledger = Ledger::new("golden_rule_targets_posix", FILE);
    for (i, row) in cases.iter().enumerate() {
        let label = format!("row {i} {}", row);
        ledger.case(&label, || {
            let got = match row["k"].as_str().unwrap() {
                "write" => {
                    let input = py(&row["input"], &root);
                    let cwd = opt(&row["cwd"], &root);
                    let tool = cps(row["tool"].as_str().unwrap());
                    texts(
                        &write_targets(&host, &tool, Some(&input), cwd.as_deref()).unwrap(),
                        &root,
                    )
                }
                "needs" => {
                    let path = cps(row["path"].as_str().unwrap());
                    let worktree = opt(&row["worktree"], &root);
                    json!(needs_check(&path, worktree.as_deref()))
                }
                "worktree" => {
                    let cwd = opt(&row["cwd"], &root);
                    worktree_of(&StdFs, cwd.as_deref()).map_or(Value::Null, |w| {
                        json!(to_string(&w).unwrap().replace(&root, "<root>"))
                    })
                }
                "checked" => {
                    let payload = py(&row["payload"], &root);
                    texts(&checked_targets(&host, &payload).unwrap(), &root)
                }
                other => panic!("unknown row kind {other}"),
            };
            assert_eq!(got, row["o"], "{label}");
        });
    }
    ledger.finish(cases.len());
}
