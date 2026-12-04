//! Every case of `handler_search_expand_posix.jsonl` (POSIX only) against
//! `handlers::search_request::expand` with the real verdict: `LegVerdict`
//! over `verdict::memory_verdict` and `commit_legs::CommitLegs`, bound to
//! the scripted passes, admission and anchoring of `common::commit_legs`
//! (the ones `gen_commit_legs.py` puts in place of `_DriftPass`, the
//! admission and `Anchoring`) and a scripted path drift read. The rows,
//! the four `TopExpansion` fields and every logged call are compared.

#![cfg(unix)]

mod common;
mod search_expand_double;

use search_expand_double::{expand_texts, legs_outcome};

#[test]
fn golden_handler_search_expand_posix() {
    let file = "handler_search_expand_posix.jsonl";
    let lines = common::jsonl(file);
    let header = &lines[0];
    assert_eq!(header["k"], "header");
    let texts = header["texts"].clone();
    let count = header["count"].as_u64().expect("a count") as usize;
    let mut ledger = common::parity::Ledger::new("golden_handler_search_expand_posix", file);
    let mut checked = 0;
    for (i, case) in lines[1..].iter().enumerate() {
        let got = legs_outcome(&case["a"], &texts);
        let want = expand_texts(&case["o"], &texts);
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
