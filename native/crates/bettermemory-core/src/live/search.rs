//! `memory_search` over a live call (`handlers::search_request` holds the
//! body).
//!
//! The caller is resolved before the ranking's front runs, which takes the
//! admission it gives: the reference advances the turn and checks the
//! request's scopes first, so a refused request has its caller resolved
//! here and not there.

use std::cell::RefCell;

use super::caller::settled;
use super::host::{now, FLAVOUR};
use super::show::{leg_failure, links_fault, rejection_fault};
use super::standing::{bound, tau_set};
use super::{failure, flag, int_setting, spelled, text, text_list, Call};
use crate::config::{fixed_of, Fixed};
use crate::drift_host::drift_passes;
use crate::git_read_budget::{Scope, Store as Keyed};
use crate::handler_checks::CheckError;
use crate::handler_conflicts::use_token_failure;
use crate::handlers::search_request::event::EventError;
use crate::handlers::search_request::front::{begin, Behavior, Deps, FrontError, Request};
use crate::handlers::search_request::hits::{self, Admissions, Machine, Relations, SearchError};
use crate::handlers::search_request::width::Width;
use crate::identity::registry_key;
use crate::pyvalue::{PyStr, PyValue};
use crate::session::System as SystemEffects;
use crate::store::caller::{self, Membership, Surface};
use crate::store::pool::PoolReader;
use crate::store_bind::errors;
use crate::store_bind::{Marks, StandingReads, StoreMarks, StoreReads};
use crate::tool_handlers::forwarders::SearchArgs;
use crate::tool_handlers::Failure;
use crate::unicode::cps;

fn setting(key: &str) -> PyValue {
    match fixed_of("behavior", key) {
        Some(Fixed::Int(n)) => PyValue::int(i128::from(n)),
        Some(Fixed::Str(s)) => PyValue::str(s),
        Some(Fixed::Float(f)) => PyValue::Float(f),
        Some(Fixed::Bool(b)) => PyValue::Bool(b),
        None => PyValue::None,
    }
}

fn debug(e: &dyn std::fmt::Debug) -> Failure {
    Failure::Other(cps(&format!("{e:?}")))
}

fn front_failure(e: FrontError) -> Failure {
    match e {
        FrontError::Request(e) => failure::raised(e.class, &e.message),
        FrontError::Scope(CheckError::Value(m)) => Failure::Value(m),
        FrontError::Scope(e @ CheckError::Encode(_)) => {
            failure::raised("UnicodeEncodeError", e.message())
        }
        FrontError::UseToken(e) => use_token_failure(e),
        FrontError::Events(e) => bound(&errors::event(e)),
        FrontError::Read(e) => failure::read(e),
        e => debug(&e),
    }
}

