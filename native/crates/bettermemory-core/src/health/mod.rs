//! `health.py`: the report behind `memory_admin(action="health")`, over a
//! store's memories and its event log. The buckets are here; the commit
//! drift of the caller's repository and of the others ([`estate`]) is read
//! through [`EstateReads`].
//!
//! The rollups of one walk over the events are `health_stats`', the types
//! and their caps `health_model`'s, the recommendations
//! `health_recommend`'s and the reply `health_summary`'s.
//!
//! A store's times are aware; a naive one is read as UTC, where the
//! reference raises TypeError.

pub mod estate;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

pub use estate::{EstateReads, Located};

use crate::admission::DriftScope;
use crate::attestation_paths::{commit_paths, Raised};
use crate::claims::literal::load_claims;
use crate::claims::Claim;
use crate::commit_anchors::Failure;
use crate::datetime::DateTime;
use crate::git_read_budget::Scope;
use crate::handlers::show::verdict_memory;
use crate::health_model::{
    clamp_ratio_threshold, freshest_touch_ts, is_weakly_endorsed, timestamp,
    ColdEndorsementMemories, DeadWeight, HealthModelError, HealthReport, MarkerStats, MemoryStats,
    ScopeHealth, TelemetryCoverage, VerificationDebt, COLD_ENDORSEMENT_CAP, ENDORSEMENT_GRACE_DAYS,
    HOOKLESS_REASON, RECENT_SILENT_MISSES_CAP, VERIFICATION_DEBT_CAP,
};
use crate::health_recommend::{self, compute_recommendations};
use crate::health_roots::EstateProgress;
use crate::health_stats::scopes::rare_scopes;
use crate::health_stats::{
    build_actor_slices, recent_silent_misses, silent_miss_stats, AccumulatorRollups, ActorCensus,
    HealthStatsError, InsertionMap, OrderedCounts, StatsAccumulator,
};
use crate::models_text::first_summary_line;
use crate::pysyntax::literal::LiteralError;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{Category, Memory, Origin};
use crate::unicode::cps;
use crate::verify::anchors::{commit_drift_anchor_paths, AnchorError};
use crate::verify_anchoring::anchor::Anchoring;

const DAY_US: i128 = 86_400_000_000;

/// What stops a report. `E` is what a read of [`EstateReads`] raises.
#[derive(Debug)]
pub enum Error<E> {
    Reads(E),
    /// `ReadDeadline` where nothing catches it.
    Deadline,
    Paths(Raised),
    Anchors(AnchorError),
    Claims(LiteralError),
    Project(Failure),
    Model(HealthModelError),
    Stats(HealthStatsError),
    Recommend(health_recommend::Error),
}

impl<E> From<HealthModelError> for Error<E> {
    fn from(e: HealthModelError) -> Self {
        Error::Model(e)
    }
}

impl<E> From<HealthStatsError> for Error<E> {
    fn from(e: HealthStatsError) -> Self {
        Error::Stats(e)
    }
}

/// The thresholds `compute_health` takes.
#[derive(Clone, Debug)]
pub struct Settings {
    pub window_days: i64,
    pub heavily_used_top_k: i64,
    /// Read as 1 below 1.
    pub heavily_used_min_applied: i64,
    pub verification_stale_days: i64,
    pub cold_endorsement_min_retrievals: i64,
    pub cold_endorsement_ratio_threshold: f64,
    /// The stop hook's rows the caller counted; None where it counted
    /// none, which reads as covered.
    pub hook_telemetry_events: Option<i64>,
    /// `[scopes] typo_exceptions`.
    pub typo_scope_exceptions: Vec<PyStr>,
    /// The other repositories read in one call; None reads them all.
    pub estate_root_limit: Option<usize>,
}

/// Whose commit drift the report counts, and where the other records' is
/// read.
pub struct Caller<'c, D> {
    pub origin: Option<&'c Origin>,
    pub anchoring: &'c mut Anchoring,
    pub admission: &'c mut D,
    /// The rotation of the other repositories, kept between calls.
    pub progress: &'c Mutex<EstateProgress>,
    /// `time.monotonic()`.
    pub clock: &'c dyn Fn() -> f64,
}

