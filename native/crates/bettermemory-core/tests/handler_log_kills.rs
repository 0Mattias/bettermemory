//! Cases a plausible wrong `handler_log` fails: a state row's failure
//! swallowed, a measurement row's sink failure raised, a declaration's or
//! a capture's raise on a measurement row dropped, a row written after a
//! failed `use` row, a read error dropped mid-scan, a locked read not
//! classified retryable, the keyless connection not read, a `show` or a
//! `conflict_verdict` row's raise dropped, a `ValueError` subclass passed
//! through by class, a SQLite message read lossily kept as its text.

mod common;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use bettermemory_core::conflicts::ConflictCandidate;
use bettermemory_core::event_hook::HookScope;
use bettermemory_core::event_recorder::{EventSink, PyException, Recorder, RecorderWarning};
use bettermemory_core::handler_conflicts::{memory_conflicts, Args, Deps};
use bettermemory_core::handler_log::{
    read_error, recorder_failure, EventsBackward, HostLog, NOT_PORTED, VALUE_ERRORS,
};
use bettermemory_core::identity::Published;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::SessionState;
use bettermemory_core::store::event_reads::EventReadError;
use bettermemory_core::store::exception::{ExceptionFamily, StoreException};
use bettermemory_core::store::StoreError;
use bettermemory_core::tool_handlers::{Failure, SqliteFailure};
use bettermemory_core::use_tokens::{
    advance_turn, emit_expired_use_tokens, scan_settled_use_events, UseLog, UseTokenError,
};
use common::conflicts_queue::enc;
use common::handler_conflicts::Stub;
use common::handler_log::{self as hl, recorder, store_error, Sink};
use common::session::{cps, Fx};
use serde_json::{json, Value};

type Warned = Rc<RefCell<Vec<PyStr>>>;

fn logger(
    warned: &Warned,
    raises: bool,
) -> impl FnMut(RecorderWarning<'_>) -> Result<(), StoreException> {
    let warned = Rc::clone(warned);
    move |w: RecorderWarning<'_>| {
        warned.borrow_mut().push(w.message());
        if raises {
            return Err(store_error("runtime"));
        }
        Ok(())
    }
}

fn fx(now: f64) -> Fx {
    Fx {
        now,
        n: 0,
        reads: 0,
        draws: 0,
    }
}

fn failing(kind: &str, error: &str) -> Sink {
    Sink {
        fail: HashMap::from([(kind.to_owned(), error.to_owned())]),
        ..Sink::default()
    }
}

/// A state with `a` ready for the auto-commit at 1,000 s and nothing
/// expired: the next `advance_turn` records only the auto `use` row.
fn ready(f: &mut Fx) -> SessionState {
    let st = SessionState::new(f);
    f.now = 0.0;
    st.lock().issue_use_tokens(&[cps("a")], f);
    for _ in 0..3 {
        st.lock().advance_turn(f);
    }
    f.now = 1000.0;
    st
}

fn kinds(sink: &Sink) -> Vec<String> {
    sink.w
        .borrow()
        .iter()
        .map(|c| c[0].as_str().unwrap().to_owned())
        .collect()
}

fn with_log<S: EventSink + EventsBackward, T>(
    rec: &mut Recorder<S>,
    warned: &Warned,
    raises: bool,
    keyless: Option<&dyn EventsBackward>,
    body: impl FnOnce(&mut dyn UseLog) -> T,
) -> T {
    let scope = HookScope::new();
    let published = Published::default();
    let mut warn = logger(warned, raises);
    let mut log = HostLog {
        recorder: rec,
        scope: &scope,
        published: &published,
        warn: &mut warn,
        keyless,
    };
    body(&mut log)
}

#[derive(Debug)]
struct Handle;

#[test]
fn a_state_row_failure_is_raised_as_the_same_exception() {
    let mut f = fx(0.0);
    let st = ready(&mut f);
    let fault = StoreException::new(
        PyException {
            class: "OperationalError".into(),
            message: cps(hl::LOCKED),
        },
        ExceptionFamily::Operational,
    )
    .with_handle(Arc::new(Handle));
    let mut sink = failing("use", "locked");
    sink.fault = Some(fault.clone());
    let w = Rc::clone(&sink.w);
    let mut rec = recorder(sink, true, vec![], vec![]);
    let warned = Warned::default();
    let got = with_log(&mut rec, &warned, false, None, |log| {
        advance_turn(&st, log, None, &mut f)
    });
    let Err(UseTokenError::Store(e)) = got else {
        panic!("{got:?}")
    };
    assert!(e.is_same(&fault));
    assert_eq!(UseTokenError::Store(e.clone()).name(), "OperationalError");
    assert_eq!(UseTokenError::Store(e).message(), hl::LOCKED);
    assert_eq!(w.borrow().len(), 1);
    assert_eq!(warned.borrow().len(), 1);
}

