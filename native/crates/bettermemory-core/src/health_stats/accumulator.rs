//! Unit health_stats-1a: `_StatsAccumulator` (`health_stats.py` 178-681),
//! the single walk over the event log that `health.compute_health` makes,
//! with `_parse_silent_miss_event` (127-175) and the record its `rollups`
//! freezes, `_AccumulatorRollups` (66-124).
//!
//! Every value here ends in `memory_admin(action="health")`'s response, the
//! health CLI and doctor: T2, reproduced exactly. A stamp is read as CPython
//! 3.13.13 reads it, an offset under one second as UTC
//! (`utc_below_a_second`), where the crate's reader follows 3.14 (datetime
//! D1). Nothing is written. An event is a `dict[str, Any]` read as a
//! [`PyValue`]; a `Counter` or a
//! `dict` whose order a later caller reads is an [`InsertionMap`], in the
//! order of first insertion as Python keeps it; the sessions and the
//! acknowledged ids are sets whose order no caller reads. Datetimes are
//! ordered as Python orders them, by instant ([`DateTime::instant_us`]),
//! never by their fields, so of two stamps at one instant the first seen
//! keeps its own spelling. Every count is an `i64` raised by `checked_add`:
//! past `i64::MAX` the walk declines ([`HealthStatsError::CountOverflow`]),
//! a bound of the port no real log reaches (every count starts at zero).

use std::borrow::Borrow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::Hash;

use crate::control_tokens::defang_control_tokens;
use crate::datetime::{parse_event_ts, DateTime};
use crate::durability::canonical_marker;
use crate::eval::is_admin_recorded_event;
use crate::eval_model::EvalModelError;
use crate::events::{event_id_list, is_audit_row, truthy, EventsError};
use crate::health_model::{
    endorsement_tier, is_hook_telemetry_event, is_text, AppliedTier, HealthModelError, MemoryStats,
};
use crate::pyvalue::{PyStr, PyValue};
use crate::time_utils::ensure_utc;
use crate::unicode::cps;

/// Why the walk has no answer. The reference raises in the first three
/// cases, and its `compute_health` then raises whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthStatsError {
    /// An event that is not a dict: `.get` of it is AttributeError in the
    /// reference, whose callers never hand one in.
    NotADict,
    /// AttributeError: a dict key that is not a `str` met `str.endswith`
    /// in `events.is_audit_row`.
    AttributeError,
    /// TypeError: an unhashable `kind` (a list or a dict) met
    /// `eval.is_admin_recorded_event`, or a naive seeded datetime was
    /// ordered against an aware stamp.
    TypeError,
    /// A count past `i64::MAX`, where a Python `int` goes on: a bound of
    /// the port.
    CountOverflow,
}

impl HealthStatsError {
    /// The reference's exception class, or `CountOverflow`.
    pub fn name(self) -> &'static str {
        match self {
            HealthStatsError::NotADict | HealthStatsError::AttributeError => "AttributeError",
            HealthStatsError::TypeError => "TypeError",
            HealthStatsError::CountOverflow => "CountOverflow",
        }
    }
}

type Answer<T> = Result<T, HealthStatsError>;

fn from_eval(e: EvalModelError) -> HealthStatsError {
    match e {
        EvalModelError::AttributeError(_) => HealthStatsError::NotADict,
        _ => HealthStatsError::TypeError,
    }
}

fn from_model(e: HealthModelError) -> HealthStatsError {
    match e {
        HealthModelError::AttributeError => HealthStatsError::NotADict,
        _ => HealthStatsError::TypeError,
    }
}

fn from_events(e: EventsError) -> HealthStatsError {
    match e {
        EventsError::AttributeError => HealthStatsError::AttributeError,
    }
}

/// `n += 1` without passing `i64::MAX`.
pub(super) fn inc(n: &mut i64) -> Answer<()> {
    *n = n.checked_add(1).ok_or(HealthStatsError::CountOverflow)?;
    Ok(())
}

/// A Python `dict` (or `Counter`) as far as the walk uses one: the keys in
/// the order first inserted, a later write to a key kept in its place.
#[derive(Clone, Debug, PartialEq)]
pub struct InsertionMap<K: Eq + Hash, V> {
    items: Vec<(K, V)>,
    index: HashMap<K, usize>,
}

