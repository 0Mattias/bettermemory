//! `recall.prompt_recall` past `_prompt_turn` (`recall.py` 1559-1610),
//! with `identity.bind_transcript` from the turn's tail, over the store
//! the hook worker lends and the daemon's [`RecallState`]:
//! `confirm_compaction`, the segment's view, `_prompt_window`,
//! `_settle_before_probe`, `_prompt_probe`, the holds, `_choose_hits` and
//! `_deliver_recall`.
//!
//! The steps are the crate's (`recall::compact`, `recall_prompt`,
//! `recall_settle::interrupted`, `recall::choose`); this module holds the
//! live reads they take: [`Reads`] (the log, the records, their trust
//! rows, links, standing and conflict rows on the worker's reading
//! connection), the session joins ([`Joins`]), the production pool and
//! ranker for the probe ([`Probing`]), `_delivery_membership` and
//! `_rc3_admitted` ([`Gate`]), the recorder (`hook_host::HookRecorder`
//! over the worker store's sink, for the caller `bind_transcript`
//! publishes) and the transcript's reads. A read that raises is kept and
//! raised once the step that met it returns, as the reference's raise
//! leaves the body there.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::num::NonZeroUsize;
use std::rc::Rc;

use rusqlite::Connection;

use super::{exception, HookCall, LOGGER};
use crate::admission_handle::AdmissionHandle;
use crate::audit::probe::{probe_for_miss, ProbeAdmission, ProbeError, ProbeHit, ProbeKnobs};
use crate::audit::probe::{ProbeArgs as MissArgs, ProbeSearch};
use crate::audit::report::{Entry, MissReport, Verdict};
use crate::config::{fixed_of, Fixed};
use crate::datetime::DateTime;
use crate::fsdata::{Flavour, StdFs};
use crate::hook_host::{HookRecorder, Kept};
use crate::identity::Published;
use crate::in_force::{Inbound, LinkReader, RecordView};
use crate::live::store::{LiveSink, LiveStore};
use crate::live::Deps;
use crate::origin_capture::std_getcwd;
use crate::origin_model::CapturedOrigin;
use crate::owner_probe::probe;
use crate::owner_prompt::Reference;
use crate::pyvalue::{PyStr, PyValue};
use crate::recall::choose::{
    self, choose_hits, deliver_recall, ChoiceMemory, ChooseStore, ClaimState, Held, HookResult,
    Window,
};
use crate::recall::compact::{confirm_compaction, CompactError, Compaction, Effects};
use crate::recall::turn::Turn;
use crate::recall_brief::TranscriptReads;
use crate::recall_prompt::{
    prompt_probe, prompt_window, record_delivery, record_hold, settle_before_probe, Delivery,
    DeliveryGate, PromptError, PromptSessions, PromptTurn, PyException, TurnCaller,
};
use crate::recall_settle::interrupted::{
    probe_message, settle_interrupted, Fault, Interrupted, Message, ProbeCall, Prober, SearchPool,
    Settings, TranscriptHost,
};
use crate::recall_settle::live_pool::{lapsed, live_pool};
use crate::recall_settle::{Key, LoadFailure, RecorderSpec, SegmentView, SettleState, SettleStore};
use crate::recall_state::{RecallState, SessionEvents};
use crate::records::{Memory, Origin};
use crate::search::outer::{self, Effects as SearchEffects, Selection};
use crate::search::snippet::SnippetMemo;
use crate::search::{Mode, Options};
use crate::store::caller::{self, Membership, Resolution, Surface, NO_RESOLUTION};
use crate::store::event_reads::{self, EventReadError, Read};
use crate::store::pool::{self, Filters, PoolReader};
use crate::store::provenance::TrustRow;
use crate::store::record_reads;
use crate::store_bind::{Marks, StandingReads, StoreMarks};
use crate::transcript::{interrupted_turns, CHUNK_BYTES, WALK_BYTES};
use crate::unicode::{cps, to_string};
use crate::verify_candidates::scan::UserHome;

/// `pwd.getpwnam(name).pw_dir`, as the host answers it.
pub type AccountHome<'a> = &'a dyn Fn(&[u32]) -> UserHome;

/// The first raise a step met, raised once it returns.
#[derive(Clone, Default)]
struct Slot(Rc<RefCell<Option<PyException>>>);

impl Slot {
    fn keep(&self, e: PyException) {
        self.0.borrow_mut().get_or_insert(e);
    }
    fn check(&self) -> Result<(), PyException> {
        self.0.borrow_mut().take().map_or(Ok(()), Err)
    }
}

fn debug(class: &str, e: &dyn std::fmt::Debug) -> PyException {
    exception(class, &format!("{e:?}"))
}

fn read_error(e: &EventReadError) -> PyException {
    match e {
        EventReadError::Raised(class) => exception(class, ""),
        other => debug("OperationalError", other),
    }
}

fn names(kinds: &[&str]) -> Vec<PyStr> {
    kinds.iter().map(|k| cps(k)).collect()
}

fn strings(ids: &[PyStr]) -> Vec<String> {
    ids.iter().map(|i| crate::json::utf8_text(i)).collect()
}

/// The log has no naive stamp to place.
fn naive(_: &DateTime) -> Option<i32> {
    None
}

/// `outside_input._EPOCH`.
fn epoch() -> DateTime {
    DateTime::new(1970, 1, 1, 0, 0, 0, 0, Some(0)).expect("the epoch")
}

/// The store's reads over the worker's reading connection.
pub struct Reads<'a> {
    conn: &'a Connection,
    store: &'a LiveStore,
    trust: Option<crate::store::provenance::Provenance<'a>>,
    links: StandingReads<'a>,
    /// The turn's admission, which `standing_ids` reads rows through.
    admission: AdmissionHandle,
    /// The records `load_many` read, for the rc3 column's origins.
    loaded: HashMap<PyStr, Memory>,
    slot: Slot,
}

