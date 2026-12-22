//! `handlers/acknowledge_miss.py`: a `search_miss` event acknowledged as a
//! false positive, one at a time or all before a cutoff.

use super::record_use::refuse_tokens;
use crate::datetime::DateTime;
use crate::live::{dict, failure, host, value_error, Call};
use crate::pyvalue::{repr_str, PyStr, PyValue};
use crate::store::event_reads::{visit_events, EventReadError};
use crate::tool_handlers::Failure;
use crate::unicode::{cps, py_strip};

/// `_MIN_REASON_LENGTH`.
pub const MIN_REASON_LENGTH: usize = 8;
/// `_MAX_REASON_LENGTH`.
pub const MAX_REASON_LENGTH: usize = 500;
/// `_CUTOFF_FUTURE_SLACK`: a day, in microseconds.
const CUTOFF_FUTURE_SLACK: i128 = 86_400_000_000;

const NOT_FOUND: &str = "No search_miss event with this id anywhere in the log. Either the id is \
mistyped or stale (check the health report's recent_silent_misses for live ids) or the event \
predates per-event ids and cannot be acknowledged individually \u{2014} use \
memory_admin(action=\"acknowledge_miss\", before=<ts>) for those.";

/// What the log's walk raised, as the call's failure.
pub(crate) fn walk_failure(e: EventReadError) -> Failure {
    match e {
        EventReadError::Sqlite(e) => failure::write(e.into()),
        e => failure::raised(&e.class(), &[]),
    }
}

/// `event.get(key)`.
fn field<'e>(event: &'e PyValue, key: &str) -> Option<&'e PyValue> {
    let PyValue::Dict(items) = event else {
        return None;
    };
    let key = PyValue::str(key);
    items.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
}

fn acknowledged(event: &[u32], reason: &[u32]) -> PyValue {
    dict(vec![
        ("status", PyValue::str("acknowledged")),
        ("event_id", PyValue::Str(event.to_vec())),
        ("reason", PyValue::Str(reason.to_vec())),
    ])
}

/// What the log holds under one event id.
#[derive(Default)]
struct Seen {
    miss: bool,
    acked: bool,
    /// The first other kind.
    wrong: Option<PyStr>,
}

fn seen(call: Call<'_>, event: &PyStr) -> Result<Seen, Failure> {
    let mut found = Seen::default();
    let stopped = call.deps.store.binding.with_connection(|conn| {
        visit_events(conn, 0, &mut |row| {
            if !matches!(field(&row, "event_id"), Some(PyValue::Str(id)) if id == event) {
                return;
            }
            match field(&row, "kind") {
                Some(PyValue::Str(kind)) if *kind == cps("search_miss") => found.miss = true,
                // Only this handler writes an ack, once it has seen the miss.
                Some(PyValue::Str(kind)) if *kind == cps("miss_ack") => {
                    (found.miss, found.acked) = (true, true);
                }
                Some(PyValue::Str(kind)) if found.wrong.is_none() => {
                    found.wrong = Some(kind.clone());
                }
                _ => {}
            }
        })
    });
    stopped.map_or(Ok(found), |e| Err(walk_failure(e)))
}

