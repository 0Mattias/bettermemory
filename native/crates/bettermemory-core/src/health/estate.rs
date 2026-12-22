//! Health's commit drift: `commit_drift_debt`, counted in the caller's
//! checkout as `memory_show` counts it, and `cross_repo_drift`, the estate
//! check, which reads every other record at its home
//! (`health._drift_rollups` and what it calls, `health_reading.py`, and
//! `health_stats._drift_rows_for_candidates`).
//!
//! Every record is read through the request's anchoring, as
//! `memory_admin(health)` passes it. The recorded-worktree reading the
//! reference keeps for a report with no anchoring
//! (`health._recorded_root_group`) is not ported.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use super::{count, Caller, Error, Leg};
use crate::admission::DriftScope;
use crate::commit_anchors::{project_commit_anchors, PathHost};
use crate::commit_legs::{commit_root_of, counted_at_caller, names_a_repository};
use crate::datetime::DateTime;
use crate::git_read_budget::{
    expired, reading, unread, wait_for, Raise, ReadDeadline, Scope, WaitLock,
};
use crate::health_model::{
    unread_fields, CommitDriftDebt, CommitDriftRow, CrossRepoDrift, CrossRepoDriftGroup,
    MemoryStats, COMMIT_DRIFT_DEBT_CAP,
};
use crate::health_roots::EstateProgress;
use crate::origin_dates::memo::Timestamps;
use crate::origin_history::{HistoryUnread, Walked};
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Origin;
use crate::time_utils::isoformat_utc_optional;
use crate::unicode::cps;
use crate::verify::hit::HitDrift;
use crate::verify_anchoring::anchor::{Anchoring, GLOBAL_RECORD};
use crate::verify_candidates::scan::UserHome;

/// `commit_anchors.UNMAPPED_REASON`.
const UNMAPPED_REASON: &str = "a commit anchor has no recorded checkout view";
/// `health._NO_HOME`.
const NO_HOME: &str = "no home: no checkout's commits are counted until it is homed";
const DEFERRED: &str = "home read deferred after the caller's history did not apply";
const UNREACHABLE: &str = "git unreachable in the home checkout";
const PAST_CAP: &str = "past the per-run root cap";
const PAST_DEADLINE: &str = "shared Git-read deadline reached before this root";
const WAITED_OUT: &str = "shared Git-read deadline reached while waiting for health progress";

/// `health._UNCONFIRMED_REASON`.
fn unconfirmed(rule: &str) -> String {
    format!(
        "unconfirmed: its home checkout has no live view here and the caller \
         stands in no checkout holding its cited commit ({rule})"
    )
}

/// Where a root is: its toplevel and the commit its HEAD names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Located {
    pub toplevel: Option<PyStr>,
    pub head: Option<PyStr>,
}

/// One candidate's question: the drift of a leg at a root.
pub struct Candidate<'a> {
    pub root: &'a [u32],
    pub located: &'a Located,
    pub since: &'a DateTime,
    pub leg: &'a Leg,
}

/// The git reads of the drift, and what the anchors are projected with.
pub trait EstateReads {
    type Error;
    /// `commit_author_timestamps(root)`.
    fn dates(&mut self, scope: &mut Scope, root: &[u32]) -> Result<Timestamps, Raise<Self::Error>>;
    /// `repo_toplevel_and_head(root)`.
    fn located(&mut self, scope: &mut Scope, root: &[u32]) -> Result<Located, Raise<Self::Error>>;
    /// `_candidate_drift`, its walks remembered in `walked`.
    fn candidate(
        &mut self,
        scope: &mut Scope,
        asked: &Candidate<'_>,
        walked: &mut Walked,
        dates: &Timestamps,
    ) -> Result<HitDrift, Raise<Self::Error>>;
    /// The home `~` expands to.
    fn home(&mut self) -> Option<PyStr>;
    /// `pwd.getpwnam(name)`'s home.
    fn user_home(&mut self, name: &[u32]) -> UserHome;
    fn path_host(&mut self) -> PathHost;
}

fn raised<E>(r: Raise<E>) -> Error<E> {
    match r {
        Raise::Deadline(_) => Error::Deadline,
        Raise::Other(e) => Error::Reads(e),
    }
}

