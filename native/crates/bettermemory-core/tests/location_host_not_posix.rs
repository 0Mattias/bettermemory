//! `capture_in` over a real tree has no case off POSIX: the Windows
//! flavour of `fsdata` ports no `realpath` (Linear ENG-124), so discovery
//! and the pin record decline there, and a capture that follows a git
//! directory kept apart answers `CaptureError::Declined(NotPorted)` where
//! the reference on Windows records the working tree. The live cases of
//! `location_host_kills.rs` run on POSIX only; here the gap is recorded.
//! The decline itself is pinned on every system by
//! `location_host_kills::a_declined_record_declines_the_capture`.

#![cfg(not(unix))]

mod common;

#[test]
fn the_live_capture_has_no_case_here() {
    common::parity::record(
        "location_host_kills",
        "location_host.jsonl",
        "os",
        0,
        &["capture_in over a real tree and the pin store".to_owned()],
        &["the Windows flavour declines discovery and the pin record (ENG-124)".to_owned()],
    );
}
