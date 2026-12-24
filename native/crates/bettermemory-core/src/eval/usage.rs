//! `eval.py`'s last rollups, unit eval-3: the admin-recorded
//! classification (`ADMIN_RECORDED_EVENT_KINDS`,
//! `is_admin_recorded_event`), the tool-usage rollup (`ToolUsageReport`
//! with its `to_dict`, `compute_tool_usage`) and the report document
//! (`ReportDocument`, `compute_report`).
//!
//! The admin-recorded kinds are computed from `eval_model::tools`'
//! two rosters, `_KNOWN_SIDE_EFFECT_KINDS - _IN_SESSION_SIDE_EFFECT_KINDS`,
//! never listed by hand, as the reference forbids a fork of the roster.
//! The clock and the package version are arguments.

use std::collections::{HashMap, HashSet};

use super::{before, compute_eval, compute_threshold_sweep, whole_seconds, Answer, EvalOptions};
use super::{EvalReport, ThresholdSweepReport};
use crate::datetime::DateTime;
use crate::eval_model::{
    is_in_session_side_effect_kind, is_known_side_effect_kind, is_model_use, tool_of_kind, Bound,
    EvalModelError, ToolUsageRow, KNOWN_SIDE_EFFECT_KINDS, RETIRED_TOOLS, TOOLS_WITHOUT_TELEMETRY,
    TOOL_EVENT_KIND_TO_TOOL,
};
use crate::eval_rates::parse_ts;
use crate::events::truthy;
use crate::health_model::{dict, int};
use crate::pyvalue::{type_name, PyError, PyStr, PyValue};
use crate::recall_state::is_settlement;
use crate::records::Memory;
use crate::response_trust::hashable;
use crate::search::num::int_true_div;
use crate::unicode::cps;

/// `ADMIN_RECORDED_ATTRIBUTION_PREFIX`.
pub const ADMIN_RECORDED_ATTRIBUTION_PREFIX: &str = "cli_";

/// `ADMIN_RECORDED_EVENT_KINDS`, `_KNOWN_SIDE_EFFECT_KINDS -
/// _IN_SESSION_SIDE_EFFECT_KINDS`, in code point order: the kinds only an
/// admin surface records.
pub fn admin_recorded_event_kinds() -> impl Iterator<Item = &'static str> {
    KNOWN_SIDE_EFFECT_KINDS
        .iter()
        .copied()
        .filter(|k| !is_in_session_side_effect_kind(&cps(k)))
}

/// `kind in ADMIN_RECORDED_EVENT_KINDS` for a `str` kind.
pub fn is_admin_recorded_kind(kind: &[u32]) -> bool {
    is_known_side_effect_kind(kind) && !is_in_session_side_effect_kind(kind)
}

/// `is_admin_recorded_event(ev)`: `ev.get("kind") in
/// ADMIN_RECORDED_EVENT_KINDS` (a `frozenset` of `str`s: a `str` kind by
/// membership, any other hashable value is absent, and a list or a dict,
/// or a tuple holding one, is TypeError: unhashable type), else a `str`
/// `attribution` that starts with `cli_`. A value that is not a dict has
/// no `.get`: AttributeError, as in the reference.
pub fn is_admin_recorded_event(ev: &PyValue) -> Result<bool, EvalModelError> {
    if !matches!(ev, PyValue::Dict(_)) {
        return Err(EvalModelError::AttributeError(type_name(ev)));
    }
    match ev.get("kind") {
        Some(PyValue::Str(kind)) if is_admin_recorded_kind(kind) => return Ok(true),
        Some(kind) if !hashable(kind) => return Err(EvalModelError::Raised(PyError::TypeError)),
        _ => {}
    }
    let prefix = cps(ADMIN_RECORDED_ATTRIBUTION_PREFIX);
    Ok(matches!(ev.get("attribution"), Some(PyValue::Str(a)) if a.starts_with(&prefix)))
}

/// `ToolUsageReport`.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolUsageReport {
    pub generated_at: DateTime,
    pub window_seconds: Option<i64>,
    pub total_events_scanned: i64,
    pub events_in_window: i64,
    pub total_tool_calls: i64,
    pub rows: Vec<ToolUsageRow>,
    /// The kinds no tool maps and no side-effect roster holds, with their
    /// counts, in the order first met (the reference's dict).
    pub unmapped_event_kinds: Vec<(PyStr, i64)>,
}

