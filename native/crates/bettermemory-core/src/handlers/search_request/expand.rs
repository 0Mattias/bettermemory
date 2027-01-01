//! `memory_search`'s top-hit expansion (`handlers/search.py` 841-1029):
//! `_expand_unread`, `_apply_expanded_drift` and `_expand_top_hit`.
//!
//! The rows are the response's `dict`s ([`Row`]): a key popped and set
//! again moves to the end, as in the reference. The store's `load_one` is
//! the trait [`TopStore`] (a class the reference catches answers
//! `Ok(None)`), and `memory_verdict` is the trait [`TopVerdict`], which
//! [`LegVerdict`] implements over `verdict::memory_verdict` with
//! `commit_legs::CommitLegs` bound to the call's passes and read scope.

use std::cell::RefCell;
use std::cmp::Ordering;

use rusqlite::Connection;

use crate::admission::DriftScope;
use crate::attestation_paths::{PathRefs, Record};
use crate::commit_legs::{
    unchecked_recommendations, unchecked_verdict, Bound, CommitLegUnchecked, CommitLegs,
    LegAnchoring, LegError, Passes,
};
use crate::datetime::DateTime;
use crate::events::truthy;
use crate::fsdata::Flavour;
use crate::git_read_budget::Scope;
use crate::pyvalue::{cmp_int_float, PyStr, PyValue};
use crate::records::{Memory, Origin};
use crate::response_counts::{apply_commit_drift_unchecked, apply_commit_drift_unread};
use crate::response_reason::Raised;
use crate::response_trust::{get, hashable, set, Row};
use crate::search::snippet::{top_hit_leads_runner_up, EXPAND_TOP_SCORE_MARGIN};
use crate::store::record_reads::{load_one, ReadError};
use crate::unicode::cps;
use crate::verdict::{
    memory_verdict, MemoryVerdict, Reads, VerdictAnchoring, VerdictError, VerdictMemory,
};
use crate::verify_anchoring::anchor::ClaimAnchor;
use crate::verify_anchoring::report::{DictField, PathDriftReport, ZipLengthError};
use crate::verify_basis::UNREAD_RECOMMENDATIONS;

use super::TopExpansion;

/// The verdict the expansion reads: `MemoryVerdict` with
/// `CommitLegUnchecked` legs.
pub type Shown = MemoryVerdict<CommitLegUnchecked>;

/// `deps.store.load_one(id)`: `Ok(None)` where the reference catches what
/// it raises (MemoryNotFoundError, TombstonedError, OSError, sqlite3.Error).
pub trait TopStore {
    type Error;
    fn load_one(&mut self, id: &[u32]) -> Result<Option<VerdictMemory>, Self::Error>;
}

/// `memory_verdict(memory, caller_origin=, now=, stale_after_days=,
/// anchoring=, admission=)` with the call's arguments bound.
pub trait TopVerdict {
    type Error;
    fn verdict(&mut self, memory: &VerdictMemory) -> Result<Shown, Self::Error>;
}

/// What escapes the expansion, as the reference raises it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExpandError<L, V> {
    /// Reading a row raised (KeyError, TypeError, AttributeError,
    /// IndexError).
    Row(Raised),
    /// `load_one` raised a class the reference does not catch.
    Load(L),
    /// `memory_verdict` raised.
    Verdict(V),
    /// `PathDriftReport.to_dict` raised ValueError.
    Drift(ZipLengthError),
    /// The margin arm's `float(int)` of the runner-up's score raised
    /// OverflowError.
    Overflow,
}

