//! Every case of `claims_oracle.jsonl` (class i): `check_claim` over the
//! case's tree in memory (`MemFs`, POSIX flavour), with the module read
//! replayed from the reference's by the text's digest. The same trees
//! under the Windows flavour answer the same where the claim's path is
//! refused before the tree is read, and decline elsewhere (`realpath` is
//! not ported there).

mod common;

use bettermemory_core::fsdata::Flavour;
use bettermemory_core::symbols::Declined;
use common::claims_oracle::{run, Replay, READS};
use common::jsonl;
use common::parity::Ledger;
use common::symbols::mem_tree;

const FILE: &str = "claims_oracle.jsonl";
const HERE: &str = "/S";

#[test]
fn claims_oracle_every_case() {
    let lines = jsonl(FILE);
    let cases = &lines[1..];
    assert_eq!(lines[0]["cases"].as_u64(), Some(cases.len() as u64));
    assert!(!cases.is_empty());
    let ledger = Ledger::new("golden_claims_oracle", FILE);
    let mut failures = Vec::new();
    let mut total = 0;
    for (i, case) in cases.iter().enumerate() {
        let fs = mem_tree(case, HERE);
        let modules = Replay::of(case);
        for (key, annotated) in READS {
            let got = run(case, &fs, Flavour::Posix, HERE, &modules, annotated);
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
        assert_eq!(*modules.misses.borrow(), 0, "#{i}: a text no file holds");
    }
    ledger.settle(total, &failures);
}

#[test]
fn claims_oracle_windows_flavour_declines_past_the_path_rules() {
    let lines = jsonl(FILE);
    let (mut declined, mut refused) = (0, 0);
    for case in &lines[1..] {
        let fs = mem_tree(case, HERE);
        let modules = Replay::of(case);
        let got = run(case, &fs, Flavour::Windows, HERE, &modules, false);
        for (got, want) in got.iter().zip(case["r"].as_array().unwrap()) {
            match got {
                Err(Declined::NotPorted) => declined += 1,
                Ok(reason) => {
                    let said = reason.as_str().expect("a refusal");
                    assert!(said.contains("is outside the memory's worktree"));
                    assert_eq!(reason, want);
                    refused += 1;
                }
            }
        }
        assert_eq!(*modules.misses.borrow(), 0);
    }
    assert!(declined > 0 && refused > 0);
}
