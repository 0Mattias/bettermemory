//! Hostile input for `membership_migrate::Run`: 100,000 records and
//! 100,000 log rows read in time linear in their number, counts at the
//! bounds of `i64` declined rather than wrapped, and payloads nested
//! 10,000 deep, and views a corrupt store holds. A nested payload is a
//! no-crash check: its outcome is the class the reference raises under
//! CPython 3.13 (OperationalError from SQLite's `json_extract` for a
//! `memory_put` or `verify` row, RecursionError from `json.loads` for a
//! `membership_migrated` row), not a pinned answer; a release whose
//! `json.loads` reads that depth answers `{}` for the last, and the port
//! keeps its own nesting limit there (T3). A view whose `seen_order` is a
//! REAL past `i64` or whose value is a blob is declined (the store's
//! membership rows refuse or decline it) where the reference reads it.
//! POSIX only, as the fixture's stores are.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
#[path = "common/migrate_run.rs"]
mod migrate_run;
mod timing;

use bettermemory_core::membership::Error;
use bettermemory_core::membership_migrate::{Decision, Record};
use bettermemory_core::session::OrderedMap;
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::unicode::cps;
use common::jsonl;
use common::rows::Replay;
use common::written;
use membership_model::{class, created, Shared};
use migrate_run::{open, MigrateRun, COUNTED};
use serde_json::json;

struct Fixture {
    _at: membership_model::Opened,
    clocks: Shared,
    binding: MembershipBinding,
    run: MigrateRun,
}

fn fixture(name: &str) -> Fixture {
    let header = jsonl("membership_migrate_run.jsonl").remove(0);
    let now = written::instant(header["now"].as_str().expect("now"));
    let (at, store) = created(&header, name);
    let clocks = Shared::new();
    let binding = MembershipBinding::new(store, Box::new(clocks.clone()));
    let run = open(&binding, now);
    Fixture {
        _at: at,
        clocks,
        binding,
        run,
    }
}

impl Fixture {
    fn sql(&self, statement: &str) {
        self.binding
            .with_connection(|c| c.execute_batch(statement))
            .expect("sql");
    }

    /// `n` rows of `select` (over `i` from 0) inserted into `into`.
    fn many(&self, n: usize, into: &str, select: &str) {
        self.sql(&format!(
            "DELETE FROM {}; WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n \
             WHERE i < {}) INSERT INTO {into} SELECT {select} FROM n;",
            into.split('(').next().expect("a table"),
            n - 1
        ));
    }

    fn records(&self, n: usize) {
        self.many(
            n,
            "memories(id, created, updated, confidence, body, scopes_text, scopes_json, \
             provenance, source, origin_json, verified_head, verified_commits_json)",
            "printf('M%06d', i), 'c', 'u', 'high', 'b', 's', '[]', 'p', 's', \
             json_object('worktree_root', '/r' || (i % 50)), printf('%08x', i), \
             json_array(printf('%08x', i + 1))",
        );
    }

    fn log(&self, n: usize, kind: &str, payload: &str) {
        self.many(
            n,
            "log(seq, ts, session, kind, payload, prev_mac, mac)",
            &format!("i + 1, 't', NULL, '{kind}', {payload}, 'p', 'm'"),
        );
    }
}

#[test]
fn a_hundred_thousand_records_read_in_linear_time() {
    let f = fixture("robust-records");
    let timed = |n: usize| {
        f.records(n);
        timing::once(|| {
            let mut records = f.run.unhomed().unwrap_or_else(|_| panic!("unhomed"));
            assert_eq!(records.len(), n);
            f.run
                .evidence(&mut records)
                .unwrap_or_else(|_| panic!("evidence"));
        })
    };
    timing::grows_within(
        "unhomed and evidence: 10,000 and 100,000 records",
        timing::TENFOLD,
        &mut || timed(10_000),
        &mut || timed(100_000),
    );
}

