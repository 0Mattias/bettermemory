//! `memory_search`'s ranking front (`handlers/search.py` 405-466 but
//! 427-428): the session and its turn, the width and mode, the scope
//! checks, the excluded set, the surface, `_prior_session_boundary`
//! (565-596), `_candidate_pool` (599-651), `_rank_pool` (654-704), the
//! side map of records and each hit's dict.
//!
//! What the reference resolves on the machine comes in: the caller's
//! anchoring and the anchor's path checks and drift read ([`Host`]), its
//! admission twice over (the ranking's [`outer::Admission`] and the pool's
//! [`PoolAdmission`] table, built from one handle by the caller, after
//! [`surface`]), the config's behavior values ([`Behavior`]), the clock
//! and the recorder ([`Deps`]). `capture_origin` and `caller_anchoring`
//! (427-428) are the caller's; memory_search captures the origin before it
//! resolves the anchoring, where memory_show resolves first.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Arc;

use super::prior::find_prior_session_boundary;
use super::width::{request_width_and_mode, RequestError, Width};
use super::Hydrator;
use crate::datetime::DateTime;
use crate::handler_checks::{validate_scope, CheckError};
use crate::pyvalue::{PyStr, PyValue};
use crate::records::summaries::MemoryHit;
use crate::records::Memory;
use crate::response_rows::ResponseBuilder;
use crate::search::hit::{Drift, RecordAnchors};
use crate::search::outer::{self, EffectError, Effects, LegsOut, OuterError, Selection};
use crate::search::snippet::SnippetMemo;
use crate::search::{CorpusStats, Mode, Options};
use crate::session::{self, SessionSource, SessionState};
use crate::store::event_reads::{visit_events, EventReadError};
use crate::store::index_reads::rows_updated_since;
use crate::store::pool::{
    Admission as PoolAdmission, Filters, PoolError, PoolReader, SearchPool, POOL_SIZE,
};
use crate::store::record_reads::ReadError;
use crate::store::{digest, StoreFile};
use crate::unicode::{self, cps};
use crate::use_tokens::{advance_turn, UseLog, UseTokenError};
use crate::verify_anchoring::anchor::AnchorPaths;
use crate::verify_status::NaiveAwareMix;

/// `membership_records.SEARCH_AUTO_SCOPE`.
pub const SEARCH_AUTO_SCOPE: &str = "search_auto_scope";
/// `membership_records.SEARCH_UNSCOPED`.
pub const SEARCH_UNSCOPED: &str = "search_unscoped";

/// The search's own surface: `SEARCH_AUTO_SCOPE` when `auto_scope`, else
/// `SEARCH_UNSCOPED`. The caller builds the admission on it.
pub fn surface(auto_scope: bool) -> &'static str {
    if auto_scope {
        SEARCH_AUTO_SCOPE
    } else {
        SEARCH_UNSCOPED
    }
}

/// `memory_search`'s arguments the front reads.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub query: &'a str,
    pub scopes: Option<&'a [PyStr]>,
    pub exclude_scopes: Option<&'a [PyStr]>,
    pub max_results: Width<'a>,
    pub mode: &'a PyValue,
    pub auto_scope: bool,
    pub since_prior_session: bool,
    pub client: Option<&'a str>,
    pub model: Option<&'a str>,
}

/// `config.behavior`'s values the front reads.
#[derive(Clone, Copy)]
pub struct Behavior<'a> {
    pub default_max_results: Width<'a>,
    pub search_mode: &'a PyValue,
    pub recency_boost_half_life_days: f64,
    pub conversational: bool,
}