/// A `ReadError` the reference's two `except` clauses catch: the two
/// record errors, and the OSError and sqlite3.Error families.
pub fn caught(e: &ReadError) -> bool {
    match e {
        ReadError::Sqlite(_) | ReadError::Bind { .. } | ReadError::Undecodable => true,
        ReadError::Raised { class, .. } => matches!(
            *class,
            "MemoryNotFoundError"
                | "TombstonedError"
                | "OSError"
                | "BlockingIOError"
                | "ChildProcessError"
                | "ConnectionError"
                | "BrokenPipeError"
                | "ConnectionAbortedError"
                | "ConnectionRefusedError"
                | "ConnectionResetError"
                | "FileExistsError"
                | "FileNotFoundError"
                | "InterruptedError"
                | "IsADirectoryError"
                | "NotADirectoryError"
                | "PermissionError"
                | "ProcessLookupError"
                | "TimeoutError"
                | "Error"
                | "DatabaseError"
                | "DataError"
                | "IntegrityError"
                | "InterfaceError"
                | "InternalError"
                | "NotSupportedError"
                | "OperationalError"
                | "ProgrammingError"
        ),
        ReadError::Record(_) | ReadError::NotPorted(_) => false,
    }
}

/// The fields of a loaded `Memory` the verdict reads.
pub fn verdict_memory(m: &Memory) -> VerdictMemory {
    let f = &m.fields;
    let origin = f.origin.as_ref();
    VerdictMemory {
        id: f.id.iter().filter_map(|&c| char::from_u32(c)).collect(),
        body: f.body.clone(),
        last_verified_at: f.last_verified_at,
        worktree_root: origin.and_then(|o| o.worktree_root.clone()),
        record: Record {
            verified_paths: f.verified_paths.clone(),
            verified_absent_paths: f.verified_absent_paths.clone(),
            verified_path_targets: f.verified_path_targets.clone(),
            verified_absent_path_targets: f.verified_absent_path_targets.clone(),
        },
        origin_repo: origin.and_then(|o| o.repo.clone()),
        claims: f.claims.clone(),
        verified_head: f.verified_head.clone(),
        verified_blobs: f.verified_blobs.clone(),
    }
}

/// Whether `id` names a tombstone and no memory: there `load_one` raises
/// TombstonedError, a class the reference catches, whatever the removal's
/// reason holds. The class is known before the reason is formatted, so a
/// reason the port does not format (a BLOB) is still caught.
fn tombstoned(conn: &Connection, id: &[u32]) -> bool {
    let id: String = id.iter().filter_map(|&c| char::from_u32(c)).collect();
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM tombstones WHERE id = ?1) \
         AND NOT EXISTS (SELECT 1 FROM memories WHERE id = ?1)",
        [&id],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

impl TopStore for &Connection {
    type Error = ReadError;
    fn load_one(&mut self, id: &[u32]) -> Result<Option<VerdictMemory>, ReadError> {
        match load_one(self, id) {
            Ok(m) => Ok(Some(verdict_memory(&m))),
            Err(e) if caught(&e) => Ok(None),
            Err(ReadError::NotPorted(_)) if tombstoned(self, id) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// One anchoring both the legs and the verdict read, as the reference
/// hands the one object to both.
struct Both<'c, 'a, A>(&'c RefCell<&'a mut A>);

impl<A: LegAnchoring> VerdictAnchoring for Both<'_, '_, A> {
    type Anchor = ClaimAnchor;
    fn prime(&mut self, ids: &[String]) {
        self.0.borrow_mut().prime(ids);
    }
    fn for_record(&mut self, id: &str, origin_root: Option<&[u32]>) -> Option<ClaimAnchor> {
        self.0.borrow_mut().for_record(id, origin_root)
    }
}

impl<A: LegAnchoring> LegAnchoring for Both<'_, '_, A> {
    fn commit_root(
        &mut self,
        anchor: &ClaimAnchor,
        commit: Option<&str>,
    ) -> (Option<String>, String) {
        self.0.borrow_mut().commit_root(anchor, commit)
    }
}

/// `detect_path_drift` as the verdict calls it.
pub type PathDrift<'p> = dyn FnMut(
        &PyStr,
        &PathRefs<'_>,
        &PathRefs<'_>,
        Option<&[u32]>,
        Option<&ClaimAnchor>,
    ) -> PathDriftReport
    + 'p;

/// What `memory_verdict` over the legs raises.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LegVerdictError<E> {
    Legs(LegError<E>),
    Verdict(VerdictError),
}

/// `memory_verdict` over `CommitLegs(caller_origin, admission, anchoring)`
/// with the call's passes and read scope. The admission is taken by the
/// first verdict (the expansion asks one).
pub struct LegVerdict<'a, X, A, D> {
    pub passes: &'a mut X,
    pub scope: &'a mut Scope,
    pub flavour: Flavour,
    pub caller_origin: Option<Origin>,
    pub admission: Option<D>,
    pub anchoring: Option<&'a mut A>,
    pub now: DateTime,
    pub stale_after_days: i64,
    pub path_drift: &'a mut PathDrift<'a>,
}

