//! `cli_context_posix.jsonl` has no Windows case: its rows' paths are
//! spelled by the host's `Path` and its bundle cases take hard links over
//! real files. `golden_cli_context_posix.rs` and `cli_context_kills.rs` are
//! POSIX only; here the gap is recorded, so the parity table names it
//! instead of showing nothing. The Windows flavour of the bundle check
//! (`store_refusal::bundle_refusal`) declines where it would resolve a
//! path (ENG-124).

#![cfg(not(unix))]

mod common;

#[test]
fn the_real_file_fixture_has_no_case_here() {
    common::parity::record(
        "cli_context_every_case",
        "cli_context_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture's paths are spelled by a POSIX Path; Windows has no case".to_owned()],
    );
}
