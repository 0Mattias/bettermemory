//! `memory_search`'s composition (`handlers/search.py` 383-404 and
//! 467-531) and the passes over its rows, `_attach_hit_signals`
//! (707-763) with `_attach_sources` (766-782), and
//! `_attach_hit_relations` (785-858).
//!
//! The order is the reference's: the front ([`front::front`]), the
//! signals (each hit's leg, its commit-drift count, its provenance, its
//! source where that is not the user's own statement), the
//! relations (recent negative outcomes, link annotations, the
//! contradictions every row carries, the held flag), the top hit's
//! expansion, the use tokens, the `search` event and each row's wire
//! shape. The whole call runs inside `git_read_budget.async_call`'s scope.
//!
//! Every effect is an argument: the store's reads through the traits of
//! the functions reused here ([`ObjectionStore`], [`StandingStore`],
//! [`TrustRows`], [`TopStore`] over the store's connection), the commit
//! legs' passes and read scope, the caller's origin and anchoring, the
//! recorder, the clock and the session effects ([`Deps`]).

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use super::event::{record_search, EventError, SearchEvent};
use super::expand::{
    expand_top_hit, verdict_memory, ExpandError, LegVerdict, LegVerdictError, PathDrift,
};
use super::front::{front, Deps, FrontError, Host, Request};
use crate::admission::DriftScope;
use crate::admission_handle::{AdmissionHandle, HandleError};
use crate::answer_size::{Room, WHOLE_HIT_CHARS, WHOLE_TEXTS_CHARS};
use crate::commit_legs::{LegAnchoring, LegError, Passes};
use crate::datetime::DateTime;
use crate::fsdata::Flavour;
use crate::git_read_budget::{self as budget, Progresses, Scope};
use crate::pyvalue::{py_str, PyError, PyStr, PyValue};
use crate::records::summaries::MemoryHit;
use crate::records::{Memory, Origin, Source};
use crate::response_counts::{attach_commit_drift_counts, CountError, SearchLegs};
use crate::response_objections::{
    attach_link_annotations, contradicting_ids, disputing, superseding_ids, AdmissionError, Fault,
    LinkBounds, ObjectionAdmission, ObjectionStore,
};
use crate::response_reason::Raised;
use crate::response_rejections::{recent_rejections, settled_at, RejectionFault, Settled};
use crate::response_render::{render_hit, Fault as RenderFault};
use crate::response_trust::{attach_provenance, get, hashable, set, AttachError, Row, TrustRows};
use crate::search::hit::{Drift, RecordAnchors};
use crate::search::outer::{self, LegsOut};
use crate::standing::{out_of_force, ReadError as HeldError, StandingStore};
use crate::store::pool::Admission as PoolAdmission;
use crate::store::record_reads::ReadError;
use crate::unicode::{self, cps, to_string};
use crate::use_tokens::{attach_use_tokens, UseTokenError};
use crate::verdict::VerdictAnchoring;
use crate::verify_anchoring::anchor::{AnchorPaths, ClaimAnchor};

/// The qualified name `git_read_budget.async_call` keys the call's
/// progress by.
pub const QUALIFIED: &str = "bettermemory.handlers.search.memory_search";

/// `admission.Admission`'s `prime` and `admits_id` as a link read calls
/// them: the handle's fallible reads, a raise passed up by its class.
impl ObjectionAdmission for AdmissionHandle {
    fn prime(&mut self, ids: &[PyStr]) -> Result<(), AdmissionError> {
        let ids: Vec<String> = ids.iter().map(|i| id_text(i)).collect();
        self.try_prime(&ids).map_err(admission_error)
    }

    fn admits_id(&mut self, id: &[u32]) -> Result<bool, AdmissionError> {
        self.try_admits_id(&id_text(id)).map_err(admission_error)
    }
}

fn admission_error(e: HandleError) -> AdmissionError {
    AdmissionError(match e {
        HandleError::Model(m) => m.name().to_owned(),
        HandleError::Homes(h) => h.0,
    })
}

