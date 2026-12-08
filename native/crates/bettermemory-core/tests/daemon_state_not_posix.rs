//! `daemon_state.jsonl` and `daemon_state_darwin.jsonl` have no Windows
//! case: their trees hold links and a folder this user cannot list, and
//! the answers are `posixpath`'s. `golden_daemon_state.rs` runs on POSIX
//! only; here the gaps are recorded, with the crate's Windows gap
//! (ENG-124): `fsdata` does not port `ntpath.realpath`, so the canonical
//! store path, and every state file name derived from it, declines under
//! the Windows flavour where the reference on Windows answers.
//! `daemon_state_kills.rs` and `daemon_state_robustness.rs` run
//! everywhere.

#![cfg(not(unix))]

mod common;

use bettermemory_core::daemon_state::{canonical_store_path, Host, StateError};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::unicode::cps;

#[test]
fn the_posix_daemon_state_fixtures_have_no_case_here() {
    for (test, file) in [
        ("daemon_state_every_case", "daemon_state.jsonl"),
        (
            "daemon_state_darwin_every_case",
            "daemon_state_darwin.jsonl",
        ),
    ] {
        common::parity::record(
            test,
            file,
            "os",
            0,
            &["every case of the fixture".to_owned()],
            &["the fixture makes links and an unlistable folder; Windows has no case".to_owned()],
        );
    }
}

#[test]
fn the_windows_flavour_declines_the_canonical_path() {
    let fs = StdFs;
    let host = Host {
        fs: &fs,
        flavour: Flavour::Windows,
        cwd: b"C:\\",
        cached: false,
    };
    let got = canonical_store_path(&host, &cps("C:\\Users\\u\\memory.sqlite"));
    assert_eq!(got, Err(StateError::NotPorted));
}
