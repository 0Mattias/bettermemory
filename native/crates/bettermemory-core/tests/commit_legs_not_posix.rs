//! `commit_legs_posix.jsonl` has no Windows case: a pass is opened at
//! `str(Path(cwd))`, which `WindowsPath` spells with backslashes, and its
//! records' anchors are compared through the host's `Path`
//! (`_normalize_for_compare`), whose Windows flavour the port declines
//! (the crate's stated Windows gap, ENG-124). A record citing a path is
//! declined before the compare, at `scan_candidates`
//! (`ScanError::NotPorted`).
//! `golden_commit_legs_posix.rs` runs on POSIX only; here the gap is
//! recorded, the decline checked, and what the Windows flavour spells for
//! the passes and `read_root` pinned.

#![cfg(not(unix))]

mod common;

use bettermemory_core::commit_legs::LegError;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::verify::anchors::AnchorError;
use bettermemory_core::verify_candidates::scan::ScanError;
use common::commit_legs::{memory, open, run, since};
use serde_json::json;

#[test]
fn the_posix_commit_legs_fixture_has_no_case_here() {
    common::parity::record(
        "golden_commit_legs_posix",
        "commit_legs_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["passes open at WindowsPath spellings and anchors compare through ntpath, which the port declines".to_owned()],
    );
}

#[test]
fn a_record_citing_a_path_declines() {
    let c = json!({
        "caller": {"cwd": "/w/a", "repo": "u"}, "adm": [], "anc": null,
        "passes": {}, "eager": false, "recs": {}, "steps": [],
    });
    let mut scope = Scope::default();
    let (mut legs, mut passes, _) = open(&c, &mut scope, Flavour::host());
    let m = memory(
        "m",
        &json!({"body": "see src/a.py", "origin": {"repo": "u", "wr": "/w/h"}}),
    );
    let got = legs.lookup(&mut passes, &mut scope, &m, Some(&since()), true);
    assert_eq!(
        got,
        Err(LegError::Anchors(AnchorError::Scan(ScanError::NotPorted)))
    );
}

#[test]
fn the_windows_flavour_spells_the_passes_and_read_root() {
    let homed = json!({"repo": "u", "wr": "/w/h"});
    let c = json!({
        "caller": {"cwd": "/w//a/", "repo": "u"}, "adm": ["c2"],
        "anc": {"c2": {"root": "/w/h//", "rule": "home_checkout"}},
        "passes": {}, "eager": false,
        "recs": {
            "c1": {"claims": ["symbol:src/a.py::f"], "origin": homed},
            "c2": {"claims": ["symbol:src/a.py::f"], "origin": homed},
        },
        "steps": [
            ["read_root", "c1"], ["read_root", "c2"],
            ["lookup", "c1", true, true], ["lookup", "c2", true, true],
        ],
    });
    let (out, log) = run(&c, Flavour::host());
    assert_eq!(
        out,
        vec![
            json!("\\w\\a"),
            json!("/w/h//"),
            json!([true, null]),
            json!([true, null])
        ]
    );
    assert_eq!(log[0], json!(["open", "\\w\\a", "u", "caller", false]));
    assert!(log.contains(&json!(["open", "\\w\\h", "", "home", true])));
    assert!(log.contains(&json!(["applies", "\\w\\h", ["/w/h//", true], true])));
}
