//! What `memory_verify` decides and says around its stamp (unit
//! h_verify-2c of `handlers/verify.py`): `_stamp_or_stale`'s `home_it`
//! (669-671), its stale answer (674-700) and its words for an OSError
//! (701-706), and `_verify_response` (717-773).
//!
//! Nothing here writes: an event is the keywords
//! `deps.recorder.record("verify", ...)` is given, in call order
//! ([`Row`]), for the caller to record before it answers, as the
//! reference records before it returns. The stamped record is read
//! through [`Stamped`], the fields `_verify_response` reads.

use super::{is_callers_tree, Machine, Refused};
use crate::datetime::DateTime;
use crate::events::truthy;
use crate::fsdata::Fs;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::symbols::SymbolDriftReport;
use crate::time_utils::isoformat_utc_optional;
use crate::unicode::cps;
use crate::use_tokens::Row;

/// The kind of every event here.
pub const EVENT: &str = "verify";

/// The stale answer's `hint`.
pub const STALE_HINT: &str = "Not verified: another call changed or verified this memory meanwhile. Read it with memory_show, and send this again if it still holds.";

/// The advisory's `note`, given where a citation is missing.
pub const ADVISORY_NOTE: &str = "Advisory only — no staleness verdict reads this. Each name was looked up by AST in the file the body cites; a miss means that file parses and binds the name nowhere.";

/// `_stamp_or_stale`'s `home_it`: `anchor is None and anchoring is not
/// None and _is_callers_tree(live_root, anchoring.caller_root)`.
/// `caller_root` is None for no anchoring, else `anchoring.caller_root`,
/// read only without an anchor.
pub fn home_it<F: Fs + ?Sized>(
    m: &Machine<'_, F>,
    anchor: bool,
    caller_root: Option<&mut dyn FnMut() -> Option<PyStr>>,
    live_root: Option<&[u32]>,
) -> Result<bool, Refused> {
    if anchor {
        return Ok(false);
    }
    let Some(caller_root) = caller_root else {
        return Ok(false);
    };
    let root = caller_root();
    is_callers_tree(m, live_root, root.as_deref())
}

/// An event to record, then the answer to give.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    /// `deps.recorder.record("verify", **event)`.
    pub event: Row,
    pub response: PyValue,
}

fn key(name: &str) -> PyValue {
    PyValue::str(name)
}

fn text(value: &[u32]) -> PyValue {
    PyValue::Str(value.to_vec())
}

fn texts(values: &[PyStr]) -> PyValue {
    PyValue::List(values.iter().map(|v| text(v)).collect())
}

/// `_stamp_or_stale`'s answer to a ConcurrentUpdateError: its
/// `memory_id` and `current_updated`.
pub fn stale(memory_id: &[u32], current_updated: &DateTime) -> Said {
    let updated = PyValue::str(&current_updated.isoformat_utc());
    Said {
        event: vec![
            (key("status"), key("stale")),
            (key("id"), text(memory_id)),
            (key("current_updated"), updated.clone()),
        ],
        response: PyValue::Dict(vec![
            (key("status"), key("stale")),
            (key("memory_id"), text(memory_id)),
            (key("current_updated"), updated),
            (key("hint"), key(STALE_HINT)),
        ]),
    }
}

/// The ValueError `_stamp_or_stale` raises for an OSError under the
/// stamp: `exc` is `str()` of it.
pub fn stamp_failed(memory_id: &[u32], exc: &[u32]) -> PyStr {
    let mut out = cps("failed to verify memory ");
    out.extend_from_slice(memory_id);
    out.extend(cps(": "));
    out.extend_from_slice(exc);
    out
}

/// A path target map as the record holds it.
pub type Targets = [(PyStr, Option<PyStr>)];

/// The fields of the stamped record `_verify_response` reads.
#[derive(Clone, Copy, Debug)]
pub struct Stamped<'a> {
    pub id: &'a [u32],
    pub last_verified_at: Option<&'a DateTime>,
    pub updated: &'a DateTime,
    pub verified_paths: &'a [PyStr],
    pub verified_commits: &'a [PyStr],
    pub verified_versions: &'a [PyStr],
    pub verified_absent_paths: &'a [PyStr],
    pub verified_path_targets: Option<&'a Targets>,
    pub verified_absent_path_targets: Option<&'a Targets>,
    pub claims: &'a [PyStr],
    pub verified_head: Option<&'a [u32]>,
}

