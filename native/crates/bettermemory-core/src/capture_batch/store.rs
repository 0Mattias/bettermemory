//! `capture.py` units capture-1b and capture-2: the batches on the log.
//! The reads (`batches`, `closes`, `members`, `open_batches`,
//! `open_batch_for_session`, `batch_for_token`), the writes
//! (`open_batch`, `close_batch`, `record_member`), the relations answered
//! at the end (`deferred_review`, `relations_rows`, `relations_answered`,
//! `relations_pending`, `record_relations`), the undo (`record_undo`,
//! `undone_hashes`, `undone_ids`), the watermark and the day's count
//! (`watermark`, `last_close`, `daily_count`), and how a write's sessions
//! join a batch (`joined_by`).
//!
//! The store is reached through [`CaptureRows`] and [`CaptureStore`]
//! (`Store.capture_rows`, `Store.record_capture`, `Store.events_since`),
//! the clock, the ULID and the token's random bytes through
//! [`CaptureEffects`]. The payloads handed to `record_capture` are the
//! reference's dicts, key for key; the store spells them
//! (`log.canonical_payload`) and stamps the rows (T1).

use std::collections::{BTreeSet, HashMap};

use crate::audit::REAUDIT_DEDUP_WINDOW_SECONDS;
use crate::datetime::{DateError, DateTime};
use crate::log::LogRow;
use crate::pyvalue::{cmp_int_text, PyError, PyStr, PyValue};
use crate::sessions::joined_sessions;
use crate::unicode::cps;

use super::rows::{batch_of, close_of, member_of, payload, Batch, Close, Member};
use super::{
    body_hash, is_token, mint_token, CaptureBatchError, BATCH_CLOSED, BATCH_EXPIRED,
    JOINED_BY_BRIDGE, JOINED_BY_STOP_SESSION, OUTCOMES, OUTCOME_FAILED, OUTCOME_SETTLED,
    TOKEN_BYTES, TOKEN_UNKNOWN,
};

/// `log.CAPTURE_OPEN`.
pub const CAPTURE_OPEN: &str = "capture_open";
/// `log.CAPTURE_MEMBER`.
pub const CAPTURE_MEMBER: &str = "capture_member";
/// `log.CAPTURE_CLOSE`.
pub const CAPTURE_CLOSE: &str = "capture_close";
/// `log.CAPTURE_UNDO`.
pub const CAPTURE_UNDO: &str = "capture_undo";
/// `log.CAPTURE_RELATIONS`.
pub const CAPTURE_RELATIONS: &str = "capture_relations";

/// What a batch operation raised. Each variant keeps the class and
/// `str(exc)`, which the reference's Stop paths print.
#[derive(Clone, Debug, PartialEq)]
pub enum StoreError {
    /// What the store raised, as its binding names it: the class and
    /// `str(exc)`.
    Store { class: String, message: String },
    /// A built-in exception of the reference: `TypeError` (a naive time
    /// ordered against an aware one, an argument that is not an int),
    /// `OverflowError` (a time moved past the years 1 to 9999),
    /// `ValueError` (a naive time read in the local zone on the first or
    /// the last day of the calendar), `RecursionError` (a payload nested
    /// too deep),
    /// `UnicodeEncodeError` (a body with a lone surrogate). `message` is
    /// CPython's `str(exc)` where its text does not depend on the value
    /// or the release (a naive time against an aware one, a time moved
    /// past the calendar); elsewhere it is empty.
    Py { error: PyError, message: String },
    /// `close_batch`'s `ValueError`, with its message.
    Value(String),
    /// `assert opened is not None` (`AssertionError`): the row the store
    /// wrote does not read back as a batch or a close.
    Assertion,
    /// A guard's `CaptureError`.
    Batch(CaptureBatchError),
    /// `OSError` with `str(exc)`, as the local-zone effect answers it
    /// ([`CaptureEffects::local_to_utc`]): CPython on Windows reads a
    /// naive time through `localtime_s`, which refuses a wall time before
    /// 1970 (`[Errno 22] Invalid argument`).
    Os(String),
}

impl StoreError {
    /// The class name the reference raises.
    pub fn name(&self) -> &str {
        match self {
            StoreError::Store { class, .. } => class,
            StoreError::Py { error, .. } => error.name(),
            StoreError::Value(_) => "ValueError",
            StoreError::Assertion => "AssertionError",
            StoreError::Batch(e) => e.name(),
            StoreError::Os(_) => "OSError",
        }
    }

