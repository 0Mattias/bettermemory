//! Cases a plausible wrong `capture_batch::store` fails: the last close
//! of a batch kept instead of the first, `>` in place of `>=` at the UTC
//! day's start and at the TTL, the day's start read in the caller's
//! offset, an empty token kept instead of minted, the ULID drawn after
//! the token, `record_relations`' `batch` not overridden, a repeated
//! member's pending ids appended or dropped, a later answer appended
//! instead of updating, a non-dict relations payload skipped, the expiry
//! checked before the close, a malformed token read against the log, a
//! stored token that is a strict prefix of the one asked taken as a
//! match, a member answered with no ids left out of the answers,
//! watermarks compared as text, a non-settled close counted, the bridge
//! asked for the write's harness session instead of the Stop's, the
//! window not an hour before the batch opened, a naive time refused
//! before a batch needs it, and the undo's ids deduplicated or its
//! hashes unsorted. Also the stated difference D2, the datetime reader's
//! D1 as the unit inherits it, and the local zone's `OSError` passed on.

mod capture_batch_store_support;

use bettermemory_core::capture_batch::store::{self as st, OpenArgs, StoreError};
use bettermemory_core::capture_batch::{
    CaptureBatchError, BATCH_CLOSED, BATCH_EXPIRED, JOINED_BY_BRIDGE, JOINED_BY_STOP_SESSION,
    TOKEN_UNKNOWN,
};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::json;
use bettermemory_core::log::LogRow;
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::unicode::cps;
use capture_batch_store_support::{log_row, FakeFx, FakeStore};

const T: &str = "2026-11-15T10:00:00.000Z";
const TOK: &str = "0123456789abcdef";

fn dt(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).unwrap()
}

fn fx() -> FakeFx {
    FakeFx::new(dt("2026-11-15T10:10:00+00:00"), 19_800)
}

fn open(seq: i64, ts: &str, batch: &str, token: &str, session: &str) -> LogRow {
    let p = format!(r#"{{"batch":"{batch}","token":"{token}","session_id":"{session}"}}"#);
    log_row(seq, ts, Some(session), "capture_open", &p)
}

fn close(seq: i64, batch: &str, session: &str, outcome: &str, watermark: &str) -> LogRow {
    let p = format!(
        r#"{{"batch":"{batch}","session_id":"{session}","outcome":"{outcome}","watermark":{watermark}}}"#
    );
    log_row(seq, T, Some(session), "capture_close", &p)
}

fn member(seq: i64, batch: &str, id: &str, hash: &str, pending: &str) -> LogRow {
    let p = format!(
        r#"{{"batch":"{batch}","memory_id":"{id}","body_hash":"{hash}","review":{{"pending":{pending}}}}}"#
    );
    log_row(seq, T, None, "capture_member", &p)
}

fn ids(list: &[&str]) -> Vec<PyStr> {
    list.iter().map(|s| cps(s)).collect()
}

fn batch_of(store: &mut FakeStore, n: usize) -> bettermemory_core::capture_batch::Batch {
    st::batches(store).unwrap().remove(n)
}

#[test]
fn a_second_close_of_a_batch_is_ignored() {
    let mut store = FakeStore::new(vec![
        open(1, T, "b1", TOK, "s1"),
        close(2, "b1", "s1", "settled", "5"),
        close(3, "b1", "s1", "failed", "9"),
    ]);
    let closes = st::closes(&mut store).unwrap();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].outcome, cps("settled"));
    assert_eq!(
        st::watermark(&mut store, &cps("s1")).unwrap(),
        PyValue::int(5)
    );
    let now = dt("2026-11-15T12:00:00+00:00");
    assert_eq!(
        st::daily_count(&mut store, &mut fx(), Some(&now)).unwrap(),
        1
    );
}