/// A `Counter` in insertion order.
pub type OrderedCounts<K> = InsertionMap<K, i64>;

impl<K: Eq + Hash, V> Default for InsertionMap<K, V> {
    fn default() -> Self {
        InsertionMap {
            items: Vec::new(),
            index: HashMap::new(),
        }
    }
}

impl<K: Clone + Eq + Hash, V> InsertionMap<K, V> {
    /// The entries in insertion order.
    pub fn items(&self) -> &[(K, V)] {
        &self.items
    }

    /// `d.get(key)`.
    pub fn get<Q: Hash + Eq + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.index.get(key).map(|&i| &self.items[i].1)
    }

    /// `d[key] = value`.
    pub fn insert(&mut self, key: K, value: V) {
        match self.index.get(&key) {
            Some(&i) => self.items[i].1 = value,
            None => {
                self.index.insert(key.clone(), self.items.len());
                self.items.push((key, value));
            }
        }
    }
}

impl<K: Clone + Eq + Hash> InsertionMap<K, i64> {
    /// `counter[key] += 1`.
    pub fn bump(&mut self, key: K) -> Answer<()> {
        match self.index.get(&key) {
            Some(&i) => inc(&mut self.items[i].1),
            None => {
                self.insert(key, 1);
                Ok(())
            }
        }
    }
}

/// `a < b` as Python orders two datetimes: by instant when both are aware,
/// by the wall clock when both are naive, TypeError between the two.
pub(super) fn before(a: &DateTime, b: &DateTime) -> Answer<bool> {
    match (a.instant_us(), b.instant_us()) {
        (Some(x), Some(y)) => Ok(x < y),
        (None, None) => Ok(a.wall_micros() < b.wall_micros()),
        _ => Err(HealthStatsError::TypeError),
    }
}

/// `ensure_utc(parse_event_ts(value))`: a `str` that parses, else None,
/// its offset read as CPython 3.13.13 reads it (`utc_below_a_second`).
fn event_ts(value: Option<&PyValue>) -> Option<DateTime> {
    match value {
        Some(PyValue::Str(s)) => ensure_utc(parse_event_ts(s)).map(utc_below_a_second),
        _ => None,
    }
}

/// An offset of zero hours, minutes and seconds with a non-zero fraction
/// (`+00:00:00.5`, `-000000.5`) is UTC with the fraction dropped, as
/// CPython 3.11.15, 3.12.13 and 3.13.13 read it. The crate's reader keeps
/// such an offset (datetime stated difference D1, as 3.14.10 reads it);
/// every stamp the walk reads ends in a T2 field, so the walk reads it as
/// 3.13.13 does. An offset of a second or more is the reader's, fraction
/// and all, in every release.
fn utc_below_a_second(dt: DateTime) -> DateTime {
    match dt.offset_us {
        Some(o) if o.unsigned_abs() < 1_000_000 => DateTime {
            offset_us: Some(0),
            ..dt
        },
        _ => dt,
    }
}

/// `ev.get(a) or ev.get(b) or ...`: the first truthy value, else the last.
fn first_truthy<'a>(ev: &'a PyValue, names: &[&str]) -> Option<&'a PyValue> {
    let mut last = None;
    for name in names {
        last = ev.get(name);
        if last.is_some_and(truthy) {
            break;
        }
    }
    last
}

/// `_event_id_list(value)`, a missing value read as None.
fn ids(value: Option<&PyValue>) -> Vec<PyStr> {
    value.map_or_else(Vec::new, event_id_list)
}

/// `value == "literal"`: only a `str` of those code points.
fn is_str(value: Option<&PyValue>, text: &str) -> bool {
    matches!(value, Some(PyValue::Str(s)) if is_text(s, text))
}

/// A non-empty `str` value.
fn nonempty_str(value: Option<&PyValue>) -> Option<&PyStr> {
    match value {
        Some(PyValue::Str(s)) if !s.is_empty() => Some(s),
        _ => None,
    }
}

/// One entry of `_parse_silent_miss_event`'s answer.
#[derive(Clone, Debug, PartialEq)]
pub struct SilentMissEvent {
    pub ts: Option<DateTime>,
    pub top_hit_id: Option<PyStr>,
    pub event_id: Option<PyStr>,
    pub query_preview: Option<PyStr>,
}