    /// `str(exc)`: empty for the bare `assert`, and for a built-in
    /// exception whose text the port does not word.
    pub fn message(&self) -> &str {
        match self {
            StoreError::Store { message, .. }
            | StoreError::Py { message, .. }
            | StoreError::Value(message)
            | StoreError::Os(message) => message,
            StoreError::Assertion => "",
            StoreError::Batch(e) => e.message(),
        }
    }

    /// A built-in exception with CPython's text.
    pub fn py(error: PyError, message: &str) -> Self {
        StoreError::Py {
            error,
            message: message.to_owned(),
        }
    }
}

/// CPython's text for a naive time subtracted from an aware one.
const NAIVE_MINUS_AWARE: &str = "can't subtract offset-naive and offset-aware datetimes";
/// CPython's text for a naive time compared with an aware one.
const NAIVE_AGAINST_AWARE: &str = "can't compare offset-naive and offset-aware datetimes";
/// CPython's text for a time moved past the years 1 to 9999.
const DATE_OUT_OF_RANGE: &str = "date value out of range";

impl From<PyError> for StoreError {
    /// A built-in exception whose text the port does not word.
    fn from(error: PyError) -> Self {
        StoreError::Py {
            error,
            message: String::new(),
        }
    }
}

/// `Store.capture_rows(kinds)`: the capture rows of `kinds`, in log order.
pub trait CaptureRows {
    fn capture_rows(&mut self, kinds: &[&str]) -> Result<Vec<LogRow>, StoreError>;
}

/// `record_capture`'s guard: it runs inside the transaction, under the
/// write lock, with the store's reads; what it raises aborts the write.
pub type Guard<'g> = dyn FnMut(&mut dyn CaptureRows) -> Result<(), StoreError> + 'g;

/// The store's writes and the telemetry read `joined_by` makes.
pub trait CaptureStore: CaptureRows {
    /// `Store.record_capture(kind, payload, session=, ts=, guard=)`: the
    /// row written, as the store spelled and stamped it.
    fn record_capture(
        &mut self,
        kind: &str,
        payload: PyValue,
        session: Option<&[u32]>,
        ts: Option<&str>,
        guard: Option<&mut Guard<'_>>,
    ) -> Result<LogRow, StoreError>;
    /// `sessions.join_window(store, batch.session_id, since=)`:
    /// `Store.events_since`, led by the row of that session's own older
    /// /clear or /resume.
    fn events_since(&mut self, since: &DateTime) -> Result<Vec<PyValue>, StoreError>;
    /// Upcast for the guard's reads.
    fn as_rows(&mut self) -> &mut dyn CaptureRows;
}

/// The clock, the ids and the randomness the reference draws itself.
pub trait CaptureEffects {
    /// `models.utcnow()`: aware, UTC.
    fn utcnow(&mut self) -> DateTime;
    /// `models.generate_ulid()`.
    fn generate_ulid(&mut self) -> PyStr;
    /// The bytes `secrets.token_hex(TOKEN_BYTES)` draws.
    fn token_bytes(&mut self) -> [u8; TOKEN_BYTES];
    /// `naive.astimezone(timezone.utc)`: the naive wall time read as the
    /// machine's local time, in UTC, or what it raises. CPython probes the
    /// local time a day either side of the wall time, so on POSIX it
    /// raises `ValueError` for any wall time on 0001-01-01 or 9999-12-31
    /// and answers on the days between; a UTC time past the calendar is
    /// `OverflowError`. On Windows the local time comes from
    /// `localtime_s`, which refuses a wall time before 1970 or past 3000:
    /// `StoreError::Os` with CPython's `[Errno 22] Invalid argument`.
    fn local_to_utc(&mut self, naive: &DateTime) -> Result<DateTime, StoreError>;
}

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(items.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn opt_str(v: Option<&[u32]>) -> PyValue {
    v.map_or(PyValue::None, |t| PyValue::Str(t.to_vec()))
}

fn str_list<'a>(items: impl IntoIterator<Item = &'a PyStr>) -> PyValue {
    PyValue::List(items.into_iter().cloned().map(PyValue::Str).collect())
}

/// `int(value)` of an argument annotated `int`: an `int` whole, a `bool`
/// as 0 or 1; anything else is refused as `TypeError` (see the README).
fn int_arg(value: &PyValue) -> Result<PyValue, StoreError> {
    match value {
        PyValue::Int(_) => Ok(value.clone()),
        PyValue::Bool(b) => Ok(PyValue::int(i128::from(*b))),
        _ => Err(PyError::TypeError.into()),
    }
}

