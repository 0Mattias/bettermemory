//! The commit-drift stamps of a search (unit response-9):
//! `ResponseBuilder.apply_commit_drift_unread`,
//! `apply_commit_drift_unchecked` and `attach_commit_drift_counts` and
//! `_stamp_hit_drift` of `_response.py`, and `count_hits` of
//! `_response_commit_counts.py`.
//!
//! A row is a `dict`'s pairs ([`Row`]); a new key is appended and a key
//! already held keeps its place, as a `dict` assignment does. The legs are
//! the trait [`HitLegs`], which [`SearchLegs`] implements over
//! `commit_legs::CommitLegs` with the passes and the read budget's scope
//! of the call, and a test double scripts. What the reference raises out
//! of the legs comes back as [`CountError::Legs`] at the same point; what
//! it raises reading a row comes back as [`CountError::Row`].

use std::cell::RefCell;
use std::collections::HashMap;

use crate::admission::DriftScope;
use crate::commit_legs::{
    unchecked_recommendation, unchecked_verdict, CommitLegUnchecked, CommitLegs, Leg, LegAnchoring,
    LegError, Passes,
};
use crate::datetime::DateTime;
use crate::fsdata::Flavour;
use crate::git_read_budget::{for_resume, Scope, Shared};
use crate::pyvalue::{PyStr, PyValue};
use crate::records::summaries::MemoryHit;
use crate::records::Origin;
use crate::response_reason::Raised;
use crate::response_trust::{get, hashable, set, Row};
use crate::unicode;
use crate::verdict::{Resolved, VerdictMemory};
use crate::verdict_signals::{commit_leg_escalates, verdict_from_signals};
use crate::verify::status::ResolvedCommitDrift;
use crate::verify_basis::{unread_recommendation, CommitDriftUnread};

/// `commit_legs.CommitLegs` as a search's hits read it.
pub trait HitLegs {
    type Error;
    /// `active`.
    fn active(&self) -> bool;
    /// `prime(ids)`.
    fn prime(&mut self, ids: &[String]);
    /// `read_root(record)`.
    fn read_root(&mut self, record: &VerdictMemory) -> Result<Option<PyStr>, Self::Error>;
    /// `lookup(record, last_verified_at)` with `resolve` true, its
    /// answered flag dropped.
    fn lookup(
        &mut self,
        record: &VerdictMemory,
        last_verified_at: Option<&DateTime>,
    ) -> Result<Leg, Self::Error>;
    /// `store()`.
    fn store(&mut self) -> Result<(), Self::Error>;
    /// The read budget's owner (`git_read_budget._OWNER`), whose resume
    /// point `for_resume` reads.
    fn owner(&self) -> Option<Shared>;
}

/// `CommitLegs` with the passes and the scope of its call.
pub struct SearchLegs<'b, X: Passes, A, D> {
    pub legs: CommitLegs<X, A, D>,
    pub passes: &'b mut X,
    pub scope: &'b mut Scope,
}

impl<'b, X: Passes, A: LegAnchoring, D: DriftScope> SearchLegs<'b, X, A, D> {
    /// `CommitLegs(caller_origin, admission, anchoring)`, not eager. The
    /// admission is the handle the passes read the caller's pass under
    /// (one whose clones share their state, as `CommitLegs::new` says).
    pub fn open(
        passes: &'b mut X,
        scope: &'b mut Scope,
        flavour: Flavour,
        caller_origin: Option<Origin>,
        admission: Option<D>,
        anchoring: Option<A>,
    ) -> Result<Self, LegError<X::Error>> {
        let legs = CommitLegs::new(
            passes,
            scope,
            flavour,
            caller_origin,
            admission,
            anchoring,
            false,
        )?;
        Ok(SearchLegs {
            legs,
            passes,
            scope,
        })
    }
}

impl<X: Passes, A: LegAnchoring, D: DriftScope> HitLegs for SearchLegs<'_, X, A, D> {
    type Error = LegError<X::Error>;
    fn active(&self) -> bool {
        self.legs.active()
    }
    fn prime(&mut self, ids: &[String]) {
        self.legs.prime(ids);
    }
    fn read_root(&mut self, record: &VerdictMemory) -> Result<Option<PyStr>, Self::Error> {
        self.legs.read_root(record)
    }
    fn lookup(
        &mut self,
        record: &VerdictMemory,
        last_verified_at: Option<&DateTime>,
    ) -> Result<Leg, Self::Error> {
        let (passes, scope) = (&mut *self.passes, &mut *self.scope);
        let (_, leg) = self
            .legs
            .lookup(passes, scope, record, last_verified_at, true)?;
        Ok(leg)
    }
    fn store(&mut self) -> Result<(), Self::Error> {
        self.legs.store(self.passes, self.scope)
    }
    fn owner(&self) -> Option<Shared> {
        self.scope.owner.clone()
    }
}