/// `deps` as the front reads it: the store and its pool reader, the
/// session source with the request's registry key, the session's clock and
/// random source, the recorder, the declared harness session
/// (`identity.current_harness_session()`), the config, the response builder
/// and the wall clock in UTC (read once by the ranking, once for the dicts).
pub struct Deps<'a> {
    pub store: &'a StoreFile,
    pub pools: &'a PoolReader<'a>,
    pub sessions: &'a dyn SessionSource,
    pub session_key: Option<PyStr>,
    pub session_fx: &'a mut dyn session::Effects,
    pub recorder: &'a mut dyn UseLog,
    pub harness_session: Option<&'a [u32]>,
    pub behavior: Behavior<'a>,
    pub responses: &'a ResponseBuilder,
    pub clock: &'a mut dyn FnMut() -> DateTime,
}

/// The caller's anchoring (`Anchoring`, None: every record unanchored),
/// the anchor's path checks (`HostPaths` on a host) and the drift read
/// (`detect_path_drift` over `verify_anchoring::detect::Effects`).
pub struct Host<'a> {
    pub anchoring: Option<&'a mut dyn RecordAnchors>,
    pub paths: &'a dyn AnchorPaths,
    pub drift: &'a mut dyn Drift,
}

/// What the front hands the passes after it.
pub struct Front {
    pub state: Arc<SessionState>,
    /// `hit_to_dict(h, now=now)` of each hit, in order.
    pub out: Vec<PyValue>,
    pub hits: Vec<MemoryHit>,
    /// The pool with each hit's record as it was read in full.
    pub memories: Vec<Memory>,
    pub matched_leg: LegsOut,
    pub surface: &'static str,
    pub prior_boundary: Option<DateTime>,
    pub max_results: i64,
    pub mode: Mode,
    /// The request's scopes and exclusions after `validate_scope`.
    pub scopes: Option<Vec<PyStr>>,
    pub exclude_scopes: Option<Vec<PyStr>>,
    /// The session's disabled scopes and the caller's exclusions.
    pub excluded: BTreeSet<PyStr>,
    /// The clock's second read, the dicts' `now`.
    pub now: DateTime,
}

/// What the front raises, by the step that raised it.
#[derive(Debug)]
pub enum FrontError {
    Request(RequestError),
    Scope(CheckError),
    UseToken(UseTokenError),
    Events(EventReadError),
    Read(ReadError),
    Pool(PoolError),
    Outer(OuterError),
    /// The resolved mode is not a `str` the ranker names (ValueError).
    Mode,
    /// `m.updated > prior_boundary` of a naive `updated` (TypeError).
    NaiveUpdated,
    Verification(NaiveAwareMix),
}

macro_rules! from {
    ($($t:ty => $v:ident),*) => {$(
        impl From<$t> for FrontError {
            fn from(e: $t) -> Self {
                FrontError::$v(e)
            }
        }
    )*};
}
from!(RequestError => Request, CheckError => Scope, UseTokenError => UseToken,
    EventReadError => Events, ReadError => Read, PoolError => Pool,
    OuterError => Outer, NaiveAwareMix => Verification);

/// `[validate_scope(s) for s in scopes]` when the list is not empty; an
/// empty list or None as given.
fn validated(scopes: Option<&[PyStr]>) -> Result<Option<Vec<PyStr>>, CheckError> {
    match scopes {
        Some(s) if !s.is_empty() => s
            .iter()
            .map(|x| validate_scope(x))
            .collect::<Result<_, _>>()
            .map(Some),
        other => Ok(other.map(<[PyStr]>::to_vec)),
    }
}

/// Scopes as the pool and the ranking compare them. A scope holding a
/// lone surrogate is dropped: no validated record scope can equal it.
fn texts<'s>(scopes: impl IntoIterator<Item = &'s PyStr>) -> Vec<String> {
    scopes
        .into_iter()
        .filter_map(|s| unicode::to_string(s))
        .collect()
}

/// `_prior_session_boundary(deps, since_prior_session)`: None unless
/// asked; else the boundary over the store's events, the recorder's
/// request session and the declared harness session, in the reference's
/// order of reads (the events are read only for a truthy session).
pub fn prior_session_boundary(
    deps: &mut Deps<'_>,
    since_prior_session: bool,
) -> Result<Option<DateTime>, EventReadError> {
    if !since_prior_session {
        return Ok(None);
    }
    let session = deps.recorder.session_for_request();
    let conn = deps.store.connection();
    // The log walked one event at a time, as the reference's generator
    // is: none is kept past the visit.
    find_prior_session_boundary(
        |visit| visit_events(conn, 0, &mut |ev| visit(&ev)),
        Some(&session),
        deps.harness_session,
    )
}

