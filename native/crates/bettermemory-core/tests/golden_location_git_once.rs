//! Every case of `location_git_once.jsonl` (class i): the git half of
//! `_asked_branch`, `_sources_once` and `_clear_above` as
//! `_caches.clear_all` runs it, against `location_git`'s unit
//! locgitonce.

mod common;
mod location_git_once_support;

use common::jsonl;
use common::parity::Ledger;
use location_git_once_support::{run_above, run_branch, run_sources};
use serde_json::Value;

#[test]
fn location_git_once_every_case() {
    let file = "location_git_once.jsonl";
    let lines = jsonl(file);
    let cases = &lines[1..];
    assert_eq!(lines[0]["cases"].as_u64(), Some(cases.len() as u64));
    assert!(!cases.is_empty(), "{file}: no case");
    let mut ledger = Ledger::new("location_git_once_every_case", file);
    // The `_ABOVE` cases share the process static: one test runs them in
    // turn.
    for (i, c) in cases.iter().enumerate() {
        let got: Value = match c["k"].as_str().unwrap() {
            "branch" => run_branch(c),
            "sources" => run_sources(c),
            "above" => run_above(c),
            other => panic!("unknown kind {other}"),
        };
        ledger.case(format!("#{i}"), || assert_eq!(got, c["r"], "#{i}: {c}"));
    }
    ledger.finish(cases.len());
}