#[test]
fn a_hundred_thousand_log_rows_read_in_linear_time() {
    let f = fixture("robust-log");
    let moves = |n: usize| {
        f.log(
            n,
            "memory_put",
            "json_object('memory', json_object('id', 'A' || (i % 100), 'origin', \
             json_object('worktree_root', '/r' || (i % 3))))",
        );
        timing::once(|| {
            let m = f.run.moves().unwrap_or_else(|_| panic!("moves"));
            assert_eq!(m.len(), 3);
        })
    };
    timing::grows_within(
        "moves: 10,000 and 100,000 memory_put rows",
        timing::TENFOLD,
        &mut || moves(10_000),
        &mut || moves(100_000),
    );
    let prior = |n: usize| {
        f.log(
            n,
            "membership_migrated",
            "json_object('machine', 'M1', 'roots', json_array(json_object('path', '/p' || i)))",
        );
        timing::once(|| {
            let p = f.run.prior().unwrap_or_else(|_| panic!("prior"));
            assert_eq!(p.len(), n);
        })
    };
    timing::grows_within(
        "prior: 10,000 and 100,000 membership_migrated rows",
        timing::TENFOLD,
        &mut || prior(10_000),
        &mut || prior(100_000),
    );
}

#[test]
fn counts_at_the_bounds_of_i64_are_declined() {
    let mut f = fixture("robust-bounds");
    let mut before = OrderedMap::default();
    for t in ["memories", "tombstones", "episodes"] {
        before.insert(cps(t), String::new());
    }
    let mut counts = OrderedMap::default();
    for t in COUNTED {
        counts.insert(cps(t), 0);
    }
    counts.insert(cps("projects"), i64::MIN);
    let declined = f.run.totals(&before, &counts, 0);
    assert!(matches!(&declined, Err(e) if class(e) == "NotPorted"));
    counts.insert(cps("projects"), i64::MAX);
    let t = f.run.totals(&before, &counts, i64::MIN);
    assert!(
        matches!(&t, Err(e) if class(e) == "NotPorted"),
        "0 - MIN is past i64"
    );
    let t = f.run.totals(&before, &counts, 0);
    assert_eq!(t.ok().map(|t| t.projects), Some(-i64::MAX));

    f.run.homed.insert(cps("memories"), i64::MAX);
    *f.clocks.0.borrow_mut() = Replay::of(&json!({
        "log_clock": ["2001-02-03T05:00:00Z", "2001-02-03T05:00:01Z"],
        "wall_clock": [], "minted": []
    }));
    let rec = Record::new(
        cps("M1"),
        cps("memory"),
        cps("memories"),
        None,
        vec![],
        vec![],
    );
    let homed = f.run.home(&rec, &cps("P1"), None, &cps("live"));
    assert!(matches!(&homed, Err(e) if class(e) == "NotPorted"));

    let mut d = Decision::new(cps("/r"), cps("live"), cps("global"), None, cps("x"));
    d.recorded = i64::MIN;
    d.held.insert(cps("K1"), i64::MAX);
    f.run.decided.insert(cps("/r"), d);
    let report = f
        .run
        .root_report(&cps("/r"))
        .unwrap_or_else(|_| panic!("report"));
    assert_eq!((report.recorded, report.held[0].1), (i64::MIN, i64::MAX));

    f.sql(
        "INSERT INTO projects(id, name, folder, boundary, minted) VALUES ('P1', 'a', 0, 0, 'm');
         INSERT INTO checkouts(id, project, machine, kind, token_status, registered)
           VALUES ('K1', 'P1', 'M1', 'primary', 'written', 'r'),
                  ('K2', 'P1', 'M1', 'primary', 'written', 'r');
         INSERT INTO checkout_views(checkout, machine, path, first_seen, last_seen, seen_order)
           VALUES ('K1', 'M1', '/b', 'f', 'l', 9223372036854775807),
                  ('K2', 'M1', '/b', 'f', 'l', -9223372036854775808);",
    );
    let k = f
        .run
        .known_view(&cps("/b"))
        .unwrap_or_else(|_| panic!("view"));
    assert_eq!(k.map(|k| k.id), Some(cps("K1")));
}

