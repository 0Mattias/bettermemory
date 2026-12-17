//! Hostile inputs to the orphan notice: a path of 1,000,000 code points
//! through `_home_as_tilde`, `_notice_path` and `shlex.quote` (no panic,
//! linear growth), a text of quotes only, and 10,000 orphans named in meta
//! and saved on disk (the notice names the newest; 1,000 against 10,000
//! grows linearly, timed by the wall clock since `is_file` waits on the
//! disk).

mod timing;

use bettermemory_core::recall_brief::{down_command, home_as_tilde, notice_path, shlex_quote};

fn path_of(n: usize) -> Vec<u32> {
    let mut path: Vec<u32> = "/h/u/".chars().map(u32::from).collect();
    path.extend((0..n).map(|i| if i % 50 == 49 { u32::from(b'/') } else { 0xE9 }));
    path
}

fn notice_parts(path: &[u32], home: &[u32]) -> usize {
    let shown = home_as_tilde(path, home);
    notice_path(&shown).len() + down_command(&shown).len()
}

#[test]
fn a_path_of_a_million_code_points() {
    let home: Vec<u32> = "/h/u".chars().map(u32::from).collect();
    let path = path_of(1_000_000);
    let shown = home_as_tilde(&path, &home);
    assert_eq!(shown.len(), path.len() - 3);
    assert_eq!(notice_path(&shown).len(), 199);
    let quoted = shlex_quote(&shown);
    assert_eq!(quoted.len(), shown.len() + 2);
    let small = path_of(100_000);
    timing::grows_within(
        "home_as_tilde, notice_path and down_command",
        timing::TENFOLD,
        &mut || timing::once(|| notice_parts(&small, &home)),
        &mut || timing::once(|| notice_parts(&path, &home)),
    );
}

#[test]
fn a_text_of_quotes_only() {
    let quotes = vec![u32::from(b'\''); 200_000];
    let quoted = shlex_quote(&quotes);
    assert_eq!(quoted.len(), 2 + 5 * quotes.len());
    let small = vec![u32::from(b'\''); 20_000];
    timing::grows_within(
        "shlex_quote over quotes",
        timing::TENFOLD,
        &mut || timing::once(|| shlex_quote(&small).len()),
        &mut || timing::once(|| shlex_quote(&quotes).len()),
    );
}

#[cfg(unix)]
mod on_disk {
    use super::timing;
    use bettermemory_core::fsdata::{Flavour, StdFs};
    use bettermemory_core::recall_brief::{orphan_notice, NoticeHost};
    use std::path::{Path, PathBuf};

    fn name(i: usize) -> String {
        format!("memory.sqlite.orphaned-20260101T000000Z-{}.sqlite", i + 2)
    }

    /// A store folder whose meta lists `n` orphans, each saved on disk.
    fn store(base: &Path, n: usize) -> (PathBuf, rusqlite::Connection) {
        let folder = base.join(format!("s{n}"));
        std::fs::create_dir_all(&folder).expect("a folder");
        let mut listed = Vec::with_capacity(n);
        for i in 0..n {
            std::fs::write(folder.join(name(i)), b"").expect("an orphan");
            listed.push(format!("\"{}\"", name(i)));
        }
        let path = folder.join("memory.sqlite");
        let conn = rusqlite::Connection::open(&path).expect("a store");
        conn.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT)")
            .expect("meta");
        conn.execute(
            "INSERT INTO meta VALUES ('created_after_orphans', ?)",
            [format!("[{}]", listed.join(", "))],
        )
        .expect("the names");
        (path, conn)
    }

    fn notice(path: &Path, conn: &rusqlite::Connection) -> String {
        let home: Vec<u32> = "/".chars().map(u32::from).collect();
        let mut own_home = || None;
        let mut host = NoticeHost {
            fs: &StdFs,
            flavour: Flavour::Posix,
            cwd: b"/",
            home: Some(&home),
            own_home: &mut own_home,
        };
        let got = orphan_notice(conn, path, &mut host).expect("a notice");
        got.iter()
            .map(|&c| char::from_u32(c).expect("a scalar"))
            .collect()
    }

    #[test]
    fn ten_thousand_orphans_named() {
        let base = std::env::temp_dir().join(format!("bm-orphan-robust-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let base = {
            std::fs::create_dir_all(&base).expect("a folder");
            std::fs::canonicalize(&base).expect("resolved")
        };
        let (small_path, small) = store(&base, 1_000);
        let (large_path, large) = store(&base, 10_000);
        let text = notice(&large_path, &large);
        assert!(text.contains(&format!("saved beside it as {}. ", name(9_999))));
        timing::grows_within(
            "orphan_notice over 1,000 and 10,000 orphans",
            timing::TENFOLD,
            &mut || timing::wall(|| notice(&small_path, &small).len()),
            &mut || timing::wall(|| notice(&large_path, &large).len()),
        );
        drop((small, large));
        let _ = std::fs::remove_dir_all(&base);
    }
}
