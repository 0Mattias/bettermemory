//! The Stop audit over the daemon's hook worker (`hook.audit_transcript`
//! past its front, `run_audit` and `_audit_turn` with the settlement
//! steps): [`LiveStop`], the [`StopSide`] whose store is the one the
//! worker lends and whose recall state is the daemon's, and
//! [`audit_transcript_in`], the body the Stop route runs.
//!
//! Each call of the sequence is a step the crate holds: the log's reads
//! (`store::event_reads`), the session joins (`sessions`), the caller's
//! resolution and admission (`recall_hook::HookCall`, `admission_for`),
//! the probe (`recall_settle::interrupted::probe_message` over
//! [`probe::Probing`]), `confirm_compaction`, `previous_audit_at`, the
//! attributions (`hook::emit_hook_attributions`), `settle_shown`,
//! `review_unanswered` over `review_chain::find_chain`, and
//! `settle_interrupted`. The rows go through [`StopRecorder`], a clone of
//! the tools' `LiveRecorder` for the caller `bind_transcript` publishes,
//! which records nothing inside `suppressed()` (a dry run). A read that
//! raises is kept and raised once the step that met it returns; no row is
//! written while one is kept.

pub mod probe;

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::num::NonZeroUsize;
use std::rc::Rc;

use crate::admission_handle::AdmissionHandle;
use crate::audit::probe::is_duplicate_audit;
use crate::audit::report::{
    no_owner_prompt_report, search_miss_fields, turn_audited_fields, MissReport, TurnAuditedOptions,
};
use crate::config::{fixed_of, Fixed};
use crate::daemon_hooks::{AuditArgs, Heard};
use crate::daemon_workers::HOOK_BUSY_TIMEOUT_SECONDS;
use crate::datetime::DateTime;
use crate::event_hook::{BusyTimeout, HookFailure, HookScope, Raised};
use crate::fsdata::{Flavour, StdFs};
use crate::hook::{emit_hook_attributions, EmitError, RowSink, Turn as EmitTurn};
use crate::hook_audit::{audit_front, Front};
use crate::hook_settle::Settlement;
use crate::hook_stop::{run_audit, AuditInput, ProbeInput, Stop, StopSide};
use crate::identity::{Published, TRANSCRIPT_CLIENT};
use crate::live::store::LiveRecorder;
use crate::live::{Deps, LiveTools};
use crate::origin_capture::{std_getcwd, std_monotonic};
use crate::origin_model::CapturedOrigin;
use crate::owner_probe::probe as owner_probe;
use crate::owner_prompt::Reference;
use crate::pyvalue::{PyStr, PyValue};
use crate::recall::compact::{confirm_compaction, CompactError, Compaction, Effects};
use crate::recall::turn::{Resolved, TurnHost};
use crate::recall_brief::TranscriptReads;
use crate::recall_hook::{admission_for, not_bound, posix_path_text, HookCall, HookLog};
use crate::recall_prompt::PyException;
use crate::recall_settle::interrupted::{
    probe_message, settle_interrupted, Fault, Interrupted, Message, ProbeCall, Prober, Settings,
    TranscriptHost,
};
use crate::recall_settle::live_pool::lapsed;
use crate::recall_settle::{
    previous_audit_at, review_unanswered, settle_shown, Key, LoadFailure, Recorder, RecorderSpec,
    Sessions, SettleError, SettleStore, Shown, RULE,
};
use crate::recall_state::{BoundError, RebuildError, RecallState, SessionEvents};
use crate::records::Memory;
use crate::store::caller::{self, Membership, Resolution, Surface};
use crate::store::event_reads::{self, EventReadError, Read};
use crate::store::pool::PoolReader;
use crate::store::record_reads::{self, ReadError};
use crate::store_bind::{Marks, StandingReads, StoreMarks};
use crate::transcript::reverse::FsOpener;
use crate::transcript::{interrupted_turns, CHUNK_BYTES, WALK_BYTES};
use crate::unicode::{cps, to_string};
use crate::verify_candidates::scan::UserHome;
use probe::{Probing, Stats};

/// `hook`'s logger.
pub const LOGGER: &str = "bettermemory.hook";

/// What the Stop cannot carry: its texts cross the sequence as Rust
/// strings, which hold no lone surrogate.
pub const SURROGATE: &str = "a lone surrogate in the Stop's text";

/// The first raise a step met, raised once it returns.
#[derive(Clone, Default)]
pub struct Slot(Rc<RefCell<Option<PyException>>>);

impl Slot {
    pub fn keep(&self, e: PyException) {
        self.0.borrow_mut().get_or_insert(e);
    }
    pub fn check(&self) -> Result<(), PyException> {
        self.0.borrow_mut().take().map_or(Ok(()), Err)
    }
    fn pending(&self) -> Option<PyException> {
        self.0.borrow().clone()
    }
}

fn exception(class: &str, message: &str) -> PyException {
    PyException {
        class: class.to_owned(),
        message: cps(message),
    }
}

pub(crate) fn debug(class: &str, e: &dyn std::fmt::Debug) -> PyException {
    exception(class, &format!("{e:?}"))
}

pub(crate) fn strings(ids: &[PyStr]) -> Vec<String> {
    ids.iter().map(|i| crate::json::utf8_text(i)).collect()
}

fn text(s: &[u32]) -> Result<String, PyException> {
    to_string(s).ok_or_else(|| not_bound(SURROGATE))
}

fn texts(set: BTreeSet<PyStr>) -> Result<BTreeSet<String>, PyException> {
    set.iter().map(|s| text(s)).collect()
}

