//! Every case of `repository_history_readers.jsonl` (class i) and
//! `repository_history_readers_platform.jsonl` (gated on the platform)
//! against `RepositoryHistory` over the real object reader, asked through
//! `TallyHistory` (and `blobs` of the history itself): object stores
//! written by hand, laid out in memory, git unavailable and its calls
//! recorded. `golden_repository_history_readers_posix.rs` reads the POSIX
//! file.

mod common;

use common::parity::Ledger;
use common::repository_history_readers::run;
use serde_json::Value;

#[test]
fn repository_history_readers_every_case() {
    let name = "repository_history_readers.jsonl";
    let rows = common::jsonl(name);
    let stated = rows[0]["stated_differences"]
        .as_object()
        .expect("the header names the stated differences");
    let mut checked = 0;
    let mut differing = 0;
    for case in &rows[1..] {
        let (got, calls) = run(case);
        assert_eq!(Value::Array(got), case["a"], "case {}", case["name"]);
        assert_eq!(Value::Array(calls), case["g"], "case {}: git", case["name"]);
        if let Some(id) = case.get("difference") {
            let id = id.as_str().unwrap();
            assert!(stated.contains_key(id), "case {}: {id}", case["name"]);
            assert!(case.get("reference").is_some(), "case {}", case["name"]);
            differing += 1;
        }
        checked += 1;
    }
    assert!(
        stated.is_empty() || differing > 0,
        "the header states {stated:?} and no row carries one"
    );
    common::assert_count(name, checked, rows[0]["cases"].as_u64().unwrap() as usize);
    common::assert_count(name, checked, rows.len() - 1);
}

#[test]
fn repository_history_readers_platform_every_case() {
    let name = "repository_history_readers_platform.jsonl";
    let rows = common::jsonl(name);
    let mut ledger = Ledger::new("golden_repository_history_readers", name);
    for case in &rows[1..] {
        ledger.case(case["name"].as_str().unwrap(), || {
            let (got, calls) = run(case);
            assert_eq!(Value::Array(got), case["a"], "case {}", case["name"]);
            assert_eq!(Value::Array(calls), case["g"], "case {}: git", case["name"]);
        });
    }
    ledger.finish(rows.len() - 1);
}
