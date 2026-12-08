//! Off POSIX `location_steps_posix.jsonl` is not made (its trees are
//! captured through `statx` and the C library's `strerror`), and the
//! Windows flavour resolves no path (`realpath` is not ported there,
//! ENG-124): the live steps' discovery and realpath decline, so a live
//! capture declines whole. Class os.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_location_steps_fixture_has_no_case_here() {
    common::parity::record(
        "golden_location_steps_posix",
        "location_steps_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture captures trees on disk; realpath is not ported to Windows".to_owned()],
    );
}
