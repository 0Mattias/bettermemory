//! Hostile input to the membership model over the native store: ten
//! thousand puts in one batch, a hundred batches joined one inside
//! another (and joined past the binding's limit on a two MiB stack,
//! answered RecursionError), five thousand declared ids across batches and forty thousand
//! repeats of one, a log of a hundred thousand rows read row by row (a
//! reader that stops at the first costs the same over ten thousand and a
//! hundred thousand; one that reads them all grows linearly), and
//! payloads and scopes nested past the decoder's depth: no panic, and
//! the times within the growth bounds. Each timed part reads or writes
//! the database file, so it is timed by the wall clock. The lazy read's
//! flat memory is counted, not timed: the bytes this thread holds on the
//! heap are counted by the allocator, and a read to the end of a log of
//! a hundred thousand rows holds no more at its peak than one of a
//! thousand (SQLite's own pages are its own allocator's, a cache of fixed
//! size). POSIX only, as the store fixtures are.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
mod timing;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ops::ControlFlow;

use bettermemory_core::membership::queries::ScopeReader;
use bettermemory_core::membership::shared_heal::MembershipLog;
use bettermemory_core::membership::{Error, MembershipStore};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::membership_binding::{MembershipBinding, JOINED_LIMIT};
use bettermemory_core::store::write::WriteError;
use bettermemory_core::unicode::cps;
use common::opened;
use common::rows::Counting;
use common::written;
use membership_model::{class, created, model, Model, Opened};
use serde_json::json;

/// The system allocator, counting the bytes the asking thread holds and
/// the most it held since its peak was last reset.
struct Held;

thread_local! {
    static NOW: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn held(delta: isize) {
    // `try_with`: a thread past its locals' teardown is not counted.
    let _ = NOW.try_with(|now| {
        now.set(now.get() + delta);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now.get())));
    });
}

fn signed(n: usize) -> isize {
    isize::try_from(n).unwrap_or(isize::MAX)
}

// SAFETY: every call is passed to `System` unchanged; the counts are
// thread-local `Cell`s with const initialisers and no destructor, so
// counting never allocates.
unsafe impl GlobalAlloc for Held {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            held(signed(layout.size()));
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(ptr, layout) };
        held(-signed(layout.size()));
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { System.realloc(ptr, layout, size) };
        if !p.is_null() {
            held(signed(size) - signed(layout.size()));
        }
        p
    }
}

#[global_allocator]
static HELD: Held = Held;

/// What `work` answers, and the most bytes this thread held on the heap
/// while it ran beyond what it held when it began.
fn peak_of<T>(work: impl FnOnce() -> T) -> (T, isize) {
    let start = NOW.with(Cell::get);
    PEAK.with(|peak| peak.set(start));
    let out = work();
    (out, PEAK.with(Cell::get) - start)
}

fn setup(name: &str) -> (Opened, MembershipBinding, Model) {
    let (at, store) = created(&json!({"engine_version": opened::ENGINE}), name);
    let binding = MembershipBinding::new(store, Box::new(Counting::at("2001-02-03T04:05:06Z", 0)));
    let m = model(&binding, written::instant("2005-06-07T08:09:10Z"));
    (at, binding, m)
}

fn remote(i: usize) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::str("project"), PyValue::str("P001")),
        (
            PyValue::str("remote_key"),
            PyValue::str(&format!("r{i:06}")),
        ),
    ])
}

fn count(b: &MembershipBinding, sql: &str) -> i64 {
    b.with_connection(|c| c.query_row(sql, [], |r| r.get(0)))
        .expect("count")
}

