//! `hook_brief_project.jsonl` has no Windows case: its generator runs the
//! brief of a caller in a project over real stores, two git checkouts and
//! the hook's cwd spelled as a POSIX `Path`, which Windows spells
//! otherwise, and the native daemon is declined off POSIX.
//! `golden_hook_brief_project.rs` runs on POSIX only; here the gap is
//! recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_project_brief_fixture_has_no_case_here() {
    common::parity::record(
        "golden_hook_brief_project",
        "hook_brief_project.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture's cwd is a POSIX path and the daemon is POSIX only".to_owned()],
    );
}
