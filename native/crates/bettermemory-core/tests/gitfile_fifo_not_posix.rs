//! `gitfile_fifo_posix.jsonl` and `gitfile_trust_git_posix.jsonl` have no
//! Windows case. The first's generator makes FIFOs, which Windows has
//! not; the second runs the host's git over POSIX trees, and
//! `gitfile_rule::trust` declines the Windows flavour whole.
//! `golden_gitfile_fifo_posix.rs` and `golden_gitfile_trust.rs` run on
//! POSIX only; here the gaps are recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_fifo_fixture_has_no_case_here() {
    common::parity::record(
        "golden_gitfile_fifo_posix",
        "gitfile_fifo_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture makes FIFOs; Windows has no case".to_owned()],
    );
}

#[test]
fn the_git_fixture_has_no_case_here() {
    for test in ["golden_gitfile_trust_git", "golden_gitfile_trust_git_stdfs"] {
        common::parity::record(
            test,
            "gitfile_trust_git_posix.jsonl",
            "os",
            0,
            &["every case of the fixture".to_owned()],
            &["POSIX trees; the unit declines the Windows flavour".to_owned()],
        );
    }
}