fn nested(depth: usize) -> String {
    format!("'{}1{}'", "[".repeat(depth), "]".repeat(depth))
}

#[test]
fn payloads_nested_ten_thousand_deep_raise_a_class_and_never_crash() {
    let f = fixture("robust-nested");
    let deep = nested(10_000);
    f.records(3);
    f.log(
        1,
        "memory_put",
        &format!("'{{\"memory\": ' || {deep} || '}}'"),
    );
    let moved = f.run.moves();
    assert!(matches!(&moved, Err(Error::Raised(r)) if r.class == "OperationalError"));
    f.log(1, "verify", &format!("'{{\"id\": ' || {deep} || '}}'"));
    let mut records = f.run.unhomed().unwrap_or_else(|_| panic!("unhomed"));
    let checked = f.run.evidence(&mut records);
    assert!(matches!(&checked, Err(Error::Raised(r)) if r.class == "OperationalError"));
    f.log(
        1,
        "membership_migrated",
        &format!("'{{\"machine\": \"M1\", \"roots\": ' || {deep} || '}}'"),
    );
    let prior = f.run.prior();
    assert!(matches!(&prior, Err(Error::Raised(r)) if r.class == "RecursionError"));
}

/// Values the reference's own writes never produce, in a view. The
/// reference reads a REAL `seen_order` past `i64` (`1e20`, or a text
/// SQLite stores as one) and a blob `seen_order` `b'5'` with `int()` and
/// answers K1; a blob checkout id it looks up as `"b'K1'"` and raises
/// KeyError. The port declines all four, as the store's membership rows
/// (an earlier unit) refuse a `seen_order` past `i64` (`Refused`) and
/// decline bytes (`NotPorted`): a decline, never another checkout.
#[test]
fn a_corrupt_views_seen_order_is_declined() {
    let mut f = fixture("robust-corrupt-views");
    f.sql(
        "INSERT INTO projects(id, name, folder, boundary, minted) VALUES ('P1', 'a', 0, 0, 'm');
         INSERT INTO checkouts(id, project, machine, kind, token_status, registered)
           VALUES ('K1', 'P1', 'M1', 'primary', 'written', 'r'),
                  ('K2', 'P1', 'M1', 'primary', 'written', 'r');
         INSERT INTO checkout_views(checkout, machine, path, first_seen, last_seen, seen_order)
           VALUES ('K1', 'M1', '/r', 'f', 'l', 1e20),
                  ('K2', 'M1', '/r', 'f', 'l', 3);",
    );
    let mut classes = vec![];
    let mut read = |f: &mut Fixture, path: &str| {
        let got = f.run.known_view(&cps(path));
        classes.push(got.as_ref().err().map_or_else(|| "an answer".into(), class));
    };
    read(&mut f, "/r");
    f.sql("UPDATE checkout_views SET seen_order = '99999999999999999999' WHERE seen_order > 3;");
    read(&mut f, "/r");
    f.sql(
        "DELETE FROM checkout_views;
         INSERT INTO checkout_views(checkout, machine, path, first_seen, last_seen, seen_order)
           VALUES ('K1', 'M1', '/x', 'f', 'l', X'35'), ('K2', 'M1', '/x', 'f', 'l', 3);",
    );
    read(&mut f, "/x");
    f.sql("UPDATE checkout_views SET checkout = X'4b31', seen_order = 5 WHERE checkout = 'K1';");
    read(&mut f, "/x");
    assert_eq!(
        classes,
        [
            "Refused",
            "Refused",
            "native:not_ported",
            "native:not_ported"
        ]
    );
}
