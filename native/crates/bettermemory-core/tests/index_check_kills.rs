//! Cases a plausible wrong `index_check` or `doctor_model` fails: the
//! plain integrity-check without `rank` 1, a copy made with this build's
//! schema text instead of the store's, the drift compared with the native
//! fingerprint, a damaged page that warns, `from_findings` taking the
//! first finding rather than the first of the worst, a busy timeout not
//! restored, a definition with a trailing `ATTACH` run, a TypeError of
//! the drift read answered as no drift, backup verify's page detail
//! counted from the wrong page, `PRAGMA optimize` without the bit that
//! looks at tables the connection never read, an `InterfaceError` read as
//! a `DatabaseError`, a definition made as rusqlite rather than `sqlite3`
//! makes it (a NUL, a comment left open, a tail SQLite cannot read), and
//! the store's path spelled other than `pathlib` spells it. POSIX only:
//! the stores are made by the create, which writes and checks the key
//! ring's modes.

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};

use bettermemory_core::config::Flavour;
use bettermemory_core::doctor_model::{from_findings, Finding, Status};
use bettermemory_core::event_hook::BusyTimeout;
use bettermemory_core::index_check::{
    doctor_check, doctor_decision, fts_integrity, index_report, is_database_error, make_again,
    optimize, problems_of, sqlite_text, store_path, tokenizer_drift, CheckError, Found,
    IndexReport, OptimizeSide, Unopened, NULL_CHARACTER, ONE_STATEMENT,
};
use bettermemory_core::lexicon::{native_tokenizer_fingerprint, python_tokenizer_fingerprint};
use bettermemory_core::pyvalue::{PyError, PyValue};
use bettermemory_core::store::reads::{set_busy_timeout, ReadError};
use bettermemory_core::store::StoreError;
use common::opened;
use common::stores::scratch;
use rusqlite::Connection;

const MEMORIES: &str = "INSERT INTO memories(rowid, id, created, updated, confidence, body, \
body_fts, scopes_text, scopes_fts, scopes_json, provenance, source) VALUES \
(1, 'm1', 't', 't', 'high', 'b', 'alpha running beta', 's', 'scope one', '[]', 'p', 's'), \
(2, 'm2', 't', 't', 'high', 'b', 'gamma delta', 's', 'scope two', '[]', 'p', 's'), \
(3, 'm3', 't', 't', 'high', 'b', 'epsilon runs', 's', '', '[]', 'p', 's');";

fn store(dir: &Path, sql: &str) -> PathBuf {
    opened::made("created", dir);
    let file = dir.join("memory.sqlite");
    Connection::open(&file).unwrap().execute_batch(sql).unwrap();
    file
}

/// The integrity-check `fts_integrity` runs, in the form `form`, on a
/// scratch copy of `file`'s index made with `definition`.
fn checked_as(file: &Path, definition: &str, form: &str) -> Option<String> {
    let conn = Connection::open(file).unwrap();
    let scratch = Connection::open_in_memory().unwrap();
    scratch
        .execute_batch(
            "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, body_fts TEXT, scopes_fts TEXT)",
        )
        .unwrap();
    scratch.execute_batch(definition).unwrap();
    let rows: Vec<(i64, String, String)> = conn
        .prepare("SELECT rowid, body_fts, scopes_fts FROM memories")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for (id, b, s) in rows {
        scratch
            .execute(
                "INSERT INTO memories VALUES (?, ?, ?)",
                rusqlite::params![id, b, s],
            )
            .unwrap();
    }
    for (table, cols) in [
        ("memories_fts_data", "id, block"),
        ("memories_fts_idx", "segid, term, pgno"),
        ("memories_fts_docsize", "id, sz"),
        ("memories_fts_config", "k, v"),
    ] {
        scratch
            .execute_batch(&format!("DELETE FROM {table}"))
            .unwrap();
        let n = cols.split(", ").count();
        let mut read = conn
            .prepare(&format!("SELECT {cols} FROM {table}"))
            .unwrap();
        let mut rows = read.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let values: Vec<rusqlite::types::Value> = (0..n).map(|i| row.get(i).unwrap()).collect();
            scratch
                .execute(
                    &format!(
                        "INSERT INTO {table}({cols}) VALUES ({})",
                        vec!["?"; n].join(", ")
                    ),
                    rusqlite::params_from_iter(values),
                )
                .unwrap();
        }
    }
    scratch.execute_batch(form).err().map(|e| e.to_string())
}