#[test]
fn a_measurement_row_sink_failure_is_warned_and_swallowed() {
    let mut f = fx(5000.0);
    let st = SessionState::new(&mut f);
    let sink = failing("use_token_expired", "locked");
    let mut rec = recorder(sink, true, vec![], vec![]);
    let warned = Warned::default();
    let tok = bettermemory_core::session::PendingUseToken {
        token: "t".into(),
        memory_id: cps("x"),
        issued_at: 1000.0,
        issued_at_turn: 0,
    };
    let got = with_log(&mut rec, &warned, false, None, |log| {
        emit_expired_use_tokens(&st.lock(), log, std::slice::from_ref(&tok), &mut f)
    });
    assert_eq!(got, Ok(()));
    assert_eq!(
        warned.borrow()[0],
        cps("event use_token_expired not recorded: database is locked")
    );
    // The warning handler's own raise is not swallowed.
    let got = with_log(&mut rec, &warned, true, None, |log| {
        emit_expired_use_tokens(&st.lock(), log, &[tok], &mut f)
    });
    assert!(matches!(got, Err(UseTokenError::Store(e)) if e.exception.class == "RuntimeError"));
}

#[test]
fn a_declaration_or_capture_raise_on_use_token_expired_is_raised() {
    for (decl, cap) in [(vec![1], vec![]), (vec![], vec![1])] {
        let mut f = fx(5000.0);
        let st = SessionState::new(&mut f);
        let mut rec = recorder(Sink::default(), true, decl, cap);
        let tok = bettermemory_core::session::PendingUseToken {
            token: "t".into(),
            memory_id: cps("x"),
            issued_at: 1000.0,
            issued_at_turn: 0,
        };
        let got = with_log(&mut rec, &Warned::default(), false, None, |log| {
            emit_expired_use_tokens(&st.lock(), log, &[tok], &mut f)
        });
        assert!(
            matches!(&got, Err(UseTokenError::Store(e)) if e.exception.class == "RuntimeError")
        );
        assert!(rec.store.w.borrow().is_empty());
    }
}

/// `memory_admin(action="conflicts", scan=True)` over an empty store.
fn conflicts(rec: &mut Recorder<Sink>, st: &SessionState, f: &mut Fx) -> Result<PyValue, Failure> {
    let args = Args {
        scan: true,
        ..Args::default()
    };
    conflicts_on(rec, st, f, &mut Stub::default(), args)
}

/// `memory_admin(action="conflicts", ...)` over `stub`.
fn conflicts_on(
    rec: &mut Recorder<Sink>,
    st: &SessionState,
    f: &mut Fx,
    stub: &mut Stub,
    args: Args<'_>,
) -> Result<PyValue, Failure> {
    let now = bettermemory_core::datetime::parse_event_ts(&cps("2026-01-01T00:00:00Z")).unwrap();
    let mut clock = || now;
    let mut warns = |_: &str| {};
    with_log(rec, &Warned::default(), false, None, |log| {
        let deps = Deps {
            state: st,
            fx: f,
            log,
            utcnow: &mut clock,
            warn: &mut warns,
        };
        memory_conflicts(deps, stub, args)
    })
}

#[test]
fn a_declaration_or_capture_raise_on_conflict_scan_is_raised() {
    for (decl, cap) in [(vec![1], vec![]), (vec![], vec![1])] {
        let mut f = fx(0.0);
        let st = SessionState::new(&mut f);
        let mut rec = recorder(Sink::default(), true, decl, cap);
        let got = conflicts(&mut rec, &st, &mut f);
        assert_eq!(got, Err(Failure::Other(cps("RuntimeError"))));
    }
    // Its sink failure is a measurement row's: swallowed.
    let mut f = fx(0.0);
    let st = SessionState::new(&mut f);
    let mut rec = recorder(failing("conflict_scan", "locked"), true, vec![], vec![]);
    assert!(conflicts(&mut rec, &st, &mut f).is_ok());
    assert_eq!(kinds(&rec.store), ["conflict_scan"]);
}

#[test]
fn nothing_is_written_after_a_failed_use_row() {
    let mut f = fx(0.0);
    let st = ready(&mut f);
    let mut rec = recorder(failing("use", "locked"), true, vec![], vec![]);
    let got = conflicts(&mut rec, &st, &mut f);
    assert_eq!(
        got,
        Err(Failure::Sqlite(SqliteFailure {
            code: Some(5),
            text: cps(hl::LOCKED),
        }))
    );
    assert_eq!(kinds(&rec.store), ["use"]);
}