/// The error a links admission kept from an infallible view (the commit
/// legs' and the verdict's `DriftScope`), where the reference's raise
/// ended the call; None while it holds none. A double that cannot fail
/// answers None.
pub trait KeptError {
    fn kept(&self) -> Option<AdmissionError>;
}

/// The handle's error is the request's: kept by any clone or `on` of it.
impl KeptError for AdmissionHandle {
    fn kept(&self) -> Option<AdmissionError> {
        self.error().map(admission_error)
    }
}

/// A record id as the handle's memos key it. A store's ids are ULIDs; a
/// lone surrogate, which none holds, stands as U+FFFD (so two such ids
/// share one memo where the reference keys them apart).
fn id_text(id: &[u32]) -> String {
    id.iter()
        .map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// One anchoring lent to the legs for the length of their pass, as the
/// reference hands its one object to the ranking, the legs and the
/// verdict in turn.
pub struct Lent<'a, A>(pub &'a mut A);

impl<A: LegAnchoring> VerdictAnchoring for Lent<'_, A> {
    type Anchor = ClaimAnchor;
    fn prime(&mut self, ids: &[String]) {
        self.0.prime(ids);
    }
    fn for_record(&mut self, id: &str, origin_root: Option<&[u32]>) -> Option<ClaimAnchor> {
        self.0.for_record(id, origin_root)
    }
}

impl<A: LegAnchoring> LegAnchoring for Lent<'_, A> {
    fn commit_root(
        &mut self,
        anchor: &ClaimAnchor,
        commit: Option<&str>,
    ) -> (Option<String>, String) {
        self.0.commit_root(anchor, commit)
    }
}

/// What escapes `memory_search`, by the step that raised it. `P` is the
/// passes' error, `T` the trust read's.
#[derive(Debug)]
pub enum SearchError<P, T> {
    Front(FrontError),
    /// A row read raised (KeyError on a row without `id`).
    Row(Raised),
    /// `str(row["id"])` raised (an int past CPython's digit limit).
    Str(PyError),
    /// The links admission raised inside the commit legs or the
    /// expansion's verdict (a homes read, for one).
    Admission(AdmissionError),
    Counts(CountError<LegError<P>>),
    Provenance(AttachError<T>),
    Rejections(RejectionFault),
    Links(Fault),
    Held(HeldError),
    Expand(ExpandError<ReadError, LegVerdictError<P>>),
    UseToken(UseTokenError),
    Event(EventError),
    Render(RenderFault),
}

fn row_id(row: &Row) -> Result<&PyValue, Raised> {
    get(row, "id").ok_or(Raised::KeyError)
}

/// A row's id as the relations hand it on (`str(row["id"])`; a hit's id
/// is a `str`).
fn row_text<P, T>(row: &Row) -> Result<PyStr, SearchError<P, T>> {
    match row_id(row).map_err(SearchError::Row)? {
        PyValue::Str(s) => Ok(s.clone()),
        other => py_str(other).map_err(SearchError::Str),
    }
}

/// A row's id as a `dict` or `set` of `str` keys looks it up: only a
/// `str` id can be found.
fn row_key(row: &Row) -> Option<&PyStr> {
    match get(row, "id") {
        Some(PyValue::Str(s)) => Some(s),
        _ => None,
    }
}

/// Err when the links admission kept an error: the reference raised it
/// before anything after the step that read it.
fn unkept<L: KeptError, P, T>(links: &L) -> Result<(), SearchError<P, T>> {
    links
        .kept()
        .map_or(Ok(()), |e| Err(SearchError::Admission(e)))
}

/// `_attach_hit_signals`' first loop: each row's `matched_leg`, set only
/// where the leg is truthy (absent or empty sets nothing).
pub fn attach_matched_legs(out: &mut [Row], matched_leg: &LegsOut) -> Result<(), Raised> {
    // A dict: the last value given for an id. A key is text, so an id
    // holding a lone surrogate is none of them.
    let legs: HashMap<&str, &str> = matched_leg
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    for row in out.iter_mut() {
        let leg = match row_id(row)? {
            PyValue::Str(id) => to_string(id).and_then(|id| legs.get(id.as_str()).copied()),
            // `dict.get` of an unhashable key raises TypeError.
            other if !hashable(other) => return Err(Raised::TypeError),
            _ => None,
        };
        if let Some(leg) = leg.filter(|l| !l.is_empty()) {
            set(row, "matched_leg", PyValue::str(leg));
        }
    }
    Ok(())
}