const BUILD_DEFINITION: &str =
    "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, scopes_fts, \
content='memories', content_rowid='rowid', tokenize='unicode61')";

#[test]
fn the_check_compares_the_index_with_the_rows() {
    let dir = scratch("kill-rank");
    let file = store(
        &dir.0.join("s"),
        &format!("{MEMORIES} DROP TRIGGER memories_au; UPDATE memories SET body_fts = 'zeta' WHERE rowid = 2;"),
    );
    let (fts, copied) = fts_integrity(&Connection::open(&file).unwrap()).unwrap();
    assert!(fts.is_some(), "a body the index does not hold is a drift");
    assert_eq!(copied, 3);
    let plain = "INSERT INTO memories_fts(memories_fts) VALUES ('integrity-check')";
    assert_eq!(
        checked_as(&file, BUILD_DEFINITION, plain),
        None,
        "the plain form misses it"
    );
}

#[test]
fn the_copy_is_made_with_the_stores_own_definition() {
    let dir = scratch("kill-definition");
    let porter = "DROP TABLE memories_fts; CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, \
        scopes_fts, content='memories', content_rowid='rowid', tokenize='porter unicode61'); \
        INSERT INTO memories_fts(memories_fts) VALUES ('rebuild');";
    let file = store(&dir.0.join("s"), &format!("{MEMORIES} {porter}"));
    let (fts, _) = fts_integrity(&Connection::open(&file).unwrap()).unwrap();
    assert_eq!(
        fts, None,
        "the index matches as the store's tokenizer spelled it"
    );
    let rank = "INSERT INTO memories_fts(memories_fts, rank) VALUES ('integrity-check', 1)";
    assert!(
        checked_as(&file, BUILD_DEFINITION, rank).is_some(),
        "this build's text reads the porter index as a drift"
    );
}

#[test]
fn the_drift_is_read_against_the_references_fingerprint() {
    let dir = scratch("kill-drift");
    let file = store(&dir.0.join("s"), "");
    let conn = Connection::open(&file).unwrap();
    assert_eq!(tokenizer_drift(&conn).unwrap(), None);
    assert_ne!(
        native_tokenizer_fingerprint(),
        python_tokenizer_fingerprint()
    );
}

#[test]
fn a_type_error_of_the_drift_read_is_the_answer() {
    let dir = scratch("kill-type");
    let file = store(
        &dir.0.join("s"),
        "DROP TABLE log; CREATE TABLE log(seq INTEGER PRIMARY KEY, ts, session, kind, payload, \
         prev_mac, mac); INSERT INTO log(ts, kind, payload, prev_mac, mac) VALUES \
         ('t', 'store_created', 5, 'p', 'm');",
    );
    let conn = Connection::open(&file).unwrap();
    let answer = index_report(&conn, &mut || 0.0);
    assert!(
        matches!(
            answer,
            Err(CheckError::Store(StoreError::Py(PyError::TypeError)))
        ),
        "{answer:?}"
    );
    // A table the drift read cannot find is sqlite3's DatabaseError: no drift.
    conn.execute_batch("DROP TABLE log").unwrap();
    assert_eq!(index_report(&conn, &mut || 0.0).unwrap().tokenizer, None);
}

fn report(pages: &[&str], fts: Option<&str>) -> IndexReport {
    IndexReport {
        pages: pages.iter().map(|p| (*p).to_owned()).collect(),
        fts: fts.map(str::to_owned),
        tokenizer: Some((None, python_tokenizer_fingerprint())),
        memories: 1,
        seconds: 0.0,
    }
}