impl Reads<'_> {
    fn items(&self, read: Read<PyValue>) -> Vec<PyValue> {
        if let Some(e) = &read.error {
            self.slot.keep(read_error(e));
        }
        read.items
    }
}

impl SettleStore for Reads<'_> {
    fn events_of_kinds(&mut self, kinds: &[&str], since: &DateTime) -> Vec<PyValue> {
        let read = event_reads::events_of_kinds(self.conn, &names(kinds), since, None, &naive);
        self.items(read)
    }
    fn events_since(&mut self, since: &DateTime) -> Vec<PyValue> {
        let read = event_reads::events_since(self.conn, since, &naive);
        self.items(read)
    }
    fn load_one(&mut self, id: &[u32]) -> Result<PyStr, LoadFailure> {
        match record_reads::load_one(self.conn, id) {
            Ok(m) => Ok(m.fields.body),
            Err(record_reads::ReadError::Raised {
                class: "TombstonedError",
                ..
            }) => Err(LoadFailure::Tombstoned),
            Err(record_reads::ReadError::Raised {
                class: "MemoryNotFoundError",
                ..
            }) => Err(LoadFailure::NotFound),
            Err(e) => {
                self.slot.keep(debug("OperationalError", &e));
                Err(LoadFailure::NotFound)
            }
        }
    }
    fn has_memories(&mut self) -> Option<bool> {
        match record_reads::has_memories(self.conn) {
            Ok(b) => Some(b),
            Err(e) => {
                self.slot.keep(debug("OperationalError", &e));
                Some(false)
            }
        }
    }
}

impl SessionEvents for Reads<'_> {
    type Error = EventReadError;
    fn session_events_of_kinds(
        &mut self,
        session_id: &[u32],
        kinds: &[&str],
    ) -> (Vec<PyValue>, Option<EventReadError>) {
        let read = event_reads::session_events_of_kinds(self.conn, session_id, &names(kinds));
        (read.items, read.error)
    }
}

impl LinkReader for Reads<'_> {
    fn inbound_links(
        &mut self,
        targets: &[String],
        types: &[&str],
    ) -> HashMap<String, Vec<Inbound>> {
        self.links.inbound_links(targets, types)
    }
    fn held_ids(&mut self, ids: &[String]) -> HashSet<String> {
        self.links.held_ids(ids)
    }
}

impl ChooseStore for Reads<'_> {
    fn events_of_kinds(&mut self, kinds: &[&str], since: &DateTime) -> Vec<PyValue> {
        SettleStore::events_of_kinds(self, kinds, since)
    }
    fn load_many(&mut self, ids: &[PyStr]) -> Vec<ChoiceMemory> {
        let found = record_reads::load_many(self.conn, &strings(ids)).unwrap_or_else(|e| {
            self.slot.keep(debug("OperationalError", &e));
            Vec::new()
        });
        found
            .into_iter()
            .map(|m| {
                let f = &m.fields;
                let choice = ChoiceMemory {
                    id: f.id.clone(),
                    body: f.body.clone(),
                    updated: Some(f.updated),
                    last_verified_at: f.last_verified_at,
                    source: f.source,
                };
                self.loaded.insert(f.id.clone(), m);
                choice
            })
            .collect()
    }
    fn trust_rows(&mut self, ids: &[PyStr]) -> Option<HashMap<PyStr, TrustRow>> {
        let trust = self.trust.as_ref()?;
        let ids: Vec<String> = strings(ids);
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        match trust.trust_rows(&refs) {
            Ok(rows) => rows.map(|rows| rows.into_iter().map(|(k, v)| (cps(&k), v)).collect()),
            Err(e) => {
                self.slot.keep(debug("OperationalError", &e));
                None
            }
        }
    }
    /// `outside_input.withheld(store, ids)`: the records whose newest
    /// label row no confirmation follows.
    fn outside_withheld(&mut self, ids: &[PyStr]) -> HashSet<PyStr> {
        let read = outside_withheld(self.conn, ids);
        if let Some(e) = &read.1 {
            self.slot.keep(read_error(e));
        }
        read.0
    }
    fn contradicted_at(&mut self, ids: &[PyStr]) -> Vec<(PyStr, DateTime)> {
        let found = self.store.uses.borrow_mut().contradicted_at(self.conn, ids);
        found.map_or_else(
            |e| {
                self.slot.keep(read_error(&e));
                Vec::new()
            },
            |m| m.into_iter().collect(),
        )
    }
    fn standing_ids<V: RecordView>(&mut self, _: &mut V, ids: &[PyStr]) -> Vec<PyStr> {
        let ids = strings(ids);
        let mut admission = self.admission.clone();
        let found =
            crate::standing::standing_ids(&mut self.links, &mut admission, Some(&ids), false);
        found.map_or_else(
            |e| {
                self.slot.keep(debug("OperationalError", &e));
                Vec::new()
            },
            |ids| ids.iter().map(|i| cps(i)).collect(),
        )
    }
    fn lapsed_ids(&mut self, ids: &[PyStr], now: &DateTime) -> HashSet<PyStr> {
        let memories: Vec<Memory> = ids
            .iter()
            .filter_map(|id| self.loaded.get(id).cloned())
            .collect();
        lapsed(&mut self.links, self.store, &memories, now).unwrap_or_else(|e| {
            self.slot.keep(e);
            HashSet::new()
        })
    }
    fn pending_conflict_pairs(&mut self) -> Vec<(PyStr, PyStr, PyStr)> {
        crate::use_reads::pending_conflict_pairs(self.conn).map_or_else(
            |e| {
                self.slot.keep(read_error(&e));
                Vec::new()
            },
            |pairs| {
                pairs
                    .into_iter()
                    .map(|(a, b, id)| (cps(&a), cps(&b), cps(&id)))
                    .collect()
            },
        )
    }
}

