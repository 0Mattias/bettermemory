//! `capture_hook_posix.jsonl` has no Windows case: its generator resolves
//! scratch transcripts, links and folders through `posixpath` and spells
//! the paths as POSIX does, which Windows answers otherwise.
//! `golden_capture_hook_posix.rs` and `capture_hook_kills.rs` run on POSIX
//! only; here the gap is recorded. `golden_capture_hook.rs` and
//! `capture_hook_robustness.rs` run everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_capture_hook_fixture_has_no_case_here() {
    common::parity::record(
        "golden_capture_hook_posix",
        "capture_hook_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture resolves links and folders through posixpath; Windows has no case"
                .to_owned(),
        ],
    );
}
