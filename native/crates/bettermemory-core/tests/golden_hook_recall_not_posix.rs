//! `hook_recall.jsonl` has no Windows case: its generator runs the recall
//! hooks over real stores, a git checkout and the hook's cwd spelled as a
//! POSIX `Path`, which Windows spells otherwise, and the native daemon is
//! declined off POSIX. `golden_hook_recall.rs` runs on POSIX only; here
//! the gap is recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_recall_hooks_fixture_has_no_case_here() {
    common::parity::record(
        "golden_hook_recall",
        "hook_recall.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture's cwd is a POSIX path and the daemon is POSIX only".to_owned()],
    );
}
