//! `membership_migrate_roots.jsonl` has no Windows case: its runs open
//! stores as `membership_migrate_probe.jsonl`'s do, checked against the
//! state `gen_store_open.state` reads (modes, the binding's resolved
//! POSIX path). `golden_membership_migrate_roots.rs`,
//! `membership_migrate_roots_kills.rs` and
//! `membership_migrate_roots_robustness.rs` are POSIX only; here the gap
//! is recorded, so the parity table names it. Beyond the store, the one
//! read of the machine `_gone_root` makes itself is `_remote_keys`' local
//! key, which the Windows flavour declines (`realpath` is not ported,
//! ENG-124): `Run::gone_root` passes that decline out as `NotPorted`
//! where the reference resolves the path.

#![cfg(not(unix))]

mod common;

#[test]
fn the_migration_roots_fixture_has_no_case_here() {
    common::parity::record(
        "golden_membership_migrate_roots",
        "membership_migrate_roots.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture reads modes and POSIX binding paths; Windows has no case; a local \
             remote key declines under the Windows flavour (ENG-124)"
                .to_owned(),
        ],
    );
}