/// What a search settles before it asks who is calling: the session's
/// turn, and the request's checked arguments. Resolving the caller writes
/// to the log, so a refused request must end here and a retired token's
/// row must already stand.
pub struct Begun {
    state: Arc<SessionState>,
    max_results: i64,
    mode: Mode,
    scopes: Option<Vec<PyStr>>,
    exclude_scopes: Option<Vec<PyStr>>,
    excluded: BTreeSet<PyStr>,
}

/// Lines 418-429 of `memory_search`: `_advance_turn` and the checks.
pub fn begin(
    state: Arc<SessionState>,
    recorder: &mut dyn UseLog,
    fx: &mut dyn session::Effects,
    behavior: Behavior<'_>,
    req: &Request<'_>,
) -> Result<Begun, FrontError> {
    advance_turn(&state, recorder, None, fx)?;
    let (max_results, mode) = request_width_and_mode(
        req.max_results,
        req.mode,
        || Ok(behavior.default_max_results),
        || Ok(behavior.search_mode),
    )?;
    let mode = match mode {
        PyValue::Str(s) => unicode::to_string(s).and_then(|s| Mode::parse(&s).ok()),
        _ => None,
    }
    .ok_or(FrontError::Mode)?;
    let scopes = validated(req.scopes)?;
    let exclude_scopes = validated(req.exclude_scopes)?;
    let mut excluded: BTreeSet<PyStr> = state.lock().disabled_scopes.clone();
    excluded.extend(exclude_scopes.iter().flatten().cloned());
    Ok(Begun {
        state,
        max_results,
        mode,
        scopes,
        exclude_scopes,
        excluded,
    })
}

/// [`begin`] over `deps`.
pub fn begin_with(deps: &mut Deps<'_>, req: &Request<'_>) -> Result<Begun, FrontError> {
    let state = deps
        .sessions
        .for_request(deps.session_key.clone(), deps.session_fx);
    begin(state, deps.recorder, deps.session_fx, deps.behavior, req)
}

