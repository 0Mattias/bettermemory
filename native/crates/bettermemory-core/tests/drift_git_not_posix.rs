//! `drift_git_posix.jsonl` has no Windows case, and `drift_host` is built
//! on POSIX only: the generator makes repositories with the host's git and
//! reads them through discovery, the owner's check and `realpath`, which
//! the Windows flavour does not port (ENG-124). Under that flavour every
//! reader of the count git that declines (the shallow file of the dates
//! readers, the root's `realpath`) is kept as the count's error and put
//! back at `settle`, where the reference on Windows answers.
//! `golden_drift_git_posix.rs`, `drift_git_kills.rs` and
//! `drift_git_robustness.rs` run on POSIX only; here the gap is recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_count_git_fixture_has_no_case_here() {
    common::parity::record(
        "golden_drift_git_posix",
        "drift_git_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture makes repositories with the host's git and reads them through \
             discovery, the owner's check and realpath, which the Windows flavour declines \
             (not ported); drift_host is built on POSIX only"
                .to_owned(),
        ],
    );
}
