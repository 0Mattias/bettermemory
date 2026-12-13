//! Units health_stats-1b and health_stats-3: the rollups `compute_health`
//! folds from the walk's record and the store's census.
//!
//! - 1b: `_build_actor_slices` (`health_stats.py` 684-740,
//!   [`build_actor_slices`]), `_count_post_cutoff` (919-934,
//!   [`count_post_cutoff`]), `_silent_miss_stats` (937-1014,
//!   [`silent_miss_stats`]) and `_build_recent_silent_misses` (1017-1069,
//!   [`recent_silent_misses`]);
//! - 3: `provenance_debt` (1750-1776, [`provenance_debt`]) over the
//!   store's three reads, a trait ([`ProvenanceStore`]).
//!
//! Every value ends in `memory_admin(action="health")`'s response, the
//! health CLI and doctor: T2, reproduced exactly. Nothing is written.
//! Datetimes are ordered as Python orders them: by instant when both are
//! aware, by the wall clock when both are naive, TypeError between the two
//! ([`HealthStatsError::TypeError`]); of two stamps at one instant neither
//! is less, so a sort keeps them in the order given. A dict or `Counter`
//! whose order the answer shows is an [`InsertionMap`]; a set whose order
//! no answer shows is a `HashSet` or a `BTreeSet`.

use std::collections::{BTreeSet, HashSet};

use super::accumulator::{before, inc, HealthStatsError, InsertionMap, OrderedCounts};
use super::SilentMissEvent;
use crate::datetime::DateTime;
use crate::health_model::{
    is_text, ActorSlice, ActorSlices, ProvenanceDebt, ProvenanceRow, RecentSilentMiss,
    SilentMissStats, PROVENANCE_ROW_CAP,
};
use crate::models_text::first_summary_line;
use crate::pyvalue::PyStr;
use crate::records::Memory;
use crate::unicode::cps;

type Answer<T> = Result<T, HealthStatsError>;

/// `len(xs)` as a Python int, past `i64::MAX` declined.
fn count_of(n: usize) -> Answer<i64> {
    i64::try_from(n).map_err(|_| HealthStatsError::CountOverflow)
}

// ---------------------------------------------------------------------------
// _build_actor_slices
// ---------------------------------------------------------------------------

/// `_build_actor_slices`' keyword arguments: the memory-side census
/// (`health._MemoryCensus`) and the walk's three actor counters. The
/// models and principals are `defaultdict(Counter)`s, held as maps of
/// counters in insertion order.
#[derive(Clone, Copy, Debug)]
pub struct ActorCensus<'a> {
    pub memories: &'a OrderedCounts<Option<PyStr>>,
    pub memories_in_window: &'a OrderedCounts<Option<PyStr>>,
    pub models: &'a InsertionMap<Option<PyStr>, OrderedCounts<PyStr>>,
    pub principals: &'a InsertionMap<Option<PyStr>, OrderedCounts<PyStr>>,
    pub events: &'a OrderedCounts<Option<PyStr>>,
    pub searches: &'a OrderedCounts<Option<PyStr>>,
    pub applies: &'a OrderedCounts<Option<PyStr>>,
}

impl ActorCensus<'_> {
    /// `slice_for(key)`: each count by `Counter.get(key, 0)`, the models
    /// and principals copied in their order when the key is present (the
    /// reference reads `key in models` first, so no empty counter is
    /// added to the defaultdict).
    fn slice_for(&self, key: &Option<PyStr>) -> ActorSlice {
        let n = |c: &OrderedCounts<Option<PyStr>>| c.get(key).copied().unwrap_or(0);
        let census = |m: &InsertionMap<Option<PyStr>, OrderedCounts<PyStr>>| {
            m.get(key).map_or_else(Vec::new, |c| c.items().to_vec())
        };
        ActorSlice {
            client: key.clone(),
            memories: n(self.memories),
            memories_in_window: n(self.memories_in_window),
            events: n(self.events),
            searches: n(self.searches),
            applies: n(self.applies),
            models: census(self.models),
            principals: census(self.principals),
        }
    }
}

/// `_build_actor_slices(...)`: one slice per key of the union of every
/// counter's keys, the declared ones sorted by memories descending, then
/// by client by code point; None is the undeclared bucket, always present.
pub fn build_actor_slices(census: &ActorCensus<'_>) -> ActorSlices {
    let mut keys: HashSet<&Option<PyStr>> = HashSet::new();
    let counters = [
        census.memories,
        census.memories_in_window,
        census.events,
        census.searches,
        census.applies,
    ];
    for counter in counters {
        keys.extend(counter.items().iter().map(|(k, _)| k));
    }
    for map in [census.models, census.principals] {
        keys.extend(map.items().iter().map(|(k, _)| k));
    }
    let mut declared: Vec<ActorSlice> = keys
        .into_iter()
        .filter(|k| k.is_some())
        .map(|k| census.slice_for(k))
        .collect();
    // key=(-s.memories, s.client or ""): no two clients are equal, so the
    // order is total and the sort's stability is never asked.
    declared.sort_by(|a, b| {
        b.memories
            .cmp(&a.memories)
            .then_with(|| a.client.cmp(&b.client))
    });
    ActorSlices {
        declared,
        undeclared: census.slice_for(&None),
    }
}

