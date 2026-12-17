//! Cases a plausible wrong port of `machine.check_import_fork` fails: the
//! store read for a record that carries no id, the record looked up
//! before the store's id (a store with no id answering None for its own
//! record), a token drawn where nothing forks, the carried id compared
//! loosely (case, a surrogate dropped), a row of another kind that names
//! the record taken for the store's own write, a record id matched as a
//! prefix, a session or the wrong source written to the `store_forked`
//! row, the old id still answering a fork after the reissue, and the
//! check inside a transaction blind to that transaction's writes or
//! drawing before it decides. POSIX only, as the store fixture is.
//! Each answer was read from the reference (`machine.py` 389-403,
//! `store_membership.py`) under CPython 3.13.

#![cfg(unix)]

mod common;

use std::io;
use std::path::Path;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::log::Key;
use bettermemory_core::machine::fork::{check_import_fork, check_import_fork_in, Forked};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::create::{self, Provider};
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use bettermemory_core::store::write::WriteError;
use bettermemory_core::unicode;
use common::created::{fixed, fixture};
use common::opened;
use common::rows::Counting;
use common::stores::scratch;

const STAMP: &str = "2001-02-03T06:00:00.000001Z";

fn fresh(name: &str) -> (common::stores::Scratch, WritableStore) {
    let dir = scratch(name);
    let c = dir.0.join("c");
    create::create(&c, &c.join("keys"), &mut fixed(&fixture())).expect("create");
    let store = open(&c);
    (dir, store)
}

fn open(c: &Path) -> WritableStore {
    open_for_writing(
        &c.join("memory.sqlite"),
        &c.join("keys"),
        &opened::engine_provider(),
    )
    .expect("open")
}

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn cps(t: &str) -> PyStr {
    unicode::cps(t)
}

/// `Counting`, with the tokens a fork may draw and how many it drew.
struct Drawn {
    inner: Counting,
    tokens: Vec<String>,
    draws: usize,
}

impl Provider for Drawn {
    fn store_id(&mut self) -> io::Result<String> {
        self.inner.store_id()
    }
    fn key(&mut self) -> io::Result<Key> {
        self.inner.key()
    }
    fn membership_store_id(&mut self) -> io::Result<String> {
        self.draws += 1;
        if self.tokens.is_empty() {
            return Err(io::Error::other("an unscripted token"));
        }
        Ok(self.tokens.remove(0))
    }
    fn now(&mut self) -> io::Result<DateTime> {
        self.inner.now()
    }
    fn engine_version(&self) -> String {
        self.inner.engine_version()
    }
    fn ulid(&mut self) -> io::Result<String> {
        self.inner.ulid()
    }
}

fn drawn(tokens: &[&str]) -> Drawn {
    Drawn {
        inner: Counting::at(STAMP, 0),
        tokens: tokens.iter().map(|t| (*t).to_owned()).collect(),
        draws: 0,
    }
}

fn texts(store: &WritableStore, sql: &str) -> Vec<String> {
    let conn = store.connection();
    let mut st = conn.prepare(sql).expect("prepare");
    let rows = st.query_map([], |r| r.get(0)).expect("rows");
    rows.collect::<rusqlite::Result<_>>().expect("texts")
}

fn own_id(store: &WritableStore) -> String {
    texts(
        store,
        "SELECT value FROM meta WHERE key = 'membership_store_id'",
    )
    .pop()
    .expect("a membership store id")
}

fn forks(store: &WritableStore) -> usize {
    texts(store, "SELECT kind FROM log WHERE kind = 'store_forked'").len()
}

fn home(record: &str) -> Vec<(PyValue, PyValue)> {
    vec![
        (s("record_id"), s(record)),
        (s("kind"), s("memory")),
        (s("project"), s("global")),
        (s("checkout"), PyValue::None),
        (s("rule"), s("fallback")),
        (s("decided"), s("t")),
    ]
}

/// A log row of `kind` whose payload names `record`, put in directly.
fn log_row(store: &WritableStore, kind: &str, record: &str) {
    store
        .connection()
        .execute(
            "INSERT INTO log(ts, session, kind, payload, prev_mac, mac) \
             VALUES ('t', 's', ?, ?, 'p', 'm')",
            [kind, &format!("{{\"id\":\"{record}\",\"n\":1}}")],
        )
        .expect("log row");
}

