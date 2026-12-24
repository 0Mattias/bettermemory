//! `memory_show` over a live call (`handlers::show` holds the body).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::caller::{settled, SharedAnchoring};
use super::host::{now, FLAVOUR};
use super::standing::{bound, tau_set};
use super::{failure, int_setting, spelled, text, Call};
use crate::admission_handle::AdmissionHandle;
use crate::drift_host::{drift_passes, Kept};
use crate::git_read_budget::{Scope, Store as Keyed};
use crate::handlers::show::{
    self, Budget, Show, ShowCaller, ShowError, ShowLinks, ShowObjections, ShowStore,
};
use crate::in_force::{Inbound, LinkReader};
use crate::log::KeyRing;
use crate::membership::anchoring::Kept as ModelKept;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{Memory, MemoryLink, Origin};
use crate::response_objections::{self, Fault, ReadError as ObjectionError};
use crate::response_rejections::{self, RejectionFault};
use crate::session::System as SystemEffects;
use crate::standing::{ReadError, StandingRow, StandingStore};
use crate::store::caller::Surface;
use crate::store::keys::load_key_ring;
use crate::store::open::WritableStore;
use crate::store::provenance::Provenance;
use crate::store::record_reads;
use crate::store::write::WriteError;
use crate::store_bind::errors;
use crate::store_bind::{BindError, Marks, StandingReads, StoreMarks, StoreReads};
use crate::tool_handlers::forwarders::ShowArgs;
use crate::tool_handlers::Failure;
use crate::unicode::cps;
use crate::use_reads::UseReads;

/// The store as the show reads it: the record's own reads and the
/// standing ones.
struct Reads<'a, 'p> {
    own: StoreReads<'a, 'p>,
    standing: StandingReads<'a>,
    conn: &'a rusqlite::Connection,
    /// What a load refused raised, with the message the boundary words
    /// (`BindError` keeps `str(exc)`, a `KeyError`'s repr).
    refused: Option<Failure>,
}

impl ShowStore for Reads<'_, '_> {
    type Error = BindError;
    fn load_one(&mut self, id: &[u32]) -> Result<Memory, BindError> {
        ShowStore::load_one(&mut self.own, id).inspect_err(|_| {
            if let Err(e @ record_reads::ReadError::Raised { .. }) =
                record_reads::load_one(self.conn, id)
            {
                self.refused = Some(failure::read(e));
            }
        })
    }
    fn links_with_status(&mut self, id: &str) -> Result<ShowLinks, BindError> {
        self.own.links_with_status(id)
    }
    fn has_key(&mut self) -> bool {
        self.own.has_key()
    }
}

impl LinkReader for Reads<'_, '_> {
    fn inbound_links(
        &mut self,
        targets: &[String],
        types: &[&str],
    ) -> HashMap<String, Vec<Inbound>> {
        self.standing.inbound_links(targets, types)
    }
    fn held_ids(&mut self, ids: &[String]) -> HashSet<String> {
        LinkReader::held_ids(&mut self.standing, ids)
    }
}

impl StandingStore for Reads<'_, '_> {
    fn body_of(&mut self, id: &str) -> Option<PyStr> {
        self.standing.body_of(id)
    }
    fn standing_rows(&mut self, ids: Option<&[String]>) -> Vec<StandingRow> {
        self.standing.standing_rows(ids)
    }
    fn digest_unanswered_ids(&mut self) -> Option<Vec<String>> {
        self.standing.digest_unanswered_ids()
    }
    fn returned_rows(&mut self, ids: Option<&[String]>) -> Vec<String> {
        self.standing.returned_rows(ids)
    }
    fn standing_candidate_ids(&mut self, tau: Option<f64>) -> Option<Vec<String>> {
        self.standing.standing_candidate_ids(tau)
    }
    fn get_many(&mut self, ids: &[String]) -> Vec<Memory> {
        self.standing.get_many(ids)
    }
    fn tombstone_links(&mut self, id: &str) -> Result<Vec<MemoryLink>, ReadError> {
        self.standing.tombstone_links(id)
    }
}

struct Objections<'r, 'a, 'p>(&'r mut StoreReads<'a, 'p>);

