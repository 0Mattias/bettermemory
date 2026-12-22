//! `daemon_orphan.jsonl` has no Windows case: its folders' and orphans'
//! modes are POSIX modes, its links symbolic links and its `own_files`
//! inodes. `golden_daemon_orphan.rs` runs on POSIX only; here the gap is
//! recorded, with what this build does on Windows: a stamp is the same
//! text, a store path is spelled and split as `WindowsPath` spells it, and
//! a relative store path declines (`os.path.abspath` is `ntpath`'s, which
//! `fsdata` does not port: ENG-124).

#![cfg(not(unix))]

mod common;

use bettermemory_core::daemon_orphan::{utc_stamp, Raised};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::unicode::cps;

#[test]
fn the_posix_daemon_orphan_fixture_has_no_case_here() {
    common::parity::record(
        "daemon_orphan_every_case",
        "daemon_orphan.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture holds POSIX modes, symbolic links and inodes; Windows has no case"
                .to_owned(),
            "a relative store path declines: ntpath's abspath is not ported (ENG-124)".to_owned(),
        ],
    );
}

#[test]
fn the_stamp_is_the_same_text_here() {
    let now = DateTime::from_isoformat(&cps("2026-10-12T07:39:00.5+02:00")).expect("a time");
    assert_eq!(utc_stamp(&now).as_deref(), Ok("20261012T053900Z"));
    let naive = DateTime::from_isoformat(&cps("2026-10-12T07:39:00")).expect("a time");
    assert_eq!(utc_stamp(&naive), Err(Raised("NotPorted")));
}