/// A text for an error message: a lone surrogate (which Rust's `String`
/// cannot hold) as U+FFFD. `capture_hook` catches both capture errors
/// and goes on without reading their text.
fn lossy(text: &[u32]) -> String {
    text.iter()
        .map(|&c| char::from_u32(c).unwrap_or('\u{fffd}'))
        .collect()
}

/// `batch.expired(now)`: a naive `now` is CPython's `TypeError`.
fn expired(b: &Batch, now: &DateTime) -> Result<bool, StoreError> {
    b.expired(now)
        .map_err(|e| StoreError::py(e, NAIVE_MINUS_AWARE))
}

/// `now or utcnow()`: a datetime is always true.
fn now_or(fx: &mut dyn CaptureEffects, now: Option<&DateTime>) -> DateTime {
    match now {
        Some(n) => *n,
        None => fx.utcnow(),
    }
}

/// `batches(store)`: every batch the log opened, in log order.
pub fn batches(store: &mut dyn CaptureRows) -> Result<Vec<Batch>, StoreError> {
    let mut out = Vec::new();
    for row in store.capture_rows(&[CAPTURE_OPEN])? {
        if let Some(b) = batch_of(&row)? {
            out.push(b);
        }
    }
    Ok(out)
}

/// `closes(store)`: every batch's close by batch id, the first should two
/// exist, in the order the dict keeps (each batch's first close).
pub fn closes(store: &mut dyn CaptureRows) -> Result<Vec<Close>, StoreError> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for row in store.capture_rows(&[CAPTURE_CLOSE])? {
        if let Some(close) = close_of(&row)? {
            if seen.insert(close.batch.clone()) {
                out.push(close);
            }
        }
    }
    Ok(out)
}

fn closed_ids(closed: &[Close]) -> BTreeSet<&PyStr> {
    closed.iter().map(|c| &c.batch).collect()
}

/// `members(store, batch)`: the member rows of `batch`, or of every batch
/// when None, in log order.
pub fn members(
    store: &mut dyn CaptureRows,
    batch: Option<&[u32]>,
) -> Result<Vec<Member>, StoreError> {
    let mut out = Vec::new();
    for row in store.capture_rows(&[CAPTURE_MEMBER])? {
        if let Some(m) = member_of(&row)? {
            if batch.is_none_or(|b| m.batch == b) {
                out.push(m);
            }
        }
    }
    Ok(out)
}

/// `open_batches(store, now=)`: the batches with no close inside their
/// time to live. A naive `now` is `TypeError` once a batch without a
/// close is reached.
pub fn open_batches(
    store: &mut dyn CaptureRows,
    fx: &mut dyn CaptureEffects,
    now: Option<&DateTime>,
) -> Result<Vec<Batch>, StoreError> {
    let when = now_or(fx, now);
    let closed = closes(store)?;
    let closed = closed_ids(&closed);
    let mut out = Vec::new();
    for b in batches(store)? {
        if !closed.contains(&b.batch) && !expired(&b, &when)? {
            out.push(b);
        }
    }
    Ok(out)
}

/// `open_batch_for_session(store, session_id, now=)`: the first open
/// batch the Stop session asked for.
pub fn open_batch_for_session(
    store: &mut dyn CaptureRows,
    fx: &mut dyn CaptureEffects,
    session_id: &[u32],
    now: Option<&DateTime>,
) -> Result<Option<Batch>, StoreError> {
    Ok(open_batches(store, fx, now)?
        .into_iter()
        .find(|b| b.session_id == session_id))
}

/// `text.encode("utf-8", errors="surrogatepass")`.
fn surrogatepass(text: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for &c in text {
        match c {
            0..=0x7F => out.push(c as u8),
            0x80..=0x7FF => out.extend([0xC0 | (c >> 6) as u8, 0x80 | (c & 0x3F) as u8]),
            0x800..=0xFFFF => out.extend([
                0xE0 | (c >> 12) as u8,
                0x80 | ((c >> 6) & 0x3F) as u8,
                0x80 | (c & 0x3F) as u8,
            ]),
            _ => out.extend([
                0xF0 | (c >> 18) as u8,
                0x80 | ((c >> 12) & 0x3F) as u8,
                0x80 | ((c >> 6) & 0x3F) as u8,
                0x80 | (c & 0x3F) as u8,
            ]),
        }
    }
    out
}

