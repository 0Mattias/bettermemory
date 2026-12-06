//! Every case of `store_record_reads.jsonl` and
//! `store_record_reads_python.jsonl` against `store::record_reads` and
//! `store::tombstone_reads`: each case's store built from the header (its
//! `sql` run on a fresh copy), the call's answer or exception compared,
//! and the bulk store's answers compared by count and SHA-256.

mod common;

use common::jsonl;
use common::parity::Ledger;
use common::store_record_reads::answer;

fn check(name: &str) {
    let lines = jsonl(name);
    let cases = &lines[1..];
    assert_eq!(lines[0]["cases"].as_u64().unwrap() as usize, cases.len());
    assert!(!cases.is_empty());
    // The gated file carries no tables: its stores are the main file's.
    let header = if lines[0].get("tables").is_some() {
        lines[0].clone()
    } else {
        jsonl("store_record_reads.jsonl").remove(0)
    };
    let mut ledger = Ledger::new("golden_store_record_reads", name);
    for (i, case) in cases.iter().enumerate() {
        let label = format!(
            "case {i} {} {} {:?}",
            case["fn"],
            case["store"],
            case.get("sql")
        );
        ledger.case(&label, || {
            assert_eq!(answer(&header, case), case["out"], "{label}")
        });
    }
    ledger.finish(cases.len());
}

#[test]
fn store_record_reads() {
    check("store_record_reads.jsonl");
}

#[test]
fn store_record_reads_python() {
    check("store_record_reads_python.jsonl");
}
