//! `git_process_posix.jsonl` and `git_process_posix_python.jsonl` have no
//! Windows case: their generator starts sh scripts through `subprocess`'s
//! POSIX exec, and its rows hold signals and POSIX errno classes.
//! `golden_git_process.rs`, `git_process_fds.rs` and
//! `git_process_robustness.rs` run on POSIX only, and so do the live
//! cases of `git_process_kills.rs`; here the gaps are recorded.
//!
//! The Windows program search is the crate's stated Windows gap (class
//! os, as ENG-124): `std` finds the program, not as `CreateProcess`
//! finds it. `CreateProcess` searches the folder of the running program
//! (the application folder), the current folder, the 32-bit and 16-bit
//! system folders and the Windows folder, then the parent's PATH; `std`
//! searches the child's PATH (where the environment sets PATH), the
//! application folder, the system folders and the Windows folder, then
//! the parent's PATH, never the current folder, so a different `git` can
//! run. The text of a spawn's error is this build's
//! own under the same gap: `strerror` is not ported off unix, so it is
//! `[WinError n]: '<filename>'`, where CPython's is `[WinError n]
//! <message>` with no filename.

#![cfg(not(unix))]

mod common;

#[test]
fn the_posix_git_process_fixture_has_no_case_here() {
    common::parity::record(
        "golden_git_process",
        "git_process_posix.jsonl",
        "os",
        0,
        &[
            "every case of the fixture".to_owned(),
            "the Windows program search".to_owned(),
        ],
        &[
            "the fixture starts sh scripts through a POSIX exec; Windows has no case".to_owned(),
            "std searches the child's PATH, the application folder, the system and \
             Windows folders, then the parent's PATH; CreateProcess searches the \
             application folder, the current folder, the system and Windows folders, \
             then the parent's PATH (the crate's Windows gap)"
                .to_owned(),
            "the spawn's error text is [WinError n]: '<filename>' where CPython's is \
             [WinError n] <message> with no filename"
                .to_owned(),
        ],
    );
}

#[test]
fn the_timeouts_of_the_release_have_no_case_here() {
    common::parity::record(
        "golden_git_process",
        "git_process_posix_python.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["the fixture starts sh scripts through a POSIX exec; Windows has no case".to_owned()],
    );
}