#[test]
fn ten_thousand_puts_in_one_batch_commit_together() {
    let (at, b, mut m) = setup("robust-puts");
    let before = written::last_seq(&at.file);
    let n = m
        .call(|m| {
            for i in 0..10_000 {
                m.put("project_remote", &remote(i))?;
            }
            Ok(m.rows().len())
        })
        .expect("batch");
    assert_eq!(n, 10_000);
    assert_eq!(written::last_seq(&at.file), before + 10_000);
    assert_eq!(count(&b, "SELECT count(*) FROM project_remotes"), 10_000);
    let state = std::cell::RefCell::new((m, 10_000));
    let batch_of = |size: usize| {
        let mut state = state.borrow_mut();
        let (m, next) = &mut *state;
        let from = *next;
        *next += size;
        timing::wall(|| {
            m.call(|m| {
                for i in from..from + size {
                    m.put("project_remote", &remote(i))?;
                }
                Ok(())
            })
            .expect("batch")
        })
    };
    timing::grows_within(
        "puts in one batch",
        timing::TENFOLD,
        &mut || batch_of(100),
        &mut || batch_of(1_000),
    );
}

#[test]
fn a_hundred_batches_joined_one_inside_another_commit_once() {
    fn nest(b: &MembershipBinding, m: &mut Model, depth: usize) -> Result<(), Error<WriteError>> {
        if depth == 0 {
            return m.call(|m| m.put("project_remote", &remote(0)).map(|_| ()));
        }
        b.batch(&mut || nest(b, m, depth - 1))
    }
    let (at, b, mut m) = setup("robust-nested");
    let before = written::last_seq(&at.file);
    nest(&b, &mut m, 100).expect("nested");
    assert_eq!(written::last_seq(&at.file), before + 1);
    assert!(!b.in_batch());
}

/// Batches joined past `JOINED_LIMIT` on a thread with a two MiB stack,
/// in a debug build as in a release one: the joined batch past the limit
/// raises RecursionError, every batch around it rolls back, and the stack
/// does not overflow (the reference raises RecursionError at its
/// recursion limit, which a caller catches).
#[test]
fn batches_joined_past_the_limit_raise_recursion_error_without_overflowing() {
    fn nest(b: &MembershipBinding, m: &mut Model, depth: usize) -> Result<(), Error<WriteError>> {
        if depth == 0 {
            return m.call(|m| m.put("project_remote", &remote(0)).map(|_| ()));
        }
        b.batch(&mut || nest(b, m, depth - 1))
    }
    let outcome = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(|| {
            let (at, b, mut m) = setup("robust-nested-limit");
            let before = written::last_seq(&at.file);
            // The outermost batch and JOINED_LIMIT joined ones commit.
            nest(&b, &mut m, JOINED_LIMIT + 1).expect("at the limit");
            assert_eq!(written::last_seq(&at.file), before + 1);
            let past = nest(&b, &mut m, JOINED_LIMIT + 2).map_err(|e| class(&e));
            assert_eq!(past, Err("RecursionError".to_owned()));
            let far = nest(&b, &mut m, 10 * JOINED_LIMIT).map_err(|e| class(&e));
            assert_eq!(far, Err("RecursionError".to_owned()));
            assert_eq!(written::last_seq(&at.file), before + 1);
            assert!(!b.in_batch());
            // The binding is usable after the refusal.
            nest(&b, &mut m, 3).expect("again");
            assert_eq!(written::last_seq(&at.file), before + 2);
        })
        .expect("spawn")
        .join();
    assert!(outcome.is_ok(), "the nested batches panicked");
}

fn memories(b: &MembershipBinding, n: usize) {
    b.with_connection(|c| {
        c.execute(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < ? - 1) \
             INSERT INTO memories(id, created, updated, confidence, body, scopes_text, \
             scopes_json, provenance, source) SELECT printf('M%05d', i), 't', 't', 'high', \
             'b', 's', json_array('s' || i), 'p', 's' FROM n",
            [i64::try_from(n).expect("n")],
        )
    })
    .expect("memories");
}

fn ids(n: usize) -> Vec<PyStr> {
    (0..n).map(|i| cps(&format!("M{i:05}"))).collect()
}

