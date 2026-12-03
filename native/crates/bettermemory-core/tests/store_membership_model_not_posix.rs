//! `store_membership_model.jsonl` has no Windows case: its generator
//! checks each case's opened store against the state
//! `gen_store_open.state` reads (modes, the binding's resolved POSIX
//! path), as `store_membership.jsonl`'s does.
//! `golden_store_membership_model.rs`, `store_membership_model_kills.rs`
//! and `store_membership_model_robustness.rs` are POSIX only; here the
//! gap is recorded, so the parity table names it.

#![cfg(not(unix))]

mod common;

#[test]
fn the_membership_model_fixture_has_no_case_here() {
    common::parity::record(
        "golden_store_membership_model",
        "store_membership_model.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture reads modes and POSIX binding paths; Windows has no case".to_owned()],
    );
}
