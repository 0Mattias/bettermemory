//! Hostile input to `handler_log`: a long log read backward through a
//! real connection with a raise at its end (a payload that is not UTF-8,
//! read last), in time linear in the log; a scan that stops at the first
//! row reads no further, in time that does not grow with the log; a step
//! that fails raises before the row read ahead of it is handed over; an
//! interrupt before a session read's first row reads it again without the
//! index hint; a long field list recorded. No panic in debug or release.

mod common;
mod timing;

use std::collections::{BTreeSet, HashMap};
use std::ops::ControlFlow;
use std::time::Duration;

use bettermemory_core::event_hook::HookScope;
use bettermemory_core::event_recorder::RecorderWarning;
use bettermemory_core::handler_log::{EventsBackward, HostLog};
use bettermemory_core::identity::Published;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::exception::StoreException;
use bettermemory_core::use_tokens::{scan_settled_use_events, UseLog, UseTokenError};
use common::handler_log::{recorder, Sink};
use common::session::cps;
use rusqlite::Connection;

/// A log of `n` `use` rows of session `proc`, each naming `m<i>`, and a
/// first row (read last) whose payload is not UTF-8.
fn store(n: usize) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE log (seq INTEGER PRIMARY KEY, ts TEXT NOT NULL, session TEXT, \
         kind TEXT NOT NULL, payload TEXT NOT NULL, prev_mac TEXT NOT NULL, \
         mac TEXT NOT NULL); BEGIN; \
         INSERT INTO log (ts, kind, payload, prev_mac, mac) \
         VALUES ('2026-01-01T00:00:00Z', 'use', CAST(X'7bff7d' AS TEXT), 'p', 'm')",
    )
    .unwrap();
    for i in 0..n {
        conn.execute(
            "INSERT INTO log (ts, session, kind, payload, prev_mac, mac) \
             VALUES ('2026-01-01T00:00:01Z', 'proc', 'use', ?, 'p', 'm')",
            [format!("{{\"ids\":[\"m{i}\"]}}")],
        )
        .unwrap();
    }
    conn.execute_batch("COMMIT").unwrap();
    conn
}

fn quiet(_: RecorderWarning<'_>) -> Result<(), StoreException> {
    Ok(())
}

/// The log scanned through the keyless connection with one token pending
/// since `oldest`, and then every row read through the same log.
fn scan(conn: &Connection, oldest: f64) -> (Result<BTreeSet<Vec<u32>>, UseTokenError>, usize) {
    let mut rec = recorder(
        Sink {
            keyless: true,
            ..Sink::default()
        },
        true,
        vec![],
        vec![],
    );
    let scope = HookScope::new();
    let published = Published::default();
    let mut warn = quiet;
    let mut log = HostLog {
        recorder: &mut rec,
        scope: &scope,
        published: &published,
        warn: &mut warn,
        keyless: Some(conn as &dyn EventsBackward),
    };
    let pending = HashMap::from([(cps("m0"), oldest)]);
    let allowed = BTreeSet::from([cps("proc")]);
    let got = scan_settled_use_events(&mut log, &allowed, &pending, oldest);
    let mut rows = 0;
    log.events_backward(&mut |_| {
        rows += 1;
        ControlFlow::Continue(())
    });
    (got, rows)
}

fn timed(n: usize) -> Duration {
    let conn = store(n);
    timing::once(|| {
        let (got, rows) = scan(&conn, 0.0);
        let Err(UseTokenError::Store(e)) = got else {
            panic!("{got:?}")
        };
        assert_eq!(e.exception.class, "OperationalError");
        assert_eq!(rows, n + 1);
    })
}

#[test]
fn a_long_log_with_a_raise_at_its_end_reads_in_linear_time() {
    timing::grows_within(
        "backward",
        timing::TENFOLD,
        &mut || timed(10_000),
        &mut || timed(100_000),
    );
}

