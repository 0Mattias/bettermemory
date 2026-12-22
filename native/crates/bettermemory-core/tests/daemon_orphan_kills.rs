//! Plausible wrong implementations of `daemon_orphan` that these fail: a
//! stamp in local time or rounded, a counter from 1 or a counted dangling
//! link, an orphan sorted as plain text, a `<` for `<=`, compact or
//! non-ASCII JSON, an unknown store file warned of, a saved-at line for
//! `into`, a temporary file left behind, a copy of the file on disk in
//! place of the connection's backup, and a name taken from a path with
//! none.

mod common;

use bettermemory_core::daemon_orphan::{utc_stamp, Cause, Logged, Raised};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::unicode::{cps, to_string};

fn dt(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).expect("an isoformat text")
}

#[test]
fn the_stamp_is_utc_truncated_to_the_second() {
    assert_eq!(
        utc_stamp(&dt("2026-10-12T07:39:00.999999+02:00")).as_deref(),
        Ok("20261012T053900Z")
    );
    assert_eq!(
        utc_stamp(&dt("2026-12-31T23:30:00-01:00")).as_deref(),
        Ok("20270101T003000Z")
    );
    assert_eq!(
        utc_stamp(&dt("0001-01-01T00:30:00+01:00")),
        Err(Raised("OverflowError"))
    );
    // A naive reading is the machine's local time to the reference.
    assert_eq!(
        utc_stamp(&dt("2026-10-12T05:39:00")),
        Err(Raised("NotPorted"))
    );
}

#[test]
fn each_line_keeps_its_level_and_words() {
    let cause = Cause {
        class: "FileExistsError".into(),
        text: "EEXIST".into(),
    };
    let not_saved = Logged::NotSaved {
        store: cps("/s/memory.sqlite"),
        cause,
    };
    assert_eq!(not_saved.level(), "ERROR");
    assert_eq!(
        to_string(&not_saved.message()).as_deref(),
        Some(
            "the store /s/memory.sqlite was removed or replaced and its open copy could not \
             be saved: FileExistsError: EEXIST"
        )
    );
    let named = Logged::Named {
        store: cps("/s/m"),
        orphan: cps("/s/o"),
    };
    assert_eq!(named.level(), "WARNING");
    assert_eq!(
        to_string(&named.message_with(|_| String::new())).as_deref(),
        Some(
            "the store now at /s/m was created after the one this daemon had open; it now \
             names the saved store /s/o"
        )
    );
}

#[cfg(unix)]
mod on_disk {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use bettermemory_core::daemon_orphan::{
        orphan_path, save_orphan, tell_successor, Failed, Held, Logged, Raised, SaveArgs, Told,
    };
    use bettermemory_core::daemon_state::StdStateFs;
    use bettermemory_core::fsdata::{Flavour, StdFs};
    use bettermemory_core::unicode::{cps, to_string};
    use rusqlite::Connection;