#[test]
fn the_day_starts_at_utc_midnight_inclusive() {
    let mut store = FakeStore::new(vec![
        open(1, "2026-11-15T00:00:00Z", "b1", TOK, "s1"),
        open(2, "2026-11-14T23:59:59.999999Z", "b2", TOK, "s1"),
        open(3, "2026-11-15T05:00:00+05:30", "b3", TOK, "s1"),
    ]);
    let now = dt("2026-11-15T10:00:00+00:00");
    assert_eq!(
        st::daily_count(&mut store, &mut fx(), Some(&now)).unwrap(),
        1
    );
    // 03:00 at +05:30 is 21:30 UTC on the 14th: the day is the 14th.
    let now = dt("2026-11-15T03:00:00+05:30");
    assert_eq!(
        st::daily_count(&mut store, &mut fx(), Some(&now)).unwrap(),
        3
    );
    // A naive now is the local zone's (+05:30 here).
    let now = dt("2026-11-15T05:29:00");
    assert_eq!(
        st::daily_count(&mut store, &mut fx(), Some(&now)).unwrap(),
        3
    );
}

#[test]
fn a_failed_close_frees_its_slot_but_another_outcome_does_not() {
    let mut store = FakeStore::new(vec![
        open(1, T, "b1", TOK, "s1"),
        close(2, "b1", "s1", "failed", "0"),
        open(3, T, "b2", TOK, "s1"),
        close(4, "b2", "s1", "interrupted", "0"),
    ]);
    assert_eq!(st::daily_count(&mut store, &mut fx(), None).unwrap(), 1);
}

#[test]
fn the_ttl_bound_is_closed() {
    let mut store = FakeStore::new(vec![open(1, T, "b1", TOK, "s1")]);
    let at = dt("2026-11-15T10:30:00+00:00");
    assert!(st::open_batches(&mut store, &mut fx(), Some(&at))
        .unwrap()
        .is_empty());
    let before = dt("2026-11-15T10:29:59.999999+00:00");
    assert_eq!(
        st::open_batches(&mut store, &mut fx(), Some(&before))
            .unwrap()
            .len(),
        1
    );
    let (b, why) = st::batch_for_token(&mut store, &mut fx(), &cps(TOK), Some(&at)).unwrap();
    assert!(b.is_none());
    assert_eq!(why, Some(BATCH_EXPIRED));
}

fn open_args<'a>(session: &'a [u32], token: Option<&'a [u32]>, n: &'a PyValue) -> OpenArgs<'a> {
    OpenArgs {
        session_id: session,
        transcript_bytes: n,
        offset: n,
        transcript_path: None,
        worktree_root: None,
        mode: &[],
        token,
        now: None,
    }
}