/// `_attach_sources(out, memories)`: each row's `source`, set only where
/// its record's is not `explicit-statement`. A row whose id names none of
/// `memories` is left as it is.
pub fn attach_sources(out: &mut [Row], memories: &[Memory]) -> Result<(), Raised> {
    // A dict: the last record given for an id.
    let sources: HashMap<&PyStr, Source> = memories
        .iter()
        .map(|m| (&m.fields.id, m.fields.source))
        .collect();
    for row in out.iter_mut() {
        let source = match row_id(row)? {
            PyValue::Str(id) => sources.get(id).copied(),
            // `dict.get` of an unhashable key raises TypeError.
            other if !hashable(other) => return Err(Raised::TypeError),
            _ => None,
        };
        if let Some(source) = source.filter(|s| *s != Source::Explicit) {
            set(row, "source", PyValue::str(source.value()));
        }
    }
    Ok(())
}

/// The store reads the relations make, and whether the write review's
/// thresholds are set (`standing.asking()`).
pub struct Relations<'a, S: ?Sized> {
    pub objections: &'a mut dyn ObjectionStore,
    pub standing: &'a mut S,
    pub tau_set: bool,
}

/// `_attach_hit_relations(deps, out, hits, memories, links=, excluded=,
/// disabled=, now=)` but for its last step, [`replacements_first`], and
/// the narrowing to where a replacement holds (`_leave_out_exceptions`),
/// which this port does not have: nothing for no row; else the recent negative
/// outcomes of the hits' ids, the link annotations (the scopes in
/// `excluded` kept out of them), every row's `_contradicted_by` and
/// `_superseded_by` and `_disputed_by` (only `disabled` keeps a record out of
/// any) and the `held` flag.
#[allow(clippy::too_many_arguments)]
pub fn attach_hit_relations<S: StandingStore + ?Sized, P, T>(
    out: &mut [Row],
    hits: &[MemoryHit],
    memories: &[Memory],
    reads: &mut Relations<'_, S>,
    links: &mut dyn ObjectionAdmission,
    excluded: &[PyStr],
    disabled: &[PyStr],
    now: &DateTime,
) -> Result<(), SearchError<P, T>> {
    if out.is_empty() {
        return Ok(());
    }
    let hit_ids: Vec<PyStr> = hits.iter().map(|h| h.id.clone()).collect();
    let settled: Settled = hits
        .iter()
        .map(|h| {
            (
                h.id.clone(),
                settled_at(&h.created, h.last_verified_at.as_ref()),
            )
        })
        .collect();
    let rejected = recent_rejections(&mut *reads.objections, &settled, now)
        .map_err(SearchError::Rejections)?;
    let rejected: HashMap<&PyStr, &Vec<PyValue>> = rejected.iter().map(|(k, v)| (k, v)).collect();
    for row in out.iter_mut() {
        let id = row_id(row).map_err(SearchError::Row)?;
        let found = match id {
            PyValue::Str(id) => rejected.get(id).copied(),
            // `in` a dict of an unhashable key raises TypeError.
            other if !hashable(other) => return Err(SearchError::Row(Raised::TypeError)),
            _ => None,
        };
        if let Some(entries) = found {
            set(
                row,
                "recent_negative_outcomes",
                PyValue::List(entries.clone()),
            );
        }
    }
    let links_map = attach_link_annotations(
        out,
        &hit_ids,
        memories,
        &mut *reads.objections,
        Some(&mut *links),
        excluded,
        LinkBounds::default(),
    )
    .map_err(SearchError::Links)?;
    let ids: Vec<PyStr> = out.iter().map(row_text).collect::<Result<_, _>>()?;
    let contradicted = contradicting_ids(
        &mut *reads.objections,
        &ids,
        Some(&mut *links),
        disabled,
        Some(&links_map),
    )
    .map_err(SearchError::Links)?;
    let superseded = superseding_ids(
        &mut *reads.objections,
        &ids,
        Some(&mut *links),
        disabled,
        Some(&links_map),
    )
    .map_err(SearchError::Links)?;
    for (key, found) in [
        ("_contradicted_by", contradicted),
        ("_superseded_by", superseded),
    ] {
        let found: HashMap<&PyStr, &Vec<PyStr>> = found.iter().map(|(k, v)| (k, v)).collect();
        for row in out.iter_mut() {
            let by = row_key(row)
                .and_then(|id| found.get(id))
                .map(|v| v.iter().cloned().map(PyValue::Str).collect())
                .unwrap_or_default();
            set(row, key, PyValue::List(by));
        }
    }
    let disputed = disputing(&mut *reads.objections, &ids, Some(links), disabled)
        .map_err(SearchError::Links)?;
    for row in out.iter_mut() {
        let pairs = row_key(row)
            .and_then(|id| disputed.iter().find(|(one, _)| one == id))
            .map(|(_, pairs)| pairs.iter().map(pair_row).collect())
            .unwrap_or_default();
        set(row, "_disputed_by", PyValue::List(pairs));
    }
    let texts: Vec<String> = ids.iter().map(|i| id_text(i)).collect();
    let held: HashSet<String> = out_of_force(&mut *reads.standing, Some(&texts), reads.tau_set)
        .map_err(SearchError::Held)?;
    for row in out.iter_mut() {
        if row_key(row).is_some_and(|id| held.contains(&id_text(id))) {
            set(row, "held", PyValue::Bool(true));
        }
    }
    Ok(())
}