/// What escapes a search's stamps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CountError<E> {
    /// The legs raised.
    Legs(E),
    /// Reading a row raised (`KeyError` or `TypeError`).
    Row(Raised),
}

/// The row's `verification` value, mutable, where it is a `dict`.
fn verification_mut(row: &mut Row) -> Option<&mut Row> {
    let key = unicode::cps("verification");
    match row
        .iter_mut()
        .rev()
        .find(|(k, _)| matches!(k, PyValue::Str(s) if *s == key))
    {
        Some((_, PyValue::Dict(d))) => Some(d),
        _ => None,
    }
}

fn is_str(value: Option<&PyValue>, text: &str) -> bool {
    matches!(value, Some(PyValue::Str(s)) if *s == unicode::cps(text))
}

/// The guard both appliers share: a `verification` dict whose status is
/// not `remote`, on a row whose `trust_unavailable` is falsy.
fn own_recommendation(row: &mut Row) -> Option<&mut Row> {
    if get(row, "trust_unavailable").is_some_and(crate::events::truthy) {
        return None;
    }
    verification_mut(row).filter(|v| !is_str(get(v, "status"), "remote"))
}

/// `ResponseBuilder.apply_commit_drift_unread(row, why)`.
pub fn apply_commit_drift_unread(row: &mut Row, why: CommitDriftUnread) {
    set(row, "commit_drift_unread", PyValue::Bool(true));
    set(
        row,
        "staleness_verdict",
        PyValue::str("spot_check_required"),
    );
    if let Some(v) = own_recommendation(row) {
        set(
            v,
            "recommendation",
            PyValue::str(unread_recommendation(why)),
        );
    }
}

/// `ResponseBuilder.apply_commit_drift_unchecked(row, why)`: `KeyError`
/// where the row holds no `staleness_verdict` (after the flag is set) or
/// the why is not one of the four (after the verdict is set).
pub fn apply_commit_drift_unchecked(row: &mut Row, why: &CommitLegUnchecked) -> Result<(), Raised> {
    set(row, "commit_drift_unchecked", PyValue::Bool(true));
    let verdict = get(row, "staleness_verdict").ok_or(Raised::KeyError)?;
    // `unchecked_verdict` compares with `==`: only the text `fresh` moves.
    let verdict = match verdict {
        PyValue::Str(s) if *s == unicode::cps("fresh") => PyValue::str(&unchecked_verdict("fresh")),
        other => other.clone(),
    };
    set(row, "staleness_verdict", verdict);
    if let Some(v) = own_recommendation(row) {
        let text = unchecked_recommendation(why).ok_or(Raised::KeyError)?;
        set(v, "recommendation", PyValue::str(text));
    }
    Ok(())
}

fn len(paths: &[PyStr]) -> i64 {
    i64::try_from(paths.len()).unwrap_or(i64::MAX)
}

/// The verdict `_stamp_hit_drift` recomputes, over `verification["status"]`
/// as the row holds it: a `str` is matched; any other hashable value
/// matches nothing; an unhashable one raises `TypeError` where the ladder
/// asks the frozenset of raise statuses.
fn recomputed(row: &Row, hit: &MemoryHit, count: i64) -> Result<&'static str, Raised> {
    let status = match get(row, "verification").ok_or(Raised::KeyError)? {
        PyValue::Dict(d) => get(d, "status").ok_or(Raised::KeyError)?,
        _ => return Err(Raised::TypeError),
    };
    let anchored = len(&hit.path_drift_claim_anchored_missing_paths);
    let attested = len(&hit.path_drift_present_but_attested_absent);
    let text = match status {
        PyValue::Str(s) => unicode::to_string(s).unwrap_or_default(),
        other => {
            let asks = anchored > 0 || attested > 0 || commit_leg_escalates(Some(count));
            if asks && !hashable(other) {
                return Err(Raised::TypeError);
            }
            String::new()
        }
    };
    Ok(verdict_from_signals(
        &text,
        anchored,
        Some(count),
        len(&hit.path_drift_missing_paths),
        attested,
    ))
}