fn use_row(ts: &str, id: &str) -> PyValue {
    hl::pyv(&json!({"ts": ts, "kind": "use", "session": "proc", "ids": [id]}))
}

fn scan(
    rec: &mut Recorder<Sink>,
    keyless: Option<&dyn EventsBackward>,
) -> Result<BTreeSet<PyStr>, UseTokenError> {
    let pending = HashMap::from([(cps("a"), 1000.0), (cps("b"), 1000.0)]);
    let allowed = BTreeSet::from([cps("proc")]);
    with_log(rec, &Warned::default(), false, keyless, |log| {
        scan_settled_use_events(log, &allowed, &pending, 1000.0)
    })
}

#[test]
fn a_read_error_mid_scan_is_raised_after_the_rows_before_it() {
    let mut sink = Sink {
        rows: vec![use_row("1970-01-01T00:25:00Z", "a")],
        rerr: Some("locked".into()),
        ..Sink::default()
    };
    sink.rows.push(use_row("1970-01-01T00:25:00Z", "b"));
    let mut rec = recorder(sink, true, vec![], vec![]);
    let got = scan(&mut rec, None);
    let Err(UseTokenError::Store(e)) = got else {
        panic!("{got:?}")
    };
    assert_eq!(e.exception.class, "OperationalError");
    assert_eq!(e.sqlite_code, Some(5));
    // A scan that stops before the raise never meets it.
    rec.store.rows = vec![use_row("1970-01-01T00:15:00Z", "a")];
    assert_eq!(scan(&mut rec, None), Ok(BTreeSet::new()));
}

#[test]
fn a_locked_or_full_read_is_a_retryable_refusal() {
    for (name, code) in [("locked", "store_busy"), ("full", "store_full")] {
        let e = read_error(hl::read_error(name));
        assert_eq!(e.family, ExceptionFamily::Operational);
        let t = hl::tool(e);
        assert_eq!(t["class"], "RetryableRefusal", "{name}");
        assert_eq!(t["code"], code);
    }
    // Through the store's own error too.
    let EventReadError::Sqlite(x) = hl::read_error("locked") else {
        unreachable!()
    };
    let e = read_error(EventReadError::Store(StoreError::Sqlite(x)));
    assert_eq!(hl::tool(e)["class"], "RetryableRefusal");
    // A text that is not UTF-8 is an OperationalError that is not retried.
    let e = read_error(EventReadError::Store(StoreError::NotUtf8 {
        table: "log",
        column: "payload",
    }));
    assert_eq!(e.exception.class, "OperationalError");
    assert_eq!(hl::tool(e), json!({"raise": "OperationalError"}));
    // A non-sqlite class passes by its class.
    let e = read_error(EventReadError::Raised("TypeError"));
    assert_eq!(recorder_failure(e), Failure::Other(cps("TypeError")));
}

#[test]
fn a_value_error_is_refused_with_its_text() {
    let t = hl::tool(store_error("value"));
    assert_eq!(t["class"], "RefusedError");
    assert_eq!(t["text"], hl::REFUSED);
}

#[test]
fn the_keyless_sink_reads_the_separate_connection() {
    let other = Sink {
        rows: vec![use_row("1970-01-01T00:25:00Z", "a")],
        ..Sink::default()
    };
    let reads = Rc::clone(&other.reads);
    let keyless = Sink {
        keyless: true,
        ..Sink::default()
    };
    let mut rec = recorder(keyless, true, vec![], vec![]);
    assert_eq!(scan(&mut rec, Some(&other)), Ok(BTreeSet::from([cps("a")])));
    assert_eq!(reads.get(), 1);
    // A sink that holds a connection is read, not the separate one.
    let mut rec = recorder(Sink::default(), true, vec![], vec![]);
    assert_eq!(scan(&mut rec, Some(&other)), Ok(BTreeSet::new()));
    assert_eq!(reads.get(), 1);
    // Neither: the read declines.
    let keyless = Sink {
        keyless: true,
        ..Sink::default()
    };
    let mut rec = recorder(keyless, true, vec![], vec![]);
    let got = scan(&mut rec, None);
    assert!(matches!(got, Err(UseTokenError::Store(e)) if e.exception.class == NOT_PORTED));
}