/// An open pair as a row holds it: the other id, then the pair's.
pub fn pair_row((other, pair): &(PyStr, PyStr)) -> PyValue {
    PyValue::Tuple(vec![
        PyValue::Str(other.clone()),
        PyValue::Str(pair.clone()),
    ])
}

/// `_response_objections.replacements_first(out, hits)`: each listed
/// replacement ahead of what it replaces, the rest at its rank.
pub fn replacements_first(out: &mut Vec<Row>, hits: &mut Vec<MemoryHit>) {
    // A dict: the last place of an id.
    let at: HashMap<PyStr, usize> = out
        .iter()
        .enumerate()
        .filter_map(|(i, row)| row_key(row).map(|id| (id.clone(), i)))
        .collect();
    let by: Vec<Vec<usize>> = out
        .iter()
        .map(|row| {
            let Some(PyValue::List(by)) = get(row, "_superseded_by") else {
                return Vec::new();
            };
            let mut listed: Vec<usize> = by
                .iter()
                .filter_map(|id| match id {
                    PyValue::Str(id) => at.get(id).copied(),
                    _ => None,
                })
                .collect();
            listed.sort_unstable();
            listed
        })
        .collect();
    // Depth first: a place is taken once what replaces it has one.
    let mut order = Vec::with_capacity(out.len());
    let mut seen = vec![false; out.len()];
    for first in 0..out.len() {
        let mut stack = vec![(first, 0)];
        while let Some((i, next)) = stack.pop() {
            if next == 0 {
                if seen[i] {
                    continue;
                }
                seen[i] = true;
            }
            match by[i].get(next) {
                Some(&j) => stack.extend([(i, next + 1), (j, 0)]),
                None => order.push(i),
            }
        }
    }
    if order.iter().copied().eq(0..order.len()) {
        return;
    }
    *out = order.iter().map(|&i| out[i].clone()).collect();
    *hits = order.iter().map(|&i| hits[i].clone()).collect();
}

