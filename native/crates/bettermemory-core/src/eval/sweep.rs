//! `eval.py`'s threshold sweep, unit eval-2a: `ThresholdSweepReport`
//! with its `to_dict`, `_buffer_sweep_misses`, `_resolve_sweep_buffer`,
//! `_sweep_rows` and `compute_threshold_sweep`: the logged `search_miss`
//! rows replayed under each threshold rule.
//!
//! Of the two invalidation markers the rate surfaces honour, the sweep
//! honours `silent_miss_cutoff` (the latest readable `cutoff_ts`, wherever
//! it sits, retracts every buffered row stamped before it or unreadable)
//! and leaves `miss_ack` alone on purpose: an acknowledged miss is the
//! false positive a stricter rule is judged against. The rules are the
//! reference's dict as `(name, rule)` pairs in insertion order, the names
//! distinct as a dict's keys are.

use std::cmp::Reverse;

use super::{before, whole_seconds, Answer};
use crate::datetime::DateTime;
use crate::eval_model::{EvalModelError, ThresholdRule, ThresholdSweepRow, THRESHOLD_RULES};
use crate::eval_rates::parse_ts;
use crate::health_model::{dict, int};
use crate::pyvalue::{PyStr, PyValue};
use crate::search::num::int_true_div;
use crate::unicode::cps;

/// The rule every other row is measured against.
pub const V1: &str = "v1_top1_high";

/// `ThresholdSweepReport`.
#[derive(Clone, Debug, PartialEq)]
pub struct ThresholdSweepReport {
    pub generated_at: DateTime,
    pub window_seconds: Option<i64>,
    pub total_events_scanned: i64,
    pub events_in_window: i64,
    pub replayable_misses: i64,
    pub skipped_legacy_event_count: i64,
    pub v1_drift: i64,
    pub rows: Vec<ThresholdSweepRow>,
}

impl ThresholdSweepReport {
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
            ("replayable_misses", int(self.replayable_misses)),
            (
                "skipped_legacy_event_count",
                int(self.skipped_legacy_event_count),
            ),
            ("v1_drift", int(self.v1_drift)),
            (
                "rows",
                PyValue::List(self.rows.iter().map(ThresholdSweepRow::to_dict).collect()),
            ),
        ])
    }
}

/// One buffered `search_miss` row: its stamp, its `top_hits` (None for
/// the legacy shape, which no rule can replay) and its
/// `recent_retrieval_count` as an `int`'s decimal text.
#[derive(Clone, Debug, PartialEq)]
pub struct SweepMiss<'a> {
    pub ts: Option<DateTime>,
    pub top_hits: Option<&'a [PyValue]>,
    pub recent: String,
}

/// One replayable row: its hits and its recent count's decimal text.
pub type Replayable<'a> = (&'a [PyValue], String);

/// What `_buffer_sweep_misses` returns.
#[derive(Clone, Debug, PartialEq)]
pub struct SweepBuffer<'a> {
    pub buffered: Vec<SweepMiss<'a>>,
    pub total_events_scanned: i64,
    pub events_in_window: i64,
    pub latest_miss_cutoff: Option<DateTime>,
}

/// `_buffer_sweep_misses(events, cutoff)`: a value that is not a dict is
/// skipped before it is counted; every dict is scanned, and in the window
/// without a cutoff, else when its `ts` reads and is not before it. A
/// `silent_miss_cutoff` keeps the latest readable `cutoff_ts` (strictly
/// later replaces) and is not buffered; only `search_miss` rows go on,
/// dropped under a cutoff when their stamp is unreadable or before it.
/// `top_hits` not a list: a legacy row when `top_hit_ids` is a list, else
/// nothing; a first or second hit that is not a dict: a legacy row; else
/// the hits with the count (an `int` that is not a `bool`, else 0). A
/// naive cutoff is TypeError at the first readable stamp.
pub fn buffer_sweep_misses<'a>(
    events: &'a [PyValue],
    cutoff: Option<&DateTime>,
) -> Answer<SweepBuffer<'a>> {
    let mut out = SweepBuffer {
        buffered: Vec::new(),
        total_events_scanned: 0,
        events_in_window: 0,
        latest_miss_cutoff: None,
    };
    let is =
        |v: Option<&PyValue>, text: &str| matches!(v, Some(PyValue::Str(s)) if *s == cps(text));
    for ev in events {
        if !matches!(ev, PyValue::Dict(_)) {
            continue;
        }
        out.total_events_scanned += 1;
        match cutoff {
            None => out.events_in_window += 1,
            Some(cutoff) => {
                if let Some(ts) = parse_ts(ev.get("ts")) {
                    if !before(&ts, cutoff)? {
                        out.events_in_window += 1;
                    }
                }
            }
        }
        let kind = ev.get("kind");
        if is(kind, "silent_miss_cutoff") {
            if let Some(parsed) = parse_ts(ev.get("cutoff_ts")) {
                let later = match &out.latest_miss_cutoff {
                    None => true,
                    Some(latest) => before(latest, &parsed)?,
                };
                if later {
                    out.latest_miss_cutoff = Some(parsed);
                }
            }
            continue;
        }
        if !is(kind, "search_miss") {
            continue;
        }
        let ts = parse_ts(ev.get("ts"));
        if let Some(cutoff) = cutoff {
            match &ts {
                None => continue,
                Some(t) if before(t, cutoff)? => continue,
                Some(_) => {}
            }
        }
        let legacy = SweepMiss {
            ts,
            top_hits: None,
            recent: "0".to_owned(),
        };
        let Some(PyValue::List(top_hits)) = ev.get("top_hits") else {
            if matches!(ev.get("top_hit_ids"), Some(PyValue::List(_))) {
                out.buffered.push(legacy);
            }
            continue;
        };
        let not_dict = |i: usize| {
            top_hits
                .get(i)
                .is_some_and(|h| !matches!(h, PyValue::Dict(_)))
        };
        if not_dict(0) || not_dict(1) {
            out.buffered.push(legacy);
            continue;
        }
        let recent = match ev.get("recent_retrieval_count") {
            Some(PyValue::Int(t)) => t.clone(),
            _ => "0".to_owned(),
        };
        out.buffered.push(SweepMiss {
            ts,
            top_hits: Some(top_hits),
            recent,
        });
    }
    Ok(out)
}