#[test]
fn a_damaged_page_fails_and_leads() {
    let check = doctor_decision(&[0x2f], &report(&["p"], Some("x")));
    assert_eq!(check.status, Status::Fail);
    let summary: String = check
        .summary
        .iter()
        .map(|&c| char::from_u32(c).unwrap())
        .collect();
    assert!(summary.starts_with("/ has a damaged page"), "{summary}");
    assert!(summary.ends_with(" (and 2 more)"), "{summary}");
    assert_eq!(
        doctor_decision(&[0x2f], &report(&[], Some("x"))).status,
        Status::Warn
    );
}

#[test]
fn the_first_of_the_worst_leads() {
    let f = |status, summary: &str| Finding {
        status,
        summary: summary.chars().map(u32::from).collect(),
        remedy: None,
    };
    let check = from_findings(
        "x",
        &[
            f(Status::Warn, "w"),
            f(Status::Ok, "o"),
            f(Status::Fail, "f1"),
            f(Status::Fail, "f2"),
        ],
        vec![],
        &[],
    );
    assert_eq!(check.status, Status::Fail);
    let summary: String = check
        .summary
        .iter()
        .map(|&c| char::from_u32(c).unwrap())
        .collect();
    assert_eq!(summary, "f1 (and 2 more)");
}

struct Held {
    conn: Connection,
    path: PathBuf,
    wait: f64,
}

impl BusyTimeout<ReadError> for Held {
    fn busy_timeout(&self) -> Option<f64> {
        Some(self.wait)
    }
    fn set_busy_timeout(&mut self, seconds: f64) -> Result<(), ReadError> {
        set_busy_timeout(&self.conn, seconds)?;
        self.wait = seconds;
        Ok(())
    }
}

impl OptimizeSide<ReadError> for Held {
    fn connection(&self) -> &Connection {
        &self.conn
    }
    fn path(&self) -> &Path {
        &self.path
    }
}

#[test]
fn the_busy_timeout_is_restored_whether_or_not_it_ran() {
    let dir = scratch("kill-timeout");
    let file = store(&dir.0.join("s"), MEMORIES);
    for busy in [false, true] {
        let holder = Connection::open(&file).unwrap();
        if busy {
            holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        }
        let mut held = Held {
            conn: Connection::open(&file).unwrap(),
            path: file.clone(),
            wait: 5.0,
        };
        held.set_busy_timeout(5.0).unwrap();
        let (ran, _) = optimize(&mut held, "schedule", &mut || 0.0).unwrap();
        assert_eq!(ran, !busy);
        let millis: i64 = held
            .conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert_eq!((held.wait, millis), (5.0, 5000));
    }
}

#[test]
fn a_trailing_attach_is_never_run() {
    let dir = scratch("kill-attach");
    let target = dir.0.join("attached.db");
    let scratch_conn = Connection::open_in_memory().unwrap();
    scratch_conn
        .execute_batch(
            "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, body_fts TEXT, scopes_fts TEXT)",
        )
        .unwrap();
    let text = format!(
        "{BUILD_DEFINITION}; ATTACH '{}' AS other",
        target.to_str().unwrap().replace('\'', "''")
    );
    assert!(make_again(&scratch_conn, &text).is_err());
    assert!(!target.exists(), "the ATTACH ran");
    let empty = format!("{BUILD_DEFINITION};;");
    assert!(
        make_again(&scratch_conn, &empty).is_err(),
        "sqlite3 refuses an empty statement"
    );
    let fresh = Connection::open_in_memory().unwrap();
    fresh
        .execute_batch(
            "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, body_fts TEXT, scopes_fts TEXT)",
        )
        .unwrap();
    assert!(make_again(&fresh, &format!("{BUILD_DEFINITION}; -- ;")).is_ok());
}

#[test]
fn backup_verify_shows_three_pages_and_counts_the_rest() {
    // `"; ".join(pages[:3]) + _more(pages[2:])`, as the reference's
    // index_problems spells it.
    for (pages, want) in [
        (&["a"][..], "a"),
        (&["a", "b", "c"][..], "a; b; c"),
        (&["a", "b", "c", "d"][..], "a; b; c (and 1 more)"),
        (&["a", "b", "c", "d", "e"][..], "a; b; c (and 2 more)"),
    ] {
        let problems = problems_of(&report(pages, None));
        assert_eq!(problems.len(), 1);
        let PyValue::Dict(items) = &problems[0] else {
            panic!("a dict")
        };
        let detail = items
            .iter()
            .find(|(k, _)| *k == PyValue::str("detail"))
            .map(|(_, v)| v.clone());
        assert_eq!(detail, Some(PyValue::str(want)), "{pages:?}");
    }
}