/// What a record's commit leg is read from.
#[derive(Clone, Debug)]
pub struct Leg {
    pub id: String,
    pub repo: Option<PyStr>,
    pub worktree: Option<PyStr>,
    pub anchors: Vec<PyStr>,
    pub claims: Vec<Claim>,
    pub verified_head: Option<PyStr>,
    /// A recorded path no checkout here answers for.
    pub unmapped: bool,
}

impl Leg {
    /// Whether anything the record claims can be checked mechanically.
    pub fn checkable(&self) -> bool {
        !self.anchors.is_empty() || !self.claims.is_empty()
    }
}

/// A datetime as an instant.
fn at(d: &DateTime) -> i128 {
    d.assume_utc().instant_us().expect("an aware datetime")
}

/// `_days_before(now, days)`: held at the first and last datetimes.
fn days_before(now: &DateTime, days: i64) -> DateTime {
    let bound = |year, month, day, hour, sixty, microsecond| DateTime {
        year,
        month,
        day,
        hour,
        minute: sixty,
        second: sixty,
        microsecond,
        offset_us: now.offset_us,
    };
    now.minus_micros(i128::from(days) * DAY_US)
        .unwrap_or_else(|_| {
            if days >= 0 {
                bound(1, 1, 1, 0, 0, 0)
            } else {
                bound(9999, 12, 31, 23, 59, 999_999)
            }
        })
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

type PerClient = InsertionMap<Option<PyStr>, OrderedCounts<PyStr>>;

/// `counter[client][value] += 1` for a value declared.
fn declared(
    counts: &mut PerClient,
    client: &Option<PyStr>,
    value: &Option<PyStr>,
) -> Result<(), HealthStatsError> {
    let Some(value) = value.as_ref().filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    let mut own = counts.get(client).cloned().unwrap_or_default();
    own.bump(value.clone())?;
    counts.insert(client.clone(), own);
    Ok(())
}

/// `_HealthCensus`: what one walk of the memories records.
struct Census {
    stats: Vec<(PyStr, MemoryStats)>,
    legs: Vec<Leg>,
    memories: OrderedCounts<Option<PyStr>>,
    in_window: OrderedCounts<Option<PyStr>>,
    models: PerClient,
    principals: PerClient,
}

fn census<R: EstateReads>(
    memories: &[Memory],
    cutoff: &DateTime,
    reads: &mut R,
) -> Result<Census, Error<R::Error>> {
    let home = reads.home();
    let mut out = Census {
        stats: Vec::with_capacity(memories.len()),
        legs: Vec::with_capacity(memories.len()),
        memories: OrderedCounts::default(),
        in_window: OrderedCounts::default(),
        models: PerClient::default(),
        principals: PerClient::default(),
    };
    for m in memories {
        let f = &m.fields;
        let mut stats = MemoryStats::new(
            f.id.clone(),
            f.scopes.clone(),
            first_summary_line(&f.body, 80),
            f.created,
            f.updated,
        );
        stats.last_verified_at = f.last_verified_at;
        stats.last_corroborated = m.last_corroborated;
        stats.category = f.category;
        out.stats.push((f.id.clone(), stats));
        let actor = f.actor.as_ref();
        let client = actor.and_then(|a| a.client.clone());
        out.memories.bump(client.clone())?;
        if at(&f.created) >= at(cutoff) {
            out.in_window.bump(client.clone())?;
        }
        if let Some(actor) = actor {
            declared(&mut out.models, &client, &actor.model)?;
            declared(&mut out.principals, &client, &actor.principal)?;
        }
        let read = verdict_memory(m);
        let paths = commit_paths(&read.record).map_err(Error::Paths)?;
        let mut users = |name: &[u32]| reads.user_home(name);
        let anchors = commit_drift_anchor_paths(&read.body, &paths, home.as_deref(), &mut users)
            .map_err(Error::Anchors)?;
        let raw: Vec<PyValue> = read.claims.into_iter().map(PyValue::Str).collect();
        out.legs.push(Leg {
            id: read.id,
            repo: read.origin_repo,
            worktree: read.worktree_root,
            anchors,
            claims: load_claims(&raw).map_err(Error::Claims)?,
            verified_head: read.verified_head,
            unmapped: false,
        });
    }
    Ok(out)
}

/// `_marker_stats`: each marker's fires and overrides, busiest first.
fn marker_stats(rollups: &AccumulatorRollups) -> Vec<MarkerStats> {
    let (fires, overrides) = (&rollups.marker_fires, &rollups.marker_overrides);
    let mut names: Vec<&PyStr> = fires
        .items()
        .iter()
        .chain(overrides.items())
        .map(|(k, _)| k)
        .collect();
    names.sort();
    names.dedup();
    let mut out: Vec<MarkerStats> = names
        .into_iter()
        .map(|marker| MarkerStats {
            marker: marker.clone(),
            fire_count: fires.get(marker).copied().unwrap_or(0),
            override_count: overrides.get(marker).copied().unwrap_or(0),
        })
        .collect();
    out.sort_by_key(|s| Reverse(s.total()));
    out
}

/// `_dead_weight_bucket`: the memories retrieved and never applied, oldest
/// first, and whether the store's telemetry can say so at all.
fn dead_weight(
    stats: &[(PyStr, MemoryStats)],
    rollups: &AccumulatorRollups,
    counted: Option<i64>,
    now: &DateTime,
    cutoff: &DateTime,
) -> Result<(Vec<MemoryStats>, Option<TelemetryCoverage>), HealthModelError> {
    let coverage = counted.map(|counted| {
        let events = counted.max(rollups.hook_telemetry_events);
        let covered = events > 0;
        TelemetryCoverage {
            cold_endorsement_suppressed: !covered,
            reason: (!covered).then(|| cps(HOOKLESS_REASON)),
            ..TelemetryCoverage::new(events, covered, !covered)
        }
    });
    let mut out = Vec::new();
    if coverage.as_ref().is_some_and(|c| !c.covered) {
        return Ok((out, coverage));
    }
    let grace_cutoff_ts = timestamp(&days_before(now, ENDORSEMENT_GRACE_DAYS))?;
    let cutoff_ts = timestamp(cutoff)?;
    for (id, s) in stats {
        let first = rollups.earliest_retrieval_by_id.get(id);
        let judged = DeadWeight {
            category: s.category,
            freshest_ts: freshest_touch_ts(
                &s.created,
                &s.updated,
                s.last_verified_at.as_ref(),
                s.last_corroborated.as_ref(),
            )?,
            retrieval_count: s.retrieval_count,
            applied_count: s.applied_count,
            has_unresolved_contradiction: s.has_unresolved_contradiction()?,
            earliest_retrieval_ts: first.map(timestamp).transpose()?,
            cutoff_ts,
            grace_cutoff_ts,
        };
        if judged.is_dead_weight() {
            out.push(s.clone());
        }
    }
    out.sort_by_key(|s| at(&s.created));
    Ok((out, coverage))
}

/// The latest use, else the last change: how two equal counts are ordered.
fn last_active(s: &MemoryStats) -> i128 {
    at(s.last_used_at.as_ref().unwrap_or(&s.updated))
}

/// `_usage_buckets`: the memories never retrieved, those applied most, and
/// those with a contradiction nothing has settled.
struct Usage {
    cold: Vec<MemoryStats>,
    heavily_used: Vec<MemoryStats>,
    contradicted: Vec<MemoryStats>,
}

fn usage(
    stats: &[(PyStr, MemoryStats)],
    cutoff: &DateTime,
    settings: &Settings,
) -> Result<Usage, HealthModelError> {
    let all = || stats.iter().map(|(_, s)| s);
    let mut cold: Vec<MemoryStats> = all()
        .filter(|s| {
            s.category != Some(Category::Ambient)
                && at(&s.created) < at(cutoff)
                && s.retrieval_count == 0
        })
        .cloned()
        .collect();
    cold.sort_by_key(|s| at(&s.created));
    let floor = settings.heavily_used_min_applied.max(1);
    let mut heavily_used: Vec<MemoryStats> = all()
        .filter(|s| s.applied_count >= floor)
        .cloned()
        .collect();
    heavily_used.sort_by_key(|s| Reverse((s.applied_count, last_active(s))));
    heavily_used.truncate(usize::try_from(settings.heavily_used_top_k).unwrap_or(0));
    let mut contradicted = Vec::new();
    for s in all() {
        if s.has_unresolved_contradiction()? {
            contradicted.push(s.clone());
        }
    }
    contradicted
        .sort_by_key(|s| Reverse(at(s.last_contradicted_at.as_ref().unwrap_or(&s.updated))));
    Ok(Usage {
        cold,
        heavily_used,
        contradicted,
    })
}

/// `_scope_buckets`' rollup: a memory of several scopes counts in each;
/// the scope with the most memories first.
fn scope_health(
    stats: &[(PyStr, MemoryStats)],
    dead: &[MemoryStats],
    usage: &Usage,
) -> Vec<ScopeHealth> {
    let ids =
        |rows: &[MemoryStats]| -> HashSet<PyStr> { rows.iter().map(|s| s.id.clone()).collect() };
    let (dead, cold) = (ids(dead), ids(&usage.cold));
    let contradicted = ids(&usage.contradicted);
    let mut out: Vec<ScopeHealth> = Vec::new();
    let mut index: HashMap<&PyStr, usize> = HashMap::new();
    for (id, s) in stats {
        for scope in &s.scopes {
            let i = *index.entry(scope).or_insert_with(|| {
                out.push(ScopeHealth {
                    scope: scope.clone(),
                    ..ScopeHealth::default()
                });
                out.len() - 1
            });
            let entry = &mut out[i];
            entry.active += 1;
            entry.applied_total += s.applied_count;
            entry.dead += i64::from(dead.contains(id));
            entry.cold += i64::from(cold.contains(id));
            entry.contradicted += i64::from(contradicted.contains(id));
        }
    }
    out.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.scope.cmp(&b.scope)));
    out
}