fn read_error(e: &EventReadError) -> PyException {
    exception(&e.class(), &format!("{e:?}"))
}

fn type_error(e: &dyn std::fmt::Debug) -> PyException {
    debug("TypeError", e)
}

fn naive(_: &DateTime) -> Option<i32> {
    None
}

/// An aware time the audit orders by its instant (Python's comparison of
/// two aware datetimes).
#[derive(Clone, Copy, Debug)]
pub struct At(pub DateTime);

impl At {
    fn instant(&self) -> i128 {
        self.0.instant_us().unwrap_or_else(|| self.0.wall_micros())
    }
}

impl PartialEq for At {
    fn eq(&self, other: &Self) -> bool {
        self.instant() == other.instant()
    }
}

impl PartialOrd for At {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.instant().cmp(&other.instant()))
    }
}

/// The store and the config the daemon passes: the worker's, held by
/// [`LiveStop`] itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lent;

/// The recall state a turn settles in: the daemon's, or a dry run's own.
pub enum StateOf<'a> {
    Daemon(&'a RecallState),
    Own(Box<RecallState>),
}

impl StateOf<'_> {
    pub fn get(&self) -> &RecallState {
        match self {
            StateOf::Daemon(s) => s,
            StateOf::Own(s) => s,
        }
    }
}

/// The log's reads over the worker's reading connection.
pub struct Reads<'a> {
    deps: &'a Deps,
    slot: Slot,
}

impl Reads<'_> {
    fn conn(&self) -> &rusqlite::Connection {
        self.deps.store.reader.connection()
    }
    fn items(&self, read: Read<PyValue>) -> Vec<PyValue> {
        if let Some(e) = &read.error {
            self.slot.keep(read_error(e));
        }
        read.items
    }

    /// `lifetimes.lapsed_ids(store, memories, now=now)`.
    fn lapsed(&self, memories: &[Memory], now: &DateTime) -> Result<HashSet<PyStr>, PyException> {
        let store = &self.deps.store;
        let path = crate::json::utf8_text(&store.path);
        let mut links = StandingReads::new(
            self.conn(),
            &path,
            crate::live::standing::tau_set(),
            Marks::Store(StoreMarks::new(store)),
        );
        lapsed(&mut links, store, memories, now)
    }
}

fn names(kinds: &[&str]) -> Vec<PyStr> {
    kinds.iter().map(|k| cps(k)).collect()
}

impl SettleStore for Reads<'_> {
    fn events_of_kinds(&mut self, kinds: &[&str], since: &DateTime) -> Vec<PyValue> {
        let read = event_reads::events_of_kinds(self.conn(), &names(kinds), since, None, &naive);
        self.items(read)
    }
    fn events_since(&mut self, since: &DateTime) -> Vec<PyValue> {
        let read = event_reads::events_since(self.conn(), since, &naive);
        self.items(read)
    }
    fn load_one(&mut self, id: &[u32]) -> Result<PyStr, LoadFailure> {
        match load(self.conn(), id) {
            Ok(Some(body)) => Ok(body),
            Ok(None) => Err(LoadFailure::NotFound),
            Err(e) => {
                self.slot.keep(e);
                Err(LoadFailure::NotFound)
            }
        }
    }
    fn has_memories(&mut self) -> Option<bool> {
        match record_reads::has_memories(self.conn()) {
            Ok(b) => Some(b),
            Err(e) => {
                self.slot.keep(debug("OperationalError", &e));
                Some(false)
            }
        }
    }
}

impl SessionEvents for Reads<'_> {
    type Error = PyException;
    fn session_events_of_kinds(
        &mut self,
        session_id: &[u32],
        kinds: &[&str],
    ) -> (Vec<PyValue>, Option<PyException>) {
        let read = event_reads::session_events_of_kinds(self.conn(), session_id, &names(kinds));
        (read.items, read.error.as_ref().map(read_error))
    }
}

/// `store.load_one(id).body`, None for `MemoryNotFoundError` and
/// `TombstonedError`.
fn load(conn: &rusqlite::Connection, id: &[u32]) -> Result<Option<PyStr>, PyException> {
    match record_reads::load_one(conn, id) {
        Ok(m) => Ok(Some(m.fields.body)),
        Err(ReadError::Raised {
            class: "TombstonedError" | "MemoryNotFoundError",
            ..
        }) => Ok(None),
        Err(e) => Err(debug("OperationalError", &e)),
    }
}

/// `sessions.joined_sessions` for `confirm_compaction`.
struct Joins(Slot);

impl Sessions for Joins {
    fn joined_sessions(
        &mut self,
        events: &[PyValue],
        harness_session: &[u32],
        worktree_root: Option<&[u32]>,
    ) -> BTreeSet<PyStr> {
        crate::sessions::joined_sessions(events, Some(harness_session), worktree_root)
            .unwrap_or_else(|e| {
                self.0.keep(type_error(&e));
                BTreeSet::new()
            })
    }
}

/// `events.Recorder(store=, session_id=, enabled=, worktree_root=,
/// triggered_from=)` over the tools' recorder bound to the worker's
/// store, for the published caller: nothing inside `suppressed()`, the
/// first raise kept (in the turn's slot too) and nothing written after
/// it or while a read's raise is kept.
pub struct StopRecorder {
    recorder: LiveRecorder,
    triggered_from: PyStr,
    suppressed: Rc<Cell<bool>>,
    kept: Slot,
    failed: Option<PyException>,
}

