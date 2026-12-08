//! `store_batch.jsonl` and `membership_alias_store.jsonl` have no Windows
//! case: the first records the state `gen_store_open.state` reads (modes,
//! the binding's resolved POSIX path), as `store_records_b.jsonl` does, and
//! both replay over the native writing open, whose path resolution the
//! Windows flavour of `fsdata` does not port (realpath and abspath answer
//! NotPorted, Linear ENG-124). `golden_store_batch.rs`,
//! `golden_membership_alias_store.rs`, `store_batch_kills.rs` and
//! `store_batch_robustness.rs` are POSIX only; here the gap is recorded,
//! so the parity table names it.

#![cfg(not(unix))]

mod common;

#[test]
fn the_batch_fixture_has_no_case_here() {
    common::parity::record(
        "golden_store_batch",
        "store_batch.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture reads modes and POSIX binding paths; Windows has no case".to_owned()],
    );
}

#[test]
fn the_alias_store_fixture_has_no_case_here() {
    common::parity::record(
        "golden_membership_alias_store",
        "membership_alias_store.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the native writing open is POSIX only (ENG-124); Windows has no case".to_owned()],
    );
}