/// `outside_input.withheld(store, ids)`: the records whose newest label
/// row no confirmation follows, with the read's error where it met one.
pub(crate) fn outside_withheld(
    conn: &Connection,
    ids: &[PyStr],
) -> (HashSet<PyStr>, Option<EventReadError>) {
    let mut wanted: Vec<PyStr> = Vec::new();
    for id in ids {
        if !wanted.contains(id) {
            wanted.push(id.clone());
        }
    }
    if wanted.is_empty() {
        return (HashSet::new(), None);
    }
    let kinds = names(&["outside_input", "outside_confirmed"]);
    let read = event_reads::events_of_kinds(conn, &kinds, &epoch(), Some(&wanted), &naive);
    let mut out = HashSet::new();
    for row in &read.items {
        let Some(PyValue::Str(rid)) = row.get("id") else {
            continue;
        };
        if !wanted.contains(rid) {
            continue;
        }
        match row.get("kind") {
            Some(PyValue::Str(k)) if *k == cps("outside_input") => {
                out.insert(rid.clone());
            }
            Some(PyValue::Str(k)) if *k == cps("outside_confirmed") => {
                out.remove(rid);
            }
            _ => {}
        }
    }
    (out, read.error)
}

/// `sessions.bridged_session`, `joined_sessions` and
/// `_disabled_scopes_from_events` over the window's rows.
struct Joins(Slot);

impl Joins {
    fn kept<T: Default>(&self, got: Result<T, crate::pyvalue::PyError>) -> T {
        got.unwrap_or_else(|e| {
            self.0.keep(debug("TypeError", &e));
            T::default()
        })
    }
}

impl PromptSessions for Joins {
    fn bridged_session(
        &mut self,
        events: &[PyValue],
        harness_session: &[u32],
        worktree_root: Option<&[u32]>,
    ) -> Option<PyStr> {
        self.kept(crate::sessions::bridged_session(
            events,
            Some(harness_session),
            worktree_root,
        ))
    }
    fn disabled_scopes(
        &mut self,
        events: &[PyValue],
        worktree_root: Option<&[u32]>,
        server_session: Option<&[u32]>,
    ) -> BTreeSet<PyStr> {
        self.kept(crate::sessions::disabled_scopes_from_events(
            events,
            worktree_root,
            server_session,
        ))
    }
}

impl crate::recall_settle::Sessions for Joins {
    fn joined_sessions(
        &mut self,
        events: &[PyValue],
        harness_session: &[u32],
        worktree_root: Option<&[u32]>,
    ) -> BTreeSet<PyStr> {
        self.kept(crate::sessions::joined_sessions(
            events,
            Some(harness_session),
            worktree_root,
        ))
    }
}

impl TurnCaller for CapturedOrigin {
    fn worktree_root(&self) -> Option<&[u32]> {
        self.origin.worktree_root.as_deref()
    }
}

/// The turn as `recall::choose` reads it.
struct ChooseTurn<'t, 'a>(
    &'t mut PromptTurn<Reads<'a>, AdmissionHandle, Resolution, CapturedOrigin>,
);

impl<'a> choose::PromptTurnView for ChooseTurn<'_, 'a> {
    type Store = Reads<'a>;
    type View = AdmissionHandle;
    fn parts(&mut self) -> (&mut Reads<'a>, &mut AdmissionHandle) {
        (&mut self.0.store, &mut self.0.admission)
    }
    fn surface(&self) -> &[u32] {
        &self.0.surface
    }
    fn key(&self) -> &Key {
        &self.0.key
    }
    fn now(&self) -> &DateTime {
        &self.0.now
    }
    fn worktree_root(&self) -> Option<&[u32]> {
        self.0.caller.origin.worktree_root.as_deref()
    }
    fn remint(&self) -> Option<&PyValue> {
        self.0.remint.as_ref()
    }
}

/// `RecallState.claim_delivery` and `forget`, which read no store.
struct Claims<'a>(&'a RecallState, Slot);

impl ClaimState for Claims<'_> {
    fn claim_delivery(
        &mut self,
        key: &Key,
        ids: &[PyStr],
        now: &DateTime,
        event_id: &[u32],
    ) -> (Vec<PyStr>, i64) {
        let (kept, segment) = self.0.claim_delivery(key, ids, *now, Some(event_id));
        match &segment {
            PyValue::Int(n) => match n.parse() {
                Ok(n) => (kept, n),
                Err(_) => {
                    self.1.keep(super::not_bound("a segment past 64 bits"));
                    (Vec::new(), 0)
                }
            },
            _ => (kept, 0),
        }
    }
}

impl SettleState for Claims<'_> {
    fn segment(
        &mut self,
        _: &Key,
        _: &DateTime,
    ) -> Result<SegmentView, crate::recall_settle::SettleError> {
        Err(crate::recall_settle::SettleError::State)
    }
    fn take_closed(&mut self, key: &Key) -> Option<SegmentView> {
        self.0.take_closed(key)
    }
    fn note_settled(&mut self, key: &Key, ids: &[PyStr], now: &DateTime) {
        self.0.note_settled(key, ids, *now);
    }
    fn note_review_roots(&mut self, key: &Key, roots: &[PyStr], now: &DateTime) {
        self.0.note_review_roots(key, roots, *now);
    }
    fn forget(&mut self, key: &Key) {
        self.0.forget(key);
    }
}

