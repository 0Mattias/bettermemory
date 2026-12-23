//! `daemon_watch_posix.jsonl` has no Windows case: its generator makes
//! links, hard links and renames over an open store's path, and the
//! reference's watch does not run on Windows, where SQLite's own handle
//! refuses an unlink or a rename over the open store.
//! `golden_daemon_watch_posix.rs` runs on POSIX only; here the gap is
//! recorded. `golden_daemon_watch.rs`, `daemon_watch_kills.rs` and
//! `daemon_watch_robustness.rs` run everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_daemon_watch_fixture_has_no_case_here() {
    common::parity::record(
        "golden_daemon_watch_posix",
        "daemon_watch_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture stats a real store path on POSIX; Windows has no case".to_owned()],
    );
}