/// `secrets.compare_digest(a, b)` of two byte strings: true when they are
/// equal. A length difference sets the result; the loop then reads every
/// byte of `a` against `b`'s byte at the same place (past `b`'s end, the
/// byte's complement, which always differs), whatever differed before.
/// Without the length check an `a` that is a strict prefix of `b` would
/// pass: the loop never reads `b` past `a`'s end.
fn compare_digest(a: &[u8], b: &[u8]) -> bool {
    let mut diff = u8::from(a.len() != b.len());
    for (i, &x) in a.iter().enumerate() {
        let y = b.get(i).copied().unwrap_or(!x);
        diff |= x ^ y;
    }
    diff == 0
}

/// `batch_for_token(store, token, now=)`: the open batch `token` names
/// and None, or None and the rule why not. A token of the wrong shape is
/// unknown before the log is read; the first batch whose token matches,
/// compared constant-time as `surrogatepass` bytes, answers.
pub fn batch_for_token(
    store: &mut dyn CaptureRows,
    fx: &mut dyn CaptureEffects,
    token: &[u32],
    now: Option<&DateTime>,
) -> Result<(Option<Batch>, Option<&'static str>), StoreError> {
    if !is_token(token) {
        return Ok((None, Some(TOKEN_UNKNOWN)));
    }
    let given = surrogatepass(token);
    let Some(found) = batches(store)?
        .into_iter()
        .find(|b| compare_digest(&surrogatepass(&b.token), &given))
    else {
        return Ok((None, Some(TOKEN_UNKNOWN)));
    };
    if closes(store)?.iter().any(|c| c.batch == found.batch) {
        return Ok((None, Some(BATCH_CLOSED)));
    }
    let when = now_or(fx, now);
    if expired(&found, &when)? {
        return Ok((None, Some(BATCH_EXPIRED)));
    }
    Ok((Some(found), None))
}

/// `open_batch`'s keyword arguments past the store.
#[derive(Clone, Debug)]
pub struct OpenArgs<'a> {
    pub session_id: &'a [u32],
    /// An `int` (or a `bool`).
    pub transcript_bytes: &'a PyValue,
    /// An `int` (or a `bool`).
    pub offset: &'a PyValue,
    pub transcript_path: Option<&'a [u32]>,
    pub worktree_root: Option<&'a [u32]>,
    /// `MODE_CHECKPOINT` by default.
    pub mode: &'a [u32],
    /// None or "" mints one (`token or mint_token()`).
    pub token: Option<&'a [u32]>,
    pub now: Option<DateTime>,
}

/// `open_batch(store, ...)`: the `capture_open` row for the Stop session,
/// read back as its batch. The guard refuses a session that already has an
/// open batch (`BatchAlreadyOpenError`). Order of the draws: the clock,
/// then the ULID, then the token's bytes when none is given; `int()` of
/// the offset, then of the transcript's size. A row whose fields do not
/// read back (an empty session id) is written and then `AssertionError`.
pub fn open_batch(
    store: &mut dyn CaptureStore,
    fx: &mut dyn CaptureEffects,
    a: &OpenArgs<'_>,
) -> Result<Batch, StoreError> {
    let when = now_or(fx, a.now.as_ref());
    let batch_id = fx.generate_ulid();
    let token = match a.token {
        Some(t) if !t.is_empty() => t.to_vec(),
        _ => cps(&mint_token(fx.token_bytes())),
    };
    let offset = int_arg(a.offset)?;
    let transcript_bytes = int_arg(a.transcript_bytes)?;
    let fields = dict(vec![
        ("batch", PyValue::Str(batch_id)),
        ("token", PyValue::Str(token)),
        ("session_id", PyValue::Str(a.session_id.to_vec())),
        ("mode", PyValue::Str(a.mode.to_vec())),
        ("offset", offset),
        ("transcript_bytes", transcript_bytes),
        ("transcript_path", opt_str(a.transcript_path)),
        ("worktree_root", opt_str(a.worktree_root)),
    ]);
    let session_id = a.session_id;
    let mut guard = |rows: &mut dyn CaptureRows| -> Result<(), StoreError> {
        let mut clock = Fixed(when);
        if open_batch_for_session(rows, &mut clock, session_id, Some(&when))?.is_some() {
            let mut message = String::from("session ");
            message.push_str(&lossy(session_id));
            message.push_str(" has an open capture");
            return Err(StoreError::Batch(CaptureBatchError::BatchAlreadyOpen(
                message,
            )));
        }
        Ok(())
    };
    let row = store.record_capture(
        CAPTURE_OPEN,
        fields,
        Some(session_id),
        Some(&when.isoformat_utc()),
        Some(&mut guard),
    )?;
    batch_of(&row)?.ok_or(StoreError::Assertion)
}

/// The guards' clock: `now` is always given there, so it is never read.
struct Fixed(DateTime);