// ---------------------------------------------------------------------------
// the silent-miss rollups
// ---------------------------------------------------------------------------

/// `_count_post_cutoff(timestamps, cutoff)`: every stamp when there is no
/// cutoff, else those present and not before it.
pub fn count_post_cutoff(
    timestamps: &[Option<DateTime>],
    cutoff: Option<&DateTime>,
) -> Answer<i64> {
    let Some(cutoff) = cutoff else {
        return count_of(timestamps.len());
    };
    let mut n = 0;
    for ts in timestamps.iter().flatten() {
        // `ts >= cutoff`
        if !before(ts, cutoff)? {
            inc(&mut n)?;
        }
    }
    Ok(n)
}

/// The three filters both rollups share, in the reference's order: a
/// stamp missing or before the cutoff, a tombstoned top hit, an
/// acknowledged event id. True when the event survives.
fn survives(
    ev: &SilentMissEvent,
    cutoff: Option<&DateTime>,
    tombstoned_ids: &HashSet<PyStr>,
    acknowledged_event_ids: &BTreeSet<PyStr>,
) -> Answer<bool> {
    if let Some(cutoff) = cutoff {
        match &ev.ts {
            None => return Ok(false),
            Some(ts) if before(ts, cutoff)? => return Ok(false),
            Some(_) => {}
        }
    }
    if ev
        .top_hit_id
        .as_ref()
        .is_some_and(|id| tombstoned_ids.contains(id))
    {
        return Ok(false);
    }
    if ev
        .event_id
        .as_ref()
        .is_some_and(|id| acknowledged_event_ids.contains(id))
    {
        return Ok(false);
    }
    Ok(true)
}

/// `_silent_miss_stats(audited=, miss_events=, cutoff=, tombstoned_ids=,
/// acknowledged_event_ids=)`: the audits split by verdict (`"no_signal"`
/// apart, None miss-capable), each bucket counted past the cutoff; the
/// surviving misses and their distinct top-hit ids. `acknowledged_event_ids`
/// None is the reference's default (`or set()`).
pub fn silent_miss_stats(
    audited: &[(Option<DateTime>, Option<PyStr>)],
    miss_events: &[SilentMissEvent],
    cutoff: Option<&DateTime>,
    tombstoned_ids: &HashSet<PyStr>,
    acknowledged_event_ids: Option<&BTreeSet<PyStr>>,
) -> Answer<SilentMissStats> {
    let empty = BTreeSet::new();
    let acknowledged = acknowledged_event_ids.unwrap_or(&empty);
    let no_signal = |v: &Option<PyStr>| v.as_ref().is_some_and(|v| is_text(v, "no_signal"));
    let capable: Vec<Option<DateTime>> = audited
        .iter()
        .filter(|(_, v)| !no_signal(v))
        .map(|(ts, _)| *ts)
        .collect();
    let silent: Vec<Option<DateTime>> = audited
        .iter()
        .filter(|(_, v)| no_signal(v))
        .map(|(ts, _)| *ts)
        .collect();
    let audited_total = count_post_cutoff(&capable, cutoff)?;
    let no_signal_total = count_post_cutoff(&silent, cutoff)?;
    let mut miss_total = 0;
    let mut unique_ids: HashSet<&PyStr> = HashSet::new();
    for ev in miss_events {
        if !survives(ev, cutoff, tombstoned_ids, acknowledged)? {
            continue;
        }
        inc(&mut miss_total)?;
        if let Some(id) = &ev.top_hit_id {
            unique_ids.insert(id);
        }
    }
    Ok(SilentMissStats {
        audited_total,
        miss_total,
        unique_miss_memories: count_of(unique_ids.len())?,
        no_signal_total,
    })
}

/// `datetime.min.replace(tzinfo=timezone.utc)`: the key of a miss with no
/// stamp.
const FLOOR: DateTime = DateTime {
    year: 1,
    month: 1,
    day: 1,
    hour: 0,
    minute: 0,
    second: 0,
    microsecond: 0,
    offset_us: Some(0),
};