impl<X: Passes, A: LegAnchoring, D: DriftScope> TopVerdict for LegVerdict<'_, X, A, D> {
    type Error = LegVerdictError<X::Error>;
    fn verdict(&mut self, memory: &VerdictMemory) -> Result<Shown, Self::Error> {
        let cell = self.anchoring.as_deref_mut().map(RefCell::new);
        let mut legs = CommitLegs::new(
            &mut *self.passes,
            &mut *self.scope,
            self.flavour,
            self.caller_origin.clone(),
            self.admission.take(),
            cell.as_ref().map(Both),
            false,
        )
        .map_err(LegVerdictError::Legs)?;
        let path_drift = &mut *self.path_drift;
        let mut drift =
            |b: &PyStr,
             v: &PathRefs<'_>,
             a: &PathRefs<'_>,
             r: Option<&[u32]>,
             c: Option<&ClaimAnchor>| { path_drift(b, v, a, r, c) };
        let mut both = cell.as_ref().map(Both);
        let mut reads = Reads {
            anchoring: both.as_mut(),
            path_drift: &mut drift,
            unchecked_verdict: &unchecked_verdict,
        };
        let bound = Bound {
            legs: &mut legs,
            passes: &mut *self.passes,
            scope: &mut *self.scope,
        };
        let got = memory_verdict(
            memory,
            || bound,
            self.now,
            self.stale_after_days,
            &mut reads,
        );
        if let Some(e) = legs.take_error() {
            return Err(LegVerdictError::Legs(e));
        }
        got.map_err(LegVerdictError::Verdict)
    }
}

/// `row.pop(key, None)`.
fn pop(row: &mut Row, key: &str) -> Option<PyValue> {
    let key = cps(key);
    let at = row
        .iter()
        .rposition(|(k, _)| matches!(k, PyValue::Str(s) if *s == key))?;
    Some(row.remove(at).1)
}

fn int(n: usize) -> PyValue {
    PyValue::Int(n.to_string())
}

fn texts(items: &[String]) -> PyValue {
    PyValue::List(items.iter().map(|t| PyValue::str(t)).collect())
}

/// `PathDriftReport.to_dict()` as a `dict`.
fn drift_dict(drift: &PathDriftReport) -> Result<PyValue, ZipLengthError> {
    let pairs = drift.to_dict()?.into_iter().map(|(k, v)| {
        let v = match v {
            DictField::Paths(p) => texts(&p),
            DictField::Text(t) => PyValue::str(&t),
            DictField::Unconfirmed(u) => PyValue::List(
                u.iter()
                    .map(|(p, r)| {
                        PyValue::Dict(vec![
                            (PyValue::str("path"), PyValue::str(p)),
                            (PyValue::str("reason"), PyValue::str(r)),
                        ])
                    })
                    .collect(),
            ),
        };
        (PyValue::str(k), v)
    });
    Ok(PyValue::Dict(pairs.collect()))
}

/// `value in frozenset(texts)`: TypeError for an unhashable value.
fn among(value: Option<&PyValue>, texts: &[&str]) -> Result<bool, Raised> {
    match value {
        Some(v) if !hashable(v) => Err(Raised::TypeError),
        Some(PyValue::Str(s)) => Ok(texts.iter().any(|t| cps(t) == *s)),
        _ => Ok(false),
    }
}