/// A read's answer, None where it met the deadline.
fn in_time<T, E>(read: Result<T, Raise<E>>) -> Result<Option<T>, Error<E>> {
    match read {
        Ok(v) => Ok(Some(v)),
        Err(Raise::Deadline(ReadDeadline)) => Ok(None),
        Err(Raise::Other(e)) => Err(Error::Reads(e)),
    }
}

/// The rows a repository's records gave, and the records not read, each
/// with its cause.
type Read = (Vec<CommitDriftRow>, Vec<(PyStr, HistoryUnread)>);
/// The records the caller's repository answers for, and its debt.
type Own = (HashSet<usize>, Option<CommitDriftDebt>);

/// How often a lock another call holds is asked for again.
const POLL: Duration = Duration::from_millis(2);

/// `EstateProgress.lock` as `wait_for` waits on it.
struct Turn<'p> {
    lock: &'p Mutex<EstateProgress>,
    held: RefCell<Option<MutexGuard<'p, EstateProgress>>>,
}

impl<'p> Turn<'p> {
    fn of(lock: &'p Mutex<EstateProgress>) -> Self {
        Turn {
            lock,
            held: RefCell::new(None),
        }
    }
}

impl WaitLock for &Turn<'_> {
    fn acquire(&mut self, timeout: Option<f64>) -> bool {
        let until = timeout
            .and_then(|s| Duration::try_from_secs_f64(s).ok())
            .and_then(|s| Instant::now().checked_add(s));
        let guard = loop {
            match self.lock.try_lock() {
                Ok(guard) => break guard,
                Err(TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(TryLockError::WouldBlock) if until.is_some_and(|u| Instant::now() >= u) => {
                    return false;
                }
                Err(TryLockError::WouldBlock) => std::thread::sleep(POLL),
            }
        };
        *self.held.borrow_mut() = Some(guard);
        true
    }
    fn release(&mut self) {
        self.held.borrow_mut().take();
    }
}

/// `body` over the progress, None where its lock was not had in time.
fn with_progress<T>(
    scope: &Scope,
    clock: &dyn Fn() -> f64,
    progress: &Mutex<EstateProgress>,
    body: impl FnOnce(Option<&mut EstateProgress>) -> T,
) -> T {
    let turn = Turn::of(progress);
    wait_for(scope, clock, &mut &turn, |_| {
        body(turn.held.borrow_mut().as_deref_mut())
    })
}

type Rows<'s> = &'s [(PyStr, MemoryStats)];
type Drifts = (Option<CommitDriftDebt>, Option<CrossRepoDrift>);

/// The records of one group, by their place in the census.
type Members = Vec<usize>;

/// Records to read elsewhere, by the label they are listed under and the
/// root they are read at, and the roots not read with why.
#[derive(Debug, Default)]
struct Groups {
    homed: Vec<((PyStr, PyStr), Members)>,
    unchecked: Vec<(PyStr, PyStr, String)>,
    unanchorable: i64,
}

fn skip(label: &[u32], root: &[u32], reason: &str, checked: Option<&DateTime>) -> PyValue {
    let text = |t: &[u32]| PyValue::Str(t.to_vec());
    let at = isoformat_utc_optional(checked).map_or(PyValue::None, |t| PyValue::str(&t));
    PyValue::Dict(vec![
        (PyValue::str("repo"), text(label)),
        (PyValue::str("worktree_root"), text(root)),
        (PyValue::str("reason"), PyValue::str(reason)),
        (PyValue::str("last_checked_at"), at),
    ])
}

