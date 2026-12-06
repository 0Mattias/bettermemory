//! Every case of `write_gates_chain.jsonl` against `write_gates`: the
//! user-claim, dedup, capture-rules and previously-undone gates over a
//! context and a deps double answering the recorded hits and undone set;
//! `apply_write_gates` over bodies that trip several gates at once, each
//! stopping before the scope gate; `capture.body_hash` through the
//! previously-undone gate; and the hints the header records.

mod common;

use bettermemory_core::write_gates::{
    CAPTURE_RULE_HINT, DUPLICATE_HINT, PREVIOUSLY_REMOVED_HINT, PREVIOUSLY_UNDONE_HINT,
};
use common::write_gates::check_chain;

pub fn every_case(name: &str) {
    let lines = common::jsonl(name);
    let (header, rows) = lines.split_first().expect("a header");
    let mut checked = 0;
    let mut bad = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        for b in check_chain(row) {
            bad.push(format!("row {i} ({} {}): {b}", row["k"], row["body"]));
        }
        checked += 1;
    }
    assert!(bad.is_empty(), "{name}:\n{}", bad.join("\n"));
    let cases = usize::try_from(header["cases"].as_u64().expect("cases")).expect("usize");
    common::assert_count(name, checked, cases);
}

#[test]
fn write_gates_chain_every_case() {
    every_case("write_gates_chain.jsonl");
}

#[test]
fn the_chain_hints_are_the_reference_s() {
    let lines = common::jsonl("write_gates_chain.jsonl");
    let hints = &lines[0]["hints"];
    assert_eq!(hints["duplicate"], DUPLICATE_HINT);
    assert_eq!(hints["previously_removed"], PREVIOUSLY_REMOVED_HINT);
    assert_eq!(hints["capture_rule"], CAPTURE_RULE_HINT);
    assert_eq!(hints["previously_undone"], PREVIOUSLY_UNDONE_HINT);
}

#[test]
fn every_kind_of_row_is_held() {
    let lines = common::jsonl("write_gates_chain.jsonl");
    for kind in ["user", "active", "tomb", "rules", "undone", "chain", "hash"] {
        let n = lines[1..].iter().filter(|r| r["k"] == kind).count();
        assert!(n > 0, "no {kind} row");
    }
}
