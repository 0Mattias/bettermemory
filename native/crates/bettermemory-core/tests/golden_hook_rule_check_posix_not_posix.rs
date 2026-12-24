//! `hook_rule_check_posix.jsonl` has no Windows case: its generator runs
//! the rule check over real stores, a git checkout, the hook's cwd spelled
//! as a POSIX `Path` and a ledger folder judged by its POSIX owner and
//! mode bits, and the native daemon is declined off POSIX.
//! `golden_hook_rule_check_posix.rs` runs on POSIX only; here the gap is
//! recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_rule_check_fixture_has_no_case_here() {
    common::parity::record(
        "golden_hook_rule_check_posix",
        "hook_rule_check_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture's cwd is a POSIX path and the daemon is POSIX only".to_owned()],
    );
}
