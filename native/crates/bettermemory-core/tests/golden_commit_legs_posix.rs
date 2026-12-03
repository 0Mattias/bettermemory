//! Every case of `commit_legs_posix.jsonl` (POSIX only) against
//! `commit_legs::CommitLegs`: each case's legs built over the scripted
//! passes, admission and anchoring `gen_commit_legs.py` puts in place of
//! `_DriftPass`, the admission and `Anchoring` (`common::commit_legs`), the
//! real anchor paths, claims and projection over its records, and every
//! step's answer (or what the constructor raised) and every logged call
//! compared, with the budget's root and activity where a pass reads.

#![cfg(unix)]

mod common;

use bettermemory_core::fsdata::Flavour;
use serde_json::json;

#[test]
fn golden_commit_legs_posix() {
    let file = "commit_legs_posix.jsonl";
    let lines = common::jsonl(file);
    let header = &lines[0];
    assert_eq!(header["k"], "header");
    let count = header["count"].as_u64().expect("a count") as usize;
    let mut ledger = common::parity::Ledger::new("golden_commit_legs_posix", file);
    let mut checked = 0;
    for (i, case) in lines[1..].iter().enumerate() {
        assert_eq!(case["f"], "legs");
        let (out, log) = common::commit_legs::outcome(case, Flavour::Posix);
        let got = json!({"o": out, "log": log});
        let want = json!({"o": case["o"], "log": case["log"]});
        let label = format!("line {} ({})", i + 2, case["n"]);
        assert!(
            !ledger.differs_fatally(&label, got == want),
            "{label}: got {got}\nwant {want}"
        );
        checked += 1;
    }
    assert!(checked > 0);
    assert_eq!(checked, count);
    ledger.finish(count);
}