#[test]
fn a_keyword_that_is_not_a_str_is_a_type_error() {
    let mut rec = recorder(Sink::default(), true, vec![], vec![]);
    let got = with_log(&mut rec, &Warned::default(), false, None, |log| {
        log.record("search", vec![(PyValue::int(1), PyValue::None)])
    });
    assert_eq!(got.unwrap_err().exception.class, "TypeError");
    assert!(rec.store.w.borrow().is_empty());
}

#[test]
fn the_golden_runner_compares_what_it_claims() {
    // A case whose sink is told to fail reports the failure in `w`.
    let case: Value =
        json!({"on": true, "fail": {"search": "locked"}, "s": [{"do": ["search", 1]}]});
    let out = hl::run(&case);
    assert_eq!(out[0]["w"][0][2], "locked");
    assert_eq!(out[0]["raise"], "OperationalError");
    assert_eq!(out[0]["tool"]["code"], "store_busy");
}

const A: &str = "01JF8ZQ0000000000000000001";
const B: &str = "01JF8ZQ0000000000000000002";

/// A pending pair `cf-1` of `A` and `B`, each holding `links`.
fn pair(links: Value) -> Stub {
    let c = ConflictCandidate {
        id: cps("cf-1"),
        a_id: cps(A),
        b_id: cps(B),
        summary_a: cps("sa"),
        summary_b: cps("sb"),
        similarity: 0.8,
        method: cps("jaccard"),
        detector: cps("polarity"),
        created: cps("c0"),
        status: cps("pending"),
        verdict_ts: None,
        note: None,
        verdict_hash_a: None,
        verdict_hash_b: None,
    };
    let spec = json!({
        "m": [{"i": A, "b": "one", "l": links[0]}, {"i": B, "b": "two", "l": links[1]}],
        "rows": [enc(&c.to_dict())],
    });
    Stub::of(&spec, "2024-03-01T12:00:00+00:00")
}

fn links_of(stub: &Stub, id: &str) -> Value {
    let id = cps(id);
    stub.links_value()
        .into_iter()
        .find(|(i, _)| *i == id)
        .expect("a memory")
        .1
}

#[test]
fn a_raise_on_either_conflict_verdict_row_is_raised_after_its_link_work() {
    let linked = json!([[["contradicts", B, null]], [["contradicts", A, null]]]);
    for (verdict, links) in [("compatible", linked), ("contradiction", json!([[], []]))] {
        for (decl, cap) in [(vec![1], vec![]), (vec![], vec![1])] {
            let mut f = fx(0.0);
            let st = SessionState::new(&mut f);
            let mut rec = recorder(Sink::default(), true, decl, cap);
            let mut stub = pair(links.clone());
            let (id, v) = (cps("cf-1"), cps(verdict));
            let args = Args {
                resolve: Some(&id),
                verdict: Some(&v),
                ..Args::default()
            };
            let got = conflicts_on(&mut rec, &st, &mut f, &mut stub, args);
            assert_eq!(got, Err(Failure::Other(cps("RuntimeError"))), "{verdict}");
            // The link work ran before the row, as the reference's does.
            let a = links_of(&stub, A);
            match verdict {
                "compatible" => assert_eq!(a, json!([]), "{verdict}"),
                _ => assert_eq!(a.as_array().map(Vec::len), Some(1), "{verdict}"),
            }
        }
        // `conflict_verdict` is a measurement row: its sink's failure is
        // warned and swallowed.
        let mut f = fx(0.0);
        let st = SessionState::new(&mut f);
        let mut rec = recorder(failing("conflict_verdict", "locked"), true, vec![], vec![]);
        let mut stub = pair(links.clone());
        let (id, v) = (cps("cf-1"), cps(verdict));
        let args = Args {
            resolve: Some(&id),
            verdict: Some(&v),
            ..Args::default()
        };
        assert!(conflicts_on(&mut rec, &st, &mut f, &mut stub, args).is_ok());
        assert_eq!(kinds(&rec.store), ["conflict_verdict"]);
    }
}

#[cfg(unix)]
#[test]
fn a_failed_show_row_is_raised_and_no_reply_is_made() {
    use bettermemory_core::fsdata::Flavour;
    let header = json!({
        "clock": ["2026-03-04T05:06:07+00:00", "2026-03-04T05:06:08+00:00"],
        "stale_days": 30,
        "sid": "sess_fixture"
    });
    let mut case = json!({
        "m": {
            "id": A,
            "created": "2026-01-02T03:04:05Z",
            "updated": "2026-01-02T03:04:05Z",
            "scopes": ["global"],
            "confidence": "medium",
            "source": "explicit-statement",
            "body": "The deploy runs on Fridays.",
            "last_verified_at": "2026-03-01T00:00:00Z"
        },
        "shows": [A],
        "trust": ["local", null]
    });
    let (o, w, _) = common::handler_show::run(&header, &case, Flavour::Posix);
    assert!(o[0].get("raise").is_none(), "{o:?}");
    case["fail"] = json!("show");
    let (o, w_failed, _) = common::handler_show::run(&header, &case, Flavour::Posix);
    assert_eq!(o, [json!({"raise": "OperationalError"})]);
    assert_eq!(w_failed.len(), 1);
    assert_eq!(w_failed[0][0], "show");
    assert_eq!(w.len(), 1);
}

