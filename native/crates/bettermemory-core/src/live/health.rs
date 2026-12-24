//! `handlers/health.py`: the health report over a live call. The answer is
//! the summary, or the section a call names.
//!
//! `[scopes] typo_exceptions` is read from the config the server was
//! started with, where the reference reads the file again on each report.

use std::collections::HashSet;

use super::caller::{model_failure, settled};
use super::drift::{DriftHost, ReadFault};
use super::host::{now, now_monotonic, Undeclared};
use super::show::leg_failure;
use super::{failure, int_setting, Call};
use crate::cli::membership_health::{checkout_path, health_dict, CheckoutError};
use crate::commit_anchors::PathHost;
use crate::config::{fixed_of, Fixed, Setting};
use crate::git_read_budget::{health_call, Raise, ReadDeadline, Scope};
use crate::health::estate::Candidate;
use crate::health::{compute_health, Caller, EstateReads, Located, Settings};
use crate::health_model::{COLD_ENDORSEMENT_MIN_RETRIEVALS, CROSS_REPO_MAX_ROOTS};
use crate::health_recommend::compute_recommendations;
use crate::health_stats::{provenance_debt, ProvenanceStore};
use crate::health_summary::{health_section, health_summary, HealthError};
use crate::membership::caller::Machine;
use crate::origin_dates::memo::Timestamps;
use crate::origin_history::Walked;
use crate::pyvalue::{PyStr, PyValue};
use crate::recall_prompt::PyException;
use crate::response_drift::{Asked, HitArgs, LookupError};
use crate::store::caller::Surface;
use crate::store::event_reads::visit_events;
use crate::store::journal::{episode_volume, DEFAULT_EPISODE_TTL_DAYS};
use crate::store::provenance::{Provenance, ProvenanceError};
use crate::store::write::WriteError;
use crate::store::{record_reads, tombstone_reads};
use crate::store_bind::errors;
use crate::tool_handlers::Failure;
use crate::unicode::cps;
use crate::verify::hit::HitDrift;
use crate::verify::weak::WeakError;
use crate::verify_candidates::scan::UserHome;

/// The report's window and how many heavily used memories it lists.
const WINDOW_DAYS: i64 = 30;
const TOP_K: i64 = 10;

/// The estate's reads over the call's drift host.
struct Reads<'c>(DriftHost<'c>);

impl EstateReads for Reads<'_> {
    type Error = LookupError<ReadFault>;
    fn dates(&mut self, scope: &mut Scope, root: &[u32]) -> Result<Timestamps, Raise<Self::Error>> {
        self.0.reads.dates(scope, root, None).map_err(lifted)
    }
    fn located(&mut self, scope: &mut Scope, root: &[u32]) -> Result<Located, Raise<Self::Error>> {
        let found = self.0.reads.git_pair(scope, root).map_err(lifted)?;
        let (toplevel, head) = found.unzip();
        Ok(Located { toplevel, head })
    }
    fn candidate(
        &mut self,
        scope: &mut Scope,
        asked: &Candidate<'_>,
        walked: &mut Walked,
        dates: &Timestamps,
    ) -> Result<HitDrift, Raise<Self::Error>> {
        let at = asked.located;
        let head = at.head.clone();
        // With no head there is nothing to walk to.
        let verified_head = head.as_ref().and(asked.leg.verified_head.as_deref());
        let located = at
            .toplevel
            .clone()
            .map(|top| (top, head.unwrap_or_default()));
        let hit = HitArgs {
            cwd: asked.root,
            located: located.as_ref(),
            anchors: &asked.leg.anchors,
            claims: &asked.leg.claims,
            since: asked.since,
            verified_head,
            scope,
            asked: Asked::Candidate,
        };
        self.0
            .resolver
            .resolve(hit, walked, &mut || Ok(dates.clone()))
            .map_err(|e| match e {
                LookupError::Drift(WeakError::ReadDeadline) => Raise::Deadline(ReadDeadline),
                e => Raise::Other(e),
            })
    }
    fn home(&mut self) -> Option<PyStr> {
        self.0.reads.home()
    }
    fn user_home(&mut self, name: &[u32]) -> UserHome {
        self.0.reads.user_home(name)
    }
    fn path_host(&mut self) -> PathHost {
        self.0.path_host.clone()
    }
}

fn lifted(e: Raise<ReadFault>) -> Raise<LookupError<ReadFault>> {
    match e {
        Raise::Deadline(d) => Raise::Deadline(d),
        Raise::Other(e) => Raise::Other(LookupError::Read(e)),
    }
}

/// The store's provenance reads, and whether it holds the key it signs with.
struct Accounted<'t, 'r>(&'t Provenance<'r>, bool);

impl ProvenanceStore for Accounted<'_, '_> {
    type Error = ProvenanceError;
    fn has_key(&mut self) -> bool {
        self.1
    }
    fn provenance_counts(&mut self) -> Result<Vec<(PyStr, i64)>, ProvenanceError> {
        let counts = self.0.provenance_counts()?;
        Ok(counts.into_iter().map(|(k, n)| (cps(&k), n)).collect())
    }
    fn unaccounted_ids(&mut self) -> Result<Vec<PyStr>, ProvenanceError> {
        Ok(self.0.unaccounted_ids()?.iter().map(|i| cps(i)).collect())
    }
}

