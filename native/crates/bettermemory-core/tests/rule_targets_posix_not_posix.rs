//! `rule_targets_posix.jsonl` has no Windows case: its generator spells
//! paths through `posixpath` and reads a scratch tree of `.git` folders
//! and links, which Windows answers otherwise.
//! `golden_rule_targets_posix.rs` runs on POSIX only; here the gap is
//! recorded. `golden_rule_targets.rs` and `rule_targets_robustness.rs` run
//! everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_rule_targets_fixture_has_no_case_here() {
    common::parity::record(
        "golden_rule_targets_posix",
        "rule_targets_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture spells paths through posixpath; Windows has no case".to_owned()],
    );
}
