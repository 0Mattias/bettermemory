//! `index_check.jsonl` and `index_check_sqlite.jsonl` have no Windows
//! case: their stores are made by the create, which writes and checks the
//! key ring's modes. `golden_index_check.rs` and `index_check_kills.rs`
//! run on POSIX only; here the gaps are recorded.
//! `index_check_robustness.rs` runs everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_index_check_fixtures_have_no_case_here() {
    for file in ["index_check.jsonl", "index_check_sqlite.jsonl"] {
        common::parity::record(
            "golden_index_check",
            file,
            "os",
            0,
            &["every case of the fixture".to_owned()],
            &[
                "the fixture's stores are made by the create, which writes and checks the key \
               ring's modes; Windows has no case"
                    .to_owned(),
            ],
        );
    }
}
