//! The recent rejections of a search hit or a shown record (`_response.py`
//! 1745-1895, 1994-2030): `ResponseBuilder.attach_recent_negative_outcomes`
//! and `recent_rejections`, over the store's two use-event reads of
//! [`ObjectionStore`].

use std::collections::{HashMap, HashSet};

use crate::control_tokens::named_tokens;
use crate::datetime::{parse_event_ts, DateError, DateTime};
use crate::events::{event_id_items, truthy, wrote_text};
use crate::health_model::timestamp;
use crate::pyvalue::{PyStr, PyValue};
use crate::response_objections::{ObjectionStore, ReadError};
use crate::response_reason::{claim_at_index, NEGATIVE_OUTCOME_WINDOW_DAYS};
use crate::response_trust::{get, set, Row};

/// `_response.settled_at` by id: when each record was made or last
/// verified. A rejection at or before that moment objects to nothing, and
/// so does one at or before the last change of the record's text, which
/// [`recent_rejections`] reads in the log.
pub type Settled = HashMap<PyStr, DateTime>;

/// `settled_at(record)`: the later of `created` and `last_verified_at`,
/// `created` where they are the same instant. A naive value, which no
/// store read answers, is ordered as if it were UTC.
pub fn settled_at(created: &DateTime, last_verified_at: Option<&DateTime>) -> DateTime {
    match last_verified_at {
        Some(verified) if instant(verified) > instant(created) => *verified,
        _ => *created,
    }
}

fn instant(at: &DateTime) -> i128 {
    at.instant_us().unwrap_or_else(|| at.wall_micros())
}

/// What escapes `recent_rejections`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RejectionFault {
    /// A store read raised.
    Read(ReadError),
    /// `now - timedelta(days=30)` fell out of the years 1 to 9999
    /// (OverflowError).
    Date(DateError),
    /// A naive `now` reached the window's computation
    /// ([`NaiveNowNotPorted`]).
    NotPorted(NaiveNowNotPorted),
}

/// The decline for a naive `now` where the reference reads it: the
/// reference's `now.timestamp()` reads a naive value in the host's local
/// zone, which this build does not port. Both callers of the reference
/// pass an aware `utcnow()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NaiveNowNotPorted;

/// One use event of a hit's timeline, as the reference's entry dict.
struct Use {
    ts: DateTime,
    instant: i128,
    outcome: PyValue,
    auto: bool,
    session: PyValue,
    note: PyValue,
    claim_excerpt: PyValue,
}

fn same(text: &[u32], word: &str) -> bool {
    text.iter().copied().eq(word.chars().map(u32::from))
}

/// `row.get(first) or row.get(second)`.
fn or_value(row: &[(PyValue, PyValue)], first: &str, second: &str) -> PyValue {
    match get(row, first) {
        Some(v) if truthy(v) => v.clone(),
        _ => get(row, second).cloned().unwrap_or(PyValue::None),
    }
}

/// The per-hit timelines: each `use` event in the window, once per hit id
/// it names, in the events' order.
fn timelines(events: &[Row], hit_ids: &HashSet<&PyStr>, cutoff: f64) -> HashMap<PyStr, Vec<Use>> {
    let mut per_id: HashMap<PyStr, Vec<Use>> = HashMap::new();
    for event in events {
        if !matches!(get(event, "kind"), Some(PyValue::Str(k)) if same(k, "use")) {
            continue;
        }
        let Some(PyValue::Str(ts_str)) = get(event, "ts") else {
            continue;
        };
        let Some(ts) = parse_event_ts(ts_str) else {
            continue;
        };
        // `parse_event_ts` answers an aware value, so both are there.
        let (Some(instant), Ok(stamp)) = (ts.instant_us(), timestamp(&ts)) else {
            continue;
        };
        if stamp < cutoff {
            continue;
        }
        let mut seen: HashSet<PyStr> = HashSet::new();
        for (i, mid) in event_id_items(&or_value(event, "ids", "memory_ids")) {
            if !hit_ids.contains(&mid) || !seen.insert(mid.clone()) {
                continue;
            }
            // The index is never negative, so `_claim_at_index` cannot
            // raise here.
            let excerpt = claim_at_index(event, i as i64)
                .ok()
                .flatten()
                .map_or(PyValue::None, PyValue::Str);
            per_id.entry(mid).or_default().push(Use {
                ts,
                instant,
                outcome: get(event, "outcome").cloned().unwrap_or(PyValue::None),
                auto: get(event, "auto").is_some_and(truthy),
                session: or_value(event, "session", "session_id"),
                note: named_tokens(get(event, "note").unwrap_or(&PyValue::None)),
                claim_excerpt: named_tokens(&excerpt),
            });
        }
    }
    per_id
}

/// One entry of `recent_negative_outcomes`, its keys in the reference's
/// order.
fn entry(label: &str, bucket: &[&Use]) -> Option<PyValue> {
    let last = bucket.last()?;
    Some(PyValue::Dict(vec![
        (PyValue::str("outcome"), PyValue::str(label)),
        (
            PyValue::str("most_recent_ts"),
            PyValue::str(&last.ts.isoformat_utc()),
        ),
        (
            PyValue::str("count_in_window"),
            PyValue::int(bucket.len() as i128),
        ),
        (PyValue::str("session_id"), last.session.clone()),
        (PyValue::str("note"), last.note.clone()),
        (PyValue::str("claim_excerpt"), last.claim_excerpt.clone()),
    ]))
}

