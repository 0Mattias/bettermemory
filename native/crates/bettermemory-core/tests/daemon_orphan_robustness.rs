//! Hostile input for `daemon_orphan`: store paths holding a NUL or a lone
//! surrogate no file system takes, a megabyte path, a successor's
//! `created_after_orphans` nested a million deep, ten megabytes of text
//! that is no JSON, a counter of a million digits, and a hundred thousand
//! names (sorted and written in linear time).

mod timing;

use bettermemory_core::daemon_orphan::{save_orphan, Held, Raised, SaveArgs};
use bettermemory_core::daemon_state::StdStateFs;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::unicode::cps;
use rusqlite::Connection;

fn dt(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).expect("an isoformat text")
}

#[test]
fn paths_no_file_system_takes_raise_before_any_write() {
    let conn = Connection::open_in_memory().expect("memory");
    let now = dt("2026-10-12T05:39:00+00:00");
    let args = SaveArgs {
        now: &now,
        into: None,
        successor_after: None,
        own_files: &[],
    };
    let mut nul = cps("/nowhere-");
    nul.push(0);
    nul.extend(cps("/memory.sqlite"));
    let mut lone = cps("/nowhere-");
    lone.push(0xD800);
    lone.extend(cps("/memory.sqlite"));
    for (path, raised) in [(nul, "ValueError"), (lone, "UnicodeEncodeError")] {
        let held = Held {
            conn: &conn,
            path: &path,
            store_id: "x",
        };
        let mut log = Vec::new();
        assert_eq!(
            save_orphan(
                &StdFs,
                &mut StdStateFs,
                Flavour::Posix,
                &held,
                &args,
                &mut log
            ),
            Err(Raised(raised))
        );
        assert!(log.is_empty());
    }
}

#[cfg(unix)]
mod on_disk {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use bettermemory_core::daemon_orphan::{
        save_orphan, tell_successor, Held, Logged, Raised, SaveArgs, Told,
    };
    use bettermemory_core::daemon_state::StdStateFs;
    use bettermemory_core::fsdata::{Flavour, StdFs};
    use bettermemory_core::unicode::cps;
    use rusqlite::Connection;

    use super::{dt, timing};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Scratch {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let made = std::env::temp_dir().join(format!(
                "bm-daemon-orphan-robust-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&made);
            std::fs::create_dir_all(&made).expect("scratch");
            Scratch(std::fs::canonicalize(&made).expect("canonical"))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A successor store at `s/memory.sqlite` whose `created_after_orphans`
    /// is `value`.
    fn successor(s: &Scratch, value: &str) -> Vec<u32> {
        let path = s.0.join("memory.sqlite");
        let _ = std::fs::remove_file(&path);
        let conn = Connection::open(&path).expect("open");
        conn.execute_batch("CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .expect("schema");
        conn.execute(
            "INSERT INTO meta VALUES ('store_id', 'new'), ('created', '2026-10-12T06:00:00Z'), \
             ('created_after_orphans', ?)",
            [value],
        )
        .expect("rows");
        cps(path.to_str().expect("ASCII"))
    }

    fn tell(path: &[u32], log: &mut Vec<Logged>) -> Result<(), Raised> {
        let after = dt("2026-10-12T05:00:00+00:00");
        let told = Told {
            store_id: "old",
            created_after: &after,
            own_files: &[],
        };
        let orphan = cps("/d/memory.sqlite.orphaned-20261012T053900Z.sqlite");
        tell_successor(
            &StdFs,
            &mut StdStateFs,
            Flavour::Posix,
            path,
            &orphan,
            &told,
            log,
        )
    }

    fn written(path: &[u32]) -> String {
        let text: String = path.iter().filter_map(|&c| char::from_u32(c)).collect();
        Connection::open(text)
            .expect("open")
            .query_row(
                "SELECT value FROM meta WHERE key = 'created_after_orphans'",
                [],
                |r| r.get(0),
            )
            .expect("the value")
    }

    #[test]
    fn hostile_values_name_the_orphan_alone() {
        let s = Scratch::new();
        let alone = "[\"memory.sqlite.orphaned-20261012T053900Z.sqlite\"]";
        for value in ["[".repeat(1_000_000), "x".repeat(10_000_000)] {
            let path = successor(&s, &value);
            let mut log = Vec::new();
            tell(&path, &mut log).expect("no raise");
            assert_eq!(written(&path), alone);
        }
    }

    #[test]
    fn a_million_digit_counter_is_a_value_error() {
        let s = Scratch::new();
        let path = successor(
            &s,
            &format!(
                "[\"memory.sqlite.orphaned-T-{}.sqlite\"]",
                "7".repeat(1_000_000)
            ),
        );
        let mut log = Vec::new();
        assert_eq!(tell(&path, &mut log), Err(Raised("ValueError")));
        assert!(log.is_empty());
    }

    #[test]
    fn a_megabyte_store_path_is_logged() {
        let conn = Connection::open_in_memory().expect("memory");
        let path = cps(&format!("/tmp/{}/memory.sqlite", "a".repeat(1 << 20)));
        let now = dt("2026-10-12T05:39:00+00:00");
        let args = SaveArgs {
            now: &now,
            into: None,
            successor_after: None,
            own_files: &[],
        };
        let held = Held {
            conn: &conn,
            path: &path,
            store_id: "x",
        };
        let mut log = Vec::new();
        assert_eq!(
            save_orphan(
                &StdFs,
                &mut StdStateFs,
                Flavour::Posix,
                &held,
                &args,
                &mut log
            ),
            Ok(None)
        );
        assert!(matches!(&log[..], [Logged::NotSaved { .. }]));
    }

    fn names(n: usize) -> String {
        let list: Vec<String> = (0..n)
            .map(|i| {
                format!(
                    "\"memory.sqlite.orphaned-2026{:08}T000000Z-{}.sqlite\"",
                    n - i,
                    i + 2
                )
            })
            .collect();
        format!("[{}]", list.join(", "))
    }

    #[test]
    fn many_names_are_sorted_in_linear_time() {
        let s = Scratch::new();
        let (small, large) = (names(10_000), names(100_000));
        let run = |value: &str| {
            let path = successor(&s, value);
            let mut log = Vec::new();
            let took = timing::wall(|| tell(&path, &mut log).expect("no raise"));
            assert!(matches!(log.last(), Some(Logged::Named { .. })));
            took
        };
        timing::grows_within(
            "tell_successor over many names",
            timing::TENFOLD,
            &mut || run(&small),
            &mut || run(&large),
        );
    }
}