/// `memory_acknowledge_miss(deps, event_id, reason)`.
pub fn memory_acknowledge_miss(
    call: Call<'_>,
    event: &PyStr,
    reason: &PyStr,
) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    let reason = py_strip(reason);
    if reason.len() < MIN_REASON_LENGTH {
        return Err(value_error(&format!(
            "reason must be at least {MIN_REASON_LENGTH} characters after stripping whitespace \
             (got {})",
            reason.len()
        )));
    }
    if reason.len() > MAX_REASON_LENGTH {
        return Err(value_error(&format!(
            "reason is {} chars \u{2014} cap is {MAX_REASON_LENGTH}. Write a one-line rationale; \
             the ack reason lands in the event log, not a memory body.",
            reason.len()
        )));
    }
    refuse_tokens("reason", Some(reason))?;
    let event = py_strip(event).to_vec();
    let seen = seen(call, &event)?;
    if seen.acked {
        return Ok(acknowledged(&event, reason));
    }
    if !seen.miss {
        let Some(kind) = seen.wrong else {
            return Ok(dict(vec![
                ("status", PyValue::str("not_found")),
                ("event_id", PyValue::Str(event)),
                ("hint", PyValue::str(NOT_FOUND)),
            ]));
        };
        let hint = [
            cps("event_id "),
            repr_str(&event),
            cps(" references a "),
            repr_str(&kind),
            cps(" event, not a search_miss. Only search_miss events can be acknowledged."),
        ]
        .concat();
        return Ok(dict(vec![
            ("status", PyValue::str("wrong_kind")),
            ("event_id", PyValue::Str(event)),
            ("kind", PyValue::Str(kind)),
            ("hint", PyValue::Str(hint)),
        ]));
    }
    let session = state.lock().session_id.clone();
    call.record(
        "miss_ack",
        vec![
            ("event_id", PyValue::Str(event.clone())),
            ("reason", PyValue::Str(reason.to_vec())),
            ("session_id", PyValue::str(&session)),
        ],
    )?;
    Ok(acknowledged(&event, reason))
}

/// `canonical_cutoff(value)` with the clock an argument: the cutoff in the
/// recorder's UTC spelling, or the ValueError's text.
pub fn canonical_cutoff(value: &[u32], now: &DateTime) -> Result<String, PyStr> {
    let refused = |before: &str, after: &str| [cps(before), repr_str(value), cps(after)].concat();
    let raw = py_strip(value);
    if raw.is_empty() {
        return Err(cps("`before` must be an ISO-8601 timestamp"));
    }
    let raw = match raw.split_last() {
        Some((&last, rest)) if last == u32::from(b'Z') => [rest, &cps("+00:00")].concat(),
        _ => raw.to_vec(),
    };
    let parsed =
        DateTime::from_isoformat(&raw).map_err(|_| refused("`before` is not ISO-8601: ", ""))?;
    let cutoff = parsed
        .to_utc()
        .ok_or_else(|| {
            refused(
                "`before` needs an explicit UTC offset or a trailing Z: ",
                "",
            )
        })?
        .map_err(|_| {
            refused(
                "`before` lies outside the calendar once read in UTC: ",
                "; pick a time inside it",
            )
        })?;
    if cutoff.instant_us() > now.instant_us().map(|us| us + CUTOFF_FUTURE_SLACK) {
        return Err(refused("`before` lies in the future: ", ""));
    }
    Ok(cutoff.isoformat_utc())
}

/// `acknowledge_misses_before(deps, before, reason=)`.
pub fn acknowledge_misses_before(
    call: Call<'_>,
    before: &PyStr,
    reason: Option<&PyStr>,
) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    let cutoff = canonical_cutoff(before, &host::now()).map_err(Failure::Value)?;
    let note = reason.map(|r| py_strip(r)).filter(|r| !r.is_empty());
    if note.is_some_and(|n| n.len() > MAX_REASON_LENGTH) {
        return Err(value_error(&format!(
            "reason is over the {MAX_REASON_LENGTH}-char cap"
        )));
    }
    refuse_tokens("reason", note)?;
    let note = note.map_or(PyValue::None, |n| PyValue::Str(n.to_vec()));
    let session = state.lock().session_id.clone();
    call.record(
        "silent_miss_cutoff",
        vec![
            ("cutoff_ts", PyValue::str(&cutoff)),
            ("note", note.clone()),
            ("session_id", PyValue::str(&session)),
        ],
    )?;
    Ok(dict(vec![
        ("status", PyValue::str("cutoff_recorded")),
        ("cutoff_ts", PyValue::str(&cutoff)),
        ("reason", note),
    ]))
}