/// `ResponseBuilder.attach_recent_negative_outcomes`: sets
/// `recent_negative_outcomes` on each row of `out` whose paired hit id
/// (`hits`) was ignored or contradicted within `window_days` of `now`,
/// after the id's moment in `settled`, and not applied since by a use not
/// marked `auto`. A naive `now` that
/// reaches the window (`out`, `hits` and `events` all non-empty) is
/// declined ([`NaiveNowNotPorted`]) and `out` is left as it was: the
/// reference reads it in the host's local zone.
pub fn attach_recent_negative_outcomes(
    out: &mut [Row],
    hits: &[PyStr],
    events: &[Row],
    now: &DateTime,
    window_days: i64,
    settled: &Settled,
) -> Result<(), NaiveNowNotPorted> {
    if out.is_empty() || hits.is_empty() || events.is_empty() {
        return Ok(());
    }
    let hit_ids: HashSet<&PyStr> = hits.iter().collect();
    // `timestamp` fails only on a naive value.
    let now_ts = timestamp(now).map_err(|_| NaiveNowNotPorted)?;
    // `float - int`: the product is converted to the nearest float first.
    let cutoff = now_ts - (i128::from(window_days) * 86_400) as f64;
    let mut per_id = timelines(events, &hit_ids, cutoff);

    for (row, hit) in out.iter_mut().zip(hits) {
        let Some(timeline) = per_id.get_mut(hit) else {
            continue;
        };
        // `list.sort` is stable; aware datetimes order by their instant.
        timeline.sort_by_key(|u| u.instant);
        let mut ignored: Vec<&Use> = Vec::new();
        let mut contradicted: Vec<&Use> = Vec::new();
        let settled_us = settled.get(hit).map(instant);
        for entry in timeline.iter() {
            if settled_us.is_some_and(|at| entry.instant <= at) {
                continue;
            }
            let PyValue::Str(outcome) = &entry.outcome else {
                continue;
            };
            if same(outcome, "applied") && !entry.auto {
                ignored.clear();
                contradicted.clear();
            } else if same(outcome, "ignored") {
                ignored.push(entry);
            } else if same(outcome, "contradicted") {
                contradicted.push(entry);
            }
        }
        let entries: Vec<PyValue> = [("ignored", ignored), ("contradicted", contradicted)]
            .iter()
            .filter_map(|(label, bucket)| entry(label, bucket))
            .collect();
        if !entries.is_empty() {
            set(row, "recent_negative_outcomes", PyValue::List(entries));
        }
    }
    Ok(())
}

/// `recent_rejections`: per id of `records` (each record's id with its
/// [`settled_at`]) that a negative use named within
/// `NEGATIVE_OUTCOME_WINDOW_DAYS` of `now` (in code point order), the
/// entries `attach_recent_negative_outcomes` gives it; ids left without an
/// entry are left out. The window's `use` and `update` rows are read only
/// when a negative use names a wanted id, and only those ids are asked
/// for; an update of a record's text settles what came before it. A
/// naive `now` is declined ([`RejectionFault::NotPorted`]) only where
/// the reference would read it in the host's zone: after both reads, when
/// the second answered events.
pub fn recent_rejections(
    store: &mut dyn ObjectionStore,
    records: &Settled,
    now: &DateTime,
) -> Result<Vec<(PyStr, Vec<PyValue>)>, RejectionFault> {
    let window_us = i128::from(NEGATIVE_OUTCOME_WINDOW_DAYS) * 86_400_000_000;
    let since = now.minus_micros(window_us).map_err(RejectionFault::Date)?;
    let mut rejected: Vec<PyStr> = Vec::new();
    for event in store.negative_uses(&since).map_err(RejectionFault::Read)? {
        for (_, mid) in event_id_items(&or_value(&event, "ids", "memory_ids")) {
            if records.contains_key(&mid) {
                rejected.push(mid);
            }
        }
    }
    if rejected.is_empty() {
        return Ok(Vec::new());
    }
    rejected.sort();
    rejected.dedup();
    let events = store
        .events_of_kinds(&["use", "update", "write"], &since, Some(&rejected))
        .map_err(RejectionFault::Read)?;
    let mut settled = records.clone();
    for event in &events {
        let Some(at) = wrote_text(event).and_then(|id| settled.get_mut(id)) else {
            continue;
        };
        if let Some(PyValue::Str(ts)) = get(event, "ts") {
            if let Some(ts) = parse_event_ts(ts).filter(|ts| instant(ts) > instant(at)) {
                *at = ts;
            }
        }
    }
    let mut rows: Vec<Row> = rejected
        .iter()
        .map(|mid| vec![(PyValue::str("id"), PyValue::Str(mid.clone()))])
        .collect();
    attach_recent_negative_outcomes(
        &mut rows,
        &rejected,
        &events,
        now,
        NEGATIVE_OUTCOME_WINDOW_DAYS,
        &settled,
    )
    .map_err(RejectionFault::NotPorted)?;
    Ok(rejected
        .into_iter()
        .zip(rows)
        .filter_map(|(mid, row)| match get(&row, "recent_negative_outcomes") {
            Some(PyValue::List(entries)) if !entries.is_empty() => Some((mid, entries.clone())),
            _ => None,
        })
        .collect())
}
