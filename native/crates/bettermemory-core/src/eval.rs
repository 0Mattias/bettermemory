//! `eval.py`, its first four units: the report `compute_eval` returns,
//! `EvalReport`, with its `to_dict` (unit 1); its computation,
//! [`compute_eval`] and [`eval_report`] (`_eval_report`, unit eval-1);
//! the threshold sweep ([`sweep`], unit eval-2a); and the admin-recorded
//! classification, the tool-usage rollup and the report document
//! ([`usage`], unit eval-3). The widening preview follows in a later unit.
//!
//! Counts are `i64`, as `eval_model`'s are. `review` and `surfaces` are
//! the `dict[str, Any]` the reference's `ReviewReport.to_dict()` and
//! `compute_surface_report` make, carried as [`PyValue`]s and passed
//! through `to_dict` as they are. `by_model` keeps the reference's
//! `dict[str, dict[str, int]]` as pairs in insertion order; its keys are
//! distinct, as a `dict`'s are.
//!
//! The clock is an argument: `now` is the caller's
//! `datetime.now(timezone.utc)` where the reference defaults it. A span
//! is a `timedelta` as microseconds (`eval_model::Bound::Span`). Errors
//! are [`EvalRatesError`], the class of the exception the reference
//! raises: TypeError where a naive datetime meets an aware one,
//! OverflowError where a bound leaves the calendar.

use std::collections::{HashMap, HashSet};

use crate::datetime::DateTime;
use crate::eval_model::{
    resolve_window, with_rule_split, Bound, ColdEndorsementMemoriesRow, RateCI,
    SilentMissCandidate, DEFAULT_ENDORSEMENT_MIN_RETRIEVALS, DEFAULT_SILENT_MISS_LIMIT,
};
use crate::eval_rates::{
    cold_endorsement_rows, resolve_audit_telemetry, walk_eval_events, AuditTally, ColdRows,
    EvalRatesError, EvalWalk,
};
use crate::health_model::{clamp_ratio_threshold, dict, int, text, HOOKLESS_REASON};
use crate::pyvalue::{PyError, PyStr, PyValue};
use crate::recall_counters::compute_surface_report;
use crate::records::Memory;
use crate::review_counters::{compute_review_report, link_chains, plus_window};
use crate::search::num::int_true_div;
use crate::time_utils::isoformat_utc_optional;
use crate::unicode;

mod sweep;
mod usage;
pub use sweep::*;
pub use usage::*;

type Answer<T> = Result<T, EvalRatesError>;

/// `EvalReport`. The reference gives its first thirteen fields (through
/// `silent_misses`) no default; [`EvalReport::new`] sets them to zero,
/// None and the empty text, and a caller sets each. The rest take the
/// reference's defaults there: `RateCI(0, 0, None, None, None)` for each
/// rate, `DEFAULT_ENDORSEMENT_MIN_RETRIEVALS`, a ratio threshold of 0.0,
/// False, empty lists and dicts, and None.
#[derive(Clone, Debug, PartialEq)]
pub struct EvalReport {
    pub generated_at: DateTime,
    pub window_seconds: Option<i64>,
    pub scope_filter: Option<PyStr>,
    pub threshold_rule: PyStr,
    pub total_events_scanned: i64,
    pub events_in_window: i64,
    pub retrieval_occurrences: i64,
    pub explicit_endorsements_with_excerpt: i64,
    pub applied_total: i64,
    pub applied_explicit: i64,
    pub turns_audited: i64,
    pub turns_no_signal: i64,
    pub silent_misses: i64,
    pub memory_helped_rate: RateCI,
    pub endorsement_rate: RateCI,
    pub silent_miss_rate: RateCI,
    pub cold_endorsement_memories_rows: Vec<ColdEndorsementMemoriesRow>,
    pub cold_endorsement_memories_total: i64,
    pub endorsement_min_retrievals: i64,
    pub cold_endorsement_ratio_threshold: f64,
    pub cold_endorsement_suppressed: bool,
    pub silent_miss_recent: Vec<SilentMissCandidate>,
    pub repeat_audits: i64,
    pub by_model: Vec<(PyStr, Vec<(PyStr, i64)>)>,
    pub window_start: Option<DateTime>,
    pub window_end: Option<DateTime>,
    pub review: Option<PyValue>,
    pub applied_model: i64,
    pub applied_hook: i64,
    pub surfaces: Option<PyValue>,
}

/// `RateCI(0, 0, None, None, None)`: the default of each rate.
pub const NO_RATE: RateCI = RateCI {
    numerator: 0,
    denominator: 0,
    rate: None,
    lower: None,
    upper: None,
    torn_read: false,
};