fn drop_id(store: &WritableStore) {
    store
        .connection()
        .execute("DELETE FROM meta WHERE key = 'membership_store_id'", [])
        .expect("meta");
}

fn is_runtime_error(e: &WriteError) -> bool {
    matches!(
        e,
        WriteError::Refused {
            class: "RuntimeError",
            ..
        }
    )
}

/// The fork's ids, without what the reissue committed.
fn check(
    store: &mut WritableStore,
    p: &mut Drawn,
    carried: Option<&str>,
    record: &str,
    source: &str,
) -> Result<Option<Forked>, WriteError> {
    let carried = carried.map(cps);
    Ok(check_import_fork(store, p, carried.as_deref(), record, source)?.map(|(ids, _)| ids))
}

#[test]
fn a_record_that_carries_no_id_is_answered_without_reading_the_store() {
    let (_d, mut store) = fresh("machine-fork-kill-none");
    let mut p = drawn(&[]);
    drop_id(&store);
    assert_eq!(
        check(&mut store, &mut p, None, "R1", "f").expect("none"),
        None
    );
    // Any carried id, the empty one too, reads the store's.
    for carried in ["", "x"] {
        let e = check(&mut store, &mut p, Some(carried), "R1", "f").expect_err("no id");
        assert!(is_runtime_error(&e), "{e:?}");
    }
    assert_eq!(p.draws, 0);
    assert_eq!(forks(&store), 0);
}

#[test]
fn the_stores_id_is_read_before_the_record_is_looked_up() {
    let (_d, mut store) = fresh("machine-fork-kill-order");
    let mut p = drawn(&[]);
    store
        .put_membership(&mut p, &cps("home"), &home("R1"), None)
        .expect("home");
    drop_id(&store);
    // The record is this store's own, and still the missing id raises.
    let e = check(&mut store, &mut p, Some("x"), "R1", "f").expect_err("no id");
    assert!(is_runtime_error(&e), "{e:?}");
}

#[test]
fn nothing_is_drawn_or_written_where_nothing_forks() {
    let (_d, mut store) = fresh("machine-fork-kill-quiet");
    let mut p = drawn(&[]);
    let own = own_id(&store);
    store
        .put_membership(&mut p, &cps("home"), &home("R1"), None)
        .expect("home");
    let upper = own.to_uppercase();
    let longer = format!("{own} ");
    for (carried, record) in [
        (None, "R9"),
        (Some("0123456789abcdef0123456789abcdef"), "R9"),
        (Some(upper.as_str()), "R9"),
        (Some(longer.as_str()), "R9"),
        (Some(&own[..own.len() - 1]), "R9"),
        (Some(""), "R9"),
        (Some(own.as_str()), "R1"),
    ] {
        let got = check(&mut store, &mut p, carried, record, "f").expect("no fork");
        assert_eq!(got, None, "{carried:?} {record}");
    }
    assert_eq!(p.draws, 0);
    assert_eq!(forks(&store), 0);
    assert_eq!(own_id(&store), own);
}

#[test]
fn a_carried_id_with_a_lone_surrogate_equals_no_stored_id() {
    let (_d, mut store) = fresh("machine-fork-kill-surrogate");
    let mut p = drawn(&[]);
    let mut carried = cps(&own_id(&store));
    carried.push(0xDC00);
    let got = check_import_fork(&mut store, &mut p, Some(&carried), "R9", "f").expect("no fork");
    assert!(got.is_none());
    // The same id with the surrogate first, which a lossy conversion
    // would turn into U+FFFD or drop.
    carried.rotate_right(1);
    let got = check_import_fork(&mut store, &mut p, Some(&carried), "R9", "f").expect("no fork");
    assert!(got.is_none());
    assert_eq!(p.draws, 0);
}

#[test]
fn only_a_record_row_or_a_home_makes_a_record_the_stores_own() {
    let (_d, mut store) = fresh("machine-fork-kill-wrote");
    let mut p = drawn(&["a".repeat(32).as_str(), "b".repeat(32).as_str()]);
    let own = own_id(&store);
    for (kind, record) in [
        ("memory_put", "M2"),
        ("tombstone_put", "T2"),
        ("episode_put", "E2"),
    ] {
        log_row(&store, kind, record);
        let got = check(&mut store, &mut p, Some(&own), record, "f").expect("own");
        assert_eq!(got, None, "{kind}");
    }
    assert_eq!(p.draws, 0);
    // A row of another kind that names the record is not its write.
    log_row(&store, "review_put", "V2");
    let got = check(&mut store, &mut p, Some(&own), "V2", "f").expect("fork");
    assert_eq!(
        got,
        Some(Forked {
            old: own,
            new: "a".repeat(32)
        })
    );
    // A record id that begins a written one is another record.
    let got = check(&mut store, &mut p, Some(&"a".repeat(32)), "M", "f").expect("fork");
    assert_eq!(got.map(|ids| ids.new), Some("b".repeat(32)));
    assert_eq!(p.draws, 2);
}