impl ToolUsageReport {
    /// `to_dict`, in the reference's key order.
    pub fn to_dict(&self) -> PyValue {
        dict(vec![
            ("generated_at", PyValue::str(&self.generated_at.isoformat())),
            (
                "window_seconds",
                self.window_seconds.map_or(PyValue::None, int),
            ),
            ("total_events_scanned", int(self.total_events_scanned)),
            ("events_in_window", int(self.events_in_window)),
            ("total_tool_calls", int(self.total_tool_calls)),
            (
                "rows",
                PyValue::List(self.rows.iter().map(ToolUsageRow::to_dict).collect()),
            ),
            (
                "unmapped_event_kinds",
                PyValue::Dict(
                    self.unmapped_event_kinds
                        .iter()
                        .map(|(k, n)| (PyValue::Str(k.clone()), int(*n)))
                        .collect(),
                ),
            ),
        ])
    }
}

/// `now - since`, OverflowError when it leaves the calendar (a span past
/// `i64` microseconds leaves it from any `now`).
fn cutoff_of(since: Option<i128>, now: &DateTime) -> Answer<Option<DateTime>> {
    Ok(since
        .map(|span| {
            i64::try_from(span)
                .ok()
                .and_then(|span| now.minus_micros(i128::from(span)).ok())
                .ok_or(EvalModelError::OverflowError)
        })
        .transpose()?)
}

/// The per-tool counters in the reference's order: each tool of
/// `_TOOL_EVENT_KIND_TO_TOOL` in the order its values are first met, then
/// `TOOLS_WITHOUT_TELEMETRY` (a tool already there keeps its place and
/// reads zero again, as the reference's `per_tool[tool] = 0` does).
pub fn tool_counters() -> Vec<(&'static str, i64)> {
    let mut out: Vec<(&'static str, i64)> = Vec::new();
    let mut put = |tool: &'static str| match out.iter_mut().find(|(t, _)| *t == tool) {
        Some(slot) => slot.1 = 0,
        None => out.push((tool, 0)),
    };
    TOOL_EVENT_KIND_TO_TOOL
        .iter()
        .for_each(|&(_, tool)| put(tool));
    TOOLS_WITHOUT_TELEMETRY.iter().for_each(|&tool| put(tool));
    out
}

/// The rollup's rows from the counters and the total: `share` is `count /
/// total` as two ints divide (None when the total is 0), `has_telemetry`
/// is `tool not in TOOLS_WITHOUT_TELEMETRY`; a retired tool with no call has
/// no row; sorted by count descending,
/// then by tool in code point order.
pub fn usage_rows(per_tool: &[(&str, i64)], total_tool_calls: i64) -> Vec<ToolUsageRow> {
    let mut rows: Vec<ToolUsageRow> = per_tool
        .iter()
        .filter(|&&(tool, count)| count != 0 || !RETIRED_TOOLS.contains(&tool))
        .map(|&(tool, count)| {
            let share = (total_tool_calls > 0)
                .then(|| int_true_div(i128::from(count), i128::from(total_tool_calls)));
            let mut row = ToolUsageRow::new(tool, count, share);
            row.has_telemetry = !TOOLS_WITHOUT_TELEMETRY.contains(&tool);
            row
        })
        .collect();
    rows.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tool.cmp(&b.tool)));
    rows
}

/// `compute_tool_usage(events, since=since, now=now)`: the cutoff `now -
/// since` first (OverflowError out of the calendar); a value that is not a
/// dict is skipped before it is counted; every dict is scanned; under a
/// cutoff a dict whose `ts` does not read or is before it is skipped (a
/// naive cutoff is TypeError at the first readable stamp); the rest are in
/// the window, counted before the kind is read; a kind that is not a `str`
/// is then skipped, and so is a settlement (`is_settlement`, TypeError for
/// an unhashable `surface` on a `use` row) and a `use` row no call wrote
/// (`is_model_use`); a kind a tool maps counts as a
/// call of that tool, a known side-effect kind is skipped, any other is
/// tallied as unmapped in the order first met.
pub fn compute_tool_usage(
    events: &[PyValue],
    since: Option<i128>,
    now: &DateTime,
) -> Answer<ToolUsageReport> {
    let cutoff = cutoff_of(since, now)?;
    let mut per_tool = tool_counters();
    let mut unmapped: Vec<(PyStr, i64)> = Vec::new();
    let mut unmapped_at: HashMap<PyStr, usize> = HashMap::new();
    let (mut scanned, mut in_window, mut calls) = (0i64, 0i64, 0i64);
    for ev in events {
        if !matches!(ev, PyValue::Dict(_)) {
            continue;
        }
        scanned += 1;
        if let Some(cutoff) = &cutoff {
            match parse_ts(ev.get("ts")) {
                None => continue,
                Some(ts) if before(&ts, cutoff)? => continue,
                Some(_) => {}
            }
        }
        in_window += 1;
        let Some(PyValue::Str(kind)) = ev.get("kind") else {
            continue;
        };
        if is_settlement(ev)? {
            continue;
        }
        if kind == &cps("use") && !is_model_use(ev) {
            continue;
        }
        if let Some(tool) = tool_of_kind(kind) {
            if let Some(slot) = per_tool.iter_mut().find(|(t, _)| *t == tool) {
                slot.1 += 1;
            }
            calls += 1;
        } else if !is_known_side_effect_kind(kind) {
            match unmapped_at.get(kind) {
                Some(&i) => unmapped[i].1 += 1,
                None => {
                    unmapped_at.insert(kind.clone(), unmapped.len());
                    unmapped.push((kind.clone(), 1));
                }
            }
        }
    }
    Ok(ToolUsageReport {
        generated_at: *now,
        window_seconds: since.map(whole_seconds),
        total_events_scanned: scanned,
        events_in_window: in_window,
        total_tool_calls: calls,
        rows: usage_rows(&per_tool, calls),
        unmapped_event_kinds: unmapped,
    })
}