impl StopRecorder {
    fn new(
        base: &LiveRecorder,
        spec: &RecorderSpec<'_>,
        published: &Rc<Published>,
        suppressed: &Rc<Cell<bool>>,
        kept: &Slot,
    ) -> Self {
        let mut recorder = base.clone();
        recorder.published = Rc::clone(published);
        recorder.session_id = spec.session_id.to_vec();
        recorder.enabled = spec.enabled;
        recorder.worktree_root = spec.worktree_root.map(<[u32]>::to_vec);
        StopRecorder {
            recorder,
            triggered_from: spec.triggered_from.to_vec(),
            suppressed: Rc::clone(suppressed),
            kept: kept.clone(),
            failed: None,
        }
    }
}

impl Recorder for StopRecorder {
    fn record(&mut self, kind: &str, fields: Vec<(PyValue, PyValue)>) {
        let _ = self.try_record(kind, fields);
    }
    fn suppressed(&self) -> bool {
        self.suppressed.get()
    }
    fn try_record(
        &mut self,
        kind: &str,
        mut fields: Vec<(PyValue, PyValue)>,
    ) -> Result<(), PyException> {
        if self.suppressed.get() {
            return Ok(());
        }
        if let Some(first) = self.failed.clone().or_else(|| self.kept.pending()) {
            return Err(first);
        }
        let key = PyValue::str("triggered_from");
        if !self.triggered_from.is_empty() && !fields.iter().any(|(k, _)| *k == key) {
            fields.push((key, PyValue::Str(self.triggered_from.clone())));
        }
        let got = self
            .recorder
            .with_log(|log| log.record(kind, fields))
            .map_err(|e| e.exception);
        if let Err(e) = &got {
            self.failed = Some(e.clone());
            self.kept.keep(e.clone());
        }
        got
    }
}

impl RowSink for StopRecorder {
    type Error = PyException;
    fn record(&mut self, kind: &str, fields: Vec<(PyStr, PyValue)>) -> Result<(), PyException> {
        let fields = fields.into_iter().map(|(k, v)| (PyValue::Str(k), v));
        self.try_record(kind, fields.collect())
    }
}

/// What the daemon holds for the Stop beside the call.
pub struct AuditLive<'a> {
    /// The daemon's `RecallState`.
    pub state: &'a RecallState,
    /// `pwd.getpwnam`'s home of a user, for `~user` in a transcript path.
    pub account_home: &'a dyn Fn(&[u32]) -> UserHome,
    /// `utcnow()` (and `hook._utcnow()`), the audit's clock.
    pub now: &'a dyn Fn() -> DateTime,
}

/// The worker's store as `within_hook_budget` reads it: its busy timeout
/// (`HOOK_BUSY_TIMEOUT_SECONDS`) is under the Stop's budget, never
/// lowered.
struct WorkerTimeout;

/// A body's raise, as `within_hook_budget` asks it.
struct Raise(PyException);

impl Raised for Raise {
    fn class_name(&self) -> &str {
        &self.0.class
    }
    fn sqlite_code(&self) -> Option<i64> {
        None
    }
}

impl BusyTimeout<Raise> for WorkerTimeout {
    fn busy_timeout(&self) -> Option<f64> {
        Some(HOOK_BUSY_TIMEOUT_SECONDS)
    }
    fn set_busy_timeout(&mut self, _: f64) -> Result<(), Raise> {
        Err(Raise(not_bound(
            "a hook budget under the workers' busy timeout",
        )))
    }
}

/// The Stop's side over the worker's lent store and the daemon's state.
pub struct LiveStop<'a> {
    tools: &'a LiveTools,
    deps: &'a Deps,
    heard: &'a Heard,
    live: &'a AuditLive<'a>,
    log: HookLog<'a>,
    /// The caller `bind_transcript` publishes; the request's before it.
    published: Rc<Published>,
    scope: HookScope,
    suppressed: Rc<Cell<bool>>,
    /// The caller's resolution `caller_admission` read, for the pool's
    /// table.
    resolution: Option<Resolution>,
    slot: Slot,
}

impl<'a> LiveStop<'a> {
    pub fn new(
        tools: &'a LiveTools,
        deps: &'a Deps,
        heard: &'a Heard,
        live: &'a AuditLive<'a>,
        log: HookLog<'a>,
        published: &Published,
    ) -> Self {
        LiveStop {
            tools,
            deps,
            heard,
            live,
            log,
            published: Rc::new(published.clone()),
            scope: HookScope::new(),
            suppressed: Rc::new(Cell::new(false)),
            resolution: None,
            slot: Slot::default(),
        }
    }

