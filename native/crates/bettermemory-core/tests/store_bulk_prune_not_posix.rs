//! `store_bulk_prune.jsonl` has no Windows case: its generator records the
//! state `gen_store_open.state` reads (modes, the binding's resolved POSIX
//! path), as `store_bulk.jsonl`'s does. `golden_store_bulk_prune.rs` is
//! POSIX only; here the gap is recorded, so the parity table names it.
//! The prune itself runs on Windows in `store_bulk_prune_kills.rs` and
//! `store_bulk_prune_robustness.rs`.

#![cfg(not(unix))]

mod common;

#[test]
fn the_episode_prune_fixture_has_no_case_here() {
    common::parity::record(
        "golden_store_bulk_prune",
        "store_bulk_prune.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture reads modes and POSIX binding paths; Windows has no case".to_owned()],
    );
}
