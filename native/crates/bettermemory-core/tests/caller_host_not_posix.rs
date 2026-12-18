//! `caller_host_posix.jsonl` has no Windows case: its generator resolves
//! a caller over the trees of `location_steps_posix.jsonl`, which are
//! captured through `statx`, and `realpath` is not ported to Windows
//! (ENG-124). `golden_caller_host_posix.rs` runs on POSIX only; here the
//! gap is recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_caller_host_fixture_has_no_case_here() {
    common::parity::record(
        "golden_caller_host_posix",
        "caller_host_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture captures trees on disk; realpath is not ported to Windows".to_owned()],
    );
}