/// `ReportDocument`. `window_eval` is None when the window is all-time:
/// the reference's `window_eval` is then the same object as
/// `alltime_eval`, which the renderer reads as one column.
#[derive(Clone, Debug, PartialEq)]
pub struct ReportDocument {
    pub generated_at: DateTime,
    pub window_seconds: Option<i64>,
    pub version: PyStr,
    pub active_memory_count: i64,
    pub total_events: i64,
    pub distinct_session_count: i64,
    pub window_eval: Option<EvalReport>,
    pub alltime_eval: EvalReport,
    pub sweep: ThresholdSweepReport,
    pub tool_usage: ToolUsageReport,
}

impl ReportDocument {
    /// The window column: `window_eval`, or `alltime_eval` when they are
    /// the same report.
    pub fn window(&self) -> &EvalReport {
        self.window_eval.as_ref().unwrap_or(&self.alltime_eval)
    }
}

/// `compute_report`'s keyword arguments past `now`, with the reference's
/// defaults but `version`, which the caller gives (the reference's
/// `_package_version()`).
#[derive(Clone, Debug, PartialEq)]
pub struct ReportOptions {
    pub since: Option<i128>,
    pub tombstoned_ids: Option<HashSet<PyStr>>,
    pub version: PyStr,
    pub cold_endorsement_ratio_threshold: f64,
}

/// `compute_report(memories, events, now=now, ...)`: the records taken
/// once; `compute_eval` all-time with the tombstones and the ratio; the
/// window's `compute_eval` only when `since` is set (else the all-time
/// report is the window's); the sweep and the tool usage over the whole
/// log; then the distinct sessions: each dict that is not admin-recorded
/// (`is_admin_recorded_event`, whose TypeError ends the report) and whose
/// `session_id or session` is a non-empty `str`.
pub fn compute_report(
    memories: impl IntoIterator<Item = Memory>,
    events: &[PyValue],
    now: &DateTime,
    options: &ReportOptions,
) -> Answer<ReportDocument> {
    let memory_list: Vec<Memory> = memories.into_iter().collect();
    let mut eval_options = EvalOptions {
        tombstoned_ids: options.tombstoned_ids.clone(),
        cold_endorsement_ratio_threshold: options.cold_endorsement_ratio_threshold,
        ..EvalOptions::default()
    };
    let alltime_eval = compute_eval(memory_list.iter().cloned(), events, now, &eval_options)?;
    let window_eval = match options.since {
        None => None,
        Some(span) => {
            eval_options.since = Some(Bound::Span(span));
            Some(compute_eval(
                memory_list.iter().cloned(),
                events,
                now,
                &eval_options,
            )?)
        }
    };
    let sweep = compute_threshold_sweep(events, None, None, now)?;
    let tool_usage = compute_tool_usage(events, None, now)?;
    let mut sessions: HashSet<&PyStr> = HashSet::new();
    for ev in events {
        if !matches!(ev, PyValue::Dict(_)) || is_admin_recorded_event(ev)? {
            continue;
        }
        let sid = match ev.get("session_id") {
            Some(v) if truthy(v) => Some(v),
            _ => ev.get("session"),
        };
        if let Some(PyValue::Str(sid)) = sid {
            if !sid.is_empty() {
                sessions.insert(sid);
            }
        }
    }
    Ok(ReportDocument {
        generated_at: *now,
        window_seconds: options.since.map(whole_seconds),
        version: options.version.clone(),
        active_memory_count: memory_list.len() as i64,
        total_events: alltime_eval.total_events_scanned,
        distinct_session_count: sessions.len() as i64,
        window_eval,
        alltime_eval,
        sweep,
        tool_usage,
    })
}
