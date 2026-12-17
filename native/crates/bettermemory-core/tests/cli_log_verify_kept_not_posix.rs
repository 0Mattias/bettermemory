//! `cli_log_verify_kept_posix.jsonl` has no Windows case. Its stores are
//! selected by the POSIX configuration rules, and on Windows `log verify`
//! reports that it is unavailable. `cli_log_verify_kept.rs` runs on POSIX
//! only; here the gap is recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_log_verify_kept_fixture_has_no_case_here() {
    common::parity::record(
        "cli_log_verify_kept_every_case",
        "cli_log_verify_kept_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["log verify selects the store by the POSIX rules; Windows has no case".to_owned()],
    );
}