#[test]
fn optimize_looks_at_tables_this_connection_never_read() {
    // A table analysed at 2 rows that has grown past ten times as many:
    // only the 0x10000 bit makes a connection that read nothing analyse
    // it again (SQLite 3.50.4 under the reference: '2 1' without the
    // bit, '202 1' with it).
    let dir = scratch("kill-mask");
    let file = dir.0.join("grown.sqlite");
    Connection::open(&file)
        .unwrap()
        .execute_batch(
            "CREATE TABLE t(a, b); CREATE INDEX ti ON t(a); INSERT INTO t VALUES (1, 2), (3, 4); \
             ANALYZE; WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n \
             WHERE i < 200) INSERT INTO t SELECT i, i FROM n;",
        )
        .unwrap();
    let mut held = Held {
        conn: Connection::open(&file).unwrap(),
        path: file.clone(),
        wait: 0.0,
    };
    let (ran, _) = optimize(&mut held, "schedule", &mut || 0.0).unwrap();
    assert!(ran);
    drop(held);
    let stat: String = Connection::open(&file)
        .unwrap()
        .query_row("SELECT stat FROM sqlite_stat1 WHERE idx = 'ti'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stat, "202 1");
}

#[test]
fn an_interface_error_is_no_database_error() {
    let failure = |code: i32| {
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), Some("x".to_owned()))
    };
    // SQLITE_MISUSE and SQLITE_RANGE are `sqlite3.InterfaceError`, an
    // `sqlite3.Error` that is not a `DatabaseError`.
    assert!(!is_database_error(&failure(rusqlite::ffi::SQLITE_MISUSE)));
    assert!(!is_database_error(&failure(rusqlite::ffi::SQLITE_RANGE)));
    assert!(is_database_error(&failure(rusqlite::ffi::SQLITE_CORRUPT)));
    assert!(is_database_error(&failure(rusqlite::ffi::SQLITE_ERROR)));
}

#[test]
fn the_definition_is_made_as_sqlite3_makes_it() {
    let fresh = || {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, body_fts TEXT, scopes_fts TEXT)",
        )
        .unwrap();
        c
    };
    // A NUL: refused before SQLite reads the text, which it would read
    // only up to the NUL.
    for tail in ["\0", "/* c \0", "; \0"] {
        let e = make_again(&fresh(), &format!("{BUILD_DEFINITION}{tail}")).unwrap_err();
        assert_eq!(sqlite_text(&e), NULL_CHARACTER, "{tail:?}");
    }
    // A comment left open after the statement ends the text.
    for tail in [";/*", "; /* open ;", "; -- open ;"] {
        assert!(
            make_again(&fresh(), &format!("{BUILD_DEFINITION}{tail}")).is_ok(),
            "{tail:?}"
        );
    }
    // Anything else after it is refused in sqlite3's words, whatever
    // SQLite would make of it.
    for tail in ["; )", ";;", "; - x", ";\u{b}"] {
        let e = make_again(&fresh(), &format!("{BUILD_DEFINITION}{tail}")).unwrap_err();
        assert_eq!(sqlite_text(&e), ONE_STATEMENT, "{tail:?}");
    }
    let bracketed = "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, [x]);;";
    assert!(make_again(&fresh(), bracketed).is_err());
    // A text holding no statement runs as nothing, and a statement that
    // returns rows is stepped once, as `sqlite3.Connection.execute` of
    // CPython 3.11 to 3.14 runs them.
    for text in [
        "",
        " \n ",
        ";",
        ";;",
        "-- x",
        "/* CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts)",
        "SELECT 1",
        ";SELECT 1",
        "VALUES (1), (2)",
        "SELECT 1 UNION ALL SELECT abs(-9223372036854775807 - 1)",
    ] {
        assert!(make_again(&fresh(), text).is_ok(), "{text:?}");
    }
    let e = make_again(&fresh(), "SELECT abs(-9223372036854775807 - 1)").unwrap_err();
    assert_eq!(sqlite_text(&e), "integer overflow");
}