/// `_drift_rows_for_candidates`: the drifted candidates, the most commits
/// first, and those whose history was not read.
fn drift_rows<R: EstateReads>(
    scope: &mut Scope,
    (stats, legs): (Rows<'_>, &[Leg]),
    members: &[usize],
    root: &[u32],
    dates: &Timestamps,
    located: &Located,
    reads: &mut R,
) -> Result<Read, Error<R::Error>> {
    let (mut rows, mut not_read) = (Vec::new(), Vec::new());
    let mut walked = Walked::new();
    for &i in members {
        let (id, s) = &stats[i];
        let Some(verified) = s.last_verified_at else {
            continue;
        };
        let since = verified.assume_utc();
        let asked = Candidate {
            root,
            located,
            since: &since,
            leg: &legs[i],
        };
        let found = unread(scope, None, |scope| {
            let drift = reads.candidate(scope, &asked, &mut walked, dates)?;
            Ok(Found(drift))
        })
        .map_err(Error::Reads)?;
        match found.0 {
            None => {}
            Some(Err(why)) => not_read.push((id.clone(), why)),
            Some(Ok(drift)) => rows.push(CommitDriftRow {
                basis: cps(&drift.basis),
                ..CommitDriftRow::new(
                    id.clone(),
                    s.scopes.clone(),
                    s.summary.clone(),
                    s.last_verified_at,
                    drift.count,
                )
            }),
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.commits_since_verify));
    Ok((rows, not_read))
}

struct Found(HitDrift);

impl From<HistoryUnread> for Found {
    fn from(why: HistoryUnread) -> Self {
        Found(Some(Err(why)))
    }
}

/// Everything the two rollups read.
struct Estate<'e, 's, R> {
    stats: Rows<'s>,
    legs: &'e [Leg],
    caller: Option<&'e Origin>,
    anchoring: &'e mut Anchoring,
    reads: &'e mut R,
    progress: &'e Mutex<EstateProgress>,
    clock: &'e dyn Fn() -> f64,
    root_limit: Option<usize>,
    checked_at: &'e DateTime,
}

impl<R: EstateReads> Estate<'_, '_, R> {
    /// The caller's directory where it stands in a repository with a
    /// remote.
    fn caller(&self) -> Option<(&PyStr, &PyStr)> {
        let o = self.caller?;
        let given = |t: &'_ Option<PyStr>| t.as_ref().is_some_and(|t| !t.is_empty());
        if !given(&o.repo) || !given(&o.cwd) {
            return None;
        }
        Some((o.repo.as_ref()?, o.cwd.as_ref()?))
    }

    /// `caller()`: the records the caller's checkout counts, none where no
    /// history applies there, and their drift.
    fn in_caller(
        &mut self,
        scope: &mut Scope,
        eligible: &HashSet<usize>,
    ) -> Result<Own, Error<R::Error>> {
        let Some((repo, cwd)) = self.caller().map(|(r, c)| (r.clone(), c.clone())) else {
            return Ok((HashSet::new(), None));
        };
        if eligible.is_empty() {
            return Ok((HashSet::new(), None));
        }
        reading(scope, &cwd, false, |scope, _| {
            let first = self.reads.dates(scope, &cwd).map_err(raised)?;
            if matches!(first, Timestamps::Absent) {
                return Ok((HashSet::new(), None));
            }
            let debt = self.caller_debt(scope, eligible, repo, cwd.clone())?;
            Ok((eligible.clone(), debt))
        })
    }

    /// `_compute_commit_drift_debt`: None with no candidate to judge.
    fn caller_debt(
        &mut self,
        scope: &mut Scope,
        counted: &HashSet<usize>,
        repo: PyStr,
        cwd: PyStr,
    ) -> Result<Option<CommitDriftDebt>, Error<R::Error>> {
        let members: Members = (0..self.stats.len())
            .filter(|i| {
                counted.contains(i)
                    && self.stats[*i].1.last_verified_at.is_some()
                    && self.legs[*i].checkable()
            })
            .collect();
        if members.is_empty() {
            return Ok(None);
        }
        // `_health_history`: a deadline leaves the dates unread here.
        let history = reading(scope, &cwd, false, |scope, _| {
            let dates = self.reads.dates(scope, &cwd)?;
            if matches!(dates, Timestamps::Absent) {
                return Ok(None);
            }
            Ok(Some((dates, self.reads.located(scope, &cwd)?)))
        });
        let (dates, located) = match in_time(history)? {
            Some(None) => return Ok(None),
            Some(Some(read)) => read,
            None => cut_short(&cwd),
        };
        let (rows, not_read) = drift_rows(
            scope,
            (self.stats, self.legs),
            &members,
            &cwd,
            &dates,
            &located,
            self.reads,
        )?;
        let mut debt = CommitDriftDebt::new(Some(repo), Some(cwd));
        debt.total_drifted = count(rows.len());
        debt.rows = rows;
        debt.rows.truncate(COMMIT_DRIFT_DEBT_CAP);
        let not_read = unread_fields(&not_read);
        debt.unread = not_read.unread;
        debt.unread_causes = not_read.unread_causes;
        debt.unread_ids = not_read.unread_ids;
        Ok(Some(debt))
    }

    /// `_group_cross_repo_candidates` of the records in `among` the
    /// caller's checkout does not count.
    fn grouped(&mut self, among: impl Fn(usize) -> bool, counted: &HashSet<usize>) -> Groups {
        let mut out = Groups::default();
        for (i, leg) in self.legs.iter().enumerate().filter(|(i, _)| among(*i)) {
            let given = |t: &Option<PyStr>| t.clone().filter(|t| !t.is_empty());
            let (repo, worktree) = (given(&leg.repo), given(&leg.worktree));
            let recorded = worktree.clone().unwrap_or_default();
            let mut left = |label: PyStr, reason: String| {
                let row = (label, recorded.clone(), reason);
                if !out.unchecked.contains(&row) {
                    out.unchecked.push(row);
                }
            };
            let own = || repo.clone().unwrap_or_else(|| cps(&leg.id));
            if leg.unmapped {
                left(own(), UNMAPPED_REASON.to_owned());
                continue;
            }
            let verified = self.stats[i].1.last_verified_at.is_some();
            if counted.contains(&i) || !verified {
                continue;
            }
            // A record that names no repository has no commit leg anywhere.
            let speaks = leg.checkable()
                && names_a_repository(
                    leg.repo.as_deref(),
                    leg.worktree.as_deref(),
                    leg.verified_head.as_deref(),
                );
            let anchor = self
                .anchoring
                .for_record_at(&leg.id, leg.worktree.as_deref());
            let Some(anchor) = anchor else {
                if speaks {
                    left(own(), NO_HOME.to_owned());
                } else if repo.is_none() || worktree.is_none() {
                    out.unanchorable += 1;
                }
                continue;
            };
            if !speaks || anchor.rule == GLOBAL_RECORD {
                continue;
            }
            let label = repo.clone().unwrap_or_else(|| {
                let home = self.anchoring.home(&leg.id);
                cps(home.as_ref().map_or(&leg.id, |h| &h.project))
            });
            let head = leg.verified_head.as_deref();
            let Some(root) = commit_root_of(self.anchoring, &anchor, head) else {
                left(label, unconfirmed(&anchor.rule));
                continue;
            };
            let key = (label, cps(&root));
            match out.homed.iter_mut().find(|(k, _)| *k == key) {
                Some((_, members)) => members.push(i),
                None => out.homed.push((key, vec![i])),
            }
        }
        out
    }

    /// `_compute_cross_repo_drift`: None with nothing to report.
    fn elsewhere(
        &mut self,
        scope: &mut Scope,
        counted: &HashSet<usize>,
    ) -> Result<Option<CrossRepoDrift>, Error<R::Error>> {
        let groups = self.grouped(|_| true, counted);
        if groups.homed.is_empty() && groups.unchecked.is_empty() {
            return Ok((groups.unanchorable > 0).then(|| CrossRepoDrift {
                unanchorable: groups.unanchorable,
                ..CrossRepoDrift::default()
            }));
        }
        let unanchorable = groups.unanchorable;
        let (groups, skipped) = self.walked(scope, groups)?;
        Ok(Some(CrossRepoDrift {
            total_drifted: groups.iter().map(|g| g.total_drifted).sum(),
            groups,
            skipped,
            unanchorable,
        }))
    }

    /// `_walk_cross_repo_roots`: the roots in turn from where the last call
    /// left off, up to the cap and the call's deadline; the groups read,
    /// and those skipped with why and when each was last read.
    #[allow(clippy::type_complexity)]
    fn walked(
        &mut self,
        scope: &mut Scope,
        groups: Groups,
    ) -> Result<(Vec<CrossRepoDriftGroup>, Vec<PyValue>), Error<R::Error>> {
        let Groups {
            homed, unchecked, ..
        } = groups;
        let mut skipped: Vec<(PyStr, PyStr, String)> = unchecked;
        let progress = self.progress;
        let clock = self.clock;
        // The scope is lent to the reads while the lock is held.
        let waiting = scope.clone();
        with_progress(&waiting, clock, progress, |progress| {
            let Some(progress) = progress else {
                let all = homed.into_iter();
                skipped.extend(all.map(|((label, root), _)| (label, root, WAITED_OUT.to_owned())));
                let rows = skipped.iter().map(|(l, r, why)| skip(l, r, why, None));
                return Ok((Vec::new(), rows.collect()));
            };
            let roots: Vec<PyStr> = homed.iter().map(|((_, root), _)| root.clone()).collect();
            let mut read = Vec::new();
            let mut attempted = 0;
            for root in progress.ordered(&roots) {
                let here = || homed.iter().filter(|((_, r), _)| *r == root);
                let passed_over = if self.root_limit.is_some_and(|cap| attempted >= cap) {
                    Some(PAST_CAP)
                } else if expired(scope, clock) {
                    Some(PAST_DEADLINE)
                } else {
                    None
                };
                if let Some(why) = passed_over {
                    skipped
                        .extend(here().map(|((l, r), _)| (l.clone(), r.clone(), why.to_owned())));
                    continue;
                }
                attempted += 1;
                progress.attempt(root.clone(), *self.checked_at);
                for ((label, root), members) in here() {
                    let Some(mut group) = self.group(scope, label, root, members)? else {
                        skipped.push((label.clone(), root.clone(), UNREACHABLE.to_owned()));
                        continue;
                    };
                    let budget = cps(HistoryUnread::CallBudget.value());
                    if attempted > 1 && group.unread_causes.iter().any(|(why, _)| *why == budget) {
                        // A later root had only what was left of the call:
                        // it goes first in the next one.
                        progress.retry_root = Some(root.clone());
                    }
                    group.last_checked_at = Some(*self.checked_at);
                    read.push(group);
                }
            }
            let rows = skipped
                .iter()
                .map(|(label, root, why)| skip(label, root, why, progress.checked_at(root)))
                .collect();
            Ok((read, rows))
        })
    }

    /// `_read_estate_root` at a home checkout: None where no history
    /// applies there; a deadline while it is located leaves its records'
    /// histories unread.
    fn group(
        &mut self,
        scope: &mut Scope,
        label: &PyStr,
        root: &PyStr,
        members: &[usize],
    ) -> Result<Option<CrossRepoDriftGroup>, Error<R::Error>> {
        let of = (self.stats, self.legs);
        reading(scope, root, true, |scope, _| {
            let mut history = || {
                let dates = self.reads.dates(scope, root)?;
                if matches!(dates, Timestamps::Absent) {
                    return Ok(None);
                }
                Ok(Some((dates, self.reads.located(scope, root)?)))
            };
            let (dates, located) = match in_time(history())? {
                Some(None) => return Ok(None),
                Some(Some(read)) => read,
                None => cut_short(root),
            };
            let (rows, not_read) =
                drift_rows(scope, of, members, root, &dates, &located, self.reads)?;
            let not_read = unread_fields(&not_read);
            let mut group = CrossRepoDriftGroup::new(label.clone(), root.clone());
            group.total_drifted = count(rows.len());
            group.rows = rows;
            group.rows.truncate(COMMIT_DRIFT_DEBT_CAP);
            group.candidates = count(members.len());
            group.unread = not_read.unread;
            group.unread_causes = not_read.unread_causes;
            group.unread_ids = not_read.unread_ids;
            Ok(Some(group))
        })
    }

    /// `_defer_caller_homes`: the records of a caller whose history turned
    /// out not to apply, listed for the next call where the other
    /// repositories were read first.
    fn deferred(
        &mut self,
        report: Option<CrossRepoDrift>,
        late: &HashSet<usize>,
    ) -> Option<CrossRepoDrift> {
        let groups = self.grouped(|i| late.contains(&i), &HashSet::new());
        if groups.homed.is_empty() && groups.unchecked.is_empty() && groups.unanchorable == 0 {
            return report;
        }
        let mut report = report.unwrap_or_default();
        report.unanchorable += groups.unanchorable;
        let unchecked = groups.unchecked.iter();
        report
            .skipped
            .extend(unchecked.map(|(label, root, why)| skip(label, root, why, None)));
        let mut homes: Vec<(PyStr, PyStr)> = groups.homed.into_iter().map(|(k, _)| k).collect();
        homes.sort();
        let homes = homes.iter();
        report
            .skipped
            .extend(homes.map(|(label, root)| skip(label, root, DEFERRED, None)));
        Some(report)
    }
}

/// What a deadline leaves of a root's history: no dates, and the root
/// itself for its toplevel.
fn cut_short(root: &PyStr) -> (Timestamps, Located) {
    let located = Located {
        toplevel: Some(root.clone()),
        head: None,
    };
    (Timestamps::Unread(HistoryUnread::CallBudget), located)
}

/// Each verified record's anchors as its home spells them; one no checkout
/// here answers for is unmapped.
fn projected<R: EstateReads>(
    stats: Rows<'_>,
    legs: &mut [Leg],
    anchoring: &mut Anchoring,
    reads: &mut R,
) -> Result<(), Error<R::Error>> {
    let (host, home) = (reads.path_host(), reads.home());
    for ((_, s), leg) in stats.iter().zip(legs) {
        let named = names_a_repository(
            leg.repo.as_deref(),
            leg.worktree.as_deref(),
            leg.verified_head.as_deref(),
        );
        if s.last_verified_at.is_none() || !named {
            continue;
        }
        let anchor = anchoring.for_record_at(&leg.id, leg.worktree.as_deref());
        let mut users = |name: &[u32]| reads.user_home(name);
        let found = project_commit_anchors(
            &leg.anchors,
            anchor.as_ref(),
            &host,
            home.as_deref(),
            &mut users,
        )
        .map_err(Error::Project)?;
        leg.anchors = found.paths;
        leg.unmapped = found.unmapped;
    }
    Ok(())
}

/// `_drift_rollups`: the caller's debt and the estate's, each record in
/// one of them. Capped calls alternate which is read first, so a slow
/// caller cannot keep the other repositories from their turn.
pub(super) fn rollups<R, D>(
    scope: &mut Scope,
    stats: Rows<'_>,
    mut legs: Vec<Leg>,
    caller: Caller<'_, D>,
    root_limit: Option<usize>,
    checked_at: &DateTime,
    reads: &mut R,
) -> Result<Drifts, Error<R::Error>>
where
    R: EstateReads,
    D: DriftScope,
{
    let Caller {
        origin,
        anchoring,
        admission,
        progress,
        clock,
    } = caller;
    let ids: Vec<String> = legs.iter().map(|l| l.id.clone()).collect();
    anchoring.prime(&ids);
    projected(stats, &mut legs, anchoring, reads)?;
    admission.prime(&ids);
    let eligible: HashSet<usize> = legs
        .iter()
        .enumerate()
        .filter(|(_, leg)| {
            counted_at_caller(&leg.id, leg.repo.as_deref(), origin, admission) && !leg.unmapped
        })
        .map(|(i, _)| i)
        .collect();
    let mut caller_first = true;
    if !eligible.is_empty() && root_limit.is_some() {
        with_progress(scope, clock, progress, |progress| {
            if let Some(progress) = progress {
                caller_first = progress.caller_first;
                progress.caller_first = !caller_first;
            }
        });
    }
    let mut estate = Estate {
        stats,
        legs: &legs,
        caller: origin,
        anchoring,
        reads,
        progress,
        clock,
        root_limit,
        checked_at,
    };
    if caller_first {
        let (counted, debt) = estate.in_caller(scope, &eligible)?;
        return Ok((debt, estate.elsewhere(scope, &counted)?));
    }
    let mut elsewhere = estate.elsewhere(scope, &eligible)?;
    let (counted, debt) = estate.in_caller(scope, &eligible)?;
    if counted != eligible {
        elsewhere = estate.deferred(elsewhere, &eligible);
    }
    Ok((debt, elsewhere))
}
