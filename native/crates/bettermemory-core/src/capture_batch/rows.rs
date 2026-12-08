//! `capture.py`'s three records (`Batch`, `Close`, `Member`) and the
//! readers of their log rows (`_batch_of`, `_close_of`, `_member_of`, over
//! `_payload`, `_stamp`, `_int`, `_str` and `_id_lists`).
//!
//! The integer fields hold the `int` `json.loads` read at full width
//! ([`PyValue::Int`]): capture-1b writes the watermark back into the next
//! capture rows, so it is never narrowed.

use crate::datetime::{parse_event_ts, DateTime};
use crate::handler_write::CaptureBatchId;
use crate::json;
use crate::log::LogRow;
use crate::pyvalue::{PyError, PyStr, PyValue};
use crate::unicode::cps;

use super::{BATCH_TTL_US, JOINED_BY_STOP_SESSION, MODE_CHECKPOINT, OUTCOME_SETTLED};

/// One `capture_open` row.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    pub batch: PyStr,
    pub token: PyStr,
    pub session_id: PyStr,
    pub opened_at: DateTime,
    pub seq: i64,
    pub mode: PyStr,
    /// Always a [`PyValue::Int`].
    pub offset: PyValue,
    /// Always a [`PyValue::Int`].
    pub transcript_bytes: PyValue,
    pub transcript_path: Option<PyStr>,
    pub worktree_root: Option<PyStr>,
}

impl Batch {
    /// `expired(now)`: `now - opened_at >= BATCH_TTL`. `opened_at` is
    /// aware, so a naive `now` is the reference's `TypeError`.
    pub fn expired(&self, now: &DateTime) -> Result<bool, PyError> {
        let now = now.instant_us().ok_or(PyError::TypeError)?;
        let opened = self.opened_at.instant_us().ok_or(PyError::TypeError)?;
        Ok(now - opened >= BATCH_TTL_US)
    }
}

impl CaptureBatchId for Batch {
    fn batch(&self) -> PyStr {
        self.batch.clone()
    }
}

/// One `capture_close` row.
#[derive(Clone, Debug, PartialEq)]
pub struct Close {
    pub batch: PyStr,
    pub session_id: PyStr,
    pub outcome: PyStr,
    /// Always a [`PyValue::Int`].
    pub watermark: PyValue,
    /// Always a [`PyValue::Int`].
    pub transcript_bytes: PyValue,
    pub closed_at: DateTime,
    /// `{member id: (ids, ...)}` in the payload's order.
    pub relations_pending: Vec<(PyStr, Vec<PyStr>)>,
}

/// One `capture_member` row.
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub batch: PyStr,
    pub memory_id: PyStr,
    pub body_hash: PyStr,
    pub harness_session: Option<PyStr>,
    pub server_session: Option<PyStr>,
    pub joined_by: PyStr,
    pub seq: i64,
    /// The payload's `review` when it is a dict ([`PyValue::Dict`]).
    pub review: Option<PyValue>,
}

/// `_payload(row)`: the row's JSON payload when it is a dict, else an
/// empty one; text `json.loads` refuses (a `ValueError`) reads as empty.
/// A payload nested past CPython's recursion limit raises
/// `RecursionError` there, which is passed up as `json::loads` gives it.
pub fn payload(row: &LogRow) -> Result<PyValue, PyError> {
    match json::loads(&cps(&row.payload)) {
        Ok(v @ PyValue::Dict(_)) => Ok(v),
        Ok(_) | Err(PyError::ValueError) => Ok(PyValue::Dict(Vec::new())),
        Err(e) => Err(e),
    }
}

/// `_stamp(row)`: the row's time, or `datetime.min` in UTC.
pub fn stamp(row: &LogRow) -> DateTime {
    parse_event_ts(&cps(&row.ts)).unwrap_or(DateTime {
        year: 1,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        microsecond: 0,
        offset_us: Some(0),
    })
}

/// `_int(value)`: an `int` that is not a `bool`, whole, else 0.
pub fn int(value: Option<&PyValue>) -> PyValue {
    match value {
        Some(v @ PyValue::Int(_)) => v.clone(),
        _ => PyValue::int(0),
    }
}

/// `_str(value)`: a non-empty `str`, else None.
pub fn text(value: Option<&PyValue>) -> Option<PyStr> {
    match value {
        Some(PyValue::Str(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// `_id_lists(value)`: the `str` keys whose value is a list, each with
/// that list's `str` items, in the dict's order.
pub fn id_lists(value: Option<&PyValue>) -> Vec<(PyStr, Vec<PyStr>)> {
    let Some(PyValue::Dict(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|(k, v)| match (k, v) {
            (PyValue::Str(k), PyValue::List(ids)) => Some((
                k.clone(),
                ids.iter()
                    .filter_map(|i| match i {
                        PyValue::Str(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect(),
            )),
            _ => None,
        })
        .collect()
}

/// `_batch_of(row)`: the batch a `capture_open` row opened, or None when
/// its `batch`, `token` or `session_id` is not a non-empty `str`.
pub fn batch_of(row: &LogRow) -> Result<Option<Batch>, PyError> {
    let fields = payload(row)?;
    let (Some(batch), Some(token), Some(session_id)) = (
        text(fields.get("batch")),
        text(fields.get("token")),
        text(fields.get("session_id")),
    ) else {
        return Ok(None);
    };
    Ok(Some(Batch {
        batch,
        token,
        session_id,
        opened_at: stamp(row),
        seq: row.seq,
        mode: text(fields.get("mode")).unwrap_or_else(|| cps(MODE_CHECKPOINT)),
        offset: int(fields.get("offset")),
        transcript_bytes: int(fields.get("transcript_bytes")),
        transcript_path: text(fields.get("transcript_path")),
        worktree_root: text(fields.get("worktree_root")),
    }))
}

/// `_close_of(row)`: how a `capture_close` row ended its batch, or None
/// when its `batch` or `session_id` is not a non-empty `str`.
pub fn close_of(row: &LogRow) -> Result<Option<Close>, PyError> {
    let fields = payload(row)?;
    let (Some(batch), Some(session_id)) =
        (text(fields.get("batch")), text(fields.get("session_id")))
    else {
        return Ok(None);
    };
    Ok(Some(Close {
        batch,
        session_id,
        outcome: text(fields.get("outcome")).unwrap_or_else(|| cps(OUTCOME_SETTLED)),
        watermark: int(fields.get("watermark")),
        transcript_bytes: int(fields.get("transcript_bytes")),
        closed_at: stamp(row),
        relations_pending: id_lists(fields.get("relations_pending")),
    }))
}

/// `_member_of(row)`: the memory a `capture_member` row admitted, or None
/// when its `batch`, `memory_id` or `body_hash` is not a non-empty `str`.
pub fn member_of(row: &LogRow) -> Result<Option<Member>, PyError> {
    let fields = payload(row)?;
    let (Some(batch), Some(memory_id), Some(body_hash)) = (
        text(fields.get("batch")),
        text(fields.get("memory_id")),
        text(fields.get("body_hash")),
    ) else {
        return Ok(None);
    };
    Ok(Some(Member {
        batch,
        memory_id,
        body_hash,
        harness_session: text(fields.get("harness_session")),
        server_session: text(fields.get("server_session")),
        joined_by: text(fields.get("joined_by")).unwrap_or_else(|| cps(JOINED_BY_STOP_SESSION)),
        seq: row.seq,
        review: match fields.get("review") {
            Some(v @ PyValue::Dict(_)) => Some(v.clone()),
            _ => None,
        },
    }))
}