fn stamp_resolved(
    row: &mut Row,
    hit: &MemoryHit,
    resolved: &ResolvedCommitDrift,
) -> Result<(), Raised> {
    if resolved.claims_checked != 0 {
        let drifted = resolved
            .claims_drifted
            .iter()
            .map(|c| PyValue::Str(c.clone()))
            .collect();
        set(
            row,
            "claim_drift",
            PyValue::Dict(vec![
                (
                    PyValue::str("checked"),
                    PyValue::int(resolved.claims_checked.into()),
                ),
                (PyValue::str("drifted"), PyValue::List(drifted)),
            ]),
        );
    }
    set(
        row,
        "commit_drift_count",
        PyValue::int(resolved.count.into()),
    );
    set(row, "commit_drift_basis", PyValue::str(&resolved.basis));
    let verdict = recomputed(row, hit, resolved.count)?;
    set(row, "staleness_verdict", PyValue::str(verdict));
    Ok(())
}

/// `_stamp_hit_drift(hit_dict, hit, resolved)`. `count_hits` never passes
/// a leg that does not apply; such a leg stamps nothing.
pub fn stamp_hit_drift(row: &mut Row, hit: &MemoryHit, resolved: &Leg) -> Result<(), Raised> {
    match resolved {
        Resolved::Unread(why) => {
            apply_commit_drift_unread(row, *why);
            Ok(())
        }
        Resolved::Unchecked(why) => apply_commit_drift_unchecked(row, why),
        Resolved::Drift(d) => stamp_resolved(row, hit, d),
        Resolved::None => Ok(()),
    }
}

/// `count_hits(out, hits, memories, drift)`: each verified hit whose
/// record the search loaded (the last of a repeated id) looked up once, in
/// `for_resume`'s order by the record's `read_root`; the rows stay in
/// their order.
pub fn count_hits<L: HitLegs>(
    out: &mut [Row],
    hits: &[MemoryHit],
    memories: &[VerdictMemory],
    legs: &mut L,
) -> Result<(), CountError<L::Error>> {
    let mut by_id: HashMap<PyStr, usize> = HashMap::new();
    for (i, m) in memories.iter().enumerate() {
        by_id.insert(unicode::cps(&m.id), i);
    }
    let pending: Vec<(usize, usize)> = hits
        .iter()
        .take(out.len())
        .enumerate()
        .filter(|(_, h)| h.last_verified_at.is_some())
        .filter_map(|(i, h)| by_id.get(&h.id).map(|&m| (i, m)))
        .collect();
    let view = Scope {
        owner: legs.owner(),
        ..Scope::default()
    };
    // `read_root` is asked row by row while the order is built; the first
    // error stops the asking, as the reference's raise does.
    let cell = RefCell::new((&mut *legs, None));
    let order = for_resume(&view, &pending, |&(_, m)| {
        let mut state = cell.borrow_mut();
        if state.1.is_some() {
            return None;
        }
        match state.0.read_root(&memories[m]) {
            Ok(root) => root,
            Err(e) => {
                state.1 = Some(e);
                None
            }
        }
    });
    if let Some(e) = cell.into_inner().1 {
        return Err(CountError::Legs(e));
    }
    for (i, m) in order {
        let hit = &hits[i];
        let leg = legs
            .lookup(&memories[m], hit.last_verified_at.as_ref())
            .map_err(CountError::Legs)?;
        if leg == Resolved::None {
            continue;
        }
        stamp_hit_drift(&mut out[i], hit, &leg).map_err(CountError::Row)?;
    }
    Ok(())
}

/// A hit's id as `prime` takes it. A store's ids are ULIDs; a lone
/// surrogate, which none holds, stands as U+FFFD.
fn id_text(id: &[u32]) -> String {
    id.iter()
        .map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// `ResponseBuilder.attach_commit_drift_counts(out, hits, memories,
/// caller_origin=, admission=, anchoring=)`: the legs `open` builds (in
/// production [`SearchLegs::open`]); where they are not active nothing is
/// read; else primed with every hit's id, [`count_hits`], and stored once.
pub fn attach_commit_drift_counts<L: HitLegs>(
    out: &mut [Row],
    hits: &[MemoryHit],
    memories: &[VerdictMemory],
    open: impl FnOnce() -> Result<L, L::Error>,
) -> Result<(), CountError<L::Error>> {
    let mut legs = open().map_err(CountError::Legs)?;
    if !legs.active() {
        return Ok(());
    }
    let ids: Vec<String> = hits.iter().map(|h| id_text(&h.id)).collect();
    legs.prime(&ids);
    count_hits(out, hits, memories, &mut legs)?;
    legs.store().map_err(CountError::Legs)
}