impl CaptureEffects for Fixed {
    fn utcnow(&mut self) -> DateTime {
        self.0
    }
    fn generate_ulid(&mut self) -> PyStr {
        Vec::new()
    }
    fn token_bytes(&mut self) -> [u8; TOKEN_BYTES] {
        [0; TOKEN_BYTES]
    }
    fn local_to_utc(&mut self, _naive: &DateTime) -> Result<DateTime, StoreError> {
        Err(PyError::OverflowError.into())
    }
}

fn outcome_message() -> String {
    let names: Vec<String> = OUTCOMES.iter().map(|o| format!("'{o}'")).collect();
    format!("outcome must be one of [{}]", names.join(", "))
}

/// `close_batch(store, batch, outcome=, watermark=, transcript_bytes=,
/// now=)`: the `capture_close` row, read back as its close. An outcome
/// outside `_OUTCOMES` is `ValueError` before anything is read; the guard
/// refuses a batch already closed (`BatchClosedError`). The relations the
/// members left unanswered are read before the write and named in the
/// row when there are any.
pub fn close_batch(
    store: &mut dyn CaptureStore,
    fx: &mut dyn CaptureEffects,
    batch: &Batch,
    outcome: &[u32],
    watermark: &PyValue,
    transcript_bytes: &PyValue,
    now: Option<&DateTime>,
) -> Result<Close, StoreError> {
    if !OUTCOMES.iter().any(|o| cps(o) == outcome) {
        return Err(StoreError::Value(outcome_message()));
    }
    let when = now_or(fx, now);
    let watermark = int_arg(watermark)?;
    let transcript_bytes = int_arg(transcript_bytes)?;
    let mut fields = vec![
        ("batch", PyValue::Str(batch.batch.clone())),
        ("session_id", PyValue::Str(batch.session_id.clone())),
        ("outcome", PyValue::Str(outcome.to_vec())),
        ("watermark", watermark),
        ("transcript_bytes", transcript_bytes),
    ];
    let pending = relations_pending(store.as_rows(), &batch.batch)?;
    if !pending.is_empty() {
        fields.push((
            "relations_pending",
            PyValue::Dict(
                pending
                    .iter()
                    .map(|(k, v)| (PyValue::Str(k.clone()), str_list(v)))
                    .collect(),
            ),
        ));
    }
    let id = batch.batch.clone();
    let mut guard = |rows: &mut dyn CaptureRows| -> Result<(), StoreError> {
        if closes(rows)?.iter().any(|c| c.batch == id) {
            let message = format!("capture batch {} is already closed", lossy(&id));
            return Err(StoreError::Batch(CaptureBatchError::BatchClosed(message)));
        }
        Ok(())
    };
    let row = store.record_capture(
        CAPTURE_CLOSE,
        dict(fields),
        Some(&batch.session_id),
        Some(&when.isoformat_utc()),
        Some(&mut guard),
    )?;
    close_of(&row)?.ok_or(StoreError::Assertion)
}

/// `record_member(store, batch, memory_id=, body=, harness_session=,
/// server_session=, joined_by=, review=)`: the `capture_member` row, with
/// the body's normalized hash (never the body), under the server session.
#[allow(clippy::too_many_arguments)]
pub fn record_member(
    store: &mut dyn CaptureStore,
    batch: &Batch,
    memory_id: &[u32],
    body: &[u32],
    harness_session: Option<&[u32]>,
    server_session: Option<&[u32]>,
    joined_by: &[u32],
    review: Option<&[(PyValue, PyValue)]>,
) -> Result<LogRow, StoreError> {
    let digest = body_hash(body)?;
    let mut fields = vec![
        ("batch", PyValue::Str(batch.batch.clone())),
        ("memory_id", PyValue::Str(memory_id.to_vec())),
        ("body_hash", s(&digest)),
        ("harness_session", opt_str(harness_session)),
        ("server_session", opt_str(server_session)),
        ("joined_by", PyValue::Str(joined_by.to_vec())),
    ];
    if let Some(review) = review {
        fields.push(("review", PyValue::Dict(review.to_vec())));
    }
    store.record_capture(CAPTURE_MEMBER, dict(fields), server_session, None, None)
}

/// `dict(pairs)`: each key in its first place with its last value.
fn upsert_all<V>(pairs: impl IntoIterator<Item = (PyStr, V)>) -> Vec<(PyStr, V)> {
    let mut out: Vec<(PyStr, V)> = Vec::new();
    let mut at: HashMap<PyStr, usize> = HashMap::new();
    upsert_into(&mut out, &mut at, pairs);
    out
}