/// A scan whose oldest pending token is newer than every row: it stops at
/// the first row read, so the raise at the log's end is never met.
fn stopped(conn: &Connection) -> Duration {
    let scope = HookScope::new();
    let published = Published::default();
    let mut warn = quiet;
    let mut rec = recorder(
        Sink {
            keyless: true,
            ..Sink::default()
        },
        true,
        vec![],
        vec![],
    );
    let mut log = HostLog {
        recorder: &mut rec,
        scope: &scope,
        published: &published,
        warn: &mut warn,
        keyless: Some(conn as &dyn EventsBackward),
    };
    let pending = HashMap::from([(cps("m0"), 2e9)]);
    let allowed = BTreeSet::from([cps("proc")]);
    timing::once(|| {
        let got = scan_settled_use_events(&mut log, &allowed, &pending, 2e9);
        assert_eq!(got, Ok(BTreeSet::new()));
    })
}

#[test]
fn a_scan_that_stops_at_the_first_row_reads_no_further() {
    // A hundred times the log, and the time does not grow: a read that
    // takes every row before the scan sees the first grows a hundredfold.
    let small = store(1_000);
    let large = store(100_000);
    timing::grows_within("stopped", 2, &mut || stopped(&small), &mut || {
        stopped(&large)
    });
}

#[test]
fn a_long_field_list_is_recorded_whole() {
    let mut rec = recorder(Sink::default(), true, vec![], vec![]);
    let scope = HookScope::new();
    let published = Published::default();
    let mut warn = quiet;
    let mut log = HostLog {
        recorder: &mut rec,
        scope: &scope,
        published: &published,
        warn: &mut warn,
        keyless: None,
    };
    let fields: Vec<(PyValue, PyValue)> = (0..100_000i128)
        .map(|i| (PyValue::str(&format!("f{i}")), PyValue::int(i)))
        .collect();
    log.record("use", fields).unwrap();
    let w = rec.store.w.borrow();
    assert_eq!(w.len(), 1);
    assert_eq!(w[0][0], "use");
    // session, actor, best_effort, attempts, the fields, worktree_root.
    assert_eq!(w[0][1].as_array().unwrap().len(), 100_005);
}

/// A log whose step to seq 1 fails: a view over three `use` rows of
/// session `proc` naming `m0` (seq 1 to 3, stamped 1970-01-01T00:00:0<seq>Z)
/// whose `ts` of seq 1 is `json('{')`, so stepping to that row raises
/// OperationalError "malformed JSON".
fn failing_step() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t (seq INTEGER PRIMARY KEY, ts TEXT, session TEXT, kind TEXT, \
         payload TEXT, prev_mac TEXT, mac TEXT); \
         INSERT INTO t VALUES (1, '1970-01-01T00:00:01Z', 'proc', 'use', '{', 'p', 'm'); \
         INSERT INTO t VALUES (2, '1970-01-01T00:00:02Z', 'proc', 'use', \
         '{\"ids\":[\"m0\"]}', 'p', 'm'); \
         INSERT INTO t VALUES (3, '1970-01-01T00:00:03Z', 'proc', 'use', \
         '{\"ids\":[\"m0\"]}', 'p', 'm'); \
         CREATE VIEW log AS SELECT seq, \
         CASE WHEN seq = 1 THEN json(payload) ELSE ts END AS ts, \
         session, kind, payload, prev_mac, mac FROM t;",
    )
    .unwrap();
    conn
}

