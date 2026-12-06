//! `request_caller_posix.jsonl` has no Windows case: its generator binds
//! the key ring as a resolved POSIX path, as `store_respell.jsonl`'s
//! does. `golden_request_caller_posix.rs` is POSIX only; here the gap is
//! recorded, so the parity table names it instead of showing nothing.

#![cfg(not(unix))]

mod common;

#[test]
fn the_home_fixture_has_no_case_here() {
    common::parity::record(
        "has_home_every_case",
        "request_caller_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture's stores are bound to resolved POSIX paths; Windows has no case"
                .to_owned(),
        ],
    );
}
