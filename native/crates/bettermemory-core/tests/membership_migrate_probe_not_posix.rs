//! `membership_migrate_probe.jsonl` has no Windows case: its generator
//! checks each run case's opened store against the state
//! `gen_store_open.state` reads (modes, the binding's resolved POSIX
//! path), as `membership_migrate_run.jsonl`'s does, and its `read_probe`
//! rows are made over POSIX folders (a mode 000 folder, a symbolic link).
//! `golden_membership_migrate_probe.rs`, `membership_migrate_probe_kills.rs`
//! and `membership_migrate_probe_robustness.rs` are POSIX only; here the
//! gap is recorded, so the parity table names it. The probes resolve no
//! path themselves: `os.path.realpath` is the machine's read, so the
//! Windows flavour's `realpath` (not ported, ENG-124) is a gap of the
//! machine binding unit 4 builds, not of this module.

#![cfg(not(unix))]

mod common;

#[test]
fn the_migration_probe_fixture_has_no_case_here() {
    common::parity::record(
        "golden_membership_migrate_probe",
        "membership_migrate_probe.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture reads modes, POSIX binding paths and POSIX folders; Windows has no case"
                .to_owned(),
        ],
    );
}