impl EvalReport {
    /// A report generated at `generated_at`, every other field zero, None,
    /// empty or the reference's default.
    pub fn new(generated_at: DateTime) -> EvalReport {
        EvalReport {
            generated_at,
            window_seconds: None,
            scope_filter: None,
            threshold_rule: Vec::new(),
            total_events_scanned: 0,
            events_in_window: 0,
            retrieval_occurrences: 0,
            explicit_endorsements_with_excerpt: 0,
            applied_total: 0,
            applied_explicit: 0,
            turns_audited: 0,
            turns_no_signal: 0,
            silent_misses: 0,
            memory_helped_rate: NO_RATE,
            endorsement_rate: NO_RATE,
            silent_miss_rate: NO_RATE,
            cold_endorsement_memories_rows: Vec::new(),
            cold_endorsement_memories_total: 0,
            endorsement_min_retrievals: DEFAULT_ENDORSEMENT_MIN_RETRIEVALS,
            cold_endorsement_ratio_threshold: 0.0,
            cold_endorsement_suppressed: false,
            silent_miss_recent: Vec::new(),
            repeat_audits: 0,
            by_model: Vec::new(),
            window_start: None,
            window_end: None,
            review: None,
            applied_model: 0,
            applied_hook: 0,
            surfaces: None,
        }
    }

    /// `to_dict`, in the reference's key order; `surfaces` only when it
    /// is not None.
    pub fn to_dict(&self) -> PyValue {
        let iso = |dt: Option<&DateTime>| {
            isoformat_utc_optional(dt).map_or(PyValue::None, |s| PyValue::str(&s))
        };
        let by_model = PyValue::Dict(
            self.by_model
                .iter()
                .map(|(model, counts)| {
                    let counts = counts.iter().map(|(k, n)| (text(k), int(*n))).collect();
                    (text(model), PyValue::Dict(counts))
                })
                .collect(),
        );
        let mut out = dict(vec![
            ("generated_at", PyValue::str(&self.generated_at.isoformat())),
            (
                "window_seconds",
                self.window_seconds.map_or(PyValue::None, int),
            ),
            (
                "window",
                dict(vec![
                    ("since", iso(self.window_start.as_ref())),
                    ("until", iso(self.window_end.as_ref())),
                ]),
            ),
            (
                "scope_filter",
                self.scope_filter.as_deref().map_or(PyValue::None, text),
            ),
            ("threshold_rule", text(&self.threshold_rule)),
            ("total_events_scanned", int(self.total_events_scanned)),
            ("events_in_window", int(self.events_in_window)),
            (
                "counts",
                dict(vec![
                    ("retrieval_occurrences", int(self.retrieval_occurrences)),
                    (
                        "explicit_endorsements_with_excerpt",
                        int(self.explicit_endorsements_with_excerpt),
                    ),
                    ("applied_total", int(self.applied_total)),
                    ("applied_explicit", int(self.applied_explicit)),
                    ("applied_model", int(self.applied_model)),
                    ("applied_hook", int(self.applied_hook)),
                    ("turns_audited", int(self.turns_audited)),
                    ("turns_no_signal", int(self.turns_no_signal)),
                    ("silent_misses", int(self.silent_misses)),
                    ("repeat_audits", int(self.repeat_audits)),
                ]),
            ),
            ("by_model", by_model),
            ("memory_helped_rate", self.memory_helped_rate.to_dict()),
            ("endorsement_rate", self.endorsement_rate.to_dict()),
            ("silent_miss_rate", self.silent_miss_rate.to_dict()),
            (
                "cold_endorsement_memories",
                dict(vec![
                    ("min_retrievals", int(self.endorsement_min_retrievals)),
                    (
                        "ratio_threshold",
                        PyValue::Float(self.cold_endorsement_ratio_threshold),
                    ),
                    ("total", int(self.cold_endorsement_memories_total)),
                    (
                        "rows",
                        PyValue::List(
                            self.cold_endorsement_memories_rows
                                .iter()
                                .map(ColdEndorsementMemoriesRow::to_dict)
                                .collect(),
                        ),
                    ),
                    (
                        "suppressed",
                        PyValue::Bool(self.cold_endorsement_suppressed),
                    ),
                    (
                        "suppressed_reason",
                        if self.cold_endorsement_suppressed {
                            PyValue::str(HOOKLESS_REASON)
                        } else {
                            PyValue::None
                        },
                    ),
                ]),
            ),
            (
                "silent_miss_recent",
                PyValue::List(
                    self.silent_miss_recent
                        .iter()
                        .map(SilentMissCandidate::to_dict)
                        .collect(),
                ),
            ),
            ("review", self.review.clone().unwrap_or(PyValue::None)),
        ]);
        let surfaces = self
            .surfaces
            .as_ref()
            .filter(|s| !matches!(s, PyValue::None));
        if let (Some(surfaces), PyValue::Dict(items)) = (surfaces, &mut out) {
            items.push((PyValue::Str(unicode::cps("surfaces")), surfaces.clone()));
        }
        out
    }
}