#[test]
fn an_empty_token_is_minted_and_the_ulid_is_drawn_first() {
    let n = PyValue::int(7);
    let session = cps("s1");
    let empty = cps("");
    let mut store = FakeStore::new(Vec::new());
    let mut f = fx();
    let b = st::open_batch(&mut store, &mut f, &open_args(&session, Some(&empty), &n)).unwrap();
    assert_eq!(b.token, cps("1111111111111111"));
    assert_eq!(b.batch, cps("01KCAPTURE0000000000000001"));
    assert_eq!(f.draws, [1, 1, 1]);
    assert_eq!(f.order, ["utcnow", "generate_ulid", "token_bytes"]);
    let given = cps("abc");
    let mut store = FakeStore::new(Vec::new());
    let mut f = fx();
    let b = st::open_batch(&mut store, &mut f, &open_args(&session, Some(&given), &n)).unwrap();
    assert_eq!(b.token, given);
    assert_eq!(f.draws, [1, 1, 0]);
    assert_eq!(f.order, ["utcnow", "generate_ulid"]);
    // An empty mode is written as given and reads back as the default.
    assert!(store.written[0].payload.contains(r#""mode":"""#));
    assert_eq!(b.mode, cps("checkpoint"));
}

#[test]
fn an_open_batch_for_the_session_refuses_a_second() {
    let n = PyValue::int(0);
    let session = cps("s1");
    let mut store = FakeStore::new(vec![open(1, T, "b1", TOK, "s1")]);
    let e = st::open_batch(&mut store, &mut fx(), &open_args(&session, None, &n)).unwrap_err();
    assert_eq!(
        e,
        StoreError::Batch(CaptureBatchError::BatchAlreadyOpen(
            "session s1 has an open capture".into()
        ))
    );
    assert!(store.written.is_empty());
}

#[test]
fn an_empty_session_is_written_then_refused() {
    let n = PyValue::int(0);
    let mut store = FakeStore::new(Vec::new());
    let e = st::open_batch(&mut store, &mut fx(), &open_args(&[], None, &n)).unwrap_err();
    assert_eq!(e, StoreError::Assertion);
    assert_eq!(store.written.len(), 1);
}

#[test]
fn an_int_argument_takes_a_bool_and_refuses_a_float() {
    let session = cps("s1");
    let yes = PyValue::Bool(true);
    let mut store = FakeStore::new(Vec::new());
    let b = st::open_batch(&mut store, &mut fx(), &open_args(&session, None, &yes)).unwrap();
    assert_eq!(b.offset, PyValue::int(1));
    let f = PyValue::Float(1.0);
    let mut store = FakeStore::new(Vec::new());
    let e = st::open_batch(&mut store, &mut fx(), &open_args(&session, None, &f)).unwrap_err();
    assert_eq!(e, PyError::TypeError.into());
}

#[test]
fn a_bad_outcome_reads_nothing_and_draws_no_clock() {
    let mut store = FakeStore::new(vec![open(1, T, "b1", TOK, "s1")]);
    let b = batch_of(&mut store, 0);
    store.reads = 0;
    let mut f = fx();
    let zero = PyValue::int(0);
    let e =
        st::close_batch(&mut store, &mut f, &b, &cps("Settled"), &zero, &zero, None).unwrap_err();
    assert_eq!(e.name(), "ValueError");
    assert_eq!(store.reads, 0);
    assert_eq!(f.draws, [0, 0, 0]);
}

#[test]
fn a_close_names_the_relations_left_pending() {
    let mut store = FakeStore::new(vec![
        open(1, T, "b1", TOK, "s1"),
        member(2, "b1", "m1", "h1", r#"["a","b"]"#),
        log_row(
            3,
            T,
            None,
            "capture_relations",
            r#"{"batch":"b1","answers":{"m1":{"a":"x"}}}"#,
        ),
    ]);
    let b = batch_of(&mut store, 0);
    let zero = PyValue::int(0);
    let c = st::close_batch(
        &mut store,
        &mut fx(),
        &b,
        &cps("settled"),
        &zero,
        &zero,
        None,
    )
    .unwrap();
    assert_eq!(c.relations_pending, vec![(cps("m1"), ids(&["b"]))]);
    assert_eq!(c.closed_at, dt("2026-11-15T10:10:00+00:00"));
    assert_eq!(store.written[0].ts, "2026-11-15T10:10:00Z");
}

#[test]
fn record_relations_overrides_batch_in_place() {
    let mut store = FakeStore::new(Vec::new());
    let fields = vec![
        (cps("z"), PyValue::int(1)),
        (cps("batch"), PyValue::str("x")),
    ];
    let row = st::record_relations(&mut store, &cps("b1"), &fields, None).unwrap();
    assert_eq!(row.payload, r#"{"batch":"x","z":1}"#);
}

#[test]
fn a_repeated_member_replaces_its_pending_ids_in_place() {
    let mut store = FakeStore::new(vec![
        member(1, "b1", "m1", "h", r#"["a"]"#),
        member(2, "b1", "m2", "h", r#"["b"]"#),
        member(3, "b1", "m1", "h", r#"["c"]"#),
        member(4, "b1", "m2", "h", r#"[]"#),
    ]);
    let got = st::relations_pending(&mut store, &cps("b1")).unwrap();
    assert_eq!(
        got,
        vec![(cps("m1"), ids(&["c"])), (cps("m2"), ids(&["b"]))]
    );
}

#[test]
fn a_later_answer_updates_in_place() {
    let mut store = FakeStore::new(vec![
        log_row(
            1,
            T,
            None,
            "capture_relations",
            r#"{"batch":"b1","answers":{"m1":{"a":"x","b":"y"},"m2":{"c":"z"}}}"#,
        ),
        log_row(
            2,
            T,
            None,
            "capture_relations",
            r#"{"batch":"b1","answers":{"m1":{"a":"w","d":"v"}}}"#,
        ),
    ]);
    let got = st::relations_answered(&mut store, &cps("b1")).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].0, cps("m1"));
    assert_eq!(
        got[0].1,
        vec![
            (cps("a"), PyValue::str("w")),
            (cps("b"), PyValue::str("y")),
            (cps("d"), PyValue::str("v")),
        ]
    );
}

#[test]
fn a_relations_row_that_is_not_a_dict_reads_as_empty() {
    let mut store = FakeStore::new(vec![log_row(1, T, None, "capture_relations", "[1]")]);
    let all = st::relations_rows(&mut store, None).unwrap();
    assert_eq!(all, vec![PyValue::Dict(Vec::new())]);
    assert!(st::relations_rows(&mut store, Some(&[]))
        .unwrap()
        .is_empty());
}

#[test]
fn a_closed_batch_is_closed_before_it_is_expired() {
    let mut store = FakeStore::new(vec![
        open(1, "2026-11-15T08:00:00Z", "b1", TOK, "s1"),
        close(2, "b1", "s1", "settled", "0"),
        open(3, T, "b2", TOK, "s2"),
    ]);
    let (b, why) = st::batch_for_token(&mut store, &mut fx(), &cps(TOK), None).unwrap();
    assert!(b.is_none());
    assert_eq!(why, Some(BATCH_CLOSED));
}

#[test]
fn a_malformed_token_is_unknown_without_a_read() {
    let mut store = FakeStore::new(vec![open(1, T, "b1", "0123456789ABCDEF", "s1")]);
    for token in ["0123456789ABCDEF", "0123456789abcde", "0123456789abcdef "] {
        let (b, why) = st::batch_for_token(&mut store, &mut fx(), &cps(token), None).unwrap();
        assert!(b.is_none());
        assert_eq!(why, Some(TOKEN_UNKNOWN));
    }
    assert_eq!(store.reads, 0);
    let (b, why) = st::batch_for_token(&mut store, &mut fx(), &cps(TOK), None).unwrap();
    assert!(b.is_none());
    assert_eq!(why, Some(TOKEN_UNKNOWN));
}

#[test]
fn a_stored_token_that_is_a_prefix_of_the_asked_one_is_unknown() {
    // The stored token's bytes all match the asked token's first bytes;
    // only the length tells them apart.
    let mut store = FakeStore::new(vec![
        open(1, T, "b1", "0123456789abcde", "s1"),
        open(2, T, "b2", "0123456789abcdef0", "s2"),
    ]);
    let (b, why) = st::batch_for_token(&mut store, &mut fx(), &cps(TOK), None).unwrap();
    assert!(b.is_none());
    assert_eq!(why, Some(TOKEN_UNKNOWN));
    store.rows.push(open(3, T, "b3", TOK, "s3"));
    let (b, why) = st::batch_for_token(&mut store, &mut fx(), &cps(TOK), None).unwrap();
    assert_eq!(b.unwrap().batch, cps("b3"));
    assert_eq!(why, None);
}

#[test]
fn a_member_answered_with_no_ids_is_kept_with_none() {
    let mut store = FakeStore::new(vec![log_row(
        1,
        T,
        None,
        "capture_relations",
        r#"{"batch":"b1","answers":{"m1":{}}}"#,
    )]);
    let got = st::relations_answered(&mut store, &cps("b1")).unwrap();
    assert_eq!(got, vec![(cps("m1"), Vec::new())]);
}

#[test]
fn watermarks_compare_as_numbers_and_only_settled_ones_count() {
    let mut store = FakeStore::new(vec![
        close(1, "b1", "s1", "settled", "99"),
        close(2, "b2", "s1", "settled", "100"),
        close(3, "b3", "s1", "settled", "-5"),
        close(4, "b4", "s1", "interrupted", "100000000000000000000000"),
        close(5, "b5", "s2", "settled", "-5"),
    ]);
    assert_eq!(
        st::watermark(&mut store, &cps("s1")).unwrap(),
        PyValue::int(100)
    );
    assert_eq!(
        st::watermark(&mut store, &cps("s2")).unwrap(),
        PyValue::int(-5)
    );
    assert_eq!(
        st::watermark(&mut store, &cps("s9")).unwrap(),
        PyValue::int(0)
    );
    let last = st::last_close(&mut store, &cps("s1")).unwrap().unwrap();
    assert_eq!(last.batch, cps("b4"));
}

#[test]
fn the_bridge_asks_for_the_stop_session_an_hour_back() {
    let mut store = FakeStore::new(vec![open(1, T, "b1", TOK, "s1")]);
    store.events = vec![json::loads(&cps(
        r#"{"kind":"search","session":"sess_a","harness_session":"s1","ts":"2026-11-15T10:00:00Z"}"#,
    ))
    .unwrap()];
    let b = batch_of(&mut store, 0);
    let got = st::joined_by(&mut store, &b, Some(&cps("other")), Some(&cps("sess_a"))).unwrap();
    assert_eq!(got, Some(JOINED_BY_BRIDGE));
    assert_eq!(store.since, vec!["2026-11-15T09:00:00+00:00".to_string()]);
    let got = st::joined_by(&mut store, &b, Some(&cps("s1")), Some(&cps("zz"))).unwrap();
    assert_eq!(got, Some(JOINED_BY_STOP_SESSION));
    let got = st::joined_by(&mut store, &b, None, None).unwrap();
    assert_eq!(got, None);
    let got = st::joined_by(&mut store, &b, None, Some(&cps("zz"))).unwrap();
    assert_eq!(got, None);
    assert_eq!(store.since.len(), 2);
}

#[test]
fn a_batch_opened_at_the_minimum_overflows_the_window() {
    let mut store = FakeStore::new(vec![open(1, "garbage", "b1", TOK, "s1")]);
    let b = batch_of(&mut store, 0);
    let e = st::joined_by(&mut store, &b, None, Some(&cps("x"))).unwrap_err();
    assert_eq!(
        e,
        StoreError::py(PyError::OverflowError, "date value out of range")
    );
    assert_eq!(e.message(), "date value out of range");
}

#[test]
fn a_naive_time_is_refused_only_when_a_batch_needs_it() {
    let naive = dt("2026-11-15T10:10:00");
    let mut store = FakeStore::new(vec![
        open(1, T, "b1", TOK, "s1"),
        close(2, "b1", "s1", "settled", "0"),
    ]);
    assert!(st::open_batches(&mut store, &mut fx(), Some(&naive))
        .unwrap()
        .is_empty());
    store.rows.push(open(3, T, "b2", TOK, "s2"));
    let e = st::open_batches(&mut store, &mut fx(), Some(&naive)).unwrap_err();
    assert_eq!(e.name(), "TypeError");
    assert_eq!(
        e.message(),
        "can't subtract offset-naive and offset-aware datetimes"
    );
}

#[test]
fn an_undo_keeps_repeats_in_log_order_and_sorts_its_hashes() {
    let mut store = FakeStore::new(vec![
        member(1, "b1", "m2", "hz", "[]"),
        member(2, "b1", "m1", "ha", "[]"),
        member(3, "b1", "m2", "hz", "[]"),
        member(4, "b2", "m1", "hq", "[]"),
    ]);
    let row = st::record_undo(&mut store, &cps("b1"), &ids(&["m1", "m2", "m9"]), None).unwrap();
    assert_eq!(
        row.payload,
        r#"{"batch":"b1","body_hashes":["ha","hz"],"memory_ids":["m2","m1","m2"]}"#
    );
    let undone = st::undone_ids(&mut store).unwrap();
    assert_eq!(undone.into_iter().collect::<Vec<_>>(), ids(&["m1", "m2"]));
}

#[test]
fn a_member_row_names_its_review_only_when_given() {
    let mut store = FakeStore::new(vec![open(1, T, "b1", TOK, "s1")]);
    let b = batch_of(&mut store, 0);
    let j = cps("stop_session");
    let row =
        st::record_member(&mut store, &b, &cps("m"), &cps("x"), None, None, &j, None).unwrap();
    assert!(!row.payload.contains("review"));
    let row = st::record_member(
        &mut store,
        &b,
        &cps("m"),
        &cps("x"),
        None,
        None,
        &j,
        Some(&[]),
    )
    .unwrap();
    assert!(row.payload.contains(r#""review":{}"#));
    assert_eq!(row.session, None);
}

#[test]
fn the_join_is_read_for_the_stop_session_not_the_write_harness() {
    let mut store = FakeStore::new(vec![open(1, T, "b1", TOK, "s1")]);
    store.events = [
        r#"{"kind":"search","session":"sess_a","harness_session":"s1","ts":"2026-11-15T10:00:00Z"}"#,
        r#"{"kind":"search","session":"sess_b","harness_session":"other","ts":"2026-11-15T10:01:00Z"}"#,
    ]
    .iter()
    .map(|e| json::loads(&cps(e)).unwrap())
    .collect();
    let b = batch_of(&mut store, 0);
    let got = st::joined_by(&mut store, &b, Some(&cps("other")), Some(&cps("sess_b"))).unwrap();
    assert_eq!(got, None);
    let got = st::joined_by(&mut store, &b, Some(&cps("other")), Some(&cps("sess_a"))).unwrap();
    assert_eq!(got, Some(JOINED_BY_BRIDGE));
}

/// Stated difference D2: a lone surrogate in the id an error message
/// names is written as U+FFFD.
#[test]
fn a_lone_surrogate_in_a_message_is_written_as_replacement() {
    let n = PyValue::int(0);
    let session: PyStr = vec![u32::from(b's'), 0xD800];
    let p = format!(r#"{{"batch":"b1","token":"{TOK}","session_id":"s\ud800"}}"#);
    let mut store = FakeStore::new(vec![log_row(1, T, None, "capture_open", &p)]);
    let e = st::open_batch(&mut store, &mut fx(), &open_args(&session, None, &n)).unwrap_err();
    assert_eq!(
        e,
        StoreError::Batch(CaptureBatchError::BatchAlreadyOpen(
            "session s\u{fffd} has an open capture".into()
        ))
    );
    assert!(store.written.is_empty());
}

/// Inherited from the datetime reader's D1: a stamp whose offset is zero
/// whole seconds with a fraction keeps it (as CPython 3.14 reads it), and
/// a `now` so offset is written as 3.14's `isoformat_utc` writes it.
#[test]
fn a_zero_offset_with_a_fraction_is_kept_as_the_datetime_reader_keeps_it() {
    let ts = "2026-11-15T09:40:00.000001+00:00:00.000001";
    let mut store = FakeStore::new(vec![open(1, ts, "b1", TOK, "s1")]);
    let b = batch_of(&mut store, 0);
    assert_eq!(b.opened_at, dt(ts));
    assert_eq!(b.opened_at.offset_us, Some(1));
    let n = PyValue::int(0);
    let session = cps("s2");
    let mut store = FakeStore::new(Vec::new());
    let mut args = open_args(&session, None, &n);
    args.now = Some(dt("2026-11-15T10:30:00.000001+00:00:00.000001"));
    st::open_batch(&mut store, &mut fx(), &args).unwrap();
    assert_eq!(store.written[0].ts, "2026-11-15T10:30:00.000001Z:00.000001");
}

/// The local-zone effect's `OSError` (CPython on Windows before 1970)
/// reaches `daily_count`'s caller whole.
#[test]
fn the_local_zone_os_error_is_passed_on() {
    struct WindowsZone;
    impl st::CaptureEffects for WindowsZone {
        fn utcnow(&mut self) -> DateTime {
            dt("2026-11-15T10:10:00+00:00")
        }
        fn generate_ulid(&mut self) -> PyStr {
            Vec::new()
        }
        fn token_bytes(&mut self) -> [u8; bettermemory_core::capture_batch::TOKEN_BYTES] {
            [0; bettermemory_core::capture_batch::TOKEN_BYTES]
        }
        fn local_to_utc(&mut self, _naive: &DateTime) -> Result<DateTime, StoreError> {
            Err(StoreError::Os("[Errno 22] Invalid argument".into()))
        }
    }
    let mut store = FakeStore::new(vec![open(1, T, "b1", TOK, "s1")]);
    let e = st::daily_count(
        &mut store,
        &mut WindowsZone,
        Some(&dt("1960-01-01T00:00:00")),
    )
    .unwrap_err();
    assert_eq!(e.name(), "OSError");
    assert_eq!(e.message(), "[Errno 22] Invalid argument");
}
