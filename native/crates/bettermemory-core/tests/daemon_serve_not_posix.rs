//! `daemon_serve_posix.jsonl` has no Windows case: its generator reads
//! `SO_REUSEADDR` and binds a port in TIME_WAIT, which Windows'
//! `SO_EXCLUSIVEADDRUSE` refuses by design, and its state and stop rows
//! spell the store's path as POSIX does. `golden_daemon_serve_posix.rs`
//! runs on POSIX only; here the gap is recorded. `golden_daemon_serve.rs`,
//! `daemon_serve_kills.rs` and `daemon_serve_robustness.rs` run everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_daemon_serve_fixture_has_no_case_here() {
    common::parity::record(
        "golden_daemon_serve_posix",
        "daemon_serve_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture reads POSIX socket options and POSIX store paths; Windows has no case"
                .to_owned(),
        ],
    );
}
