//! `path_history_posix.jsonl` has no Windows case: its rows are paths
//! spelled by `posixpath`, and discovery resolves through
//! `os.path.realpath`. Here the gap is recorded, with the crate's stated
//! Windows gap (ENG-124): under the Windows flavour the read declines.

#![cfg(not(unix))]

mod common;

#[test]
fn the_path_history_fixture_has_no_case_here() {
    common::parity::record(
        "golden_path_history_posix",
        "path_history_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the past-tree read declines under the Windows flavour (ENG-124)".to_owned()],
    );
}
