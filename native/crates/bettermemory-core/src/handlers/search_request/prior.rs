//! `health_stats.find_prior_session_boundary` (reference lines
//! 1703-1748): the latest event timestamp of a session other than this
//! conversation's, the boundary `memory_search(since_prior_session=True)`
//! narrows its candidates to.

use crate::datetime::{parse_event_ts, DateTime};
use crate::events::truthy;
use crate::pyvalue::PyValue;
use crate::time_utils::ensure_utc;

/// `find_prior_session_boundary(events, current_session_id,
/// current_harness_session_id=)`. `events` is called only when the
/// current session id is truthy, as the reference's generator is never
/// advanced otherwise; it hands each row to the visitor it is given, in
/// order, one at a time (no row is kept, as the generator keeps none),
/// and returns the error the read met after them, which is passed up
/// once they are walked (no row can raise here, so the answer is the
/// raise).
///
/// A row that is not a dict is skipped; its session is `session` when
/// truthy, else `session_id`; a session that is not a `str`, or is the
/// current or the harness session, is skipped; so is a `ts` that is not a
/// `str` or does not parse (`time_utils.parse_event_ts`, naive read as
/// UTC). The latest instant wins, the first of equal instants kept, with
/// its own offset.
pub fn find_prior_session_boundary<E>(
    events: impl FnOnce(&mut dyn FnMut(&PyValue)) -> Option<E>,
    current_session_id: Option<&[u32]>,
    current_harness_session_id: Option<&[u32]>,
) -> Result<Option<DateTime>, E> {
    find_prior_session_boundary_at(events, current_session_id, current_harness_session_id, None)
}

/// [`find_prior_session_boundary`] with `now=`: a row dated after it was
/// written while the clock was ahead and is no boundary; when no other
/// session's row is left, the boundary is the epoch.
pub fn find_prior_session_boundary_at<E>(
    events: impl FnOnce(&mut dyn FnMut(&PyValue)) -> Option<E>,
    current_session_id: Option<&[u32]>,
    current_harness_session_id: Option<&[u32]>,
    now: Option<DateTime>,
) -> Result<Option<DateTime>, E> {
    let Some(current) = current_session_id.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut latest: Option<DateTime> = None;
    let mut ahead = false;
    let error = events(&mut |ev| {
        if let Some(ts) = other_session_ts(ev, current, current_harness_session_id) {
            if now.as_ref().is_some_and(|now| instant(&ts) > instant(now)) {
                ahead = true;
                return;
            }
            if latest.as_ref().is_none_or(|l| instant(&ts) > instant(l)) {
                latest = Some(ts);
            }
        }
    });
    match error {
        Some(e) => Err(e),
        None if latest.is_none() && ahead => Ok(DateTime::from_unix_micros_utc(0).ok()),
        None => Ok(latest),
    }
}

/// The instant of one event when it belongs to another session and its
/// `ts` parses; None for a row the walk skips.
fn other_session_ts(ev: &PyValue, current: &[u32], harness: Option<&[u32]>) -> Option<DateTime> {
    if !matches!(ev, PyValue::Dict(_)) {
        return None;
    }
    let session = match ev.get("session") {
        Some(v) if truthy(v) => Some(v),
        _ => ev.get("session_id"),
    };
    let Some(PyValue::Str(session)) = session else {
        return None;
    };
    if session.as_slice() == current || Some(session.as_slice()) == harness {
        return None;
    }
    let Some(PyValue::Str(raw)) = ev.get("ts") else {
        return None;
    };
    ensure_utc(parse_event_ts(raw))
}

/// The instant of an aware value (every value here is aware).
fn instant(dt: &DateTime) -> i128 {
    dt.instant_us().unwrap_or_else(|| dt.wall_micros())
}