#[test]
fn a_fork_takes_the_new_id_and_logs_the_record_and_source_with_no_session() {
    let (_d, mut store) = fresh("machine-fork-kill-row");
    let mut p = drawn(&["a".repeat(32).as_str()]);
    let own = own_id(&store);
    let got = check(&mut store, &mut p, Some(&own), "R9", "import.json").expect("fork");
    assert_eq!(
        got,
        Some(Forked {
            old: own.clone(),
            new: "a".repeat(32)
        })
    );
    assert_eq!(own_id(&store), "a".repeat(32));
    assert_eq!(
        texts(
            &store,
            "SELECT payload FROM log WHERE kind = 'store_forked'"
        ),
        [format!(
            "{{\"new_store\":\"{}\",\"old_store\":\"{own}\",\"record\":\"R9\",\"source\":\"import.json\"}}",
            "a".repeat(32)
        )]
    );
    let sessions: i64 = store
        .connection()
        .query_row(
            "SELECT count(*) FROM log WHERE kind = 'store_forked' AND session IS NULL",
            [],
            |r| r.get(0),
        )
        .expect("session");
    assert_eq!(sessions, 1);
    // The id the copy still carries is another store's from here on.
    let got = check(&mut store, &mut p, Some(&own), "R10", "import.json").expect("no fork");
    assert_eq!(got, None);
    assert_eq!(p.draws, 1);
    assert_eq!(forks(&store), 1);
}

#[test]
fn inside_a_transaction_the_check_sees_its_writes_and_draws_only_for_a_fork() {
    let (_d, mut store) = fresh("machine-fork-kill-tx");
    let mut q = Counting::at(STAMP, 0);
    let own = own_id(&store);
    let carried = cps(&own);
    let path = store.path().to_owned();
    let mut draws = 0usize;
    let (answers, _) = store
        .batch(&mut q, None, |tx| {
            let mut draw = || {
                draws += 1;
                Ok("c".repeat(32))
            };
            tx.put_membership(&cps("home"), &home("R1"), None)?;
            // The home this transaction wrote makes R1 the store's own.
            let own_record = check_import_fork_in(tx, &path, &mut draw, Some(&carried), "R1", "f")?;
            let none = check_import_fork_in(tx, &path, &mut draw, None, "R9", "f")?;
            let forked = check_import_fork_in(tx, &path, &mut draw, Some(&carried), "R9", "f")?;
            // The id this transaction wrote is the store's now.
            let after = check_import_fork_in(tx, &path, &mut draw, Some(&carried), "R8", "f")?;
            Ok::<_, WriteError>((own_record, none, forked, after))
        })
        .expect("batch");
    assert_eq!(answers.0, None);
    assert_eq!(answers.1, None);
    assert_eq!(
        answers.2,
        Some(Forked {
            old: own,
            new: "c".repeat(32)
        })
    );
    assert_eq!(answers.3, None);
    assert_eq!(draws, 1);
    assert_eq!(own_id(&store), "c".repeat(32));
    assert_eq!(forks(&store), 1);
}

#[test]
fn a_draw_that_fails_inside_a_transaction_writes_nothing() {
    let (_d, mut store) = fresh("machine-fork-kill-draw");
    let mut q = Counting::at(STAMP, 0);
    let own = own_id(&store);
    let carried = cps(&own);
    let path = store.path().to_owned();
    let (failed, _) = store
        .batch(&mut q, None, |tx| {
            let mut draw = || Err(io::Error::other("no entropy"));
            let failed =
                check_import_fork_in(tx, &path, &mut draw, Some(&carried), "R9", "f").is_err();
            Ok::<_, WriteError>(failed)
        })
        .expect("batch");
    assert!(failed);
    assert_eq!(own_id(&store), own);
    assert_eq!(forks(&store), 0);
}