/// `memory_search(deps, query, ...)`.
pub fn memory_search(call: Call<'_>, args: &SearchArgs) -> Result<PyValue, Failure> {
    let store = &call.deps.store;
    let auto_scope = flag(&args.auto_scope);
    let query = spelled(text(&args.query).map_or(&[][..], Vec::as_slice));
    let (scopes, excluded) = (text_list(&args.scopes), text_list(&args.exclude_scopes));
    let (client, model_name) = (text(&args.client), text(&args.model));
    let (client, model_name) = (client.map(|t| spelled(t)), model_name.map(|t| spelled(t)));
    let req = Request {
        query: &query,
        scopes: scopes.as_deref(),
        exclude_scopes: excluded.as_deref(),
        max_results: Width::Value(&args.max_results),
        mode: &args.mode,
        auto_scope,
        since_prior_session: flag(&args.since_prior_session),
        client: client.as_deref(),
        model: model_name.as_deref(),
    };
    let (width, mode) = (setting("default_max_results"), setting("search_mode"));
    let half_life = match fixed_of("behavior", "recency_boost_half_life_days") {
        Some(Fixed::Float(f)) => f,
        #[allow(clippy::cast_precision_loss)]
        Some(Fixed::Int(n)) => n as f64,
        other => panic!("behavior.recency_boost_half_life_days is a number, not {other:?}"),
    };
    let behavior = Behavior {
        default_max_results: Width::Value(&width),
        search_mode: &mode,
        recency_boost_half_life_days: half_life,
        conversational: matches!(
            fixed_of("behavior", "conversational"),
            Some(Fixed::Bool(true))
        ),
    };
    let begun = call
        .deps
        .recorder
        .with_log(|log| begin(call.state(), log, &mut SystemEffects, behavior, &req))
        .map_err(front_failure)?;

    let origin = call.capture_origin()?;
    let mut caller = call.resolve_caller(&origin)?;
    let surface = if auto_scope {
        Surface::SearchAutoScope
    } else {
        Surface::SearchUnscoped
    };
    let conn = store.reader.connection();
    let model = Membership::read(conn);
    let table = caller::Admission::new(surface, Some(caller.resolution()), &model)
        .pool_admission(conn)
        .map_err(|e| debug(&e))?;
    let mut admission = caller.admission(surface);

    let harness: Option<PyStr> = call
        .published
        .current_harness_session()
        .map(<[u32]>::to_vec);
    let ring = call.key_ring()?;
    let trust = call.provenance(&ring)?;
    let pools = PoolReader::new(&store.reader);
    let naive = |_: &crate::datetime::DateTime| None;
    let mut uses = store.uses.borrow_mut();
    let mut objecting = StoreReads::new(conn, store.has_key(), &mut uses, None, &naive);
    let path = spelled(&store.path);
    let mut standing =
        StandingReads::new(conn, &path, tau_set(), Marks::Store(StoreMarks::new(store)));
    let mut scope = Scope::default();
    let mut clock = now;
    let anchoring = &mut caller.anchoring;
    let (found, leg) = call.tools.host.with_drift(&Scope::default(), |drift| {
        let verdict = RefCell::new(drift.verdict);
        let mut path_drift =
            |body: &PyStr,
             verified: &crate::attestation_paths::PathRefs<'_>,
             absent: &crate::attestation_paths::PathRefs<'_>,
             root: Option<&[u32]>,
             anchor: Option<&crate::verify_anchoring::anchor::ClaimAnchor>| {
                verdict
                    .borrow_mut()
                    .verdict_drift(body, verified, absent, root, anchor)
            };
        let admissions = Admissions::of(&mut admission, &table);
        let mut passes = drift_passes(
            drift.reads,
            drift.resolver,
            admissions.links.clone(),
            drift.path_host,
        );
        let found = call.deps.recorder.with_log(|log| {
            hits::memory_search(
                &mut Deps {
                    store: &store.reader,
                    pools: &pools,
                    sessions: &*call.deps.sessions,
                    session_key: call.published.current_actor().and_then(registry_key),
                    session_fx: &mut SystemEffects,
                    recorder: log,
                    harness_session: harness.as_deref(),
                    behavior,
                    responses: &call.deps.responses,
                    clock: &mut clock,
                },
                &req,
                begun,
                flag(&args.expand_top),
                admissions,
                Machine {
                    passes: &mut passes,
                    scope: &mut scope,
                    progresses: &call.tools.progresses,
                    store_key: &Keyed::Keyed(0),
                    flavour: FLAVOUR,
                    origin: Some(origin.origin.clone()),
                    anchoring: Some(anchoring),
                    paths: drift.paths,
                    drift: drift.search,
                    path_drift: &mut path_drift,
                },
                &mut Relations {
                    objections: &mut objecting,
                    standing: &mut standing,
                    tau_set: tau_set(),
                },
                &trust,
                int_setting(&call.deps.config, "behavior", "verification_stale_days"),
            )
        });
        let raised = verdict.borrow_mut().take_error();
        match raised {
            Some(e) => Err(debug(&e)),
            None => Ok(found),
        }
    });
    for line in standing.warnings() {
        call.log_line("bettermemory.store", &cps(line));
    }
    settled(&caller.kept)?;
    if let Some(e) = standing.failed() {
        return Err(bound(e));
    }
    if let Some(what) = objecting.take_declined() {
        return Err(Failure::Other(cps(&what)));
    }
    let rows = found?.map_err(|e| match e {
        SearchError::Front(e) => front_failure(e),
        SearchError::UseToken(e) => use_token_failure(e),
        SearchError::Links(e) => links_fault(e),
        SearchError::Rejections(e) => rejection_fault(e),
        SearchError::Held(e) => bound(&errors::standing(e)),
        SearchError::Event(EventError::Recorder(e)) => crate::handler_log::recorder_failure(e),
        e @ (SearchError::Counts(_) | SearchError::Expand(_)) => leg_failure(&e, leg),
        e => debug(&e),
    })?;
    Ok(PyValue::List(rows.into_iter().map(PyValue::Dict).collect()))
}