/// `_verification_debt`: the memories never verified, those verified too
/// long ago, and how many of each a check could settle; the checkable
/// first, then the oldest.
fn verification_debt(
    stats: &[(PyStr, MemoryStats)],
    legs: &[Leg],
    cutoff: &DateTime,
    stale_days: i64,
) -> VerificationDebt {
    let (mut never, mut stale) = (Vec::new(), Vec::new());
    let mut out = VerificationDebt::new(stale_days);
    for ((_, s), leg) in stats.iter().zip(legs) {
        match &s.last_verified_at {
            None => never.push((!leg.checkable(), at(&s.created), s)),
            Some(v) if at(v) < at(cutoff) => stale.push((!leg.checkable(), at(v), s)),
            Some(_) => out.fresh_count += 1,
        }
    }
    let ranked = |mut rows: Vec<(bool, i128, &MemoryStats)>| {
        rows.sort_by_key(|(unchecked, when, _)| (*unchecked, *when));
        let checkable = count(rows.iter().filter(|(unchecked, ..)| !unchecked).count());
        let total = count(rows.len());
        let shown: Vec<MemoryStats> = rows
            .into_iter()
            .take(VERIFICATION_DEBT_CAP)
            .map(|(.., s)| s.clone())
            .collect();
        (shown, total, checkable)
    };
    (
        out.never_verified,
        out.never_verified_total,
        out.never_verified_checkable,
    ) = ranked(never);
    (out.stale, out.stale_total, out.stale_checkable) = ranked(stale);
    out
}