#[test]
fn a_text_not_utf8_is_worded_as_sqlite3_words_it() {
    // `sqlite3` writes each byte past ASCII as U+FFFD, a valid UTF-8
    // sequence (here `İ`, C4 B0) included: read from CPython 3.11, 3.13
    // and 3.14.
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, body_fts TEXT, scopes_fts TEXT); \
         INSERT INTO memories VALUES (1, 'alpha', CAST(X'C4B0786FFF' AS TEXT)); \
         {BUILD_DEFINITION}; INSERT INTO memories_fts(memories_fts) VALUES ('rebuild');"
    ))
    .unwrap();
    let (fts, _) = fts_integrity(&conn).unwrap();
    assert_eq!(
        fts.as_deref(),
        Some(
            "the index could not be read: Could not decode to UTF-8 column 'scopes_fts' \
             with text '\u{fffd}\u{fffd}xo\u{fffd}'"
        )
    );
}

#[test]
fn the_store_path_is_spelled_as_pathlib_spells_it() {
    // `str(PurePosixPath(d) / 'memory.sqlite')` and the same under
    // `PureWindowsPath`, read from CPython 3.13.
    for (directory, want) in [
        ("/tmp/x/./y//", "/tmp/x/y/memory.sqlite"),
        (".", "memory.sqlite"),
        ("", "memory.sqlite"),
        ("./a/", "a/memory.sqlite"),
        ("//srv/x", "//srv/x/memory.sqlite"),
        ("///a", "/a/memory.sqlite"),
        ("/", "/memory.sqlite"),
        ("//", "//memory.sqlite"),
        ("a//", "a/memory.sqlite"),
    ] {
        assert_eq!(
            store_path(Path::new(directory), Flavour::Posix),
            PathBuf::from(want),
            "{directory:?}"
        );
    }
    for (directory, want) in [
        ("C:", "C:memory.sqlite"),
        ("C:/x/./", "C:\\x\\memory.sqlite"),
        ("\\\\srv\\sh", "\\\\srv\\sh\\memory.sqlite"),
        (".", "memory.sqlite"),
        ("", "memory.sqlite"),
        ("C:\\c:", "C:\\c:\\memory.sqlite"),
        ("c:x:", "c:x:\\memory.sqlite"),
        ("./ \\C:\\", " \\C:\\memory.sqlite"),
        ("\\\\?\\C:\\x\\c:/", "\\\\?\\C:\\x\\c:\\memory.sqlite"),
        ("//a", "\\\\a\\memory.sqlite\\"),
        ("//x.y/", "\\\\x.y\\memory.sqlite\\"),
        ("//a/b", "\\\\a\\b\\memory.sqlite"),
        ("\\\\?\\UNC\\a", "\\\\?\\UNC\\a\\memory.sqlite\\"),
        ("//./c:", "\\\\.\\c:memory.sqlite"),
        ("a:b", "a:b\\memory.sqlite"),
        ("./a:b", ".\\a:b\\memory.sqlite"),
        ("x\\", "x\\memory.sqlite"),
    ] {
        assert_eq!(
            store_path(Path::new(directory), Flavour::Windows),
            PathBuf::from(want),
            "{directory:?}"
        );
    }
    let check = doctor_check(
        Some(Path::new("/tmp/x/./y//")),
        Some(report(&[], None)),
        |_| Found::File,
        |_| false,
        |_| Err(Unopened::DoesNotOpen),
    )
    .unwrap();
    let summary: String = check
        .summary
        .iter()
        .map(|&c| char::from_u32(c).unwrap())
        .collect();
    assert!(
        summary.starts_with("/tmp/x/y/memory.sqlite's search index"),
        "{summary}"
    );
}