#[test]
fn five_thousand_declared_ids_read_in_linear_time() {
    let (_at, b, _m) = setup("robust-scopes");
    memories(&b, 5_000);
    let all = ids(5_000);
    let got = b.declared_scopes(&all).expect("scopes");
    assert_eq!(got.len(), 5_000);
    assert_eq!(got[&cps("M04321")], vec![cps("s4321")]);
    let repeats = vec![cps("M00007"); 40_000];
    assert_eq!(b.declared_scopes(&repeats).expect("repeats").len(), 1);
    let read = |n: usize| {
        let asked = &all[..n];
        timing::wall(|| b.declared_scopes(asked).expect("scopes"))
    };
    timing::grows_within(
        "declared_scopes",
        timing::TENFOLD,
        &mut || read(500),
        &mut || read(5_000),
    );
}

#[test]
fn scopes_nested_past_the_decoder_and_long_ids_answer_without_a_panic() {
    let (_at, b, _m) = setup("robust-scopes-deep");
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let wide = format!(
        "[{}]",
        (0..100_000)
            .map(|i| format!("\"s{i}\""))
            .collect::<Vec<_>>()
            .join(",")
    );
    let long = "L".repeat(1 << 20);
    b.with_connection(|c| {
        for (id, scopes) in [("D", deep.as_str()), ("W", wide.as_str()), (long.as_str(), "[1]")] {
            c.execute(
                "INSERT INTO memories(id, created, updated, confidence, body, scopes_text, \
                 scopes_json, provenance, source) VALUES (?, 't', 't', 'high', 'b', 's', ?, 'p', 's')",
                [id, scopes],
            )
            .expect("memory");
        }
    });
    let got = b
        .declared_scopes(&[cps("D")])
        .map_err(|e| class(&Error::Store(e)));
    assert_eq!(got.map(|_| ()), Err("RecursionError".to_owned()));
    let wide = b.declared_scopes(&[cps("W")]).expect("wide");
    assert_eq!(wide[&cps("W")].len(), 100_000);
    let long = b.declared_scopes(&[cps(&long)]).expect("long");
    assert_eq!(long.len(), 1);
}

/// `n` rows of `kind` naming `checkout` put into the log directly (the
/// reads check no signature).
fn log_rows(b: &MembershipBinding, kind: &str, payload: &str, n: usize) {
    b.with_connection(|c| {
        c.execute(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < ? - 1) \
             INSERT INTO log(ts, session, kind, payload, prev_mac, mac) \
             SELECT 't', NULL, ?, replace(?, '#', i), 'p', 'm' FROM n",
            rusqlite::params![i64::try_from(n).expect("n"), kind, payload],
        )
    })
    .expect("log rows");
}

#[test]
fn a_reader_that_stops_at_the_first_row_reads_no_further() {
    let (_a, small, m) = setup("robust-log-stop-small");
    let (_b, large, _) = setup("robust-log-stop-large");
    let declared = r#"{"checkout": "K1", "principal": "p"}"#;
    let registered = r#"{"checkout": "K1", "rule": "join:T"}"#;
    for (b, n) in [(&small, 20_000), (&large, 200_000)] {
        log_rows(b, "resolution_joined", declared, 1);
        log_rows(b, "checkout_registered", registered, n);
    }
    assert!(!m.joined_silently_by_token(&cps("K1")).expect("K1"));
    let first = |b: &MembershipBinding| {
        let mut seen = 0;
        let read = b.membership_log_each(
            Some(&["checkout_registered"]),
            Some(&cps("K1")),
            &mut |_| {
                seen += 1;
                ControlFlow::Break(())
            },
        );
        assert!(matches!(read, Some(Ok(()))));
        assert_eq!(seen, 1);
    };
    // One kind is read through the log's kind index in log order, so the
    // statement stops where its reader stops; a binding that read the
    // rows whole first would take ten times as long over the larger log.
    timing::grows_within(
        "a reader that stops at the first row",
        2,
        &mut || timing::wall(|| first(&small)),
        &mut || timing::wall(|| first(&large)),
    );
}