/// `_cold_endorsement_bucket`: the memories surfaced past the floor and
/// not deliberately endorsed, the most surfaced first; empty where the
/// store's telemetry cannot say so.
fn cold_endorsements(
    stats: &[(PyStr, MemoryStats)],
    covered: bool,
    settings: &Settings,
) -> ColdEndorsementMemories {
    let floor = settings.cold_endorsement_min_retrievals.max(1);
    let ratio = clamp_ratio_threshold(settings.cold_endorsement_ratio_threshold);
    let mut out = ColdEndorsementMemories::new(floor);
    if !covered {
        return out;
    }
    let mut rows: Vec<&MemoryStats> = stats
        .iter()
        .map(|(_, s)| s)
        .filter(|s| {
            s.category != Some(Category::Ambient)
                && s.retrieval_count >= floor
                && is_weakly_endorsed(s, ratio)
        })
        .collect();
    rows.sort_by_key(|s| Reverse((s.retrieval_count, last_active(s))));
    out.total = count(rows.len());
    out.rows = rows
        .into_iter()
        .take(COLD_ENDORSEMENT_CAP)
        .cloned()
        .collect();
    out
}

/// `compute_health(memories, events, ...)`, `events` handing each event of
/// the log, oldest first, to the walk it is given: the report, its provenance and
/// its episodes' volume left for the caller to add (`report_for_store`).
/// The caller opens the call's budget of git reads around it
/// (`git_read_budget::health_call`).
#[allow(clippy::too_many_arguments)]
pub fn compute_health<R, D>(
    scope: &mut Scope,
    memories: &[Memory],
    events: impl FnOnce(&mut dyn FnMut(PyValue)),
    tombstoned: HashSet<PyStr>,
    settings: &Settings,
    now: &DateTime,
    caller: Caller<'_, D>,
    reads: &mut R,
) -> Result<HealthReport, Error<R::Error>>
where
    R: EstateReads,
    D: DriftScope,
{
    let cutoff = days_before(now, settings.window_days);
    let stale_cutoff = days_before(now, settings.verification_stale_days);
    let census = census(memories, &cutoff, reads)?;
    let mut walk = StatsAccumulator::new(census.stats, tombstoned.clone());
    let mut stopped = None;
    events(&mut |event| {
        if stopped.is_none() {
            stopped = walk.handle_event(&event).err();
        }
    });
    if let Some(e) = stopped {
        return Err(e.into());
    }
    let (mut stats, rollups) = walk.rollups();
    // A record with a contradiction nothing has settled carries its
    // timeline in every bucket that lists it.
    for ((_, s), (_, events)) in stats.iter_mut().zip(&rollups.resolution_events_by_id) {
        if s.has_unresolved_contradiction()? {
            s.resolution_timeline.clone_from(events);
        }
    }
    let mut distribution: OrderedCounts<PyStr> = OrderedCounts::default();
    for scope in stats.iter().flat_map(|(_, s)| &s.scopes) {
        distribution.bump(scope.clone())?;
    }
    let distribution = distribution.items().to_vec();
    let (dead, coverage) = dead_weight(
        &stats,
        &rollups,
        settings.hook_telemetry_events,
        now,
        &cutoff,
    )?;
    let covered = coverage.as_ref().is_none_or(|c| c.covered);
    let usage = usage(&stats, &cutoff, settings)?;
    let scope_health = scope_health(&stats, &dead, &usage);
    let verification_debt = verification_debt(
        &stats,
        &census.legs,
        &stale_cutoff,
        settings.verification_stale_days,
    );
    let drift = estate::rollups(
        scope,
        &stats,
        census.legs,
        caller,
        settings.estate_root_limit,
        now,
        reads,
    )?;
    let misses = &rollups.silent_miss_events;
    let since = rollups.latest_miss_cutoff.as_ref();
    let acknowledged = &rollups.acknowledged_miss_event_ids;
    let mut report = HealthReport::new(
        *now,
        settings.window_days,
        count(stats.len()),
        rollups.total_events,
        count(rollups.sessions.len()),
    );
    report.marker_stats = marker_stats(&rollups);
    report.dead_weight = dead;
    report.cold_memories = usage.cold;
    report.heavily_used = usage.heavily_used;
    report.contradicted = usage.contradicted;
    report.scope_health = scope_health;
    report.rare_scopes = rare_scopes(&distribution, &settings.typo_scope_exceptions);
    report.scope_distribution = distribution;
    report.actor_slices = build_actor_slices(&ActorCensus {
        memories: &census.memories,
        memories_in_window: &census.in_window,
        models: &census.models,
        principals: &census.principals,
        events: &rollups.actor_events,
        searches: &rollups.actor_searches,
        applies: &rollups.actor_applies,
    });
    report.orphan_use_events = rollups.orphan_use_events;
    report.verification_debt = verification_debt;
    (report.commit_drift_debt, report.cross_repo_drift) = drift;
    report.silent_misses = silent_miss_stats(
        &rollups.silent_miss_audited,
        misses,
        since,
        &tombstoned,
        Some(acknowledged),
    )?;
    report.recent_silent_misses = recent_silent_misses(
        misses,
        since,
        &tombstoned,
        acknowledged,
        count(RECENT_SILENT_MISSES_CAP),
    )?;
    report.cold_endorsement_memories = cold_endorsements(&stats, covered, settings);
    report.telemetry_coverage = coverage;
    report.recommendations = compute_recommendations(&report).map_err(Error::Recommend)?;
    Ok(report)
}
