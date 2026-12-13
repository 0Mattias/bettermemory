//! `recall_brief_reads_posix.jsonl` and
//! `recall_brief_reads_posix_python.jsonl` have no Windows case: their
//! paths are spelled by the host's `Path` (backslashes on Windows), and
//! their trees hold symbolic links. `golden_recall_brief_reads_posix.rs`
//! runs on POSIX only; here the gaps are recorded, and the Windows
//! flavour's decline is pinned: every read of a path answers `NotPorted`
//! (pathlib's Windows flavour, its case-insensitive glob and order, and
//! `ntpath.expanduser` are not ported), while no path answers as the
//! reference does. `recall_brief_reads_kills.rs` and
//! `recall_brief_reads_robustness.rs` run everywhere.

#![cfg(not(unix))]

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::recall::compact::TranscriptLeaves;
use bettermemory_core::recall_brief::TranscriptReads;
use bettermemory_core::verify_candidates::scan::UserHome;

#[test]
fn the_posix_recall_brief_reads_fixtures_have_no_case_here() {
    for (test, file) in [
        (
            "golden_recall_brief_reads_posix",
            "recall_brief_reads_posix.jsonl",
        ),
        (
            "golden_recall_brief_reads_posix_python",
            "recall_brief_reads_posix_python.jsonl",
        ),
    ] {
        common::parity::record(
            test,
            file,
            "os",
            0,
            &["every case of the fixture".to_owned()],
            &["paths are spelled by the host's Path; Windows has no case".to_owned()],
        );
    }
}

#[test]
fn the_windows_flavour_declines_every_read_of_a_path() {
    let cps = |s: &str| -> Vec<u32> { s.chars().map(u32::from).collect() };
    let mut fs = MemFs::new(Flavour::Windows);
    fs.insert(b"C:\\s.jsonl", Node::File(b"{}\n".to_vec()));
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let mut reads = TranscriptReads {
        fs: &fs,
        flavour: Flavour::Windows,
        home: None,
        lookup: &mut lookup,
    };
    let at = DateTime::from_isoformat(&cps("2026-10-19T12:00:00+00:00")).unwrap();
    let path = cps("C:\\s.jsonl");
    let class = |e: bettermemory_core::recall_prompt::PyException| e.class;
    assert_eq!(
        reads.marker_near(Some(&path), &at).map_err(class),
        Err("NotPorted".into())
    );
    assert_eq!(
        reads.session_went_on(Some(&path), &at, None).map_err(class),
        Err("NotPorted".into())
    );
    assert_eq!(
        reads.subagent_marker_near(Some(&path), &at).map_err(class),
        Err("NotPorted".into())
    );
    assert_eq!(
        reads
            .subagent_transcript(Some(&path), &cps("a1"))
            .map_err(class),
        Err("NotPorted".into())
    );
    assert_eq!(reads.marker_near(None, &at), Ok(None));
    assert_eq!(reads.session_went_on(Some(&[]), &at, None), Ok(false));
}