/// `_attach_texts(out, memories)`: the whole text in a short memory's
/// snippet while the search has room for it, `cut` on the other rows whose
/// snippet is a part, the text `expand_top` inlined cut to what one answer
/// carries. The ids whose text came whole where a snippet would have cut it.
pub fn attach_texts(out: &mut [Row], memories: &[Memory]) -> Vec<PyStr> {
    let texts: HashMap<&PyStr, &[u32]> = memories
        .iter()
        .map(|m| (&m.fields.id, unicode::py_strip(&m.fields.body)))
        .collect();
    let mut left = WHOLE_TEXTS_CHARS as i64;
    let mut given = Vec::new();
    for row in out.iter_mut() {
        let Some(id) = row_key(row).cloned() else {
            continue;
        };
        if let Some(PyValue::Str(body)) = &get(row, "body").cloned() {
            if let Ok((text, part)) = Room::default().take(&id, body, 0) {
                left -= text.len() as i64;
                set(row, "body", PyValue::Str(text));
                if let Some(part) = part {
                    set(row, "part", part);
                }
            }
            continue;
        }
        let Some(&text) = texts.get(&id) else {
            continue;
        };
        if matches!(get(row, "snippet"), Some(PyValue::Str(s)) if s == text) {
            continue;
        }
        if text.len() <= WHOLE_HIT_CHARS && left > 0 {
            left -= text.len() as i64;
            if left >= 0 {
                set(row, "snippet", PyValue::Str(text.to_vec()));
                given.push(id);
                continue;
            }
        }
        set(row, "cut", PyValue::Bool(true));
    }
    given
}

/// What the call reads on the machine: the commit legs' passes, the read
/// budget's scope and progress keyed by the store, the flavour, the
/// caller's origin and anchoring (`capture_origin`, then
/// `caller_anchoring`; None anchors no record), the anchor's path checks,
/// the ranking's drift read and the verdict's `detect_path_drift`.
pub struct Machine<'a, 'p, X, A, K> {
    pub passes: &'a mut X,
    pub scope: &'a mut Scope,
    pub progresses: &'a Progresses<K>,
    pub store_key: &'a budget::Store<K>,
    pub flavour: Flavour,
    pub origin: Option<Origin>,
    pub anchoring: Option<&'a mut A>,
    pub paths: &'a dyn AnchorPaths,
    pub drift: &'a mut dyn Drift,
    pub path_drift: &'a mut PathDrift<'p>,
}

/// The admissions of the call: the search's own (the ranking's), its
/// `nothing`, the LINKS surface of the same caller sharing its memos
/// (`admission.on(LINKS)`), and the pool's filter table built from it.
pub struct Admissions<'a, H, L> {
    pub search: &'a mut H,
    pub nothing: Option<PyStr>,
    pub links: L,
    pub table: &'a PoolAdmission,
}

impl<'a> Admissions<'a, AdmissionHandle, AdmissionHandle> {
    /// The handle's own: `links` is `handle.on(LINKS)`.
    pub fn of(handle: &'a mut AdmissionHandle, table: &'a PoolAdmission) -> Self {
        let links = handle.on(crate::store::caller::Surface::Links);
        let nothing = handle.nothing();
        Admissions {
            search: handle,
            nothing,
            links,
            table,
        }
    }
}