enum ObjectionFault {
    Links(Fault),
    Rejections(RejectionFault),
}

impl ShowObjections<AdmissionHandle> for Objections<'_, '_, '_> {
    type Error = ObjectionFault;
    fn contradicting_ids(
        &mut self,
        id: &str,
        admission: &mut AdmissionHandle,
        excluded: &BTreeSet<PyStr>,
    ) -> Result<Vec<PyValue>, ObjectionFault> {
        let excluded: Vec<PyStr> = excluded.iter().cloned().collect();
        let found = response_objections::contradicting_ids(
            self.0,
            &[cps(id)],
            Some(admission),
            &excluded,
            None,
        )
        .map_err(ObjectionFault::Links)?;
        let ids = found.into_iter().next().map(|(_, by)| by);
        Ok(ids.into_iter().flatten().map(PyValue::Str).collect())
    }
    fn recent_rejections(
        &mut self,
        id: &str,
        now: &crate::datetime::DateTime,
    ) -> Result<Option<PyValue>, ObjectionFault> {
        let found = response_rejections::recent_rejections(self.0, &[cps(id)], now)
            .map_err(ObjectionFault::Rejections)?;
        Ok(found
            .into_iter()
            .next()
            .map(|(_, rows)| PyValue::List(rows)))
    }
}

/// The caller, resolved once the record is loaded. What resolving it
/// raised is kept here and raised after the call, whose store error has
/// no room for it.
struct Caller<'c> {
    call: Call<'c>,
    origin: Option<Origin>,
    failed: &'c RefCell<Option<Failure>>,
    kept: &'c RefCell<Option<ModelKept<WriteError>>>,
    links: &'c RefCell<Option<AdmissionHandle>>,
}

impl ShowCaller<BindError> for Caller<'_> {
    type Anchoring = SharedAnchoring;
    type Admission = AdmissionHandle;
    fn resolve(&mut self) -> Result<(SharedAnchoring, AdmissionHandle), BindError> {
        let found = self.call.capture_origin().and_then(|origin| {
            let found = self.call.resolve_caller(&origin)?;
            self.origin = Some(origin.origin);
            Ok(found)
        });
        match found {
            Ok(found) => {
                let links = found.admission(Surface::Links);
                *self.kept.borrow_mut() = Some(found.kept);
                *self.links.borrow_mut() = Some(links.clone());
                Ok((
                    SharedAnchoring(Rc::new(RefCell::new(found.anchoring))),
                    links,
                ))
            }
            Err(e) => {
                *self.failed.borrow_mut() = Some(e);
                Err(BindError::NotPorted("the caller".to_owned()))
            }
        }
    }
    fn capture_origin(&mut self) -> Option<Origin> {
        self.origin.take()
    }
}

pub(super) fn objection(e: ObjectionError) -> Failure {
    Failure::Other(cps(&format!("{e:?}")))
}

pub(super) fn links_fault(e: Fault) -> Failure {
    match e {
        Fault::Read(e) => objection(e),
        Fault::Admission(e) => failure::raised(&e.0, &[]),
    }
}

pub(super) fn rejection_fault(e: RejectionFault) -> Failure {
    match e {
        RejectionFault::Read(e) => objection(e),
        e => Failure::Other(cps(&format!("{e:?}"))),
    }
}

/// An error out of the legs, or the one the host kept where the legs
/// answered its stand-in.
pub(super) fn leg_failure(e: &dyn std::fmt::Debug, kept: Option<Kept>) -> Failure {
    Failure::Other(cps(&match kept {
        Some(kept) => format!("{kept:?}"),
        None => format!("{e:?}"),
    }))
}

impl Call<'_> {
    /// The ring the store's signatures are checked with.
    pub(crate) fn key_ring(&self) -> Result<KeyRing, Failure> {
        let (dir, id) = self
            .deps
            .store
            .binding
            .with_reader(|open| (open.keys_dir().to_owned(), open.store_id().to_owned()));
        load_key_ring(&dir, &id).map_err(|e| Failure::Other(cps(&format!("{e:?}"))))
    }

    /// `Store.trust_rows`' reader.
    pub(crate) fn provenance<'r>(&'r self, ring: &'r KeyRing) -> Result<Provenance<'r>, Failure> {
        let strict = self
            .deps
            .config
            .get("security", "strict_provenance")
            .as_bool();
        let store = &self.deps.store;
        let verifies = store.binding.with_reader(WritableStore::can_verify);
        Provenance::new(&*store.reader, ring, verifies, strict)
            .map_err(|e| bound(&errors::provenance(e)))
    }
}