#[test]
fn every_value_error_subclass_is_refused_with_its_text() {
    for class in VALUE_ERRORS {
        let e = StoreException::from(PyException {
            class: class.into(),
            message: cps("t"),
        });
        assert_eq!(
            recorder_failure(e.clone()),
            Failure::Value(cps("t")),
            "{class}"
        );
        assert_eq!(UseTokenError::Store(e).name(), class);
    }
    for class in [
        "UnicodeEncodeError",
        "StoreVersionError",
        "StoreRefusedError",
        "LaterStoreError",
        "UnknownFieldsError",
        "ControlTokenError",
        "RestoreLockedError",
        "RestoreRunningError",
        "PolicyRefusal",
    ] {
        assert!(VALUE_ERRORS.contains(&class), "{class}");
    }
    // A class that is not one passes through by its class.
    for class in ["RuntimeError", "KeyError", "TypeError", "IntegrityError"] {
        let e = StoreException::from(PyException {
            class: class.into(),
            message: cps("t"),
        });
        assert_eq!(recorder_failure(e), Failure::Other(cps(class)), "{class}");
    }
}

#[test]
fn a_sqlite_message_read_lossily_is_declined() {
    // The reference decodes SQLite's message strictly: bytes that are not
    // UTF-8 raise UnicodeDecodeError ("'utf-8' codec can't decode byte
    // 0xaf in position 39: invalid start byte"), a RefusedError at the
    // tool. rusqlite has replaced them with U+FFFD, so the port declines.
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE log (seq INTEGER PRIMARY KEY, ts TEXT NOT NULL, session TEXT, \
         kind TEXT NOT NULL, payload TEXT NOT NULL, prev_mac TEXT NOT NULL, \
         mac TEXT NOT NULL); PRAGMA writable_schema = ON; \
         UPDATE sqlite_master SET sql = sql || CAST(X'20af' AS TEXT) WHERE name = 'log'; \
         PRAGMA writable_schema = OFF;",
    )
    .unwrap();
    let version: i64 = conn
        .query_row("PRAGMA schema_version", [], |r| r.get(0))
        .unwrap();
    conn.execute_batch(&format!("PRAGMA schema_version = {}", version + 1))
        .unwrap();
    let mut seen = 0;
    let error = bettermemory_core::store::event_reads::visit_events_backward(&conn, &mut |_| {
        seen += 1;
        std::ops::ControlFlow::Continue(())
    })
    .expect("a malformed schema");
    assert_eq!(seen, 0);
    let EventReadError::Sqlite(rusqlite::Error::SqliteFailure(_, Some(m))) = &error else {
        panic!("{error:?}")
    };
    assert!(m.contains('\u{FFFD}'), "{m}");
    let e = read_error(error);
    assert_eq!(e.exception.class, NOT_PORTED);
    assert_eq!(e.sqlite_code, None);
    // A message that holds U+FFFD itself is declined the same way; one
    // that holds none keeps its class and text.
    for (msg, class) in [
        ("near \"\u{FFFD}\"", NOT_PORTED),
        ("malformed", "DatabaseError"),
    ] {
        let e = read_error(EventReadError::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(11),
            Some(msg.to_owned()),
        )));
        assert_eq!(e.exception.class, class, "{msg}");
    }
}

#[test]
fn a_scan_that_stops_reads_no_row_after_its_stop() {
    let mut sink = Sink {
        rows: vec![use_row("1970-01-01T00:15:00Z", "a")],
        rerr: Some("locked".into()),
        ..Sink::default()
    };
    sink.rows.push(use_row("1970-01-01T00:25:00Z", "b"));
    let mut rec = recorder(sink, true, vec![], vec![]);
    let mut seen = 0;
    with_log(&mut rec, &Warned::default(), false, None, |log| {
        log.events_backward(&mut |row| {
            assert!(row.is_ok());
            seen += 1;
            std::ops::ControlFlow::Break(())
        })
    });
    assert_eq!(seen, 1);
}
