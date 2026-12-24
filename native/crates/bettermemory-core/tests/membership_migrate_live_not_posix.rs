//! `membership_migrate_live_posix.jsonl` has no Windows case: its generator
//! makes symbolic links and spells each path as the host does.
//! `golden_membership_migrate_live_posix.rs` runs on POSIX only; here the gap is
//! recorded.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_migration_fixture_has_no_case_here() {
    common::parity::record(
        "golden_membership_migrate_live_posix",
        "membership_migrate_live_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture makes links and spells paths as the host; Windows has no case".to_owned()],
    );
}