/// The front: lines 405-466 of `memory_search` but 427-428, through the
/// response dicts, for a request that has [`begun`](begin).
pub fn front<A: outer::Admission>(
    deps: &mut Deps<'_>,
    req: &Request<'_>,
    begun: Begun,
    admission: &mut A,
    table: &PoolAdmission,
    host: Host<'_>,
) -> Result<Front, FrontError> {
    let Begun {
        state,
        max_results,
        mode,
        scopes,
        exclude_scopes,
        excluded,
    } = begun;
    let behavior = deps.behavior;
    let surface = surface(req.auto_scope);
    let prior_boundary = prior_session_boundary(deps, req.since_prior_session)?;

    // `_candidate_pool`.
    let conn = deps.store.connection();
    let excluded_texts = texts(&excluded);
    let scope_texts = scopes.as_ref().map(texts);
    let filters = Filters {
        scopes: scope_texts.as_deref(),
        excluded: &excluded_texts,
        admission: Some(table),
        client: req.client,
        model: req.model,
    };
    let pool = if !req.since_prior_session {
        // `hunches=True`: a search returns a hunch, named on its hit,
        // until the ranker drops it as faded.
        Some(deps.pools.resolve_search_pool_with_hunches(
            req.query,
            &filters,
            POOL_SIZE,
            Some(digest::fingerprint()),
        )?)
    } else if let Some(boundary) = &prior_boundary {
        let rows = rows_updated_since(conn, boundary)?;
        Some(deps.pools.since_pool(&rows)?)
    } else {
        None
    };
    let mut pool_memories = match &pool {
        Some(p) => p.memories().to_vec(),
        None => Vec::new(),
    };
    if let (true, Some(boundary)) = (req.since_prior_session, &prior_boundary) {
        // Strict `>`: a record updated at the boundary is the prior
        // session's. A naive `updated` cannot be ordered against it; no
        // model holds one (`store_rows._dt` reads a stored `updated`
        // without an offset as UTC), so the reference's TypeError is kept
        // for the type's sake only.
        let cut = boundary.instant_us().unwrap_or_default();
        let mut kept = Vec::with_capacity(pool_memories.len());
        for m in pool_memories {
            let at = m
                .fields
                .updated
                .instant_us()
                .ok_or(FrontError::NaiveUpdated)?;
            if at > cut {
                kept.push(m);
            }
        }
        pool_memories = kept;
    }

    // `_rank_pool`.
    let failed: RefCell<Option<PoolError>> = RefCell::new(None);
    let provider = |terms: &[String]| -> Option<CorpusStats> {
        match pool.as_ref().map(|p| p.statistics(terms)) {
            Some(Ok(found)) => found,
            Some(Err(e)) => {
                failed.borrow_mut().get_or_insert(e);
                None
            }
            None => None,
        }
    };
    let priced = pool.as_ref().is_some_and(|p| p.priced());
    let opts = Options {
        mode,
        max_results,
        half_life_days: behavior.recency_boost_half_life_days,
        conversational: behavior.conversational,
        rescue_expansion: false,
        allow_empty_query: req.since_prior_session,
        scopes: scope_texts.as_deref(),
        excluded_scopes: Some(&excluded_texts),
        corpus_stats_provider: if priced { Some(&provider) } else { None },
        seeds: pool.as_ref().map(SearchPool::seeds),
        ..Options::default()
    };
    let client = req.client.map(cps);
    let model = req.model.map(cps);
    let mut sel = Selection {
        admission: Some(admission),
        client: client.as_deref(),
        model: model.as_deref(),
    };
    let mut hydrator: Hydrator<Memory, &rusqlite::Connection> = Hydrator::new(conn);
    let read_failed: RefCell<Option<ReadError>> = RefCell::new(None);
    let mut hydrate = |records: &[Memory]| -> Result<Vec<Memory>, EffectError> {
        match hydrator.hydrate(records) {
            Ok(found) => Ok(found.iter().map(|h| h.record().clone()).collect()),
            Err(e) => {
                read_failed.borrow_mut().get_or_insert(e);
                Err(EffectError("hydrate".to_owned()))
            }
        }
    };
    let memo = SnippetMemo::default();
    // Reborrowed for this search: `Effects` holds one lifetime.
    let anchoring: Option<&mut dyn RecordAnchors> = host.anchoring.map(|a| a as _);
    let drift: &mut dyn Drift = host.drift;
    let mut fx = Effects {
        anchoring,
        paths: host.paths,
        drift,
        memo: &memo,
        hydrate: Some(&mut hydrate),
        path_drift: true,
    };
    let mut matched_leg = LegsOut::new();
    let ranked_at = (deps.clock)();
    let ranked = outer::search(
        &pool_memories,
        &cps(req.query),
        &ranked_at,
        &opts,
        &mut sel,
        &mut fx,
        Some(&mut matched_leg),
    );
    if let Some(e) = failed.into_inner() {
        return Err(e.into());
    }
    if let Some(e) = read_failed.into_inner() {
        return Err(e.into());
    }
    let hits = ranked?;
    let memories = hydrator
        .replaced(&pool_memories)?
        .iter()
        .map(|h| h.record().clone())
        .collect();
    let now = (deps.clock)();
    let out = hits
        .iter()
        .map(|h| deps.responses.hit_to_dict(h, now))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Front {
        state,
        out,
        hits,
        memories,
        matched_leg,
        surface,
        prior_boundary,
        max_results,
        mode,
        scopes,
        exclude_scopes,
        excluded,
        now,
    })
}