#[test]
fn a_hundred_thousand_retired_rows_are_read_in_linear_time() {
    let (_a, small, s) = setup("robust-log-all-small");
    let (_b, large, l) = setup("robust-log-all-large");
    let retired = r#"{"checkout": "A#", "into": "A0"}"#;
    log_rows(&small, "checkout_retired", retired, 10_000);
    log_rows(&large, "checkout_retired", retired, 100_000);
    assert_eq!(l.folded(&cps("A0")).expect("folded").len(), 99_999);
    let read = |m: &Model| timing::wall(|| m.folded(&cps("A0")).expect("folded"));
    timing::grows_within(
        "_folded over the log",
        timing::TENFOLD,
        &mut || read(&s),
        &mut || read(&l),
    );
}

#[test]
fn a_payload_nested_past_the_decoder_raises_from_every_reader() {
    let (_at, b, mut m) = setup("robust-log-deep");
    m.call(|m| {
        m.mint_project(&cps("alpha"), &cps("r"), None, None, None, false, false)
            .map(|_| ())
    })
    .expect("mint");
    let deep = format!(
        "{{\"checkout\": \"K1\", \"into\": {}{}}}",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    log_rows(&b, "checkout_retired", &deep, 1);
    let got = m.folded(&cps("K1")).map_err(|e| class(&e));
    assert_eq!(got.map(|_| ()), Err("RecursionError".to_owned()));
    let deep = format!(
        "{{\"checkout\": \"K1\", \"note\": {}{}}}",
        "{\"a\":".repeat(20_000),
        "}".repeat(20_000)
    );
    log_rows(&b, "checkout_registered", &deep, 1);
    let got = m
        .joined_silently_by_token(&cps("K1"))
        .map_err(|e| class(&e));
    // SQLite's JSON reader refuses the row as nested too deep, so no row
    // names K1 there and none is read.
    assert_eq!(got, Ok(false));
}

#[test]
fn a_lazy_read_to_the_end_holds_one_row_at_a_time() {
    // The proxy for flat memory: the bytes this thread holds at the
    // read's peak, counted by the allocator. Each row is handed on and
    // dropped before the one after the next is fetched, so the peak is the
    // same over a hundred thousand rows as over a thousand; the eager read
    // holds every row at once.
    let (_a, small, s) = setup("robust-log-flat-small");
    let (_b, large, l) = setup("robust-log-flat-large");
    let pad = "x".repeat(200);
    let registered = format!(r#"{{"checkout": "K1", "rule": "join:T", "pad": "{pad}"}}"#);
    for (b, n) in [(&small, 1_000), (&large, 100_000)] {
        log_rows(b, "checkout_registered", &registered, n);
    }
    let lazy = |b: &MembershipBinding| {
        let mut seen = 0usize;
        let read = b.membership_log_each(Some(&["checkout_registered"]), None, &mut |row| {
            seen += 1;
            drop(row);
            ControlFlow::Continue(())
        });
        assert!(matches!(read, Some(Ok(()))));
        seen
    };
    let model = |m: &Model| m.joined_silently_by_token(&cps("K1")).expect("K1");
    // Once each first, so nothing a first read alone holds is counted.
    let _ = (lazy(&small), lazy(&large), model(&s), model(&l));
    let (seen_small, lazy_small) = peak_of(|| lazy(&small));
    let (seen_large, lazy_large) = peak_of(|| lazy(&large));
    assert_eq!((seen_small, seen_large), (1_000, 100_000));
    let (joined_small, model_small) = peak_of(|| model(&s));
    let (joined_large, model_large) = peak_of(|| model(&l));
    assert!(joined_small && joined_large);
    let (whole, eager) = peak_of(|| {
        large
            .membership_log(Some(&["checkout_registered"]), None)
            .expect("the log")
            .len()
    });
    assert_eq!(whole, 100_000);
    assert!(
        eager > 100_000 * 200,
        "the count misses the rows: the eager read peaked at {eager} bytes"
    );
    for (what, few, many) in [
        ("membership_log_each", lazy_small, lazy_large),
        ("_joined_silently_by_token", model_small, model_large),
    ] {
        assert!(
            many <= few + 4_096 && many < 64 * 1_024,
            "{what} peaked at {many} bytes over 100,000 rows, {few} over 1,000"
        );
    }
}