    fn reads(&self) -> Reads<'a> {
        Reads {
            deps: self.deps,
            slot: self.slot.clone(),
        }
    }

    fn recorder(&self, spec: &RecorderSpec<'_>) -> StopRecorder {
        StopRecorder::new(
            &self.deps.recorder,
            spec,
            &self.published,
            &self.suppressed,
            &self.slot,
        )
    }

    fn settings(&self) -> Settings {
        let half_life = match fixed_of("behavior", "recency_boost_half_life_days") {
            Some(Fixed::Float(f)) => f,
            #[allow(clippy::cast_precision_loss)]
            Some(Fixed::Int(n)) => n as f64,
            _ => 30.0,
        };
        Settings {
            search_mode: self.search_mode(&Lent).map(|m| cps(&m)).unwrap_or_default(),
            half_life_days: half_life,
            conversational: matches!(
                fixed_of("behavior", "conversational"),
                Some(Fixed::Bool(true))
            ),
            telemetry_enabled: self.telemetry_enabled(&Lent),
        }
    }

    /// `body` over the production pool and ranker of the caller's
    /// POOL_PREFILTER admission.
    fn probing<T>(
        &self,
        settings: &Settings,
        excluded: &BTreeSet<String>,
        body: impl FnOnce(&Probing<'_>) -> Result<T, PyException>,
    ) -> Result<T, PyException> {
        let conn = self.deps.store.reader.connection();
        let model = Membership::read(conn);
        let table =
            caller::Admission::new(Surface::PoolPrefilter, self.resolution.as_ref(), &model)
                .pool_admission(conn)
                .map_err(|e| debug("OperationalError", &e))?;
        let pools = PoolReader::new(&self.deps.store.reader);
        let excluded: Vec<String> = excluded.iter().cloned().collect();
        let probing = Probing {
            pools: &pools,
            table: &table,
            excluded: &excluded,
            settings,
            slot: self.slot.clone(),
        };
        body(&probing)
    }

    /// The step's raise: a read's or a row's kept first, else the step's.
    fn raised<T>(&self, got: Result<T, PyException>) -> Result<T, PyException> {
        self.slot.check()?;
        got
    }

    fn settled<T>(
        &self,
        got: Result<T, SettleError>,
        bound: Option<BoundError<PyException>>,
    ) -> Result<T, PyException> {
        self.slot.check()?;
        got.map_err(|e| match (e, bound) {
            (_, Some(BoundError::Rebuild(r))) => rebuilt(r),
            (SettleError::OverflowError, _) => {
                exception("OverflowError", "date value out of range")
            }
            (SettleError::TypeError, _) => exception("TypeError", "unhashable type"),
            (other, _) => debug("RuntimeError", &other),
        })
    }

    fn key(harness: &str, session_id: &str) -> Key {
        (cps(harness), cps(session_id))
    }
}

fn rebuilt(e: RebuildError<PyException>) -> PyException {
    match e {
        RebuildError::Read(e) => e,
        RebuildError::Raised(e) => type_error(&e),
    }
}

fn fault(f: Fault<PyException>) -> PyException {
    match f {
        Fault::Raised(e) => e,
        Fault::OverflowError => exception("OverflowError", "date value out of range"),
        Fault::Audit(e) => debug("ValueError", &e),
        Fault::Transcript(e) => debug("RecursionError", &e),
        other => debug("OSError", &other),
    }
}

fn compacted(e: CompactError<PyException>) -> PyException {
    match e {
        CompactError::State(r) => rebuilt(r),
        CompactError::Raised(e) => e,
        CompactError::Settle(e) => debug("RuntimeError", &e),
        CompactError::TypeError => exception(
            "TypeError",
            "can't subtract offset-naive and offset-aware datetimes",
        ),
    }
}

fn opt(s: Option<&str>) -> Option<PyStr> {
    s.map(cps)
}

/// The classes `except Exception` does not catch.
const BASE_ONLY: [&str; 5] = [
    "BaseException",
    "KeyboardInterrupt",
    "SystemExit",
    "GeneratorExit",
    "CancelledError",
];

impl<'a> StopSide for LiveStop<'a> {
    type Error = PyException;
    type Store = Lent;
    type Config = Lent;
    type Report = MissReport;
    type Admission = AdmissionHandle;
    type Resolution = ();
    type RecallState = StateOf<'a>;
    type Origin = CapturedOrigin;
    type Turn = ();
    type Recorder = StopRecorder;
    type Event = PyValue;
    type Time = At;
    type Path = PyStr;
    type Posted = PyValue;
    type Dict = PyValue;
    type Fields = PyValue;

    fn within_hook_budget<R, F>(
        &mut self,
        event: &str,
        store: Option<Lent>,
        body: F,
    ) -> Result<R, PyException>
    where
        F: FnOnce(&mut Self, Option<Lent>) -> Result<R, PyException>,
    {
        let held = self.scope;
        let mut scope = held;
        let mut timeout = WorkerTimeout;
        let lent: Option<&mut dyn BusyTimeout<Raise>> = match store {
            Some(_) => Some(&mut timeout),
            None => None,
        };
        let got = scope.within_hook_budget(event, lent, &mut std_monotonic, |inner, _| {
            self.scope = *inner;
            body(self, store).map_err(Raise)
        });
        self.scope = held;
        got.map_err(|f| match f {
            HookFailure::StoreBusy { message, .. } => exception("StoreBusy", &message),
            HookFailure::Raised(Raise(e)) => e,
        })
    }

    fn suppressed<R, F>(&mut self, body: F) -> Result<R, PyException>
    where
        F: FnOnce(&mut Self) -> Result<R, PyException>,
    {
        let held = self.suppressed.replace(true);
        let got = body(self);
        self.suppressed.set(held);
        got
    }