/// `a < b` of two datetimes: two aware ones as instants, two naive ones by
/// their fields, a naive one against an aware one TypeError.
fn before(a: &DateTime, b: &DateTime) -> Answer<bool> {
    match (a.instant_us(), b.instant_us()) {
        (Some(x), Some(y)) => Ok(x < y),
        (None, None) => Ok(a.wall_micros() < b.wall_micros()),
        _ => Err(PyError::TypeError.into()),
    }
}

/// `a - b` of two datetimes in microseconds, as `before` orders them;
/// TypeError for a naive one and an aware one.
fn span_us(a: &DateTime, b: &DateTime) -> Answer<i128> {
    match (a.instant_us(), b.instant_us()) {
        (Some(x), Some(y)) => Ok(x - y),
        (None, None) => Ok(a.wall_micros() - b.wall_micros()),
        _ => Err(PyError::TypeError.into()),
    }
}

/// `int(span.total_seconds())` of a span of `us` microseconds:
/// `total_seconds` is the quotient by 10**6 correctly rounded to a float,
/// as Python divides two ints, so past 2**53 microseconds it rounds (a
/// span one microsecond short of a whole second can read as that second),
/// and `int` truncates toward zero.
pub fn whole_seconds(us: i128) -> i64 {
    int_true_div(us, 1_000_000).trunc() as i64
}

/// `compute_eval`'s keyword arguments, with the reference's defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct EvalOptions {
    pub since: Option<Bound>,
    pub until: Option<Bound>,
    pub scope: Option<PyStr>,
    pub endorsement_min_retrievals: i64,
    pub silent_miss_limit: i64,
    pub tombstoned_ids: Option<HashSet<PyStr>>,
    pub cold_endorsement_ratio_threshold: f64,
}

impl Default for EvalOptions {
    fn default() -> Self {
        EvalOptions {
            since: None,
            until: None,
            scope: None,
            endorsement_min_retrievals: DEFAULT_ENDORSEMENT_MIN_RETRIEVALS,
            silent_miss_limit: DEFAULT_SILENT_MISS_LIMIT,
            tombstoned_ids: None,
            cold_endorsement_ratio_threshold: 0.0,
        }
    }
}

/// `compute_eval(memories, events, now=now, ...)`: the window from
/// `resolve_window`; `by_id` with a later record of an id replacing an
/// earlier one; the scope test (every id passes without a scope, and with
/// one only an id of `by_id` whose scopes hold it); the walk, the audit
/// tally under the tombstones (none for None), the floor `max(1, n)`, the
/// ratio threshold through `clamp_ratio_threshold`, the cold rows, and
/// [`eval_report`].
pub fn compute_eval(
    memories: impl IntoIterator<Item = Memory>,
    events: &[PyValue],
    now: &DateTime,
    options: &EvalOptions,
) -> Answer<EvalReport> {
    let (cutoff, window_end) = resolve_window(options.since.as_ref(), options.until.as_ref(), now)?;
    let none = HashSet::new();
    let tombstoned = options.tombstoned_ids.as_ref().unwrap_or(&none);
    let mut by_id: HashMap<PyStr, Memory> = HashMap::new();
    for memory in memories {
        by_id.insert(memory.fields.id.clone(), memory);
    }
    let scope = options.scope.as_ref();
    let mut passes_scope = |memory_id: Option<&PyStr>| match (scope, memory_id) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(scope), Some(id)) => by_id
            .get(id)
            .is_some_and(|m| m.fields.scopes.contains(scope)),
    };
    let walk = walk_eval_events(
        events,
        cutoff.as_ref(),
        window_end.as_ref(),
        &mut passes_scope,
    )?;
    let tally = resolve_audit_telemetry(&walk, tombstoned, options.silent_miss_limit)?;
    let floor = options.endorsement_min_retrievals.max(1);
    let ratio_threshold = clamp_ratio_threshold(options.cold_endorsement_ratio_threshold);
    let cold = cold_endorsement_rows(&walk, &by_id, floor, ratio_threshold);
    eval_report(
        now,
        cutoff.as_ref(),
        window_end.as_ref(),
        scope,
        floor,
        ratio_threshold,
        &walk,
        tally,
        cold,
    )
}

