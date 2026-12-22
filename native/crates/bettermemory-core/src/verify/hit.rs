//! Commit drift for one search hit (`verify.resolve_hit_drift`). The
//! response pass supplies the location, owns the walks it keeps between
//! hits, and decides whether a completed result can enter its memo.

use std::sync::Arc;

use super::count::{quiescent_applicable, resolve_at, try_applicable_unread, CountReads};
use super::status::ResolvedCommitDrift;
use super::weak::{Place, WeakError};
use crate::claims::Claim;
use crate::datetime::DateTime;
use crate::origin_dates::memo::Timestamps;
use crate::origin_history::{HistoryUnread, ReachableWalk, Unwalked};
use crate::pyvalue::PyStr;
use crate::verify_basis::{
    date_count_uncertainty, dates_since, BASIS_AUTHOR_DATE, BASIS_REACHABILITY,
};

/// The stamp and evidence for this hit. A present empty head is passed
/// through to the Git reader just like any other present head.
pub struct Hit<'a> {
    pub since: &'a DateTime,
    pub head: Option<&'a [u32]>,
    pub verified_head: Option<&'a [u32]>,
    pub anchors: &'a [PyStr],
    pub claims: &'a [Claim],
}

/// None omits the measurement. A returned unread reason is a value a
/// response pass may report. Errors raised by reads leave the outer Result.
pub type HitDrift = Option<Result<ResolvedCommitDrift, HistoryUnread>>;

/// The commits since a stamp before any is narrowed to its anchors.
enum Measured {
    /// The answer already: no history applies, or it was not read.
    Settled(Option<HistoryUnread>),
    Counted {
        count: i64,
        basis: &'static str,
        walk: Option<Arc<ReachableWalk>>,
    },
}

/// The walk from a stamp's head to HEAD, None where HEAD does not descend
/// from it.
type Walk<'w, E> =
    dyn FnMut(Place, &[u32], &[u32], &mut Unwalked) -> Result<Option<Arc<ReachableWalk>>, E> + 'w;

/// The basis and the count: the walk from the stamp's recorded head where
/// HEAD still descends from it, the author dates otherwise.
fn measure<E: From<WeakError>>(
    reads: CountReads,
    hit: &Hit,
    unwalked: &mut Unwalked,
    walk: &mut Walk<'_, E>,
    timestamps: impl FnOnce() -> Result<Timestamps, E>,
) -> Result<Measured, E> {
    let applicable = |reason| {
        try_applicable_unread(reason, reads.git, reads.at, hit.anchors, hit.claims)
            .map(Measured::Settled)
            .map_err(|error| E::from(WeakError::from(error)))
    };
    if let (Some(anchor), Some(head)) = (hit.verified_head, hit.head) {
        let before = unwalked.count();
        if let Some(walk) = walk(reads.at, anchor, head, unwalked)? {
            return Ok(Measured::Counted {
                count: i64::try_from(walk.commits.len()).unwrap_or(i64::MAX),
                basis: BASIS_REACHABILITY,
                walk: Some(walk),
            });
        }
        if let Some(why) = unwalked.given_up_since(before) {
            return applicable(why);
        }
    }
    let history = timestamps()?;
    let dates = match &history {
        Timestamps::Absent => None,
        Timestamps::Unread(why) => Some(Err(*why)),
        Timestamps::Dates(dates) => Some(Ok(dates.as_slice())),
    };
    match dates_since(dates, hit.since).map_err(|_| WeakError::NaiveAware)? {
        None => Ok(Measured::Settled(None)),
        Some(Err(why)) => applicable(why),
        Some(Ok(n)) => Ok(Measured::Counted {
            count: i64::try_from(n).unwrap_or(i64::MAX),
            basis: BASIS_AUTHOR_DATE,
            walk: None,
        }),
    }
}

/// Resolve one hit. `walk` borrows the caller's per-pass walked map,
/// while the pass's lazy `timestamps` reader may reuse a shared date list.
/// The undecorated reference allows the original provider error to escape.
pub fn resolve_hit_drift<E: From<WeakError>>(
    reads: CountReads,
    hit: Hit,
    unwalked: &mut Unwalked,
    mut walk: impl FnMut(Place, &[u32], &[u32], &mut Unwalked) -> Result<Option<Arc<ReachableWalk>>, E>,
    timestamps: impl FnOnce() -> Result<Timestamps, E>,
) -> Result<HitDrift, E> {
    let (count, basis, walk) = match measure(reads, &hit, unwalked, &mut walk, timestamps)? {
        Measured::Settled(why) => return Ok(why.map(Err)),
        Measured::Counted { count, basis, walk } => (count, basis, walk),
    };
    let resolved = if count > 0 {
        let Some(resolved) = resolve_at(
            reads,
            hit.since,
            count,
            hit.anchors,
            hit.claims,
            walk.as_deref(),
        )?
        else {
            return Ok(None);
        };
        resolved
    } else {
        if !quiescent_applicable(reads, hit.anchors, hit.claims).map_err(WeakError::from)? {
            return Ok(None);
        }
        ResolvedCommitDrift {
            basis: basis.to_owned(),
            ..ResolvedCommitDrift::new(0)
        }
    };
    Ok(Some(
        match date_count_uncertainty(resolved.count, &resolved.basis) {
            Some(why) => Err(why),
            None => Ok(resolved),
        },
    ))
}

/// `health_stats._candidate_drift`: what health lists for one record. It
/// counts as [`resolve_hit_drift`] does and answers only a drift or a
/// history that was not read: a caught-up record is None, and a zero on
/// the author dates is unread only where the signal applies to it.
pub fn resolve_candidate_drift<E: From<WeakError>>(
    reads: CountReads,
    hit: Hit,
    unwalked: &mut Unwalked,
    mut walk: impl FnMut(Place, &[u32], &[u32], &mut Unwalked) -> Result<Option<Arc<ReachableWalk>>, E>,
    timestamps: impl FnOnce() -> Result<Timestamps, E>,
) -> Result<HitDrift, E> {
    let (count, basis, walk) = match measure(reads, &hit, unwalked, &mut walk, timestamps)? {
        Measured::Settled(why) => return Ok(why.map(Err)),
        Measured::Counted { count, basis, walk } => (count, basis, walk),
    };
    let resolved = if count > 0 {
        resolve_at(
            reads,
            hit.since,
            count,
            hit.anchors,
            hit.claims,
            walk.as_deref(),
        )?
    } else {
        Some(ResolvedCommitDrift {
            basis: basis.to_owned(),
            ..ResolvedCommitDrift::new(0)
        })
    };
    let Some(resolved) = resolved else {
        return Ok(None);
    };
    if let Some(why) = date_count_uncertainty(resolved.count, &resolved.basis) {
        if quiescent_applicable(reads, hit.anchors, hit.claims).map_err(WeakError::from)? {
            return Ok(Some(Err(why)));
        }
    }
    Ok((resolved.count > 0).then_some(Ok(resolved)))
}