/// `_expand_unread(deps, row, shown)`.
pub fn expand_unread(row: &mut Row, shown: &Shown) -> Result<(), Raised> {
    let flagged = [
        pop(row, "commit_drift_unread"),
        pop(row, "commit_drift_unchecked"),
    ];
    if shown.commit_drift_unread.is_some() || shown.commit_drift_unchecked.is_some() {
        for key in ["commit_drift_count", "commit_drift_basis", "claim_drift"] {
            pop(row, key);
        }
    }
    if let Some(why) = shown.commit_drift_unread {
        apply_commit_drift_unread(row, why);
    } else if let Some(why) = &shown.commit_drift_unchecked {
        apply_commit_drift_unchecked(row, why)?;
    } else if flagged.iter().flatten().any(truthy) {
        let unread = UNREAD_RECOMMENDATIONS.map(|(_, t)| t);
        let recommendation = shown.verification.recommendation.as_deref();
        if let Some(PyValue::Dict(v)) = row.iter_mut().rev().find_map(|(k, v)| {
            matches!(k, PyValue::Str(s) if *s == cps("verification")).then_some(v)
        }) {
            let held = get(v, "recommendation");
            if among(held, &unread)? || among(held, &unchecked_recommendations())? {
                set(
                    v,
                    "recommendation",
                    recommendation.map_or(PyValue::None, PyValue::str),
                );
            }
        }
    }
    Ok(())
}

/// `_apply_expanded_drift(deps, row, shown)`.
pub fn apply_expanded_drift<L, V>(row: &mut Row, shown: &Shown) -> Result<(), ExpandError<L, V>> {
    let drift = &shown.path_drift;
    set(row, "path_drift_checked", int(drift.checked.len()));
    set(row, "path_drift_missing", int(drift.missing.len()));
    if drift.should_report() {
        set(
            row,
            "path_drift",
            drift_dict(drift).map_err(ExpandError::Drift)?,
        );
    } else {
        pop(row, "path_drift");
    }
    for key in [
        "commit_drift",
        "commit_drift_count",
        "commit_drift_basis",
        "claim_drift",
    ] {
        pop(row, key);
    }
    expand_unread(row, shown).map_err(ExpandError::Row)?;
    if let Some(commit) = &shown.commit_drift {
        let block = commit.to_dict();
        let claim = match &block {
            PyValue::Dict(d) => get(d, "claim_drift").cloned(),
            _ => None,
        };
        set(row, "commit_drift", block);
        set(
            row,
            "commit_drift_count",
            PyValue::Int(commit.commits_since_verify.to_string()),
        );
        set(row, "commit_drift_basis", PyValue::str(&commit.basis));
        if let Some(claim) = claim {
            set(row, "claim_drift", claim);
        }
    }
    Ok(())
}

fn key<'r>(row: &'r Row, name: &str) -> Result<&'r PyValue, Raised> {
    get(row, name).ok_or(Raised::KeyError)
}

/// A score as Python compares it: a float, or an int (a bool is one).
enum Score<'a> {
    Float(f64),
    Int(&'a str),
}

/// TypeError for anything that is not a number.
fn score(v: &PyValue) -> Result<Score<'_>, Raised> {
    match v {
        PyValue::Float(f) => Ok(Score::Float(*f)),
        PyValue::Bool(b) => Ok(Score::Int(if *b { "1" } else { "0" })),
        PyValue::Int(t) => Ok(Score::Int(t)),
        _ => Err(Raised::TypeError),
    }
}

/// `score > 0.0`.
fn positive(s: &Score<'_>) -> bool {
    match s {
        Score::Float(f) => *f > 0.0,
        Score::Int(t) => !t.starts_with('-') && *t != "0",
    }
}

/// `score <= 0.0`.
fn at_most_zero(s: &Score<'_>) -> bool {
    match s {
        Score::Float(f) => *f <= 0.0,
        Score::Int(t) => t.starts_with('-') || *t == "0",
    }
}