/// `_eval_report`: the `EvalReport` from the walk, the audit tally and the
/// cold rows, in the reference's order of effects: `window_seconds` (None
/// without a cutoff, else `int(((window_end or now) - cutoff)
/// .total_seconds())`), the review section over the walk's review rows and
/// the surfaces section over its surface rows with the rule split, both in
/// `[cutoff, window_end)`; then the three rates from their counts.
#[allow(clippy::too_many_arguments)]
pub fn eval_report(
    now: &DateTime,
    cutoff: Option<&DateTime>,
    window_end: Option<&DateTime>,
    scope: Option<&PyStr>,
    floor: i64,
    ratio_threshold: f64,
    walk: &EvalWalk<'_>,
    tally: AuditTally,
    cold: ColdRows,
) -> Answer<EvalReport> {
    let window_seconds = match cutoff {
        None => None,
        Some(cutoff) => Some(whole_seconds(span_us(window_end.unwrap_or(now), cutoff)?)),
    };
    let owned = |rows: &[&PyValue]| -> Vec<PyValue> { rows.iter().map(|r| (*r).clone()).collect() };
    let review = review_section(&owned(&walk.review_rows), cutoff, window_end, now)?;
    let surface_rows = owned(&walk.surface_rows);
    let section: Option<PyValue> = compute_surface_report::<EvalRatesError>(
        &surface_rows,
        cutoff.copied(),
        window_end.copied(),
        None,
    )?;
    let surfaces = with_rule_split(section.as_ref(), &surface_rows, cutoff, window_end)?;
    let mut report = EvalReport::new(*now);
    report.window_seconds = window_seconds;
    report.window_start = cutoff.copied();
    report.window_end = window_end.copied();
    report.review = Some(review);
    report.surfaces = surfaces;
    report.scope_filter = scope.cloned();
    report.threshold_rule = tally.threshold_rule;
    report.total_events_scanned = walk.total_events_scanned;
    report.events_in_window = walk.events_in_window;
    report.retrieval_occurrences = walk.retrieval_occurrences;
    report.explicit_endorsements_with_excerpt = walk.explicit_endorsements_with_excerpt;
    report.applied_total = walk.applied_total;
    report.applied_explicit = walk.applied_explicit;
    report.applied_model = walk.applied_model;
    report.applied_hook = walk.applied_hook;
    report.turns_audited = tally.turns_audited;
    report.turns_no_signal = tally.turns_no_signal;
    report.silent_misses = tally.silent_misses;
    report.cold_endorsement_memories_rows = cold.rows;
    report.cold_endorsement_memories_total = cold.total;
    report.endorsement_min_retrievals = floor;
    report.cold_endorsement_ratio_threshold = ratio_threshold;
    report.cold_endorsement_suppressed = cold.suppressed;
    report.silent_miss_recent = tally.silent_miss_buffer;
    report.repeat_audits = tally.repeat_audits;
    report.by_model = tally
        .by_model
        .iter()
        .map(|(model, counts)| (model.clone(), counts.pairs()))
        .collect();
    report.memory_helped_rate = RateCI::from_counts(
        walk.explicit_endorsements_with_excerpt,
        walk.retrieval_occurrences,
    );
    report.endorsement_rate = RateCI::from_counts(walk.applied_explicit, walk.applied_total);
    report.silent_miss_rate = RateCI::from_counts(tally.silent_misses, tally.turns_audited);
    Ok(report)
}

/// `compute_review_report(rows, start=start, end=end, now=now).to_dict()`
/// with the reference's two TypeErrors that `review_counters`, which reads
/// a naive value as UTC, leaves to its caller. Every row stamp is aware,
/// and when the walk and `window_seconds` have not raised, a naive bound
/// can only be met by rows without a readable stamp, so only `now` is left
/// to meet an aware value: `build_chains` asks `deadline <= now` of each
/// chain left unanswered (after the horizon `end + ANSWER_WINDOW`, whose
/// OverflowError comes first, and the rows' own errors), and
/// `judged_through` asks `min(now, end + ANSWER_WINDOW)` last. The
/// reference's deadline loop walks the chains in the order their first
/// rows were met and stops at the first one left unanswered: OverflowError
/// when that chain's deadline leaves the calendar, else TypeError. So the
/// chains are linked (`link_chains`) and that first one decides.
fn review_section(
    rows: &[PyValue],
    start: Option<&DateTime>,
    end: Option<&DateTime>,
    now: &DateTime,
) -> Answer<PyValue> {
    if now.instant_us().is_none() {
        let horizon = end.map(plus_window).transpose()?;
        let chains = link_chains(rows, horizon.as_ref())?;
        if let Some(open) = chains.iter().find(|c| c.decided.is_none()) {
            plus_window(&open.issued.last().expect("a chain has rows").ts)?;
            return Err(PyError::TypeError.into());
        }
    }
    let report = compute_review_report(rows, start, end, now)?;
    if end.is_some_and(|e| e.instant_us().is_some() != now.instant_us().is_some()) {
        return Err(PyError::TypeError.into());
    }
    Ok(report.to_dict()?)
}
