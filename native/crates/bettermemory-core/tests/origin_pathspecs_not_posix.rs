//! `origin_pathspecs_posix.jsonl` and `origin_pathspecs_posix_python.jsonl`
//! have no Windows case: their generator makes repositories with the host's
//! git, links and a loop, finds them through the owner's check, which
//! declines off POSIX, and spells paths as the host's `Path` does.
//! `golden_origin_pathspecs_posix.rs` runs on POSIX only; here the gap is
//! recorded, with what the Windows flavour answers: `Path.expanduser` and
//! `Path.resolve` are not ported for it (ENG-124), so every claimed path
//! that reaches them declines with `Error::NotPorted`, and a list of
//! nothing but values that are no `str` or are empty answers an empty
//! list, as the reference's loop skips them before its `try`.

#![cfg(not(unix))]

mod common;

use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::origin_pathspecs::{anchor_paths, PathReads};
use bettermemory_core::origin_reach::Error;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_candidates::scan::UserHome;

#[test]
fn the_posix_pathspecs_fixtures_have_no_case_here() {
    for file in [
        "origin_pathspecs_posix.jsonl",
        "origin_pathspecs_posix_python.jsonl",
    ] {
        common::parity::record(
            "golden_origin_pathspecs_posix",
            file,
            "os",
            0,
            &["every case of the fixture".to_owned()],
            &[
                "the fixture makes repositories with the host's git, links and a loop \
                 and finds them through the owner's check; the Windows flavour declines \
                 Path.expanduser and Path.resolve (not ported)"
                    .to_owned(),
            ],
        );
    }
}

#[test]
fn the_windows_flavour_declines_each_path_it_would_read() {
    let mut fs = MemFs::new(Flavour::Windows);
    fs.insert(b"C:\\repo\\a.txt", Node::File(b"a\n".to_vec()));
    let host = PathHost {
        nt: true,
        cwd: Ok(cps("C:\\")),
    };
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let profile = cps("C:\\Users\\me");
    let mut reads = PathReads {
        fs: &fs,
        host: &host,
        home: Some(&profile[..]),
        lookup: &mut lookup,
    };
    let root = cps("C:\\repo");
    let (file, home) = (cps("a.txt"), cps("~\\a.txt"));
    for path in [&file, &home] {
        let found = anchor_paths(&mut reads, [Some(&path[..])], &root);
        assert_eq!(found, Err(Error::NotPorted));
    }
    let empty = cps("");
    let skipped = anchor_paths(&mut reads, [None, Some(&empty[..])], &root);
    assert_eq!(skipped, Ok(vec![]));
}
