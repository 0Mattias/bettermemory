//! `store_tail_posix.jsonl` has no Windows case: its generator binds the
//! key ring as a resolved POSIX path, as `request_caller_posix.jsonl`'s
//! does. `golden_store_tail_posix.rs` is POSIX only; here the gap is
//! recorded, so the parity table names it instead of showing nothing.
//! `_fit_read_only` itself reads the file on Windows as the reference
//! does (`store_tail_robustness.rs` runs it here).

#![cfg(not(unix))]

mod common;

#[test]
fn the_store_tail_fixture_has_no_case_here() {
    for test in [
        "tables_every_case",
        "rolled_back_every_case",
        "fit_every_case",
    ] {
        common::parity::record(
            test,
            "store_tail_posix.jsonl",
            "os",
            0,
            &["every case of the fixture".to_owned()],
            &[
                "the fixture's stores are bound to resolved POSIX paths; Windows has no case"
                    .to_owned(),
            ],
        );
    }
}