/// `_delivery_membership` and `_rc3_admitted`, the latter over the
/// origins of the records the choice loaded.
struct Gate<'r> {
    origins: &'r HashMap<PyStr, Option<Origin>>,
}

impl DeliveryGate<Resolution, AdmissionHandle, CapturedOrigin, ChoiceMemory> for Gate<'_> {
    fn delivery_membership(
        &mut self,
        resolution: Option<&Resolution>,
        admission: &AdmissionHandle,
    ) -> Vec<(PyValue, PyValue)> {
        let rule = match admission.nothing() {
            Some(nothing) => nothing,
            None => resolution.map_or_else(|| cps(NO_RESOLUTION), |r| r.rule.clone()),
        };
        let checkout = resolution
            .and_then(|r| r.checkout.clone())
            .map_or(PyValue::None, PyValue::Str);
        vec![
            (PyValue::str("checkout"), checkout),
            (PyValue::str("membership_rule"), PyValue::Str(rule)),
        ]
    }

    fn rc3_admitted(
        &mut self,
        memories: &[ChoiceMemory],
        caller: &CapturedOrigin,
        project_only: bool,
    ) -> Vec<PyStr> {
        let origins = self.origins;
        rc3_admitted(
            memories
                .iter()
                .map(|m| (&m.id, origins.get(&m.id).and_then(Option::as_ref))),
            caller,
            project_only,
        )
    }
}

/// `_rc3_admitted(memories, caller, project_only=)` over each record's id
/// and origin, in order.
pub(crate) fn rc3_admitted<'m>(
    memories: impl Iterator<Item = (&'m PyStr, Option<&'m Origin>)>,
    caller: &CapturedOrigin,
    project_only: bool,
) -> Vec<PyStr> {
    let at = &caller.origin;
    if caller.git_indeterminate || (project_only && at.repo.is_none() && at.worktree_root.is_none())
    {
        return Vec::new();
    }
    memories
        .filter(|(_, origin)| rc3_admits(*origin, caller, project_only))
        .map(|(id, _)| id.clone())
        .collect()
}

/// `_rc3_in_project` under `project_only`, else the auto-scope's
/// `should_include_for_caller` (every record for a caller with no remote).
#[cfg(unix)]
fn rc3_admits(origin: Option<&Origin>, caller: &CapturedOrigin, project_only: bool) -> bool {
    use crate::origin_match::{process_matcher, MatchError, NativeWorktrees};
    let at = &caller.origin;
    let mut reads: NativeWorktrees = NativeWorktrees::default();
    let matcher = process_matcher();
    let answer: Result<bool, MatchError> = if project_only {
        let Some(origin) = origin else {
            return false;
        };
        match &at.repo {
            Some(repo) => match &origin.repo {
                Some(theirs) if matcher.repos_match(Some(theirs), Some(repo), None) => matcher
                    .worktrees_match(
                        origin.worktree_root.as_deref(),
                        at.worktree_root.as_deref(),
                        &mut reads,
                    ),
                _ => Ok(false),
            },
            None => Ok(at.worktree_root.is_some()
                && origin.repo.is_none()
                && origin.worktree_root == at.worktree_root),
        }
    } else if at.repo.is_none() {
        Ok(true)
    } else {
        matcher.should_include_for_caller(
            origin,
            at.repo.as_deref(),
            at.worktree_root.as_deref(),
            None,
            &mut reads,
        )
    };
    answer.unwrap_or(false)
}

/// Off POSIX the worktree comparison's reads are not ported: the column
/// holds no id.
#[cfg(not(unix))]
fn rc3_admits(_: Option<&Origin>, _: &CapturedOrigin, _: bool) -> bool {
    false
}

/// `admission.on(POOL_PREFILTER)` and the turn's own: each with its
/// pool filter table, read once.
struct Tables {
    prefilter: pool::Admission,
    own: pool::Admission,
}

/// The production pool (`recall_settle._live_pool`) and ranker (`run_search`)
/// the probe runs, over the worker's reading store.
struct Probing<'p> {
    pools: &'p PoolReader<'p>,
    tables: &'p Tables,
    excluded: &'p [String],
    settings: &'p Settings,
    slot: Slot,
}

/// The pool's statistics, which the ranker prices a probe's search with.
type Stats<'p> = Rc<pool::SearchPool<'p, 'p>>;

impl<'p> Probing<'p> {
    fn pool(
        &self,
        reads: &mut Reads<'_>,
        query: &[u32],
        admission: &AdmissionHandle,
        now: &DateTime,
    ) -> Result<SearchPool<Memory, Stats<'p>>, PyException> {
        let table = if admission.surface == Surface::PoolPrefilter {
            &self.tables.prefilter
        } else {
            &self.tables.own
        };
        let filters = Filters {
            scopes: None,
            excluded: self.excluded,
            admission: Some(table),
            client: None,
            model: None,
        };
        let query = crate::json::utf8_text(query);
        let (memories, found) = live_pool(self.pools, &query, &filters, &mut |memories| {
            lapsed(&mut reads.links, reads.store, memories, now)
        })?;
        Ok(SearchPool {
            memories,
            corpus_stats_provider: Rc::new(found),
        })
    }

    fn probe(
        &self,
        call: ProbeCall<'_, Memory, Stats<'p>, AdmissionHandle>,
    ) -> Result<MissReport, PyException> {
        let stats = call.corpus_stats_provider;
        let mut ranker = Ranker {
            stats: &stats,
            admission: call.admission.clone(),
            settings: self.settings,
            slot: self.slot.clone(),
        };
        let mut seen = Seen(call.admission.clone());
        let mut args = MissArgs::new(call.session_id, *call.now);
        args.retrieval_session_id = call.retrieval_session_id.map(<[u32]>::to_vec);
        args.lookback_seconds = call.lookback_seconds;
        args.worktree_root = call.worktree_root.map(<[u32]>::to_vec);
        args.excluded_scopes = Some(call.excluded_scopes.iter().cloned().collect());
        args.mode = call.mode;
        args.half_life_days = call.half_life_days;
        args.conversational = call.conversational;
        args.floor = call.floor;
        args.searched = call.searched;
        let report = probe_for_miss(
            &call.memories,
            call.user_message,
            call.recent_events,
            Some(&mut seen),
            &mut ranker,
            &args,
        );
        self.slot.check()?;
        report.map_err(|e| match e {
            ProbeError::ValueError(m) => PyException {
                class: "ValueError".to_owned(),
                message: m,
            },
            other => debug(&format!("{other:?}"), &()),
        })
    }
}