/// `top_hit_leads_runner_up(top, next)` over Python's values, raising
/// where it does: the runner-up read first (`next_score <= 0`), then the
/// product `next_score * (1.0 + margin)`, whose `float(int)` raises
/// OverflowError past the float range, then the top. An int is compared
/// with a float exactly.
fn leads<L, V>(top: &PyValue, next: &PyValue) -> Result<bool, ExpandError<L, V>> {
    let row = ExpandError::Row;
    let next = score(next).map_err(row)?;
    if let (Score::Float(n), PyValue::Float(t)) = (&next, top) {
        return Ok(top_hit_leads_runner_up(*t, *n));
    }
    // `next_score <= 0.0`, which is False for NaN: a NaN runner-up goes on
    // to the scaled compare, where every comparison with NaN is False.
    if at_most_zero(&next) {
        return Ok(positive(&score(top).map_err(row)?));
    }
    let scaled = match next {
        Score::Float(n) => n,
        Score::Int(t) => match t.parse::<f64>() {
            Ok(n) if n.is_finite() => n,
            _ => return Err(ExpandError::Overflow),
        },
    } * (1.0 + EXPAND_TOP_SCORE_MARGIN);
    Ok(match score(top).map_err(row)? {
        Score::Float(t) => t >= scaled,
        Score::Int(t) => matches!(
            cmp_int_float(t, scaled),
            Some(Ordering::Greater | Ordering::Equal)
        ),
    })
}

/// The gate: `expand_top and out`, then the label arm, then the margin
/// arm over a runner-up.
fn fires<L, V>(out: &[Row], expand_top: bool) -> Result<bool, ExpandError<L, V>> {
    let Some(top) = out.first().filter(|_| expand_top) else {
        return Ok(false);
    };
    let row = ExpandError::Row;
    if matches!(key(top, "relevance").map_err(row)?, PyValue::Str(s) if *s == cps("high")) {
        return Ok(true);
    }
    let Some(next) = out.get(1) else {
        return Ok(false);
    };
    let top = key(top, "score").map_err(row)?;
    leads(top, key(next, "score").map_err(row)?)
}

/// `_expand_top_hit(deps, out, hits, expand_top, ...)`: `top_id` is
/// `hits[0].id`, None where `hits` is empty.
pub fn expand_top_hit<S: TopStore, V: TopVerdict>(
    store: &mut S,
    verdict: &mut V,
    out: &mut [Row],
    top_id: Option<&[u32]>,
    expand_top: bool,
) -> Result<TopExpansion, ExpandError<S::Error, V::Error>> {
    let mut done = TopExpansion {
        expanded_id: None,
        drift_missing: "0".to_owned(),
        commit_drift_status: None,
        commits_since_verify: None,
    };
    if !fires(out, expand_top)? {
        return Ok(done);
    }
    let id = top_id.ok_or(ExpandError::Row(Raised::IndexError))?;
    let Some(memory) = store.load_one(id).map_err(ExpandError::Load)? else {
        return Ok(done);
    };
    let row = &mut out[0];
    // The reference sets the body before it asks the verdict, which does
    // not read the row; the body is moved in after the verdict is read
    // and before its error is raised, so the row holds it either way
    // without a copy.
    let shown = verdict.verdict(&memory);
    let VerdictMemory {
        id: expanded, body, ..
    } = memory;
    set(row, "body", PyValue::Str(body));
    let shown = shown.map_err(ExpandError::Verdict)?;
    apply_expanded_drift(row, &shown)?;
    done.drift_missing = shown.path_drift.missing.len().to_string();
    if let Some(commit) = &shown.commit_drift {
        done.commit_drift_status = Some(cps(&commit.status));
        done.commits_since_verify = Some(commit.commits_since_verify.to_string());
    }
    let status = match get(row, "verification") {
        None => None,
        Some(PyValue::Dict(v)) => get(v, "status"),
        Some(_) => return Err(ExpandError::Row(Raised::AttributeError)),
    };
    let remote = matches!(status, Some(PyValue::Str(s)) if *s == cps("remote"));
    if !remote && !get(row, "trust_unavailable").is_some_and(truthy) {
        set(
            row,
            "staleness_verdict",
            PyValue::str(&shown.staleness_verdict),
        );
    }
    done.expanded_id = Some(cps(&expanded));
    Ok(done)
}