/// `memory_show(deps, id)`.
pub fn memory_show(call: Call<'_>, args: &ShowArgs) -> Result<PyValue, Failure> {
    let id = text(&args.id).cloned().unwrap_or_default();
    let store = &call.deps.store;
    let state = call.state();
    let ring = call.key_ring()?;
    let trust = call.provenance(&ring)?;
    let conn = store.reader.connection();
    let path = spelled(&store.path);
    let naive = |_: &crate::datetime::DateTime| None;
    let mut uses = store.uses.borrow_mut();
    let mut objecting = StoreReads::new(conn, store.has_key(), &mut uses, None, &naive);
    let mut unused = UseReads::new();
    let mut reads = Reads {
        own: StoreReads::new(conn, store.has_key(), &mut unused, Some(&trust), &naive),
        standing: StandingReads::new(conn, &path, tau_set(), Marks::Store(StoreMarks::new(store))),
        conn,
        refused: None,
    };
    let (failed, kept, links) = (RefCell::default(), RefCell::default(), RefCell::default());
    let mut scope = Scope::default();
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
        let (legs, resolver, path_host) = (drift.reads, drift.resolver, drift.path_host);
        let found = call.deps.recorder.with_log(|log| {
            show::memory_show(
                Budget {
                    scope: &mut scope,
                    progresses: &call.tools.progresses,
                    store: &Keyed::Keyed(0),
                },
                Show {
                    state: &state,
                    fx: &mut SystemEffects,
                    log,
                    caller: Caller {
                        call,
                        origin: None,
                        failed: &failed,
                        kept: &kept,
                        links: &links,
                    },
                    passes: |admission| drift_passes(legs, resolver, admission, path_host),
                    flavour: FLAVOUR,
                    path_drift: &mut path_drift,
                    now: &mut now,
                    stale_after_days: int_setting(
                        &call.deps.config,
                        "behavior",
                        "verification_stale_days",
                    ),
                    tau_set: tau_set(),
                },
                &mut reads,
                &mut Objections(&mut objecting),
                &id,
            )
        });
        let raised = verdict.borrow_mut().take_error();
        match raised {
            Some(e) => Err(Failure::Other(cps(&format!("{e:?}")))),
            None => Ok(found),
        }
    });
    for line in reads.standing.warnings() {
        call.log_line("bettermemory.store", &cps(line));
    }
    if let Some(e) = failed.take().or(reads.refused.take()) {
        return Err(e);
    }
    if let Some(kept) = kept.take() {
        settled(&kept)?;
    }
    if let Some(e) = links.take().and_then(|links| links.error()) {
        return Err(Failure::Other(cps(&format!("{e:?}"))));
    }
    if let Some(e) = reads.standing.failed() {
        return Err(bound(e));
    }
    if let Some(what) = objecting.take_declined() {
        return Err(Failure::Other(cps(&what)));
    }
    found?.map(PyValue::Dict).map_err(|e| match e {
        ShowError::UseToken(e) => crate::handler_conflicts::use_token_failure(e),
        ShowError::Store(e) | ShowError::Caller(e) => bound(&e),
        ShowError::Legs(e) => leg_failure(&e, leg),
        ShowError::Verdict(e) => leg_failure(&e, None),
        ShowError::Drift(e) => leg_failure(&e, None),
        ShowError::Origin(e) => leg_failure(&e, None),
        ShowError::Standing(e) => bound(&errors::standing(e)),
        ShowError::Objections(ObjectionFault::Links(e)) => links_fault(e),
        ShowError::Objections(ObjectionFault::Rejections(e)) => rejection_fault(e),
        ShowError::Render(e) => leg_failure(&e, None),
        ShowError::Recorder(e) => crate::handler_log::recorder_failure(e),
    })
}