/// `out.update(pairs)` of a dict held as pairs and their index.
fn upsert_into<V>(
    out: &mut Vec<(PyStr, V)>,
    at: &mut HashMap<PyStr, usize>,
    pairs: impl IntoIterator<Item = (PyStr, V)>,
) {
    for (k, v) in pairs {
        match at.get(&k) {
            Some(&i) => out[i].1 = v,
            None => {
                at.insert(k.clone(), out.len());
                out.push((k, v));
            }
        }
    }
}

/// `deferred_review`'s keyword arguments.
#[derive(Clone, Debug, Default)]
pub struct DeferredReview<'a> {
    pub review_id: &'a [u32],
    pub unsafe_: f64,
    pub secret: f64,
    pub tau: &'a [f64],
    pub relation: &'a [(PyStr, PyStr)],
    pub related: &'a [(PyStr, bool)],
    pub cue_linked: &'a [PyStr],
    pub claim_sized: bool,
    pub declared: &'a [PyStr],
    pub pending: &'a [PyStr],
    pub standing: &'a [PyStr],
    pub said: bool,
    pub write_standing: bool,
}

/// `deferred_review(...)`: the review a member row carries, key for key.
pub fn deferred_review(r: &DeferredReview<'_>) -> PyValue {
    let relation: Vec<(PyValue, PyValue)> = upsert_all(r.relation.iter().cloned())
        .into_iter()
        .map(|(k, v)| (PyValue::Str(k), PyValue::Str(v)))
        .collect();
    dict(vec![
        ("review_id", PyValue::Str(r.review_id.to_vec())),
        ("unsafe", PyValue::Float(r.unsafe_)),
        ("secret", PyValue::Float(r.secret)),
        (
            "tau",
            PyValue::List(r.tau.iter().map(|t| PyValue::Float(*t)).collect()),
        ),
        ("relation", PyValue::Dict(relation)),
        (
            "related",
            PyValue::List(
                r.related
                    .iter()
                    .map(|(id, sized)| {
                        PyValue::List(vec![PyValue::Str(id.clone()), PyValue::Bool(*sized)])
                    })
                    .collect(),
            ),
        ),
        ("cue_linked", str_list(r.cue_linked)),
        ("claim_sized", PyValue::Bool(r.claim_sized)),
        ("declared", str_list(r.declared)),
        ("pending", str_list(r.pending)),
        ("standing", str_list(r.standing)),
        ("said", PyValue::Bool(r.said)),
        ("write_standing", PyValue::Bool(r.write_standing)),
    ])
}

/// `relations_rows(store, batch)`: the `capture_relations` payloads (a
/// row that is not a dict reads as `{}`) of `batch`, or of every batch
/// when None; with a batch, only those whose `batch` is that `str`.
pub fn relations_rows(
    store: &mut dyn CaptureRows,
    batch: Option<&[u32]>,
) -> Result<Vec<PyValue>, StoreError> {
    let mut out = Vec::new();
    for row in store.capture_rows(&[CAPTURE_RELATIONS])? {
        let fields = payload(&row)?;
        let keep = match batch {
            None => true,
            Some(b) => matches!(fields.get("batch"), Some(PyValue::Str(have)) if have == b),
        };
        if keep {
            out.push(fields);
        }
    }
    Ok(out)
}

/// `{member id: {related id: answer}}` in the dicts' order.
pub type Answered = Vec<(PyStr, Vec<(PyStr, PyValue)>)>;

/// `relations_answered(store, batch)`: each closing call's `answers`, by
/// member id, later answers updating earlier ones in place.
pub fn relations_answered(
    store: &mut dyn CaptureRows,
    batch: &[u32],
) -> Result<Answered, StoreError> {
    let mut out: Answered = Vec::new();
    let mut at: HashMap<PyStr, usize> = HashMap::new();
    let mut keys: Vec<HashMap<PyStr, usize>> = Vec::new();
    for row in relations_rows(store, Some(batch))? {
        let Some(PyValue::Dict(answers)) = row.get("answers") else {
            continue;
        };
        for (member_id, given) in answers {
            let (PyValue::Str(member_id), PyValue::Dict(given)) = (member_id, given) else {
                continue;
            };
            let slot = *at.entry(member_id.clone()).or_insert_with(|| {
                out.push((member_id.clone(), Vec::new()));
                keys.push(HashMap::new());
                out.len() - 1
            });
            // A JSON object's keys are all `str`.
            let pairs = given.iter().filter_map(|(k, v)| match k {
                PyValue::Str(k) => Some((k.clone(), v.clone())),
                _ => None,
            });
            upsert_into(&mut out[slot].1, &mut keys[slot], pairs);
        }
    }
    Ok(out)
}