    use super::dt;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Scratch {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let made = std::env::temp_dir().join(format!(
                "bm-daemon-orphan-kills-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&made);
            std::fs::create_dir_all(made.join("d")).expect("scratch");
            Scratch(std::fs::canonicalize(&made).expect("canonical"))
        }

        fn at(&self, rel: &str) -> PathBuf {
            self.0.join(rel)
        }

        fn text(&self, rel: &str) -> Vec<u32> {
            cps(self.at(rel).to_str().expect("ASCII"))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const STORE: &str = "d/memory.sqlite";

    fn store(s: &Scratch, wal: bool) -> Connection {
        let conn = Connection::open(s.at(STORE)).expect("open");
        if wal {
            conn.execute_batch("PRAGMA journal_mode = WAL")
                .expect("wal");
        }
        conn.execute_batch(
            "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta VALUES ('store_id', 'old');",
        )
        .expect("schema");
        conn
    }

    fn save(
        s: &Scratch,
        conn: &Connection,
        into: Option<&str>,
        after: Option<&str>,
        log: &mut Vec<Logged>,
    ) -> Result<Option<Vec<u32>>, Raised> {
        let path = s.text(STORE);
        let held = Held {
            conn,
            path: &path,
            store_id: "old",
        };
        let into = into.map(|i| s.text(i));
        let after = after.map(dt);
        let now = dt("2026-10-12T05:39:00+00:00");
        let args = SaveArgs {
            now: &now,
            into: into.as_deref(),
            successor_after: after.as_ref(),
            own_files: &[],
        };
        save_orphan(&StdFs, &mut StdStateFs, Flavour::Posix, &held, &args, log)
    }

    fn successor(s: &Scratch, created: &str, value: Option<&str>) {
        let new = s.at("new.sqlite");
        let conn = Connection::open(&new).expect("open");
        conn.execute_batch("CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .expect("schema");
        conn.execute(
            "INSERT INTO meta VALUES ('store_id', 'new'), ('created', ?)",
            [created],
        )
        .expect("rows");
        if let Some(value) = value {
            conn.execute(
                "INSERT INTO meta VALUES ('created_after_orphans', ?)",
                [value],
            )
            .expect("value");
        }
        drop(conn);
        std::fs::rename(new, s.at(STORE)).expect("replace");
    }

    fn named(s: &Scratch) -> Option<String> {
        let conn = Connection::open(s.at(STORE)).expect("open");
        conn.query_row(
            "SELECT value FROM meta WHERE key = 'created_after_orphans'",
            [],
            |r| r.get(0),
        )
        .ok()
    }

    #[test]
    fn the_counter_starts_at_two_and_a_dangling_link_is_free() {
        let s = Scratch::new();
        let base = "d/memory.sqlite.orphaned-20261012T053900Z";
        let stamp = "20261012T053900Z";
        let path = s.text(STORE);
        let got = |s: &Scratch| {
            to_string(&orphan_path(&StdFs, Flavour::Posix, &path, stamp).expect("path"))
                .expect("text")
                .replace(s.0.to_str().expect("ASCII"), "@")
        };
        assert_eq!(got(&s), format!("@/{base}.sqlite"));
        std::os::unix::fs::symlink(s.at("nowhere"), s.at(&format!("{base}.sqlite"))).expect("ln");
        assert_eq!(got(&s), format!("@/{base}.sqlite"));
        std::fs::remove_file(s.at(&format!("{base}.sqlite"))).expect("rm");
        std::fs::create_dir(s.at(&format!("{base}.sqlite"))).expect("mkdir");
        assert_eq!(got(&s), format!("@/{base}-2.sqlite"));
        std::fs::write(s.at(&format!("{base}-2.sqlite")), "x").expect("w");
        assert_eq!(got(&s), format!("@/{base}-3.sqlite"));
    }

    #[test]
    fn a_path_with_no_name_has_no_orphan_name() {
        for path in ["/", ".", ""] {
            assert_eq!(
                orphan_path(&StdFs, Flavour::Posix, &cps(path), "T"),
                Err(Failed::Raised(Raised("ValueError"))),
                "{path:?}"
            );
        }
    }

    #[test]
    fn the_copy_is_the_connections_owner_only_and_nothing_is_left() {
        let s = Scratch::new();
        let conn = store(&s, true);
        // Rows only in the WAL: a copy of the main file would miss them.
        conn.execute("INSERT INTO meta VALUES ('only', 'in the wal')", [])
            .expect("row");
        std::fs::set_permissions(s.at("d"), std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let mut log = Vec::new();
        let orphan = save(&s, &conn, None, None, &mut log)
            .expect("no raise")
            .expect("saved");
        let orphan = PathBuf::from(to_string(&orphan).expect("text"));
        let copy = Connection::open(&orphan).expect("open the orphan");
        let kept: String = copy
            .query_row("SELECT value FROM meta WHERE key = 'only'", [], |r| {
                r.get(0)
            })
            .expect("the WAL's row");
        assert_eq!(kept, "in the wal");
        drop(copy);
        let mode = |p: &std::path::Path| std::fs::metadata(p).expect("stat").mode() & 0o777;
        assert_eq!(mode(&orphan), 0o600);
        assert_eq!(mode(&s.at("d")), 0o700);
        assert!(std::fs::read_dir(s.at("d"))
            .expect("list")
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().ends_with(".tmp")));
        assert_eq!(log.len(), 1);
        assert!(matches!(log[0], Logged::Saved { .. }));
    }

    #[test]
    fn into_logs_nothing_and_a_failure_leaves_no_temporary_file() {
        let s = Scratch::new();
        let conn = store(&s, false);
        let mut log = Vec::new();
        let into = "d/earlier.sqlite";
        std::fs::write(s.at(into), "old").expect("w");
        assert!(save(&s, &conn, Some(into), None, &mut log)
            .expect("no raise")
            .is_some());
        assert!(log.is_empty());
        assert_ne!(std::fs::read(s.at(into)).expect("read"), b"old");
        std::fs::create_dir(s.at("d/full")).expect("mkdir");
        std::fs::write(s.at("d/full/x"), "x").expect("w");
        assert_eq!(save(&s, &conn, Some("d/full"), None, &mut log), Ok(None));
        assert!(
            matches!(&log[..], [Logged::NotSaved { cause, .. }] if cause.class == "IsADirectoryError")
        );
        assert!(std::fs::read_dir(s.at("d"))
            .expect("list")
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().ends_with(".tmp")));
    }

    #[test]
    fn a_successor_created_at_the_moment_is_left_alone() {
        let s = Scratch::new();
        let conn = store(&s, false);
        successor(&s, "2026-10-12T05:00:00Z", None);
        let mut log = Vec::new();
        save(&s, &conn, None, Some("2026-10-12T05:00:00+00:00"), &mut log).expect("no raise");
        assert_eq!(named(&s), None);
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn the_names_are_in_orphan_order_and_ascii_json() {
        let s = Scratch::new();
        let conn = store(&s, false);
        let o = "memory.sqlite.orphaned-20261012T053900Z";
        successor(
            &s,
            "2026-10-12T06:00:00Z",
            Some(&format!(
                "[\"{o}-10.sqlite\", \"{o}-2.sqlite\", \"\u{e9}\"]"
            )),
        );
        let mut log = Vec::new();
        save(&s, &conn, None, Some("2026-10-12T05:00:00+00:00"), &mut log).expect("no raise");
        assert_eq!(
            named(&s).as_deref(),
            Some(
                format!("[\"{o}.sqlite\", \"{o}-2.sqlite\", \"{o}-10.sqlite\", \"\\u00e9\"]")
                    .as_str()
            )
        );
        assert!(matches!(log.last(), Some(Logged::Named { .. })));
    }

    #[test]
    fn only_an_unknown_sibling_is_warned_of() {
        let s = Scratch::new();
        let conn = store(&s, false);
        successor(&s, "2026-10-12T06:00:00Z", None);
        let path = s.text(STORE);
        let orphan = s.text("d/o.sqlite");
        let after = dt("2026-10-12T05:00:00+00:00");
        let tell = |own: &[(String, (u64, u64))], log: &mut Vec<Logged>| {
            let told = Told {
                store_id: "old",
                created_after: &after,
                own_files: own,
            };
            tell_successor(
                &StdFs,
                &mut StdStateFs,
                Flavour::Posix,
                &path,
                &orphan,
                &told,
                log,
            )
        };
        // The store file itself, its owner unknown: opened and told.
        let mut log = Vec::new();
        tell(&[], &mut log).expect("no raise");
        assert!(matches!(&log[..], [Logged::Named { .. }]));
        // The daemon's own store file: not opened.
        let id = std::fs::metadata(s.at(STORE)).expect("stat");
        let mut log = Vec::new();
        tell(&[(String::new(), (id.dev(), id.ino()))], &mut log).expect("no raise");
        assert!(matches!(&log[..], [Logged::MayBeOwn { .. }]));
        // A -wal of no known owner: not opened.
        std::fs::write(s.at("d/memory.sqlite-wal"), "").expect("w");
        let mut log = Vec::new();
        tell(&[], &mut log).expect("no raise");
        assert!(
            matches!(&log[..], [Logged::MayBeOwn { file, .. }] if to_string(file).as_deref() == Some("memory.sqlite-wal"))
        );
        drop(conn);
    }
}
