//! `hook_brief.jsonl` has no Windows case: its generator runs the session
//! brief over real stores, a git checkout, a saved orphan and the hook's
//! cwd spelled as a POSIX `Path`, which Windows spells otherwise, and the
//! native daemon is declined off POSIX. `golden_hook_brief.rs` runs on
//! POSIX only; here the gap is recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_session_brief_fixture_has_no_case_here() {
    common::parity::record(
        "golden_hook_brief",
        "hook_brief.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture's cwd is a POSIX path and the daemon is POSIX only".to_owned()],
    );
}
