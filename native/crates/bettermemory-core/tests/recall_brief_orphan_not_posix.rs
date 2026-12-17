//! `recall_brief_orphan_posix.jsonl` has no Windows case: its paths are
//! spelled by the host's `Path` (backslashes on Windows), and its trees
//! hold symbolic links. `golden_recall_brief_orphan_posix.rs` runs on
//! POSIX only; here the gap is recorded, and the Windows flavour's
//! decline is pinned: `Path.home` (`ntpath.expanduser`) and
//! `Path.resolve` (`ntpath.realpath` over the file-system trait) are not
//! ported (the crate's stated Windows gap, ENG-124), so a notice that
//! names an orphan answers `NotPorted`, while a store with none answers
//! the empty notice as the reference does. `recall_brief_orphan_kills.rs`
//! and `recall_brief_orphan_robustness.rs` run everywhere.

#![cfg(not(unix))]

mod common;

use bettermemory_core::fsdata::{Flavour, MemFs};
use bettermemory_core::recall_brief::{orphan_notice, NoticeHost, OrphanError};

#[test]
fn the_posix_orphan_fixture_has_no_case_here() {
    common::parity::record(
        "golden_recall_brief_orphan_posix",
        "recall_brief_orphan_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &["paths are spelled by the host's Path; Windows has no case".to_owned()],
    );
}

#[test]
fn the_windows_flavour_declines_a_notice_that_names_an_orphan() {
    let base = std::env::temp_dir().join(format!("bm-orphan-np-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("a folder");
    let store = base.join("memory.sqlite");
    let conn = rusqlite::Connection::open(&store).expect("a store");
    conn.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT)")
        .expect("meta");
    let fs = MemFs::new(Flavour::Windows);
    let notice = |conn: &rusqlite::Connection| {
        let home: Vec<u32> = "C:\\h".chars().map(u32::from).collect();
        let mut own_home = || None;
        let mut host = NoticeHost {
            fs: &fs,
            flavour: Flavour::Windows,
            cwd: b"C:\\",
            home: Some(&home),
            own_home: &mut own_home,
        };
        orphan_notice(conn, &store, &mut host)
    };
    assert!(matches!(notice(&conn), Ok(ref n) if n.is_empty()));
    let name = "memory.sqlite.orphaned-20260101T000000Z.sqlite";
    std::fs::write(base.join(name), b"").expect("an orphan");
    conn.execute(
        "INSERT INTO meta VALUES ('created_after_orphans', ?)",
        [format!("[\"{name}\"]")],
    )
    .expect("the names");
    match notice(&conn) {
        Err(OrphanError::Raised(e)) => assert_eq!(e.class, "NotPorted"),
        other => panic!("a decline, not {other:?}"),
    }
    drop(conn);
    let _ = std::fs::remove_dir_all(&base);
}
