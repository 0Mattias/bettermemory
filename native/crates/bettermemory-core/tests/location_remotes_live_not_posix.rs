//! `location_remotes_live_posix.jsonl` has no Windows case: its generator
//! keys local remotes through `posixpath.realpath` on disk, and the
//! Windows flavour does not port `realpath` (every repository with a local
//! remote declines there). `golden_location_remotes_live_posix.rs` runs on
//! POSIX only; here the gap is recorded. The ungated
//! `location_remotes_live.jsonl`, the kills and the robustness tests run
//! everywhere.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_remotes_live_fixture_has_no_case_here() {
    common::parity::record(
        "golden_location_remotes_live_posix",
        "location_remotes_live_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture resolves local remotes with posixpath on disk; Windows has no case"
                .to_owned(),
        ],
    );
}
