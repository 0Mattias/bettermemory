//! `store_respell.jsonl` has no Windows case: its generator binds the key
//! ring as a resolved POSIX path and takes POSIX locks, as
//! `store_open.jsonl`'s does. `golden_store_respell.rs`,
//! `store_respell_kills.rs` and `store_respell_robustness.rs` are POSIX
//! only; here the gap is recorded, so the parity table names it instead of
//! showing nothing.

#![cfg(not(unix))]

mod common;

#[test]
fn the_re_spelling_fixture_has_no_case_here() {
    common::parity::record(
        "every_case_re_spells_and_marks_as_the_reference",
        "store_respell.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture reads modes and POSIX binding paths; Windows has no case".to_owned()],
    );
}