    fn load_config(&mut self) -> Result<Lent, PyException> {
        Err(not_bound("hook.run_audit without the daemon's config"))
    }
    fn resolved_directory(&mut self, _: &Lent) -> Result<PyStr, PyException> {
        Err(not_bound("hook.run_audit without the daemon's store"))
    }
    fn store_file(&mut self, root: &PyStr) -> PyStr {
        root.clone()
    }
    fn open_or_create(&mut self, _: &PyStr) -> Result<Lent, PyException> {
        Err(not_bound("hook.run_audit without the daemon's store"))
    }
    fn hook_utcnow(&mut self) -> Result<At, PyException> {
        Ok(At((self.live.now)()))
    }
    fn seconds_before(&mut self, time: &At, seconds: i64) -> At {
        At(time
            .0
            .minus_micros(i128::from(seconds) * 1_000_000)
            .unwrap_or(time.0))
    }
    fn events_since(&mut self, _: &Lent, since: &At) -> Result<Vec<PyValue>, PyException> {
        let got = self.reads().events_since(&since.0);
        self.raised(Ok(got))
    }
    fn bind_transcript(
        &mut self,
        session_id: &str,
        model: Option<&str>,
    ) -> Result<(), PyException> {
        let mut published = (*self.published).clone();
        let env = &self.tools.host.env;
        published.bind_transcript(
            Some(&cps(session_id)),
            opt(model).as_deref(),
            Some(&cps(TRANSCRIPT_CLIENT)),
            &mut |name| env.get(name),
            &mut std_getcwd,
        );
        self.published = Rc::new(published);
        Ok(())
    }
    fn origin_for(&mut self, cwd: Option<&PyStr>) -> Result<CapturedOrigin, PyException> {
        self.tools
            .host
            .capture_caller(cwd.map(|c| &c[..]), &self.published)
    }
    fn worktree_root(&self, origin: &CapturedOrigin) -> Option<String> {
        origin
            .origin
            .worktree_root
            .as_deref()
            .map(crate::json::utf8_text)
    }
    fn bridged_session(
        &mut self,
        recent: &[PyValue],
        harness_session: &str,
        worktree_root: Option<&str>,
    ) -> Result<Option<String>, PyException> {
        let root = opt(worktree_root);
        let found =
            crate::sessions::bridged_session(recent, Some(&cps(harness_session)), root.as_deref())
                .map_err(|e| type_error(&e))?;
        found.map(|s| text(&s)).transpose()
    }
    fn caller_admission(
        &mut self,
        _: &Lent,
        _: &Lent,
        cwd: Option<&PyStr>,
        origin: &CapturedOrigin,
        posted: Option<&PyValue>,
        session_id: &str,
    ) -> Result<(AdmissionHandle, ()), PyException> {
        let at = match cwd {
            Some(c) => Some(c.clone()),
            None => origin
                .origin
                .cwd
                .as_deref()
                .filter(|c| !c.is_empty())
                .map(posix_path_text),
        };
        let none = PyValue::None;
        let mut call = HookCall {
            tools: self.tools,
            deps: self.deps,
            heard: self.heard,
            log: self.log,
            cwd: at,
            posted: posted.unwrap_or(&none),
            session: cps(session_id),
        };
        self.resolution = match call.resolve()? {
            Resolved::Resolution(r) => Some(r),
            Resolved::Asked(_) | Resolved::Raised => None,
        };
        let handle = admission_for(
            self.tools,
            self.deps,
            Surface::PoolPrefilter,
            self.resolution.as_ref(),
        );
        Ok((handle, ()))
    }
    fn disabled_scopes_from_events(
        &mut self,
        recent: &[PyValue],
        worktree_root: Option<&str>,
        server_session: Option<&str>,
    ) -> Result<BTreeSet<String>, PyException> {
        let (root, server) = (opt(worktree_root), opt(server_session));
        let found = crate::sessions::disabled_scopes_from_events(
            recent,
            root.as_deref(),
            server.as_deref(),
        )
        .map_err(|e| type_error(&e))?;
        texts(found)
    }
    fn utcnow(&mut self) -> Result<At, PyException> {
        Ok(At((self.live.now)()))
    }
    fn no_owner_prompt_report(
        &mut self,
        session_id: &str,
        now: &At,
        lookback_seconds: i64,
    ) -> Result<MissReport, PyException> {
        Ok(no_owner_prompt_report(
            &cps(session_id),
            now.0,
            lookback_seconds,
        ))
    }
    fn probe_message(&mut self, input: ProbeInput<'_, Self>) -> Result<MissReport, PyException> {
        let settings = self.settings();
        let excluded: BTreeSet<PyStr> = input.excluded_scopes.iter().map(|s| cps(s)).collect();
        let (message, session) = (cps(input.user_message), cps(input.session_id));
        let (server, root) = (opt(input.server_session), opt(input.worktree_root));
        let mut reads = self.reads();
        let got = self.probing(&settings, input.excluded_scopes, |probing| {
            let mut pool =
                |r: &mut Reads<'_>, q: &[u32], _: &BTreeSet<PyStr>, _: &AdmissionHandle| {
                    probing.pool(r, q, &input.now.0)
                };
            let mut run = |c: ProbeCall<'_, Memory, Stats<'_>, AdmissionHandle>| probing.probe(c);
            let mut prober = Prober {
                resolve_pool: &mut pool,
                probe: &mut run,
            };
            probe_message(
                &mut reads,
                &settings,
                &mut prober,
                &Message {
                    user_message: &message,
                    session_id: &session,
                    server_session: server.as_deref(),
                    admission: input.admission,
                    excluded_scopes: &excluded,
                    recent: input.recent,
                    worktree_root: root.as_deref(),
                    now: &input.now.0,
                    floor: true,
                },
            )
            .map_err(fault)
        });
        self.raised(got)
    }
    fn telemetry_enabled(&self, _: &Lent) -> bool {
        self.tools.config.get("telemetry", "enabled").as_bool()
    }
    fn search_mode(&self, _: &Lent) -> Option<String> {
        match fixed_of("behavior", "search_mode") {
            Some(Fixed::Str(s)) => Some(s.to_owned()),
            _ => None,
        }
    }
    fn new_recorder(
        &mut self,
        _: &Lent,
        session_id: &str,
        enabled: bool,
        worktree_root: Option<&str>,
    ) -> Result<StopRecorder, PyException> {
        let (session, root) = (cps(session_id), opt(worktree_root));
        Ok(self.recorder(&RecorderSpec {
            session_id: &session,
            enabled,
            worktree_root: root.as_deref(),
            triggered_from: &[],
        }))
    }
    fn new_recall_state(&mut self) -> Result<StateOf<'a>, PyException> {
        Ok(StateOf::Own(Box::default()))
    }
    fn confirm_compaction(
        &mut self,
        _: &Lent,
        state: &mut StateOf<'a>,
        key: (&str, &str),
        transcript_path: Option<&str>,
        _: &Lent,
        triggered_from: &str,
        now: &At,
        origin: &CapturedOrigin,
    ) -> Result<(), PyException> {
        let key = Self::key(key.0, key.1);
        let (path, triggered) = (opt(transcript_path), cps(triggered_from));
        let home = self.tools.host.home.clone();
        let account_home = self.live.account_home;
        let mut lookup = |name: &[u32]| account_home(name);
        let mut leaves = TranscriptReads {
            fs: &StdFs,
            flavour: if cfg!(windows) {
                Flavour::Windows
            } else {
                Flavour::Posix
            },
            home: home.as_deref(),
            lookup: &mut lookup,
        };
        let root = origin.origin.worktree_root.clone();
        let mut capture = |_: Option<&[u32]>| Ok(root.clone());
        let this = &*self;
        let mut make = |spec: &RecorderSpec<'_>| this.recorder(spec);
        let mut fx = Effects {
            leaves: &mut leaves,
            capture: &mut capture,
            make_recorder: &mut make,
        };
        let compaction = Compaction {
            key: &key,
            transcript_path: path.as_deref().filter(|p| !p.is_empty()),
            telemetry: this.telemetry_enabled(&Lent),
            triggered_from: &triggered,
            now: now.0,
            origin: Some(origin.origin.worktree_root.as_deref()),
            cwd: None,
            agent: None,
        };
        let mut reads = this.reads();
        let mut joins = Joins(this.slot.clone());
        let got = confirm_compaction(&mut reads, &mut joins, state.get(), &mut fx, &compaction);
        this.raised(got.map(|_| ()).map_err(compacted))
    }
    fn previous_audit_at(
        &mut self,
        _: &Lent,
        session_id: &str,
        now: &At,
    ) -> Result<Option<At>, PyException> {
        let got = previous_audit_at(&mut self.reads(), &cps(session_id), &now.0);
        self.settled(got, None).map(|t| t.map(At))
    }
    fn redact_query_hash(&mut self, message: &str) -> Result<String, PyException> {
        let redacted = crate::event_redact::redact_query(
            &cps(message),
            &mut crate::store::recorder::secret_spans,
        );
        match redacted.get("hash") {
            Some(PyValue::Str(h)) => text(h),
            _ => Err(exception("KeyError", "'hash'")),
        }
    }
    fn is_duplicate_audit(
        &mut self,
        recent: &[PyValue],
        session_id: &str,
        probe_query_hash: &str,
        probe_query_text: &str,
        now: &At,
    ) -> Result<bool, PyException> {
        is_duplicate_audit(
            recent,
            &cps(session_id),
            Some(&cps(probe_query_hash)),
            &cps(probe_query_text),
            &now.0,
            crate::hook_stop::REAUDIT_DEDUP_WINDOW_SECONDS,
        )
        .map_err(|e| type_error(&e))
    }
    fn report_to_dict(&mut self, report: &MissReport) -> Result<PyValue, PyException> {
        Ok(report.to_dict())
    }
    fn joined_sessions(
        &mut self,
        recent: &[PyValue],
        harness_session: &str,
        worktree_root: Option<&str>,
    ) -> Result<BTreeSet<String>, PyException> {
        let root = opt(worktree_root);
        let found =
            crate::sessions::joined_sessions(recent, Some(&cps(harness_session)), root.as_deref())
                .map_err(|e| type_error(&e))?;
        texts(found)
    }
    fn emit_hook_attributions(
        &mut self,
        _: &Lent,
        recorder: &mut StopRecorder,
        recent_events: &[PyValue],
        session_id: &str,
        assistant_response: &str,
        worktree_root: Option<&str>,
        client_model: Option<&str>,
        server_session: Option<&str>,
    ) -> Result<Vec<String>, PyException> {
        let (root, model, server) = (opt(worktree_root), opt(client_model), opt(server_session));
        let now = (self.live.now)();
        let (session, reply) = (cps(session_id), cps(assistant_response));
        let turn = EmitTurn {
            recent_events,
            session_id: &session,
            assistant_response: &reply,
            worktree_root: root.as_ref(),
            client_model: model.as_ref(),
            server_session: server.as_ref(),
            now: &now,
        };
        let conn = self.deps.store.reader.connection();
        let slot = self.slot.clone();
        let latest = |events: &[PyValue], root: Option<&PyStr>| {
            crate::sessions::latest_in_process_session(events, root.map(|r| &r[..])).unwrap_or_else(
                |e| {
                    slot.keep(type_error(&e));
                    None
                },
            )
        };
        let got = emit_hook_attributions(&turn, |id: &PyStr| load(conn, id), recorder, latest);
        let got = got.map_err(|e| match e {
            EmitError::Effect(e) => e,
            EmitError::Scan(e) => type_error(&e),
        });
        let ids = self.raised(got)?;
        ids.iter().map(|i| text(i)).collect()
    }
    fn settle_shown(
        &mut self,
        _: &Lent,
        recorder: &mut StopRecorder,
        state: &mut StateOf<'a>,
        session_id: &str,
        harness: Option<&str>,
        assistant_response: &str,
        sessions: &BTreeSet<String>,
        exclude: &[String],
        prompt_id: Option<&str>,
        client_model: Option<&str>,
        now: &At,
    ) -> Result<Vec<String>, PyException> {
        let (session, reply) = (cps(session_id), cps(assistant_response));
        let (harness, prompt, model) = (opt(harness), opt(prompt_id), opt(client_model));
        let sessions: Vec<PyStr> = sessions.iter().map(|s| cps(s)).collect();
        let exclude: Vec<PyStr> = exclude.iter().map(|s| cps(s)).collect();
        let (mut reads, mut held) = (self.reads(), self.reads());
        let mut bound = state.get().bind(&mut held);
        let got = settle_shown(
            &mut reads,
            recorder,
            &mut bound,
            &Shown {
                session_id: &session,
                assistant_response: &reply,
                sessions: &sessions,
                harness: harness.as_deref(),
                exclude: &exclude,
                prompt_id: prompt.as_deref(),
                client_model: model.as_deref(),
                now: &now.0,
            },
        );
        let pending = bound.take_error();
        let ids = self.settled(got, pending)?;
        ids.iter().map(|i| text(i)).collect()
    }
    fn rule(&self) -> String {
        RULE.to_owned()
    }
    fn turn_audited_fields(
        &mut self,
        report: &MissReport,
        session_id: &str,
        probe_mode: &str,
        assistant_present: bool,
        triggered_from: &str,
        repeat: bool,
        client_model: Option<&str>,
        prompt_id: Option<&str>,
        reply_source: Option<&str>,
        rule: &str,
        settled_count: i64,
    ) -> Result<PyValue, PyException> {
        turn_audited_fields(
            report,
            &cps(session_id),
            &cps(probe_mode),
            assistant_present,
            &cps(triggered_from),
            &TurnAuditedOptions {
                repeat,
                client_model: opt(client_model),
                prompt_id: opt(prompt_id),
                reply_source: opt(reply_source),
                rule: Some(cps(rule)),
                settled_count: Some(PyValue::int(i128::from(settled_count))),
            },
        )
        .map_err(|e| debug("ValueError", &e))
    }
    fn search_miss_fields(
        &mut self,
        report: &MissReport,
        session_id: &str,
        triggered_from: &str,
        client_model: Option<&str>,
        rule: &str,
    ) -> Result<PyValue, PyException> {
        let mut failed = None;
        let mut mint = || {
            crate::store::create::system_ulid().unwrap_or_else(|e| {
                failed = Some(exception("OSError", &e.to_string()));
                String::new()
            })
        };
        let got = search_miss_fields(
            report,
            &cps(session_id),
            &cps(triggered_from),
            None,
            opt(client_model).as_deref(),
            Some(&cps(rule)),
            &mut mint,
        );
        if let Some(e) = failed {
            return Err(e);
        }
        got.map_err(|e| debug("ValueError", &e))
    }
    fn record(
        &mut self,
        recorder: &mut StopRecorder,
        kind: &str,
        fields: PyValue,
    ) -> Result<(), PyException> {
        let PyValue::Dict(pairs) = &fields else {
            return Err(exception("TypeError", "the fields are not a mapping"));
        };
        let got = recorder.try_record(kind, pairs.clone());
        self.raised(got)
    }
    fn report_is_miss(&self, report: &MissReport) -> bool {
        report.is_miss()
    }
    fn segment_started_at(
        &mut self,
        state: &mut StateOf<'a>,
        _: &Lent,
        key: (&str, &str),
        now: &At,
    ) -> Result<At, PyException> {
        let key = Self::key(key.0, key.1);
        let got = state.get().segment(&mut self.reads(), &key, now.0);
        self.raised(got.map(|v| At(v.started_at)).map_err(rebuilt))
    }
    fn events_of_harness_stamped_kinds(
        &mut self,
        _: &Lent,
        since: &At,
    ) -> Result<Vec<PyValue>, PyException> {
        let got = self
            .reads()
            .events_of_kinds(crate::events::HARNESS_STAMPED_KINDS, &since.0);
        self.raised(Ok(got))
    }
    fn harness_joined_sessions(
        &mut self,
        events: &[PyValue],
        session_id: &str,
    ) -> Result<BTreeSet<String>, PyException> {
        let found = crate::sessions::harness_joined_sessions(events, Some(&cps(session_id)))
            .map_err(|e| type_error(&e))?;
        texts(found)
    }
    fn review_unanswered(
        &mut self,
        _: &Lent,
        recorder: &mut StopRecorder,
        state: &mut StateOf<'a>,
        session_id: &str,
        harness: Option<&str>,
        sessions: &BTreeSet<String>,
        since: &At,
        now: &At,
    ) -> Result<(), PyException> {
        let sessions: BTreeSet<PyStr> = sessions.iter().map(|s| cps(s)).collect();
        let (session, harness) = (cps(session_id), opt(harness));
        let conn = self.deps.store.reader.connection();
        let slot = self.slot.clone();
        let find = |root: &PyStr| {
            let mut backward = |visit: &mut dyn FnMut(PyValue) -> std::ops::ControlFlow<()>| {
                event_reads::visit_events_backward(conn, visit)
            };
            match crate::review_chain::find_chain(&mut backward, root) {
                Ok(chain) => (chain.open(), chain.standing_refused),
                Err(e) => {
                    slot.keep(match e {
                        crate::review_chain::ChainError::Read(e) => read_error(&e),
                        crate::review_chain::ChainError::Date(e) => debug("ValueError", &e),
                    });
                    (false, false)
                }
            }
        };
        let (mut reads, mut held) = (self.reads(), self.reads());
        let mut bound = state.get().bind(&mut held);
        let got = review_unanswered(
            &mut reads,
            recorder,
            &mut bound,
            &session,
            &sessions,
            &since.0,
            harness.as_deref(),
            &now.0,
            find,
        );
        let pending = bound.take_error();
        self.settled(got, pending).map(|_| ())
    }
    fn settle_interrupted(&mut self, stop: &Stop<Self>) -> Result<(), PyException> {
        let settings = self.settings();
        let home = self.tools.host.home.clone();
        let account_home = self.live.account_home;
        let mut lookup = |name: &[u32]| account_home(name);
        let mut leaves = TranscriptReads {
            fs: &StdFs,
            flavour: if cfg!(windows) {
                Flavour::Windows
            } else {
                Flavour::Posix
            },
            home: home.as_deref(),
            lookup: &mut lookup,
        };
        let mut expand = |path: &[u32]| leaves.path_of(path);
        let mut turns = |path: &[u8], since: &DateTime| {
            interrupted_turns(
                &FsOpener(&StdFs),
                &Reference {
                    probe: &owner_probe,
                },
                path,
                since,
                NonZeroUsize::new(CHUNK_BYTES).expect("a chunk"),
                WALK_BYTES,
            )
        };
        let excluded: BTreeSet<PyStr> = stop.excluded_scopes.iter().map(|s| cps(s)).collect();
        let session = cps(&stop.session_id);
        let path = opt(stop.transcript_path.as_deref());
        let (server, root) = (
            opt(stop.server_session.as_deref()),
            opt(stop.worktree_root.as_deref()),
        );
        let prompt = opt(stop.prompt_id.as_deref());
        let previous = stop.previous_audit.map(|p| p.0);
        let triggered = cps(crate::hook_stop::TRIGGERED_FROM);
        let this = &*self;
        let mut reads = this.reads();
        let got = this.probing(&settings, &stop.excluded_scopes, |probing| {
            let mut pool =
                |r: &mut Reads<'_>, q: &[u32], _: &BTreeSet<PyStr>, _: &AdmissionHandle| {
                    probing.pool(r, q, &stop.now.0)
                };
            let mut run = |c: ProbeCall<'_, Memory, Stats<'_>, AdmissionHandle>| probing.probe(c);
            let mut prober = Prober {
                resolve_pool: &mut pool,
                probe: &mut run,
            };
            let mut host = TranscriptHost {
                expanduser: &mut expand,
                fs: &StdFs,
                turns: &mut turns,
            };
            settle_interrupted(
                &mut reads,
                &settings,
                &mut prober,
                &mut host,
                &Interrupted {
                    session_id: &session,
                    transcript_path: path.as_deref(),
                    admission: &stop.admission,
                    excluded_scopes: &excluded,
                    recent: &stop.recent,
                    server_session: server.as_deref(),
                    worktree_root: root.as_deref(),
                    now: &stop.now.0,
                    previous_audit: previous.as_ref(),
                    triggered_from: &triggered,
                    exclude_prompt_id: prompt.as_deref(),
                },
                |spec| this.recorder(spec),
            )
            .map(|_| ())
            .map_err(fault)
        });
        this.raised(got)
    }
    fn is_exception(&self, error: &PyException) -> bool {
        !BASE_ONLY.contains(&error.class.as_str())
    }
    fn error_parts(&self, error: &PyException) -> (String, String) {
        (error.class.clone(), crate::json::utf8_text(&error.message))
    }
    fn log_warning(&mut self, message: &str) {
        (self.log)(LOGGER, &cps(message));
    }
}