/// `_build_recent_silent_misses(miss_events, cutoff=, tombstoned_ids=,
/// acknowledged_event_ids=, cap=)`: the surviving misses newest first by
/// their datetime (a missing stamp keyed at the aware floor), those at one
/// instant in the order given, then `[:cap]` as Python slices (a negative
/// cap counts from the end). The reference's default cap is
/// [`crate::health_model::RECENT_SILENT_MISSES_CAP`].
///
/// A sort of two or more keys where one is naive and another aware is
/// TypeError: any comparison sort compares every adjacent pair of its
/// answer, and such a mix has one at the boundary of the two.
pub fn recent_silent_misses(
    miss_events: &[SilentMissEvent],
    cutoff: Option<&DateTime>,
    tombstoned_ids: &HashSet<PyStr>,
    acknowledged_event_ids: &BTreeSet<PyStr>,
    cap: i64,
) -> Answer<Vec<RecentSilentMiss>> {
    let mut surviving: Vec<(DateTime, RecentSilentMiss)> = Vec::new();
    for ev in miss_events {
        if !survives(ev, cutoff, tombstoned_ids, acknowledged_event_ids)? {
            continue;
        }
        surviving.push((
            ev.ts.unwrap_or(FLOOR),
            RecentSilentMiss {
                event_id: ev.event_id.clone(),
                top_hit_id: ev.top_hit_id.clone(),
                query_preview: ev.query_preview.clone(),
                ts: ev.ts.as_ref().map(|t| cps(&t.isoformat_utc())),
            },
        ));
    }
    // A fast path only: a single survivor cannot mix naive and aware, so
    // the check below has nothing to find under two.
    if surviving.len() >= 2 {
        let aware = surviving.iter().any(|(k, _)| k.offset_us.is_some());
        let naive = surviving.iter().any(|(k, _)| k.offset_us.is_none());
        if aware && naive {
            return Err(HealthStatsError::TypeError);
        }
    }
    // reverse=True keeps equal keys in their given order, as a stable sort
    // by the reversed comparison does.
    surviving.sort_by(|(a, _), (b, _)| match (b.instant_us(), a.instant_us()) {
        (Some(x), Some(y)) => x.cmp(&y),
        _ => b.wall_micros().cmp(&a.wall_micros()),
    });
    let len = surviving.len();
    let end = if cap >= 0 {
        usize::try_from(cap).map_or(len, |c| c.min(len))
    } else {
        usize::try_from(cap.unsigned_abs()).map_or(0, |back| len.saturating_sub(back))
    };
    surviving.truncate(end);
    Ok(surviving.into_iter().map(|(_, row)| row).collect())
}

// ---------------------------------------------------------------------------
// provenance_debt
// ---------------------------------------------------------------------------

/// The store's reads `provenance_debt` makes (`Store.has_key`,
/// `Store.provenance_counts()`, `Store.unaccounted_ids()`), in that order.
pub trait ProvenanceStore {
    /// What a read raises, passed up as it is.
    type Error;
    /// `Store.has_key`: `self._key is not None`, whether the store holds
    /// the key it signs with. A read key kept only for checking
    /// (`Store._read_key`, `can_verify`) is not that key: a reader that
    /// holds one and no signing key answers false, and the debt is None.
    /// An adapter binds this to `Reopened::has_key` or
    /// `ReaderKeys::has_key`, never to a verify flag.
    fn has_key(&mut self) -> bool;
    /// `Store.provenance_counts()`: `(label, count)` in the dict's order.
    fn provenance_counts(&mut self) -> Result<Vec<(PyStr, i64)>, Self::Error>;
    /// `Store.unaccounted_ids()`: newest first.
    fn unaccounted_ids(&mut self) -> Result<Vec<PyStr>, Self::Error>;
}

/// `provenance_debt(store, memories)`: None when the store holds no key;
/// else the counts as read, the unaccounted total (every id, repeats
/// included) and a row per id the memories hold, in the ids' order, up to
/// [`PROVENANCE_ROW_CAP`]. Of two memories with one id the last is read,
/// as the reference's dict keeps it.
pub fn provenance_debt<S: ProvenanceStore>(
    store: &mut S,
    memories: &[Memory],
) -> Result<Option<ProvenanceDebt>, S::Error> {
    if !store.has_key() {
        return Ok(None);
    }
    let counts = store.provenance_counts()?;
    let ids = store.unaccounted_ids()?;
    let by_id: std::collections::HashMap<&PyStr, &Memory> =
        memories.iter().map(|m| (&m.fields.id, m)).collect();
    let mut rows: Vec<ProvenanceRow> = Vec::new();
    for memory_id in &ids {
        if rows.len() >= PROVENANCE_ROW_CAP {
            break;
        }
        let Some(memory) = by_id.get(memory_id) else {
            continue;
        };
        rows.push(ProvenanceRow {
            id: memory.fields.id.clone(),
            scopes: memory.fields.scopes.clone(),
            summary: first_summary_line(&memory.fields.body, 80),
            created: memory.fields.created,
        });
    }
    Ok(Some(ProvenanceDebt {
        counts,
        // len(ids): a Vec's length is within i64 on every target the
        // crate builds for, so this one count saturates rather than being
        // declined; the saturation is unreachable (README, the bound).
        unaccounted_total: i64::try_from(ids.len()).unwrap_or(i64::MAX),
        unaccounted: rows,
    }))
}
