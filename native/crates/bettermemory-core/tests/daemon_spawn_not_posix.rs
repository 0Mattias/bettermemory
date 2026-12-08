//! `daemon_spawn.jsonl` has no Windows case: its trees hold links, the
//! answers are `posixpath`'s and the log's modes are POSIX modes.
//! `golden_daemon_spawn.rs` runs on POSIX only; here the gap is recorded,
//! with the crate's Windows gap (ENG-124): `fsdata` does not port
//! `ntpath.realpath`, so the child's environment, `enter_state_dir` and
//! the spawn decline under the Windows flavour where the reference on
//! Windows answers. `daemon_spawn_kills.rs` and
//! `daemon_spawn_robustness.rs` run everywhere.

#![cfg(not(unix))]

mod common;

use bettermemory_core::daemon_spawn::{pin_keys_dir, Paths};
use bettermemory_core::daemon_state::{Host, StateError};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_candidates::scan::UserHome;

#[test]
fn the_posix_daemon_spawn_fixture_has_no_case_here() {
    common::parity::record(
        "daemon_spawn_every_case",
        "daemon_spawn.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture makes links and reads POSIX modes; Windows has no case".to_owned()],
    );
}

#[test]
fn the_windows_flavour_declines_the_keys_folder() {
    let fs = StdFs;
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut paths = Paths {
        host: Host {
            fs: &fs,
            flavour: Flavour::Windows,
            cwd: b"C:\\",
            cached: false,
        },
        home: None,
        lookup: &mut lookup,
    };
    let got = pin_keys_dir(&mut paths, &cps("C:\\Users\\u\\keys"));
    assert_eq!(got, Err(StateError::NotPorted));
}