/// `memory_search(deps, query, ...)`, lines 405-531, under
/// `git_read_budget.async_call`'s scope: the answer is each hit's wire
/// shape (`render_hit`), in order.
#[allow(clippy::too_many_arguments)]
pub fn memory_search<H, L, X, A, K, S, T>(
    deps: &mut Deps<'_>,
    req: &Request<'_>,
    expand_top: bool,
    admissions: Admissions<'_, H, L>,
    machine: Machine<'_, '_, X, A, K>,
    relations: &mut Relations<'_, S>,
    trust: &T,
    verification_stale_days: i64,
) -> Result<Vec<Row>, SearchError<X::Error, T::Error>>
where
    H: outer::Admission,
    L: ObjectionAdmission + DriftScope + KeptError + Clone,
    X: Passes,
    A: RecordAnchors + LegAnchoring,
    K: Hash + Eq + Clone,
    S: StandingStore + ?Sized,
    T: TrustRows,
{
    let Machine {
        passes,
        scope,
        progresses,
        store_key,
        flavour,
        origin,
        mut anchoring,
        paths,
        drift,
        path_drift,
    } = machine;
    let Admissions {
        search,
        nothing,
        mut links,
        table,
    } = admissions;
    budget::call(scope, progresses, store_key, QUALIFIED, |scope| {
        let host = Host {
            anchoring: anchoring
                .as_deref_mut()
                .map(|a| a as &mut dyn RecordAnchors),
            paths,
            drift,
        };
        let mut f = front(deps, req, search, table, host).map_err(SearchError::Front)?;
        let mut out: Vec<Row> = f
            .out
            .iter()
            .map(|d| match d {
                PyValue::Dict(pairs) => pairs.clone(),
                _ => Vec::new(),
            })
            .collect();
        let now = f.now;

        // `_attach_hit_signals`.
        attach_matched_legs(&mut out, &f.matched_leg).map_err(SearchError::Row)?;
        let records: Vec<_> = f.memories.iter().map(verdict_memory).collect();
        let counted = attach_commit_drift_counts(&mut out, &f.hits, &records, || {
            SearchLegs::open(
                &mut *passes,
                &mut *scope,
                flavour,
                origin.clone(),
                Some(links.clone()),
                anchoring.as_deref_mut().map(Lent),
            )
        });
        // A raise inside the legs' reads ends the call there (the error
        // came before any the legs answered after it).
        unkept(&links)?;
        counted.map_err(SearchError::Counts)?;
        attach_provenance(&mut out, trust, deps.responses.stale_after_days)
            .map_err(SearchError::Provenance)?;
        attach_sources(&mut out, &f.memories).map_err(SearchError::Row)?;

        // `_attach_hit_relations`.
        let disabled: Vec<PyStr> = f.state.lock().disabled_scopes.iter().cloned().collect();
        let excluded: Vec<PyStr> = f.excluded.iter().cloned().collect();
        attach_hit_relations(
            &mut out,
            &f.hits,
            &f.memories,
            relations,
            &mut links,
            &excluded,
            &disabled,
            &now,
        )?;
        replacements_first(&mut out, &mut f.hits);

        // `_expand_top_hit`.
        let mut verdict = LegVerdict {
            passes: &mut *passes,
            scope: &mut *scope,
            flavour,
            caller_origin: origin.clone(),
            admission: Some(links.clone()),
            anchoring,
            now,
            stale_after_days: verification_stale_days,
            path_drift,
        };
        let mut conn = deps.store.connection();
        let top = f.hits.first().map(|h| &h.id[..]);
        let expansion = expand_top_hit(&mut conn, &mut verdict, &mut out, top, expand_top);
        unkept(&links)?;
        let expansion = expansion.map_err(SearchError::Expand)?;

        let whole = attach_texts(&mut out, &f.memories);
        attach_use_tokens(&mut out, &f.state, deps.session_fx).map_err(SearchError::UseToken)?;

        // `_record_search`.
        let served: Vec<PyValue> = out.iter().cloned().map(PyValue::Dict).collect();
        let client = req.client.map(cps);
        let model = req.model.map(cps);
        let query = cps(req.query);
        let nothing = nothing.as_ref().and_then(|n| unicode::to_string(n));
        let event = SearchEvent {
            query: &query,
            scopes: f.scopes.as_deref(),
            exclude_scopes: f.exclude_scopes.as_deref(),
            client: client.as_deref(),
            model: model.as_deref(),
            max_results: f.max_results,
            expand_top,
            expansion: &expansion,
            auto_scope: req.auto_scope,
            surface: f.surface,
            nothing: nothing.as_deref(),
            since_prior_session: req.since_prior_session,
            prior_boundary: f.prior_boundary.as_ref(),
            whole: &whole,
        };
        record_search(deps.recorder, &served, &f.hits, &event).map_err(SearchError::Event)?;
        let mut rendered = out
            .iter()
            .map(|row| render_hit(row).map_err(SearchError::Render))
            .collect::<Result<Vec<Row>, _>>()?;
        if let Some(last) = rendered.last_mut().filter(|_| f.unlisted > 0) {
            set(
                last,
                "more_matches_not_listed",
                PyValue::int(f.unlisted as i128),
            );
        }
        Ok(rendered)
    })
}