/// `_resolve_sweep_buffer(buffered, latest_miss_cutoff)`: under a cutoff,
/// a row whose stamp is unreadable or before it is dropped, legacy rows
/// too; the rest split into the replayable rows, in order, and the count
/// of legacy rows.
pub fn resolve_sweep_buffer<'a>(
    buffered: Vec<SweepMiss<'a>>,
    latest_miss_cutoff: Option<&DateTime>,
) -> Answer<(Vec<Replayable<'a>>, i64)> {
    let mut replayable = Vec::new();
    let mut legacy = 0;
    for miss in buffered {
        if let Some(cutoff) = latest_miss_cutoff {
            match &miss.ts {
                None => continue,
                Some(t) if before(t, cutoff)? => continue,
                Some(_) => {}
            }
        }
        match miss.top_hits {
            None => legacy += 1,
            Some(hits) => replayable.push((hits, miss.recent)),
        }
    }
    Ok((replayable, legacy))
}

/// How many replayable rows `rule` flags, its check asked of each in turn.
fn flagged(rule: &ThresholdRule, replayable: &[Replayable<'_>]) -> Answer<i64> {
    let mut n = 0;
    for (hits, recent) in replayable {
        if (rule.check)(hits, recent)? {
            n += 1;
        }
    }
    Ok(n)
}

/// `_sweep_rows(rules_in_use, replayable)`: v1's count (from the rule
/// under the name `v1_top1_high`, 0 without one), then per rule in order
/// its count, the delta from v1's and the share of v1's (None when v1
/// flags none); sorted v1 first, then by count descending, then by name.
pub fn sweep_rows(
    rules_in_use: &[(PyStr, ThresholdRule)],
    replayable: &[Replayable<'_>],
) -> Answer<(i64, Vec<ThresholdSweepRow>)> {
    let v1 = cps(V1);
    let v1_count = match rules_in_use.iter().find(|(name, _)| *name == v1) {
        Some((_, rule)) => flagged(rule, replayable)?,
        None => 0,
    };
    let mut rows = Vec::with_capacity(rules_in_use.len());
    for (name, rule) in rules_in_use {
        let would_flag = flagged(rule, replayable)?;
        rows.push(ThresholdSweepRow {
            rule: name.clone(),
            description: cps(rule.description),
            would_flag,
            delta_from_v1: would_flag - v1_count,
            delta_pct: (v1_count > 0)
                .then(|| int_true_div(i128::from(would_flag), i128::from(v1_count))),
        });
    }
    rows.sort_by(|a, b| {
        let key = |r: &ThresholdSweepRow| (r.rule != v1, Reverse(r.would_flag));
        key(a).cmp(&key(b)).then_with(|| a.rule.cmp(&b.rule))
    });
    Ok((v1_count, rows))
}

/// `compute_threshold_sweep(events, rules=rules, since=since, now=now)`:
/// the cutoff `now - since` (OverflowError out of the calendar, before
/// any event is read); `rules or THRESHOLD_RULES`, so an empty list is
/// every rule; the buffer, its resolution and the rows; `window_seconds`
/// `int(since.total_seconds())`.
pub fn compute_threshold_sweep(
    events: &[PyValue],
    rules: Option<&[(PyStr, ThresholdRule)]>,
    since: Option<i128>,
    now: &DateTime,
) -> Answer<ThresholdSweepReport> {
    let cutoff = since
        .map(|span| {
            i64::try_from(span)
                .ok()
                .and_then(|span| now.minus_micros(i128::from(span)).ok())
                .ok_or(EvalModelError::OverflowError)
        })
        .transpose()?;
    let every: Vec<(PyStr, ThresholdRule)>;
    let rules_in_use = match rules {
        Some(rules) if !rules.is_empty() => rules,
        _ => {
            every = THRESHOLD_RULES.iter().map(|r| (cps(r.name), *r)).collect();
            &every
        }
    };
    let buffer = buffer_sweep_misses(events, cutoff.as_ref())?;
    let (replayable, legacy) =
        resolve_sweep_buffer(buffer.buffered, buffer.latest_miss_cutoff.as_ref())?;
    let (v1_count, rows) = sweep_rows(rules_in_use, &replayable)?;
    Ok(ThresholdSweepReport {
        generated_at: *now,
        window_seconds: since.map(whole_seconds),
        total_events_scanned: buffer.total_events_scanned,
        events_in_window: buffer.events_in_window,
        replayable_misses: replayable.len() as i64,
        skipped_legacy_event_count: legacy,
        v1_drift: replayable.len() as i64 - v1_count,
        rows,
    })
}