/// `run_search` as the probe calls it.
struct Ranker<'r, 'p> {
    stats: &'r Stats<'p>,
    admission: AdmissionHandle,
    settings: &'r Settings,
    slot: Slot,
}

/// No hit of the probe is anchored or read for path drift.
pub(crate) struct Unread;

impl crate::verify_anchoring::anchor::AnchorPaths for Unread {
    fn expected_home(&self, _: &str, _: &[PyStr]) -> bool {
        false
    }
    fn relative_under(&self, _: &str, _: Option<&str>) -> Option<String> {
        None
    }
    fn inside(&self, _: &str, _: &str) -> bool {
        false
    }
}

impl crate::search::hit::Drift for Unread {
    fn detect(
        &mut self,
        _: &[u32],
        _: &crate::attestation_paths::Paths,
        _: &crate::attestation_paths::Paths,
        _: Option<&[u32]>,
        _: Option<&dyn crate::verify_anchoring::passes::ReadAnchor>,
    ) -> Result<
        crate::verify_anchoring::report::PathDriftReport,
        crate::verify_anchoring::detect::DriftError,
    > {
        Ok(crate::verify_anchoring::report::PathDriftReport::default())
    }
}

impl ProbeSearch for Ranker<'_, '_> {
    fn search(
        &mut self,
        pool: &[Memory],
        message: &[u32],
        now: &DateTime,
        knobs: &ProbeKnobs,
    ) -> Result<Vec<ProbeHit>, ProbeError> {
        let mode = to_string(&knobs.mode)
            .and_then(|m| Mode::parse(&m).ok())
            .ok_or_else(|| ProbeError::ValueError(knobs.mode.clone()))?;
        let excluded: Option<Vec<String>> = knobs.excluded_scopes.as_ref().map(|s| strings(s));
        let failed: RefCell<Option<pool::PoolError>> = RefCell::new(None);
        let stats = self.stats;
        let provider = |terms: &[String]| match stats.statistics(terms) {
            Ok(found) => found,
            Err(e) => {
                failed.borrow_mut().get_or_insert(e);
                None
            }
        };
        let opts = Options {
            mode,
            max_results: knobs.max_results as i64,
            half_life_days: self.settings.half_life_days,
            conversational: self.settings.conversational,
            rescue_expansion: knobs.rescue_expansion,
            excluded_scopes: excluded.as_deref(),
            corpus_stats_provider: if stats.priced() {
                Some(&provider)
            } else {
                None
            },
            seeds: Some(stats.seeds()),
            ..Options::default()
        };
        let mut sel = Selection {
            admission: Some(&mut self.admission),
            ..Selection::default()
        };
        let memo = SnippetMemo::default();
        let mut drift = Unread;
        let mut fx = SearchEffects {
            anchoring: None,
            paths: &Unread,
            drift: &mut drift,
            memo: &memo,
            hydrate: None,
            path_drift: false,
        };
        let ranked = outer::search(pool, message, now, &opts, &mut sel, &mut fx, None);
        if let Some(e) = failed.into_inner() {
            self.slot.keep(debug("OperationalError", &e));
        }
        match ranked {
            Ok(hits) => Ok(hits
                .into_iter()
                .map(|h| ProbeHit {
                    matched_unique: h.match_terms.len() as i64,
                    id: h.id,
                    score: h.score,
                    relevance: h.relevance,
                    scopes: h.scopes,
                    snippet: h.snippet,
                    query_unique: h.query_unique,
                })
                .collect()),
            Err(e) => {
                self.slot.keep(debug("OperationalError", &e));
                Ok(Vec::new())
            }
        }
    }
}

/// The admission's two calls the probe makes.
struct Seen(AdmissionHandle);

impl ProbeAdmission for Seen {
    fn prime(&mut self, ids: &[PyStr]) {
        RecordView::prime(&mut self.0, &strings(ids));
    }
    fn same_project(&mut self, id: &[u32]) -> bool {
        self.0
            .same_project(&crate::json::utf8_text(id))
            .unwrap_or(false)
    }
}

fn fault(f: Fault<PyException>) -> PyException {
    match f {
        Fault::Raised(e) => e,
        Fault::OverflowError => exception("OverflowError", "date value out of range"),
        Fault::Transcript(e) => debug("RecursionError", &e),
        other => debug("OSError", &other),
    }
}

fn prompt_error(e: PromptError) -> PyException {
    match e {
        PromptError::Raised(e) => e,
        PromptError::Audit(e) => debug("ValueError", &e),
    }
}

fn held_entries(held: &[Held]) -> Vec<Entry> {
    held.iter()
        .map(|h| {
            let mut e = vec![(cps("id"), h.id.clone()), (cps("reason"), h.reason.clone())];
            if let Some(r) = &h.relation {
                e.push((cps("relation"), r.clone()));
            }
            e
        })
        .collect()
}

