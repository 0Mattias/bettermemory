//! `anchor_host_posix.jsonl` has no Windows case: its tree holds links,
//! its paths are spelled by `posixpath`, and discovery resolves through
//! `os.path.realpath`. Here the gap is recorded, with the crate's stated
//! Windows gap (ENG-124): under the Windows flavour every read the binding
//! makes declines, where the reference on Windows answers through
//! `ntpath`.

#![cfg(not(unix))]

mod common;

#[test]
fn the_host_drift_fixture_has_no_case_here() {
    common::parity::record(
        "golden_anchor_host_posix",
        "anchor_host_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the host reads decline under the Windows flavour (ENG-124)".to_owned()],
    );
}
