//! `_record_search` (`handlers/search.py` 1032-1111): the `search` event
//! row, its keywords in the reference's order, written through the
//! recorder.

use super::TopExpansion;
use crate::admission::admitted_nothing;
use crate::datetime::DateTime;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::summaries::MemoryHit;
use crate::search::lane::relevance_label_v2;
use crate::store::exception::StoreException;
use crate::time_utils::isoformat_utc_optional;
use crate::use_tokens::UseLog;

/// The request's values the event carries.
pub struct SearchEvent<'a> {
    pub query: &'a [u32],
    pub scopes: Option<&'a [PyStr]>,
    pub exclude_scopes: Option<&'a [PyStr]>,
    pub client: Option<&'a [u32]>,
    pub model: Option<&'a [u32]>,
    pub max_results: i64,
    pub expand_top: bool,
    pub expansion: &'a TopExpansion,
    pub auto_scope: bool,
    pub surface: &'a str,
    /// The admission's `nothing`, when it is set.
    pub nothing: Option<&'a str>,
    pub since_prior_session: bool,
    pub prior_boundary: Option<&'a DateTime>,
    /// The ids whose text came whole where a snippet would have cut it.
    pub whole: &'a [PyStr],
}

/// What a served row lacks that the event reads (`h["id"]`, KeyError).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventError {
    KeyError(&'static str),
    /// `len()` of a value that has none (TypeError).
    NoLength,
    /// What `recorder.record` raised, as it was raised.
    Recorder(StoreException),
}

fn key(text: &str) -> PyValue {
    PyValue::str(text)
}

fn item<'v>(row: &'v PyValue, name: &'static str) -> Result<&'v PyValue, EventError> {
    row.get(name).ok_or(EventError::KeyError(name))
}

fn len(value: &PyValue) -> Result<i64, EventError> {
    let n = match value {
        PyValue::Str(s) | PyValue::Path(s) => s.len(),
        PyValue::List(v) | PyValue::Tuple(v) => v.len(),
        PyValue::Dict(v) => v.len(),
        _ => return Err(EventError::NoLength),
    };
    Ok(n as i64)
}

fn strs(items: &[PyStr]) -> PyValue {
    PyValue::List(items.iter().cloned().map(PyValue::Str).collect())
}

fn opt_text(text: Option<&[u32]>) -> PyValue {
    text.map_or(PyValue::None, |t| PyValue::Str(t.to_vec()))
}

fn column(
    out: &[PyValue],
    f: impl Fn(&PyValue) -> Result<PyValue, EventError>,
) -> Result<PyValue, EventError> {
    out.iter()
        .map(f)
        .collect::<Result<_, _>>()
        .map(PyValue::List)
}

/// `_record_search(deps, out, hits, ...)`: the served rows' ids,
/// relevance, v2 labels, scores, match counts and legs, the request, the
/// expansion's four values, the surface, `membership` only when the
/// admission's `nothing` is set, the boundary as `isoformat_utc` and
/// `exclude_scopes` only when the caller passed a non-empty list, and `whole`
/// last, only when it names an id.
/// The row is computed whole before the recorder is called.
pub fn record_search(
    recorder: &mut dyn UseLog,
    out: &[PyValue],
    hits: &[MemoryHit],
    ev: &SearchEvent<'_>,
) -> Result<(), EventError> {
    let query_unique = hits.first().map_or(0, |h| h.query_unique);
    let mut row = vec![
        (key("query"), PyValue::Str(ev.query.to_vec())),
        (key("scopes_filter"), ev.scopes.map_or(PyValue::None, strs)),
        (key("client_filter"), opt_text(ev.client)),
        (key("model_filter"), opt_text(ev.model)),
        (key("max_results"), PyValue::int(i128::from(ev.max_results))),
        (key("returned"), column(out, |h| item(h, "id").cloned())?),
        (
            key("relevance"),
            column(out, |h| item(h, "relevance").cloned())?,
        ),
        (
            key("relevance_v2"),
            column(out, |h| {
                let n = len(item(h, "match_terms")?)?;
                Ok(PyValue::str(relevance_label_v2(n, query_unique)))
            })?,
        ),
        (key("scores"), column(out, |h| item(h, "score").cloned())?),
        (
            key("match_counts"),
            column(out, |h| {
                Ok(PyValue::int(i128::from(len(item(h, "match_terms")?)?)))
            })?,
        ),
        (
            key("matched_leg"),
            column(out, |h| {
                Ok(h.get("matched_leg").cloned().unwrap_or(PyValue::None))
            })?,
        ),
        (key("query_unique"), PyValue::int(i128::from(query_unique))),
        (key("expand_top"), PyValue::Bool(ev.expand_top)),
        (
            key("expanded_id"),
            opt_text(ev.expansion.expanded_id.as_deref()),
        ),
        (
            key("expanded_drift_missing"),
            decimal(Some(&ev.expansion.drift_missing)),
        ),
        (
            key("expanded_commit_drift_status"),
            opt_text(ev.expansion.commit_drift_status.as_deref()),
        ),
        (
            key("expanded_commits_since_verify"),
            decimal(ev.expansion.commits_since_verify.as_deref()),
        ),
        (key("auto_scope"), PyValue::Bool(ev.auto_scope)),
        (key("membership_surface"), PyValue::str(ev.surface)),
    ];
    if let Some(nothing) = ev.nothing {
        row.push((key("membership"), PyValue::str(&admitted_nothing(nothing))));
    }
    row.push((
        key("since_prior_session"),
        PyValue::Bool(ev.since_prior_session),
    ));
    row.push((
        key("prior_session_boundary"),
        isoformat_utc_optional(ev.prior_boundary).map_or(PyValue::None, |t| PyValue::str(&t)),
    ));
    if let Some(excluded) = ev.exclude_scopes.filter(|e| !e.is_empty()) {
        row.push((key("exclude_scopes"), strs(excluded)));
    }
    if !ev.whole.is_empty() {
        row.push((key("whole"), strs(ev.whole)));
    }
    recorder.record("search", row).map_err(EventError::Recorder)
}

/// A Python `int` held as canonical decimal text.
fn decimal(text: Option<&str>) -> PyValue {
    text.and_then(PyValue::int_from_decimal)
        .unwrap_or(PyValue::None)
}