fn other(e: impl std::fmt::Debug) -> Failure {
    Failure::Other(cps(&format!("{e:?}")))
}

fn reply_failure(e: HealthError) -> Failure {
    match (e.name, e.text) {
        ("ValueError", Some(text)) => Failure::Value(text),
        (class, text) => failure::raised(class, &text.unwrap_or_default()),
    }
}

/// `_membership(store)`: the membership section, None where the store's
/// tables cannot be read.
fn membership(call: Call<'_>) -> Result<PyValue, Failure> {
    let binding = call.deps.store.binding.clone();
    let read = call.tools.host.reading_model(binding);
    let live = read.map_err(|e| match e {
        Undeclared::NoCwd => failure::raised("FileNotFoundError", &[]),
        Undeclared::Machine(text) => failure::raised("OSError", &text),
        Undeclared::Model(e) => model_failure(e),
    })?;
    let file = |view: &[u32]| Machine::<WriteError>::file(&live.machine, view);
    let health = live.model.borrow_mut().health(&file);
    let health = match health {
        Ok(health) => health,
        Err(crate::membership::Error::Store(_)) => return Ok(PyValue::None),
        Err(e) => return Err(model_failure(e)),
    };
    let model = live.model.borrow();
    let mut unread = false;
    let found = health_dict(
        || Ok(health),
        |id| {
            checkout_path(&model, id, |_| {
                unread = true;
                CheckoutError::Missing
            })
        },
    );
    if unread {
        return Ok(PyValue::None);
    }
    found.map_err(|PyException { class, message }| failure::raised(&class, &message))
}

/// `memory_health(deps, section=)`.
pub fn memory_health(call: Call<'_>, section: Option<&PyStr>) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    let origin = call.capture_origin()?;
    let mut caller = call.resolve_caller(&origin)?;
    let mut links = caller.admission(Surface::Links);
    let config = &call.deps.config;
    let count = |key| int_setting(config, "behavior", key);
    let settings = Settings {
        window_days: WINDOW_DAYS,
        heavily_used_top_k: TOP_K,
        heavily_used_min_applied: count("heavily_used_min_applied"),
        verification_stale_days: count("verification_stale_days"),
        cold_endorsement_min_retrievals: COLD_ENDORSEMENT_MIN_RETRIEVALS,
        cold_endorsement_ratio_threshold: match fixed_of(
            "behavior",
            "cold_endorsement_ratio_threshold",
        ) {
            Some(Fixed::Float(ratio)) => ratio,
            other => panic!("the cold endorsement ratio is a fixed number, not {other:?}"),
        },
        hook_telemetry_events: Some(0),
        typo_scope_exceptions: match config.get("scopes", "typo_exceptions") {
            Setting::List(items) => items.iter().map(|s| cps(s)).collect(),
            _ => Vec::new(),
        },
        estate_root_limit: Some(CROSS_REPO_MAX_ROOTS),
    };
    let conn = call.deps.store.reader.connection();
    let removed = tombstone_reads::load_tombstones(conn).map_err(failure::read)?;
    let removed: HashSet<PyStr> = removed.into_iter().map(|t| t.fields.id).collect();
    let memories = record_reads::load_all(conn).map_err(failure::read)?;
    let mut unread = None;
    let events = |visit: &mut dyn FnMut(PyValue)| unread = visit_events(conn, 0, visit);
    let mut scope = Scope::default();
    let (found, kept) = call.tools.host.with_drift(&Scope::default(), |drift| {
        health_call(&mut scope, &call.tools.progresses, false, |scope| {
            compute_health(
                scope,
                &memories,
                events,
                removed,
                &settings,
                &now(),
                Caller {
                    origin: Some(&origin.origin),
                    anchoring: &mut caller.anchoring,
                    admission: &mut links,
                    progress: &call.tools.estate,
                    clock: &now_monotonic,
                },
                &mut Reads(drift),
            )
        })
    });
    settled(&caller.kept)?;
    if let Some(e) = links.error() {
        return Err(other(e));
    }
    if let Some(e) = unread {
        return Err(other(e));
    }
    let mut report = found.map_err(|e| leg_failure(&e, kept))?;
    let ring = call.key_ring()?;
    let trust = call.provenance(&ring)?;
    report.provenance =
        provenance_debt(&mut Accounted(&trust, call.deps.store.has_key()), &memories)
            .map_err(|e| super::standing::bound(&errors::provenance(e)))?;
    report.recommendations = compute_recommendations(&report).map_err(other)?;
    let volume = episode_volume(conn, DEFAULT_EPISODE_TTL_DAYS, Some(now()));
    report.episode_volume = Some(volume.map_err(other)?);
    let mut out = report.to_dict().map_err(other)?;
    if let PyValue::Dict(items) = &mut out {
        items.push((PyValue::str("membership"), membership(call)?));
    }
    match section {
        None => health_summary(&out),
        Some(name) => health_section(&out, name),
    }
    .map_err(reply_failure)
}