/// `relations_pending(store, batch)`: the `str` ids in each member's
/// deferred `pending` list not answered yet, by member id; a later member
/// with the same id replaces the earlier's ids in its place.
pub fn relations_pending(
    store: &mut dyn CaptureRows,
    batch: &[u32],
) -> Result<Vec<(PyStr, Vec<PyStr>)>, StoreError> {
    let answered = relations_answered(store, batch)?;
    let answered: HashMap<&PyStr, BTreeSet<&PyStr>> = answered
        .iter()
        .map(|(id, given)| (id, given.iter().map(|(k, _)| k).collect()))
        .collect();
    let none = BTreeSet::new();
    let mut out: Vec<(PyStr, Vec<PyStr>)> = Vec::new();
    let mut at: HashMap<PyStr, usize> = HashMap::new();
    for member in members(store, Some(batch))? {
        let Some(PyValue::List(pending)) = member.review.as_ref().and_then(|r| r.get("pending"))
        else {
            continue;
        };
        let done = answered.get(&member.memory_id).unwrap_or(&none);
        let left: Vec<PyStr> = pending
            .iter()
            .filter_map(|i| match i {
                PyValue::Str(i) if !done.contains(i) => Some(i.clone()),
                _ => None,
            })
            .collect();
        if left.is_empty() {
            continue;
        }
        match at.get(&member.memory_id) {
            Some(&i) => out[i].1 = left,
            None => {
                at.insert(member.memory_id.clone(), out.len());
                out.push((member.memory_id, left));
            }
        }
    }
    Ok(out)
}

/// `record_relations(store, batch, payload, session=)`: the
/// `capture_relations` row `{"batch": batch, **payload}` (a `batch` key in
/// `payload` replaces the value in the first place).
pub fn record_relations(
    store: &mut dyn CaptureStore,
    batch: &[u32],
    fields: &[(PyStr, PyValue)],
    session: Option<&[u32]>,
) -> Result<LogRow, StoreError> {
    let first = (cps("batch"), PyValue::Str(batch.to_vec()));
    let merged = upsert_all(std::iter::once(first).chain(fields.iter().cloned()));
    let fields = PyValue::Dict(
        merged
            .into_iter()
            .map(|(k, v)| (PyValue::Str(k), v))
            .collect(),
    );
    store.record_capture(CAPTURE_RELATIONS, fields, session, None, None)
}

/// `record_undo(store, batch, memory_ids, session=)`: the `capture_undo`
/// row naming the members of `batch` among `memory_ids` (in log order,
/// a repeated member repeated) and their body hashes, sorted and unique.
pub fn record_undo(
    store: &mut dyn CaptureStore,
    batch: &[u32],
    memory_ids: &[PyStr],
    session: Option<&[u32]>,
) -> Result<LogRow, StoreError> {
    let wanted: BTreeSet<&PyStr> = memory_ids.iter().collect();
    let kept: Vec<Member> = members(store.as_rows(), Some(batch))?
        .into_iter()
        .filter(|m| wanted.contains(&m.memory_id))
        .collect();
    let hashes: BTreeSet<&PyStr> = kept.iter().map(|m| &m.body_hash).collect();
    let fields = dict(vec![
        ("batch", PyValue::Str(batch.to_vec())),
        ("memory_ids", str_list(kept.iter().map(|m| &m.memory_id))),
        ("body_hashes", str_list(hashes)),
    ]);
    store.record_capture(CAPTURE_UNDO, fields, session, None, None)
}

/// The `str` items of each `capture_undo` payload's `field` list.
fn undone(store: &mut dyn CaptureRows, field: &str) -> Result<BTreeSet<PyStr>, StoreError> {
    let mut out = BTreeSet::new();
    for row in store.capture_rows(&[CAPTURE_UNDO])? {
        if let Some(PyValue::List(items)) = payload(&row)?.get(field) {
            out.extend(items.iter().filter_map(|i| match i {
                PyValue::Str(i) => Some(i.clone()),
                _ => None,
            }));
        }
    }
    Ok(out)
}

/// `undone_hashes(store)`: every body hash a capture undo reverted.
pub fn undone_hashes(store: &mut dyn CaptureRows) -> Result<BTreeSet<PyStr>, StoreError> {
    undone(store, "body_hashes")
}

/// `undone_ids(store)`: every member id a capture undo reverted.
pub fn undone_ids(store: &mut dyn CaptureRows) -> Result<BTreeSet<PyStr>, StoreError> {
    undone(store, "memory_ids")
}