/// `_parse_silent_miss_event(ev)`: the first `top_hits` entry's `str` id,
/// a `str` `event_id`, the redacted preview (or the first 32 code points of
/// a raw `str` query) with each control token by its bare name, and the
/// stamp.
pub fn parse_silent_miss_event(ev: &PyValue) -> Answer<SilentMissEvent> {
    if !matches!(ev, PyValue::Dict(_)) {
        return Err(HealthStatsError::NotADict);
    }
    let top_hit_id = match ev.get("top_hits") {
        Some(PyValue::List(hits)) => match hits.first() {
            Some(first @ PyValue::Dict(_)) => match first.get("id") {
                Some(PyValue::Str(id)) => Some(id.clone()),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    };
    let event_id = match ev.get("event_id") {
        Some(PyValue::Str(id)) => Some(id.clone()),
        _ => None,
    };
    let preview = match ev.get("probe_query") {
        Some(query @ PyValue::Dict(_)) => match query.get("preview") {
            Some(PyValue::Str(p)) => Some(p.as_slice()),
            _ => None,
        },
        Some(PyValue::Str(raw)) => Some(&raw[..raw.len().min(32)]),
        _ => None,
    };
    Ok(SilentMissEvent {
        ts: event_ts(ev.get("ts")),
        top_hit_id,
        event_id,
        query_preview: preview.map(defang_control_tokens),
    })
}

/// `_AccumulatorRollups`.
#[derive(Clone, Debug, PartialEq)]
pub struct AccumulatorRollups {
    pub marker_fires: OrderedCounts<PyStr>,
    pub marker_overrides: OrderedCounts<PyStr>,
    pub sessions: BTreeSet<PyStr>,
    pub actor_events: OrderedCounts<Option<PyStr>>,
    pub actor_searches: OrderedCounts<Option<PyStr>>,
    pub actor_applies: OrderedCounts<Option<PyStr>>,
    pub total_events: i64,
    pub orphan_use_events: i64,
    /// Each `(ts, verdict)` of an audit that is not a repeat.
    pub silent_miss_audited: Vec<(Option<DateTime>, Option<PyStr>)>,
    pub silent_miss_events: Vec<SilentMissEvent>,
    pub latest_miss_cutoff: Option<DateTime>,
    pub acknowledged_miss_event_ids: BTreeSet<PyStr>,
    /// One list per `by_id` key in its order; each entry a dict of `kind`,
    /// `ts` and `note`.
    pub resolution_events_by_id: Vec<(PyStr, Vec<PyValue>)>,
    pub earliest_retrieval_by_id: InsertionMap<PyStr, DateTime>,
    pub hook_telemetry_events: i64,
}

/// `_StatsAccumulator`: `by_id` is held and mutated in place, as the
/// reference's dict is; [`StatsAccumulator::rollups`] gives it back.
#[derive(Clone, Debug)]
pub struct StatsAccumulator {
    by_id: Vec<(PyStr, MemoryStats)>,
    index: HashMap<PyStr, usize>,
    tombstoned_ids: HashSet<PyStr>,
    resolution: Vec<Vec<PyValue>>,
    marker_fires: OrderedCounts<PyStr>,
    marker_overrides: OrderedCounts<PyStr>,
    sessions: BTreeSet<PyStr>,
    actor_events: OrderedCounts<Option<PyStr>>,
    actor_searches: OrderedCounts<Option<PyStr>>,
    actor_applies: OrderedCounts<Option<PyStr>>,
    total_events: i64,
    orphan_use_events: i64,
    silent_miss_audited: Vec<(Option<DateTime>, Option<PyStr>)>,
    silent_miss_events: Vec<SilentMissEvent>,
    latest_miss_cutoff: Option<DateTime>,
    acknowledged_miss_event_ids: BTreeSet<PyStr>,
    earliest_retrieval_by_id: InsertionMap<PyStr, DateTime>,
    hook_telemetry_events: i64,
}

impl StatsAccumulator {
    /// `_StatsAccumulator(by_id=..., tombstoned_ids=...)`. `by_id` is the
    /// dict's items in order; a repeated key keeps its first place and its
    /// last value, as a dict built from pairs does.
    pub fn new(by_id: Vec<(PyStr, MemoryStats)>, tombstoned_ids: HashSet<PyStr>) -> Self {
        let mut table: Vec<(PyStr, MemoryStats)> = Vec::with_capacity(by_id.len());
        let mut index: HashMap<PyStr, usize> = HashMap::with_capacity(by_id.len());
        for (key, stats) in by_id {
            match index.get(&key) {
                Some(&i) => table[i].1 = stats,
                None => {
                    index.insert(key.clone(), table.len());
                    table.push((key, stats));
                }
            }
        }
        StatsAccumulator {
            resolution: vec![Vec::new(); table.len()],
            by_id: table,
            index,
            tombstoned_ids,
            marker_fires: InsertionMap::default(),
            marker_overrides: InsertionMap::default(),
            sessions: BTreeSet::new(),
            actor_events: InsertionMap::default(),
            actor_searches: InsertionMap::default(),
            actor_applies: InsertionMap::default(),
            total_events: 0,
            orphan_use_events: 0,
            silent_miss_audited: Vec::new(),
            silent_miss_events: Vec::new(),
            latest_miss_cutoff: None,
            acknowledged_miss_event_ids: BTreeSet::new(),
            earliest_retrieval_by_id: InsertionMap::default(),
            hook_telemetry_events: 0,
        }
    }

    /// The per-memory stats as the walk has left them, in `by_id`'s order.
    pub fn by_id(&self) -> &[(PyStr, MemoryStats)] {
        &self.by_id
    }

    /// `handle_event(ev)`: the total, the session tally (a non-empty `str`
    /// of `session` or `session_id`, admin-recorded rows left out), the
    /// actor pivot, then the handler of a `str` kind.
    pub fn handle_event(&mut self, ev: &PyValue) -> Answer<()> {
        if !matches!(ev, PyValue::Dict(_)) {
            return Err(HealthStatsError::NotADict);
        }
        inc(&mut self.total_events)?;
        if let Some(PyValue::Str(sess)) = first_truthy(ev, &["session", "session_id"]) {
            if !sess.is_empty()
                && !is_admin_recorded_event(ev).map_err(from_eval)?
                && !self.sessions.contains(sess)
            {
                self.sessions.insert(sess.clone());
            }
        }
        self.note_actor(ev)?;
        let Some(PyValue::Str(kind)) = ev.get("kind") else {
            return Ok(());
        };
        let handler: fn(&mut Self, &PyValue) -> Answer<()> = match () {
            () if is_text(kind, "search") => Self::handle_search,
            () if is_text(kind, "show") => Self::handle_show,
            () if is_text(kind, "use") => Self::handle_use,
            () if is_text(kind, "update") => Self::handle_update,
            () if is_text(kind, "verify") => Self::handle_verify,
            () if is_text(kind, "write") => Self::handle_write,
            () if is_text(kind, "turn_audited") => Self::handle_turn_audited,
            () if is_text(kind, "search_miss") => Self::handle_search_miss,
            () if is_text(kind, "silent_miss_cutoff") => Self::handle_silent_miss_cutoff,
            () if is_text(kind, "miss_ack") => Self::handle_miss_ack,
            () => return Ok(()),
        };
        handler(self, ev)
    }

    /// `_handle_search`: each id of `returned`, `memory_ids` or `hit_ids`
    /// (the first truthy) known to `by_id`, duplicates included, and the
    /// earliest stamp of its retrieval.
    fn handle_search(&mut self, ev: &PyValue) -> Answer<()> {
        let ts = event_ts(ev.get("ts"));
        for mid in ids(first_truthy(ev, &["returned", "memory_ids", "hit_ids"])) {
            let Some(&i) = self.index.get(&mid) else {
                continue;
            };
            inc(&mut self.by_id[i].1.retrieval_count)?;
            if let Some(ts) = ts {
                let earlier = match self.earliest_retrieval_by_id.get(&mid) {
                    None => true,
                    Some(prev) => before(&ts, prev)?,
                };
                if earlier {
                    self.earliest_retrieval_by_id.insert(mid, ts);
                }
            }
        }
        Ok(())
    }

    /// `_handle_show`: a non-empty `str` id known to `by_id`.
    fn handle_show(&mut self, ev: &PyValue) -> Answer<()> {
        if let Some(mid) = nonempty_str(ev.get("id")) {
            if let Some(&i) = self.index.get(mid) {
                inc(&mut self.by_id[i].1.show_count)?;
            }
        }
        Ok(())
    }

    /// `_handle_use`: the coverage count first, then each distinct id of
    /// `ids` or `memory_ids` in first-seen order.
    fn handle_use(&mut self, ev: &PyValue) -> Answer<()> {
        self.note_hook_telemetry(ev)?;
        let outcome = ev.get("outcome");
        let ts = event_ts(ev.get("ts"));
        let tier = endorsement_tier(ev).map_err(from_model)?;
        let mut seen: HashSet<PyStr> = HashSet::new();
        for mid in ids(first_truthy(ev, &["ids", "memory_ids"])) {
            if seen.contains(&mid) {
                continue;
            }
            let Some(&i) = self.index.get(&mid) else {
                if !self.tombstoned_ids.contains(&mid) {
                    inc(&mut self.orphan_use_events)?;
                }
                seen.insert(mid);
                continue;
            };
            seen.insert(mid);
            let stats = &mut self.by_id[i].1;
            if let Some(tier) = tier {
                inc(&mut stats.applied_count)?;
                if tier == AppliedTier::Auto {
                    inc(&mut stats.auto_applied_count)?;
                } else {
                    inc(&mut stats.explicit_applied_count)?;
                    if tier == AppliedTier::Hook {
                        inc(&mut stats.hook_applied_count)?;
                    } else {
                        inc(&mut stats.model_applied_count)?;
                    }
                }
            } else if is_str(outcome, "ignored") {
                inc(&mut stats.ignored_count)?;
            } else if is_str(outcome, "contradicted") {
                inc(&mut stats.contradicted_count)?;
                if let Some(ts) = ts {
                    if later_than(stats.last_contradicted_at.as_ref(), &ts)? {
                        stats.last_contradicted_at = Some(ts);
                    }
                }
                self.resolution[i].push(resolution_entry("contradicted", ev));
            } else if is_str(outcome, "corrected") {
                inc(&mut stats.corrected_count)?;
                self.resolution[i].push(resolution_entry("corrected", ev));
            }
            let stats = &mut self.by_id[i].1;
            if let Some(ts) = ts {
                if later_than(stats.last_used_at.as_ref(), &ts)? {
                    stats.last_used_at = Some(ts);
                }
            }
        }
        Ok(())
    }

    /// `_handle_update`.
    fn handle_update(&mut self, ev: &PyValue) -> Answer<()> {
        self.handle_resolution(ev, "update")
    }

    /// `_handle_verify`.
    fn handle_verify(&mut self, ev: &PyValue) -> Answer<()> {
        self.handle_resolution(ev, "verify")
    }

    /// `_handle_update` and `_handle_verify`: a non-empty `str` id gains an
    /// entry when `by_id` holds it.
    fn handle_resolution(&mut self, ev: &PyValue, kind: &str) -> Answer<()> {
        if let Some(mid) = nonempty_str(ev.get("id")) {
            if let Some(&i) = self.index.get(mid) {
                self.resolution[i].push(resolution_entry(kind, ev));
            }
        }
        Ok(())
    }

    /// `_handle_write`: an audit row's markers, each by its canonical name.
    fn handle_write(&mut self, ev: &PyValue) -> Answer<()> {
        let PyValue::Dict(fields) = ev else {
            return Err(HealthStatsError::NotADict);
        };
        if !is_audit_row(&cps("write"), fields).map_err(from_events)? {
            return Ok(());
        }
        for marker in ids(ev.get("markers")) {
            self.marker_fires.bump(canonical_marker(&marker))?;
        }
        for marker in ids(ev.get("markers_acknowledged")) {
            self.marker_overrides.bump(canonical_marker(&marker))?;
        }
        Ok(())
    }

    /// `_handle_turn_audited`: the coverage count, then, unless `repeat` is
    /// truthy, the stamp and a `str` verdict.
    fn handle_turn_audited(&mut self, ev: &PyValue) -> Answer<()> {
        self.note_hook_telemetry(ev)?;
        if ev.get("repeat").is_some_and(truthy) {
            return Ok(());
        }
        let verdict = match ev.get("verdict") {
            Some(PyValue::Str(v)) => Some(v.clone()),
            _ => None,
        };
        self.silent_miss_audited
            .push((event_ts(ev.get("ts")), verdict));
        Ok(())
    }

    /// `_handle_search_miss`.
    fn handle_search_miss(&mut self, ev: &PyValue) -> Answer<()> {
        let parsed = parse_silent_miss_event(ev)?;
        self.silent_miss_events.push(parsed);
        Ok(())
    }

    /// `_handle_miss_ack`: a non-empty `str` `event_id`.
    fn handle_miss_ack(&mut self, ev: &PyValue) -> Answer<()> {
        if let Some(target) = nonempty_str(ev.get("event_id")) {
            if !self.acknowledged_miss_event_ids.contains(target) {
                self.acknowledged_miss_event_ids.insert(target.clone());
            }
        }
        Ok(())
    }

    /// `_handle_silent_miss_cutoff`: a later cutoff extends the window, an
    /// older or equal one is ignored.
    fn handle_silent_miss_cutoff(&mut self, ev: &PyValue) -> Answer<()> {
        if let Some(cutoff) = event_ts(ev.get("cutoff_ts")) {
            if later_than(self.latest_miss_cutoff.as_ref(), &cutoff)? {
                self.latest_miss_cutoff = Some(cutoff);
            }
        }
        Ok(())
    }

    /// `_note_hook_telemetry`.
    fn note_hook_telemetry(&mut self, ev: &PyValue) -> Answer<()> {
        if is_hook_telemetry_event(ev).map_err(from_model)? {
            inc(&mut self.hook_telemetry_events)?;
        }
        Ok(())
    }

    /// `_note_actor`: every event under its `actor`'s non-empty `str`
    /// client (None otherwise); a `search` and an applied `use` also under
    /// their own pivots, once per event.
    fn note_actor(&mut self, ev: &PyValue) -> Answer<()> {
        let client = match ev.get("actor") {
            Some(actor @ PyValue::Dict(_)) => nonempty_str(actor.get("client")).cloned(),
            _ => None,
        };
        let kind = ev.get("kind");
        if is_str(kind, "search") {
            self.actor_searches.bump(client.clone())?;
        } else if is_str(kind, "use") && is_str(ev.get("outcome"), "applied") {
            self.actor_applies.bump(client.clone())?;
        }
        self.actor_events.bump(client)
    }

    /// `rollups()`: the frozen record, and `by_id` as the walk left it.
    pub fn rollups(self) -> (Vec<(PyStr, MemoryStats)>, AccumulatorRollups) {
        let resolution_events_by_id = self
            .by_id
            .iter()
            .map(|(key, _)| key.clone())
            .zip(self.resolution)
            .collect();
        let rollups = AccumulatorRollups {
            marker_fires: self.marker_fires,
            marker_overrides: self.marker_overrides,
            sessions: self.sessions,
            actor_events: self.actor_events,
            actor_searches: self.actor_searches,
            actor_applies: self.actor_applies,
            total_events: self.total_events,
            orphan_use_events: self.orphan_use_events,
            silent_miss_audited: self.silent_miss_audited,
            silent_miss_events: self.silent_miss_events,
            latest_miss_cutoff: self.latest_miss_cutoff,
            acknowledged_miss_event_ids: self.acknowledged_miss_event_ids,
            resolution_events_by_id,
            earliest_retrieval_by_id: self.earliest_retrieval_by_id,
            hook_telemetry_events: self.hook_telemetry_events,
        };
        (self.by_id, rollups)
    }
}

/// `prev is None or ts > prev`.
fn later_than(prev: Option<&DateTime>, ts: &DateTime) -> Answer<bool> {
    match prev {
        None => Ok(true),
        Some(prev) => before(prev, ts),
    }
}

/// `_append_resolution`'s entry: `ts` when a `str`, the note when a `str`
/// with each control token by its bare name, else None.
fn resolution_entry(kind: &str, ev: &PyValue) -> PyValue {
    let ts = match ev.get("ts") {
        Some(PyValue::Str(s)) => PyValue::Str(s.clone()),
        _ => PyValue::None,
    };
    let note = match ev.get("note") {
        Some(PyValue::Str(s)) => PyValue::Str(defang_control_tokens(s)),
        _ => PyValue::None,
    };
    PyValue::Dict(vec![
        (PyValue::str("kind"), PyValue::str(kind)),
        (PyValue::str("ts"), ts),
        (PyValue::str("note"), note),
    ])
}