impl<'a> From<&'a Memory> for Stamped<'a> {
    fn from(memory: &'a Memory) -> Self {
        let f = &memory.fields;
        Stamped {
            id: &f.id,
            last_verified_at: f.last_verified_at.as_ref(),
            updated: &f.updated,
            verified_paths: &f.verified_paths,
            verified_commits: &f.verified_commits,
            verified_versions: &f.verified_versions,
            verified_absent_paths: &f.verified_absent_paths,
            verified_path_targets: f.verified_path_targets.as_deref(),
            verified_absent_path_targets: f.verified_absent_path_targets.as_deref(),
            claims: &f.claims,
            verified_head: f.verified_head.as_deref(),
        }
    }
}

fn targets(map: &Targets) -> PyValue {
    PyValue::Dict(
        map.iter()
            .map(|(path, target)| (text(path), target.as_deref().map_or(PyValue::None, text)))
            .collect(),
    )
}

/// `_verify_response(deps, memory, note, symbol_drift)`: the event's
/// keywords and the response.
pub fn verify_response(
    memory: Stamped<'_>,
    note: Option<&[u32]>,
    symbol_drift: &SymbolDriftReport,
) -> Said {
    let missing = symbol_drift.missing().len();
    let verified_at =
        isoformat_utc_optional(memory.last_verified_at).map_or(PyValue::None, |t| PyValue::str(&t));
    let head = memory.verified_head.map_or(PyValue::None, text);
    let mut event = vec![
        (key("id"), text(memory.id)),
        (key("last_verified_at"), verified_at.clone()),
        (key("note"), note.map_or(PyValue::None, text)),
        (key("verified_paths"), texts(memory.verified_paths)),
        (key("verified_commits"), texts(memory.verified_commits)),
        (key("verified_versions"), texts(memory.verified_versions)),
        (
            key("verified_absent_paths"),
            texts(memory.verified_absent_paths),
        ),
    ];
    if !memory.claims.is_empty() {
        event.push((key("claims"), texts(memory.claims)));
    }
    if memory.verified_head.is_some_and(|h| !h.is_empty()) {
        event.push((key("verified_head"), head.clone()));
    }
    if missing > 0 {
        event.push((key("symbol_drift_missing"), PyValue::int(missing as i128)));
    }
    let mut response = vec![
        (key("verified"), text(memory.id)),
        (key("last_verified_at"), verified_at),
        (
            key("updated"),
            PyValue::str(&memory.updated.isoformat_utc()),
        ),
    ];
    let map = |held: Option<&Targets>| held.map_or(PyValue::None, targets);
    // What is empty is left out.
    let recorded = [
        ("verified_paths", texts(memory.verified_paths)),
        ("verified_commits", texts(memory.verified_commits)),
        ("verified_versions", texts(memory.verified_versions)),
        ("verified_absent_paths", texts(memory.verified_absent_paths)),
        ("verified_path_targets", map(memory.verified_path_targets)),
        (
            "verified_absent_path_targets",
            map(memory.verified_absent_path_targets),
        ),
        ("claims", texts(memory.claims)),
        ("verified_head", head),
    ];
    response.extend(
        recorded
            .into_iter()
            .filter(|(_, value)| truthy(value))
            .map(|(name, value)| (key(name), value)),
    );
    if symbol_drift.truthy() {
        let mut advisory: Vec<(PyValue, PyValue)> = symbol_drift
            .to_dict()
            .into_iter()
            .map(|(name, list)| (key(name), texts(&list)))
            .collect();
        if missing > 0 {
            advisory.push((key("note"), key(ADVISORY_NOTE)));
        }
        response.push((key("symbol_drift"), PyValue::Dict(advisory)));
    }
    Said {
        event,
        response: PyValue::Dict(response),
    }
}