fn fixed_f64(key: &str) -> f64 {
    match fixed_of("behavior", key) {
        Some(Fixed::Float(f)) => f,
        #[allow(clippy::cast_precision_loss)]
        Some(Fixed::Int(n)) => n as f64,
        _ => 30.0,
    }
}

fn fixed_search_mode() -> Option<PyStr> {
    match fixed_of("behavior", "search_mode") {
        Some(Fixed::Str(s)) => Some(cps(s)),
        _ => None,
    }
}

/// The ranker's three settings from the configuration, as the probe and
/// the brief read them.
pub(crate) fn search_settings(telemetry: bool) -> Settings {
    Settings {
        search_mode: fixed_search_mode().unwrap_or_default(),
        half_life_days: fixed_f64("recency_boost_half_life_days"),
        conversational: matches!(
            fixed_of("behavior", "conversational"),
            Some(Fixed::Bool(true))
        ),
        telemetry_enabled: telemetry,
    }
}

fn mint() -> String {
    crate::store::create::system_ulid().expect("the system's random bytes")
}

/// What the daemon holds for the prompt recall beside the call.
pub struct PromptLive<'a> {
    /// The daemon's `RecallState`.
    pub state: &'a RecallState,
    /// `pwd.getpwnam`'s home of a user, for `~user` in a transcript path.
    pub account_home: AccountHome<'a>,
    /// `utcnow()`, the turn's clock.
    pub now: &'a dyn Fn() -> DateTime,
}