#[test]
fn a_failed_step_raises_before_the_row_read_ahead_of_it() {
    use bettermemory_core::store::event_reads::visit_events_backward;
    // The reference's sqlite3 cursor reads one row ahead: the `next` that
    // would hand over seq 2 steps to seq 1 first, and that step raises, so
    // `iter_events_backward` yields seq 3 and then raises.
    let conn = failing_step();
    for stop_at in [usize::MAX, 2] {
        let mut seen = Vec::new();
        let error = visit_events_backward(&conn, &mut |event| {
            seen.push(event.get("ts").cloned());
            if seen.len() == stop_at {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .expect("the step to seq 1 raises");
        assert_eq!(
            seen,
            vec![Some(PyValue::Str(cps("1970-01-01T00:00:03Z")))],
            "{stop_at}"
        );
        assert_eq!(error.class(), "OperationalError");
    }
    // A scan that would stop at seq 2 (older than the oldest pending
    // token) meets the raise, as `_scan_settled_use_events` does, so no
    // later row of the turn is written.
    let (got, rows) = scan(&conn, 2.5);
    let Err(UseTokenError::Store(e)) = got else {
        panic!("{got:?}")
    };
    assert_eq!(e.exception.class, "OperationalError");
    assert_eq!(rows, 2);
}

/// A log with index `log_by_session` holding `skipped` rows of session
/// `proc` and kind `other`, then two `use` rows of `proc`: the hinted
/// read's first step walks the `other` rows before it reaches a `use` one.
fn long_first_step(skipped: usize) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE log (seq INTEGER PRIMARY KEY, ts TEXT NOT NULL, session TEXT, \
         kind TEXT NOT NULL, payload TEXT NOT NULL, prev_mac TEXT NOT NULL, \
         mac TEXT NOT NULL); CREATE INDEX log_by_session ON log(session, seq); BEGIN;",
    )
    .unwrap();
    let rows = std::iter::repeat_n("other", skipped).chain(["use", "use"]);
    for kind in rows {
        conn.execute(
            "INSERT INTO log (ts, session, kind, payload, prev_mac, mac) \
             VALUES ('2026-01-01T00:00:01Z', 'proc', ?, '{\"ids\":[\"m0\"]}', 'p', 'm')",
            [kind],
        )
        .unwrap();
    }
    conn.execute_batch("COMMIT").unwrap();
    conn
}

#[test]
fn an_interrupt_before_the_first_row_reads_again_without_the_hint() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    use bettermemory_core::store::event_reads::session_events_of_kinds;
    // The reference's `execute` prepares and steps to the first row inside
    // `try ... except sqlite3.OperationalError`, so an interrupt anywhere
    // up to the first row is retried without the hint and both rows come
    // back. Only the step from the first row to the second, after
    // `execute` returned, raises with nothing handed over.
    const SKIPPED: usize = 200;
    let mut conn = long_first_step(SKIPPED);
    let kinds = vec![cps("use")];
    let (mut retried, mut none_then_raise, mut one_then_raise) = (0, 0, 0);
    for k in 1usize.. {
        let calls = Arc::new(AtomicUsize::new(0));
        let fired = Arc::new(AtomicBool::new(false));
        let (c, f) = (calls.clone(), fired.clone());
        conn.progress_handler(
            1,
            Some(move || {
                let hit = c.fetch_add(1, Ordering::Relaxed) + 1 == k;
                if hit {
                    f.store(true, Ordering::Relaxed);
                }
                hit
            }),
        )
        .unwrap();
        let read = session_events_of_kinds(&conn, &cps("proc"), &kinds, None, &|_| None);
        if !fired.load(Ordering::Relaxed) {
            assert_eq!((read.items.len(), read.error.is_none()), (2, true));
            break;
        }
        match (read.items.len(), &read.error) {
            (2, None) => retried += 1,
            (0, Some(e)) if e.class() == "OperationalError" => none_then_raise += 1,
            (1, Some(e)) if e.class() == "OperationalError" => one_then_raise += 1,
            (n, e) => panic!("k={k}: {n} rows, {e:?}"),
        }
    }
    conn.progress_handler(1, None::<fn() -> bool>).unwrap();
    // The first step walks every `other` row, each several ticks long: an
    // interrupt in any of them is read again.
    assert!(retried > SKIPPED, "{retried}");
    // The step to the second row is short and never retried.
    assert!(
        none_then_raise > 0 && none_then_raise < SKIPPED,
        "{none_then_raise}"
    );
    assert!(one_then_raise > 0, "{one_then_raise}");
}