/// `hook.audit_transcript(...)` as the Stop route calls it, on the
/// worker's store, with the daemon's recall state: None where there is
/// nothing to audit, else `run_audit`'s report.
pub fn audit_transcript_in(
    tools: &LiveTools,
    heard: &Heard,
    live: &AuditLive<'_>,
    log: HookLog<'_>,
    args: &AuditArgs,
) -> Result<Option<PyValue>, PyException> {
    let home = tools.host.home.clone();
    let front = Front {
        transcript_path: &args.transcript_path,
        prompt_id: args.prompt_id.as_deref(),
        assistant_message: args.assistant_message.as_deref(),
        home: home.as_deref(),
        lookup: live.account_home,
        probe: &owner_probe,
    };
    let Some(turn) = audit_front(&FsOpener(&StdFs), &front)? else {
        return Ok(None);
    };
    let strict = |t: Option<&PyStr>| t.map(|t| text(t)).transpose();
    let user_message = strict(turn.turn.prompt.as_ref())?;
    let assistant_response = strict(turn.assistant.as_ref())?;
    let session_id = text(&args.session_id)?;
    let client_model = strict(turn.turn.model.as_ref())?;
    let harness = strict(args.harness.as_ref())?;
    let prompt_id = strict(args.prompt_id.as_ref())?;
    let transcript_path = Some(text(&turn.path)?);
    let answer = tools.with_deps(|deps, published| {
        let input = AuditInput::<LiveStop<'_>> {
            user_message,
            assistant_response,
            session_id,
            client_model,
            config: Some(Lent),
            dry_run: args.dry_run,
            store: Some(Lent),
            cwd: args.cwd.as_deref().map(posix_path_text),
            harness,
            prompt_id,
            reply_source: turn.reply_source.map(str::to_owned),
            transcript_path,
            state: Some(StateOf::Daemon(live.state)),
            posted: Some(args.posted.clone()),
        };
        let mut side = LiveStop::new(tools, deps, heard, live, log, published);
        Ok(run_audit(&mut side, &mut Settlement, input))
    });
    answer
        .map_err(|f| exception("OperationalError", &format!("{f:?}")))?
        .map(Some)
}