fn int_text(v: &PyValue) -> &str {
    match v {
        PyValue::Int(t) => t,
        _ => "0",
    }
}

/// `watermark(store, session_id)`: the furthest watermark of the
/// session's settled closes, 0 when none settled (an `int`, full width).
pub fn watermark(store: &mut dyn CaptureRows, session_id: &[u32]) -> Result<PyValue, StoreError> {
    let settled = cps(OUTCOME_SETTLED);
    let mut best: Option<PyValue> = None;
    for close in closes(store)? {
        if close.session_id != session_id || close.outcome != settled {
            continue;
        }
        let higher = best.as_ref().is_none_or(|b| {
            cmp_int_text(int_text(&close.watermark), int_text(b)) == std::cmp::Ordering::Greater
        });
        if higher {
            best = Some(close.watermark);
        }
    }
    Ok(best.unwrap_or_else(|| PyValue::int(0)))
}

/// `last_close(store, session_id)`: the session's last close in the
/// order `closes` keeps.
pub fn last_close(
    store: &mut dyn CaptureRows,
    session_id: &[u32],
) -> Result<Option<Close>, StoreError> {
    Ok(closes(store)?
        .into_iter()
        .rfind(|c| c.session_id == session_id))
}

/// `dt.astimezone(timezone.utc)`; a naive value is the machine's local
/// time ([`CaptureEffects::local_to_utc`]).
fn astimezone_utc(fx: &mut dyn CaptureEffects, dt: &DateTime) -> Result<DateTime, StoreError> {
    if dt.offset_us.is_none() {
        return fx.local_to_utc(dt);
    }
    match dt.to_utc() {
        Some(Ok(utc)) => Ok(utc),
        Some(Err(DateError::ValueError)) => Err(PyError::ValueError.into()),
        Some(Err(DateError::OverflowError)) | None => {
            Err(StoreError::py(PyError::OverflowError, DATE_OUT_OF_RANGE))
        }
    }
}

/// `daily_count(store, now=)`: the batches opened since the start of the
/// current UTC day, but for those whose close failed.
pub fn daily_count(
    store: &mut dyn CaptureRows,
    fx: &mut dyn CaptureEffects,
    now: Option<&DateTime>,
) -> Result<usize, StoreError> {
    let when = now_or(fx, now);
    let when = astimezone_utc(fx, &when)?;
    let start = DateTime {
        hour: 0,
        minute: 0,
        second: 0,
        microsecond: 0,
        ..when
    };
    let naive = || StoreError::py(PyError::TypeError, NAIVE_AGAINST_AWARE);
    let start_us = start.instant_us().ok_or_else(naive)?;
    let failed_out = cps(OUTCOME_FAILED);
    let failed: BTreeSet<PyStr> = closes(store)?
        .into_iter()
        .filter(|c| c.outcome == failed_out)
        .map(|c| c.batch)
        .collect();
    let mut count = 0;
    for b in batches(store)? {
        let opened = b.opened_at.instant_us().ok_or_else(naive)?;
        if opened >= start_us && !failed.contains(&b.batch) {
            count += 1;
        }
    }
    Ok(count)
}

/// `joined_by(store, batch, harness_session=, server_session=)`:
/// `JOINED_BY_STOP_SESSION` when the harness session is the Stop's;
/// else, with a server session, `JOINED_BY_BRIDGE` when the sessions the
/// telemetry from an hour before the batch opened joins to the Stop's
/// (`sessions.joined_sessions`) hold it; else None. A batch opened within
/// an hour of `datetime.min` is `OverflowError` there.
pub fn joined_by(
    store: &mut dyn CaptureStore,
    batch: &Batch,
    harness_session: Option<&[u32]>,
    server_session: Option<&[u32]>,
) -> Result<Option<&'static str>, StoreError> {
    if harness_session.is_some_and(|h| h == batch.session_id) {
        return Ok(Some(JOINED_BY_STOP_SESSION));
    }
    let Some(server_session) = server_session else {
        return Ok(None);
    };
    let since = batch
        .opened_at
        .minus_micros(i128::from(REAUDIT_DEDUP_WINDOW_SECONDS) * 1_000_000)
        .map_err(|_| StoreError::py(PyError::OverflowError, DATE_OUT_OF_RANGE))?;
    let events = store.events_since(&since)?;
    let joined = joined_sessions(
        &events,
        Some(&batch.session_id),
        batch.worktree_root.as_deref(),
    )?;
    Ok(joined.contains(server_session).then_some(JOINED_BY_BRIDGE))
}