/// `prompt_recall` from `identity.bind_transcript` (the last step of
/// `_prompt_turn` before the caller's capture) through `_deliver_recall`.
#[allow(clippy::too_many_lines)]
pub fn rest(
    call: &HookCall<'_>,
    turn: Turn<CapturedOrigin>,
    prompt_id: Option<&[u32]>,
    transcript_path: Option<&[u32]>,
    live: &PromptLive<'_>,
) -> Result<HookResult, PyException> {
    let (tools, deps): (&crate::live::LiveTools, &Deps) = (call.tools, call.deps);
    let host = &tools.host;
    let key = turn.key.clone();
    let mut published = Published::default();
    published.bind_transcript(
        Some(&key.1),
        None,
        Some(&key.0),
        &mut |name| host.env.get(name),
        &mut std_getcwd,
    );
    let config = &tools.config;
    let telemetry = config.get("telemetry", "enabled").as_bool();
    let search_mode = fixed_search_mode();
    let settings = search_settings(telemetry);
    let now = (live.now)();
    let slot = Slot::default();
    let store = &deps.store;
    let conn = store.reader.connection();
    let reads = crate::live::Call {
        deps,
        tools,
        published: &published,
    };
    let ring = reads
        .key_ring()
        .map_err(|f| debug("OperationalError", &f))?;
    let trust = reads.provenance(&ring).ok();
    let path = crate::json::utf8_text(&store.path);
    let resolution = turn.resolution.clone();
    let empty = turn.empty.clone();
    let admission = super::admission_for(tools, deps, turn.surface, resolution.as_ref());
    let model = Membership::read(conn);
    let table = |surface| {
        caller::Admission::new(surface, resolution.as_ref(), &model)
            .pool_admission(conn)
            .map_err(|e| debug("OperationalError", &e))
    };
    let tables = Tables {
        prefilter: table(Surface::PoolPrefilter)?,
        own: table(turn.surface)?,
    };
    let reads = Reads {
        conn,
        store,
        trust,
        links: StandingReads::new(
            conn,
            &path,
            crate::live::standing::tau_set(),
            Marks::Store(StoreMarks::new(store)),
        ),
        admission: admission.clone(),
        loaded: HashMap::new(),
        slot: slot.clone(),
    };
    let mut turn = PromptTurn {
        store: reads,
        telemetry,
        search_mode,
        mode: turn.mode,
        query: turn.query,
        resolution: turn.resolution,
        surface: cps(turn.surface.name()),
        admission,
        remint: turn.remint,
        now,
        key,
        caller: turn.caller,
        prompt_id: prompt_id.map(<[u32]>::to_vec),
        transcript_path: transcript_path.map(<[u32]>::to_vec),
    };
    let kept = Kept::new();
    let lines = call.log;
    let make_recorder = |spec: &RecorderSpec<'_>| {
        let declared = Arc::clone(host);
        let captured = Arc::clone(host);
        HookRecorder::new(
            spec,
            LiveSink::of(tools, store),
            Box::new(move |p: &Published| declared.workspace_declaration(p)),
            move |p: &Published| {
                captured
                    .capture_caller(None, p)
                    .map(|c| c.origin.worktree_root)
            },
            crate::event_hook::HookScope::new(),
            &published,
            Box::new(move |line: PyStr| {
                lines("bettermemory.events", &line);
                Ok(())
            }),
            kept.clone(),
        )
    };
    let raised = |slot: &Slot, kept: &Kept| -> Result<(), PyException> {
        slot.check()?;
        kept.take().map_or(Ok(()), Err)
    };
    let mut joins = Joins(slot.clone());
    let home = host.home.clone();
    let lookup_home = live.account_home;
    let mut lookup = |name: &[u32]| lookup_home(name);
    let mut transcripts = TranscriptReads {
        fs: &StdFs,
        flavour: if cfg!(windows) {
            Flavour::Windows
        } else {
            Flavour::Posix
        },
        home: home.as_deref(),
        lookup: &mut lookup,
    };

    // confirm_compaction(..., triggered_from="prompt_hook", origin=turn.caller)
    {
        let root = turn.caller.origin.worktree_root.clone();
        let mut capture = |_: Option<&[u32]>| Ok(root.clone());
        let mut build = |spec: &RecorderSpec<'_>| make_recorder(spec);
        let mut fx = Effects {
            leaves: &mut transcripts,
            capture: &mut capture,
            make_recorder: &mut build,
        };
        let compaction = Compaction {
            key: &turn.key,
            transcript_path: transcript_path.filter(|p| !p.is_empty()),
            telemetry,
            triggered_from: &cps("prompt_hook"),
            now,
            origin: Some(turn.caller.origin.worktree_root.as_deref()),
            cwd: None,
            agent: None,
        };
        let confirmed = confirm_compaction(
            &mut turn.store,
            &mut joins,
            live.state,
            &mut fx,
            &compaction,
        );
        raised(&slot, &kept)?;
        confirmed.map_err(|e| match e {
            CompactError::Raised(e) => e,
            CompactError::State(e) => debug("OperationalError", &e),
            CompactError::Settle(e) => debug("OperationalError", &e),
            CompactError::TypeError => exception(
                "TypeError",
                "can't subtract offset-naive and offset-aware datetimes",
            ),
        })?;
    }
    let view = live
        .state
        .segment(&mut turn.store, &turn.key, now)
        .map_err(|e| debug("OperationalError", &e))?;
    let window =
        prompt_window(&mut turn, &view, &mut joins).map_err(|e| debug("OverflowError", &e))?;
    raised(&slot, &kept)?;

    let excluded = strings(&window.excluded_scopes.iter().cloned().collect::<Vec<_>>());
    let pools = PoolReader::new(&store.reader);
    let probing = Probing {
        pools: &pools,
        tables: &tables,
        excluded: &excluded,
        settings: &settings,
        slot: slot.clone(),
    };
    let on = |a: &AdmissionHandle, _: &str| a.on(Surface::PoolPrefilter);
    {
        let mut expand = |text: &[u32]| transcripts.path_of(text);
        let mut turns = |path: &[u8], since: &DateTime| {
            interrupted_turns(
                &crate::transcript::reverse::FsOpener(&StdFs),
                &Reference { probe: &probe },
                path,
                since,
                NonZeroUsize::new(CHUNK_BYTES).expect("a chunk"),
                WALK_BYTES,
            )
        };
        let mut settle =
            |store: &mut Reads<'_>, a: crate::recall_prompt::SettleArgs<'_, AdmissionHandle>| {
                let mut resolve_pool =
                    |r: &mut Reads<'_>, q: &[u32], _: &BTreeSet<PyStr>, a: &AdmissionHandle| {
                        probing.pool(r, q, a, &now)
                    };
                let mut probe_fn =
                    |c: ProbeCall<'_, Memory, Stats<'_>, AdmissionHandle>| probing.probe(c);
                let mut prober = Prober {
                    resolve_pool: &mut resolve_pool,
                    probe: &mut probe_fn,
                };
                let mut th = TranscriptHost {
                    expanduser: &mut expand,
                    fs: &StdFs,
                    turns: &mut turns,
                };
                let mut state = Claims(live.state, slot.clone());
                let previous = a.previous_audit;
                let done = settle_interrupted(
                    store,
                    &settings,
                    &mut prober,
                    &mut th,
                    &Interrupted {
                        session_id: a.session_id,
                        transcript_path: a.transcript_path,
                        admission: &a.admission,
                        excluded_scopes: a.excluded_scopes,
                        recent: a.recent,
                        server_session: a.server_session,
                        worktree_root: a.worktree_root,
                        now: a.now,
                        previous_audit: previous.as_ref(),
                        triggered_from: &cps(a.triggered_from),
                        exclude_prompt_id: a.exclude_prompt_id,
                    },
                    |spec| make_recorder(spec),
                );
                let _ = &mut state;
                done.map(|_| ()).map_err(fault)
            };
        let mut on_settle = on;
        if let Some(line) = settle_before_probe(
            &mut turn,
            &window.recent,
            window.server_session.as_deref(),
            &window.excluded_scopes,
            &mut on_settle,
            &mut settle,
        ) {
            (call.log)(LOGGER, &line);
        }
    }
    raised(&slot, &kept)?;
    let mut on_probe = on;
    let report = prompt_probe(
        &mut turn,
        &window.recent,
        window.server_session.as_deref(),
        &window.excluded_scopes,
        &mut on_probe,
        |store, a| {
            let mut resolve_pool =
                |r: &mut Reads<'_>, q: &[u32], _: &BTreeSet<PyStr>, a: &AdmissionHandle| {
                    probing.pool(r, q, a, &now)
                };
            let mut probe_fn =
                |c: ProbeCall<'_, Memory, Stats<'_>, AdmissionHandle>| probing.probe(c);
            let mut prober = Prober {
                resolve_pool: &mut resolve_pool,
                probe: &mut probe_fn,
            };
            probe_message(
                store,
                &settings,
                &mut prober,
                &Message {
                    user_message: a.user_message,
                    session_id: a.session_id,
                    server_session: a.server_session,
                    admission: &a.admission,
                    excluded_scopes: a.excluded_scopes,
                    recent: a.recent,
                    worktree_root: a.worktree_root,
                    now: a.now,
                    floor: a.floor,
                },
            )
            .map_err(fault)
        },
    );
    raised(&slot, &kept)?;
    let report = report?;

    let segment = match &view.segment {
        PyValue::Int(n) => n
            .parse::<i64>()
            .map_err(|_| super::not_bound("a segment past 64 bits"))?,
        _ => 0,
    };
    let origins: HashMap<PyStr, Option<Origin>> = HashMap::new();
    let hold = |turn: &PromptTurn<Reads<'_>, AdmissionHandle, Resolution, CapturedOrigin>,
                origins: &HashMap<PyStr, Option<Origin>>,
                cause: &str,
                held: &[Held]|
     -> Result<HookResult, PyException> {
        let mut gate = Gate { origins };
        let mut mint_text = mint;
        record_hold(
            turn,
            &report,
            segment,
            &cps(cause),
            &held_entries(held),
            &mut gate,
            |spec| make_recorder(spec),
            &mut mint_text,
        )
        .map_err(prompt_error)?;
        raised(&slot, &kept)?;
        Ok(empty.clone())
    };
    if report.verdict == Verdict::NoSignal {
        return hold(&turn, &origins, "no_signal", &[]);
    }
    if report.top_hits.is_empty() {
        return hold(&turn, &origins, "no_hits", &[]);
    }
    let Some(resolution) = turn.resolution.clone() else {
        return Ok(empty);
    };
    let surface = turn.surface.clone();
    let shown: Vec<PyStr> = view.shown.iter().cloned().collect();
    let binding = deps.store.binding.clone();
    let choice = choose_hits(
        &mut ChooseTurn(&mut turn),
        &mut joins,
        &report,
        &Window {
            shown: &shown,
            started_at: &view.started_at,
            own_since: &window.own_since,
            recent: &window.recent,
        },
        |hits, admission| {
            let made = host
                .reading_model(binding)
                .map_err(|e| choose::ChooseError::Raised(format!("{e:?}")))?;
            let mut model = made.model.borrow_mut();
            let admitted = model
                .admit_recall(&resolution, hits, admission)
                .map_err(|e| choose::ChooseError::Raised(format!("{e:?}")))?;
            Ok((admitted.delivered, admitted.suppressed))
        },
    );
    raised(&slot, &kept)?;
    let choice = choice.map_err(|e| debug("Exception", &e))?;
    let origins: HashMap<PyStr, Option<Origin>> = turn
        .store
        .loaded
        .iter()
        .map(|(k, m)| (k.clone(), m.fields.origin.clone()))
        .collect();
    let _ = surface;
    if choice.chosen.is_empty() {
        return hold(&turn, &origins, "every_hit_held", &choice.suppressed);
    }
    // `_deliver_recall`: the hold and the row read the turn as it stands.
    let shadow = PromptTurn {
        store: (),
        telemetry: turn.telemetry,
        search_mode: turn.search_mode.clone(),
        mode: turn.mode.clone(),
        query: turn.query.clone(),
        resolution: turn.resolution.clone(),
        surface: turn.surface.clone(),
        admission: turn.admission.clone(),
        remint: turn.remint.clone(),
        now: turn.now,
        key: turn.key.clone(),
        caller: turn.caller.clone(),
        prompt_id: turn.prompt_id.clone(),
        transcript_path: turn.transcript_path.clone(),
    };
    let failed: RefCell<Option<PyException>> = RefCell::new(None);
    let mut claims = Claims(live.state, slot.clone());
    let chosen: Vec<crate::recall_prompt::Chosen<ChoiceMemory, TrustRow>> = choice
        .chosen
        .iter()
        .map(|(h, m, r, f)| (h.clone(), m.clone(), r.clone(), f.clone()))
        .collect();
    let suppressed = held_entries(&choice.suppressed);
    let delivered = deliver_recall(
        &mut ChooseTurn(&mut turn),
        &mut claims,
        &choice,
        || cps(&mint()),
        |d| {
            let mut gate = Gate { origins: &origins };
            let mut forget = Claims(live.state, slot.clone());
            let mut mint_text = mint;
            let recorded = record_delivery(
                &shadow,
                &report,
                &mut forget,
                &Delivery {
                    block: d.block,
                    shown_ids: d.shown_ids,
                    event_id: d.event_id,
                    segment: d.segment,
                    chosen: &chosen,
                    suppressed: &suppressed,
                    rc3_candidates: &d.choice.rc3_candidates,
                },
                &mut gate,
                |spec| make_recorder(spec),
                &mut mint_text,
            );
            match recorded {
                Ok(fields) => match fields.get("event_id") {
                    Some(PyValue::Str(id)) => id.clone(),
                    _ => d.event_id.to_vec(),
                },
                Err(e) => {
                    failed.borrow_mut().get_or_insert(prompt_error(e));
                    d.event_id.to_vec()
                }
            }
        },
        |cause, held| match hold_shadow(
            &shadow,
            &report,
            segment,
            &origins,
            cause,
            &held,
            &make_recorder,
        ) {
            Ok(()) => empty.clone(),
            Err(e) => {
                failed.borrow_mut().get_or_insert(e);
                empty.clone()
            }
        },
    );
    if let Some(e) = failed.into_inner() {
        return Err(e);
    }
    raised(&slot, &kept)?;
    Ok(delivered)
}

type Shadow = PromptTurn<(), AdmissionHandle, Resolution, CapturedOrigin>;

fn hold_shadow<R: crate::recall_settle::Recorder>(
    shadow: &Shadow,
    report: &MissReport,
    segment: i64,
    origins: &HashMap<PyStr, Option<Origin>>,
    cause: &str,
    held: &[Held],
    make_recorder: &dyn Fn(&RecorderSpec<'_>) -> R,
) -> Result<(), PyException> {
    let mut gate = Gate { origins };
    let mut mint_text = mint;
    record_hold(
        shadow,
        report,
        segment,
        &cps(cause),
        &held_entries(held),
        &mut gate,
        make_recorder,
        &mut mint_text,
    )
    .map_err(prompt_error)
}

use std::sync::Arc;
