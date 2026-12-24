//! `recall.session_brief` past `_caller_resolution` (`recall.py`
//! 800-1048): `_brief_lead_lines` with `recall_admission`'s
//! `first_output_lines`, `standing_line` and `held_line` (279-312),
//! `_open_brief_segment`, `_segment_compaction`, `_record_segment_opened`,
//! `_lead_brief`, `_record_brief`'s row, `_delivery_membership`
//! (`recall_admission.py` 107-123) and `_brief_in_segment` up to the
//! probe of the caller's project.
//!
//! The decisions are [`brief_past_resolution`] over a [`BriefHost`]: the
//! lead lines, the segment's opening (`confirm_compaction`,
//! `_marker_near`, `RecallState.open_segment`, `settle_unused`), the
//! configuration, the caller's worktree root, the store's count, the
//! SESSION_BRIEF admission, the ids, the recorder, the state's note, the
//! brief of a caller in a project (a later unit: the probe,
//! `_select_brief`, `_print_brief`) and the orphan notice. The daemon's
//! host is [`LiveBrief`], over the worker's store and the tools.

use std::collections::BTreeSet;
use std::rc::Rc;

use crate::admission::admitted_nothing;
use crate::datetime::DateTime;
use crate::fsdata::{Flavour, StdFs};
use crate::identity::Published;
use crate::live::host::LiveModel;
use crate::live::store::LiveRecorder;
use crate::live::{Call, Deps, LiveTools};
use crate::membership::caller::Machine;
use crate::origin_capture::std_getcwd;
use crate::pyvalue::{PyStr, PyValue};
use crate::recall::choose::HookResult;
use crate::recall::compact::TranscriptLeaves;
use crate::recall::compact::{confirm_compaction, CompactError, Compaction, Effects};
use crate::recall::turn::{Admitted, BRIEF_SURFACE};
use crate::recall_brief::orphan::{orphan_notice, NoticeHost};
use crate::recall_brief::transcript_reads::TranscriptReads;
use crate::recall_hook::{admission_for, not_bound};
use crate::recall_prompt::PyException;
use crate::recall_settle::{
    settle_unused, Key, LoadFailure, Recorder, RecorderSpec, SegmentView, Sessions, SettleError,
    SettleState, SettleStore, RULE,
};
use crate::recall_state::{RebuildError, RecallState, SessionEvents, Subagent, SURFACE_BRIEF};
use crate::recall_state::{STATE_IDLE_SECONDS, STATE_MAX_SESSIONS};
use crate::standing::{self, backlog_line, held_line as held_text, StandingStore};
use crate::store::caller::{Resolution, Surface, NO_RESOLUTION};
use crate::store::event_reads::{self, EventReadError, Read};
use crate::unicode::cps;
use crate::verify_candidates::scan::UserHome;

/// `_NO_BRIEF_SOURCES`: no brief after a resume or a compaction.
pub const NO_BRIEF_SOURCES: [&str; 2] = ["resume", "compact"];
/// `_SESSION_SOURCES`: anything else reads as a startup.
pub const SESSION_SOURCES: [&str; 4] = ["startup", "resume", "compact", "clear"];
/// `_NEW_SEGMENT_SOURCES`.
pub const NEW_SEGMENT_SOURCES: [&str; 2] = ["compact", "clear"];
/// The `triggered_from` of every row the brief records.
pub const TRIGGERED_FROM: &str = "session_hook";
/// The step the brief of a caller in a project is cut at.
pub const PROJECT_BRIEF: &str = "recall.session_brief past the probe (recall._select_brief)";

/// A row's fields, in keyword order.
pub type Fields = Vec<(PyValue, PyValue)>;

/// The brief's SessionStart, as `session_brief` holds it past the
/// resolution.
#[derive(Clone, Debug, PartialEq)]
pub struct Start<'a> {
    pub key: Key,
    pub opened_by: &'static str,
    pub agent: Option<Subagent>,
    pub transcript_path: Option<&'a [u32]>,
    pub now: DateTime,
}

/// The machine the brief past the resolution reads.
pub trait BriefHost {
    /// `_brief_lead_lines(store, resolution)`.
    fn lead_lines(&mut self, resolution: Option<&Resolution>) -> Result<Vec<PyStr>, PyException>;
    /// `_open_brief_segment(...)`: the segment and whether it opened.
    fn open_segment(&mut self, start: &Start<'_>) -> Result<(SegmentView, bool), PyException>;
    /// `cfg.behavior.session_brief`.
    fn session_brief_on(&self) -> bool;
    /// `cfg.telemetry.enabled`.
    fn telemetry(&self) -> bool;
    /// `origin.capture_caller(cwd).worktree_root`.
    fn caller_root(&mut self) -> Result<Option<PyStr>, PyException>;
    /// `store.count_memories()`.
    fn count_memories(&mut self) -> Result<i64, PyException>;
    /// `admission_for(SESSION_BRIEF, store, resolution)`.
    fn admission(&mut self, resolution: Option<&Resolution>) -> Result<Admitted, PyException>;
    /// `generate_ulid()`.
    fn ulid(&mut self) -> Result<PyStr, PyException>;
    /// `Recorder(store=, session_id=, enabled=, worktree_root=,
    /// triggered_from="session_hook").record(kind, **fields)`.
    fn record(
        &mut self,
        spec: &RecorderSpec<'_>,
        kind: &str,
        fields: Fields,
    ) -> Result<(), PyException>;
    /// `identity.bind_transcript(session_id=key[1], model=None,
    /// client=key[0])`: the caller the rows recorded after it carry.
    fn bind_transcript(&mut self, key: &Key);
    /// `state.note_shown(key, [], delivery=False, now=, surface="brief",
    /// event_id=)`.
    fn note_shown(&mut self, key: &Key, now: DateTime, event_id: &[u32]);
    /// The brief of a caller in a project, from the probe on.
    fn project_brief(
        &mut self,
        start: &Start<'_>,
        resolution: Option<&Resolution>,
    ) -> Result<HookResult, PyException>;
    /// `orphan_notice(store)`.
    fn orphan_notice(&mut self) -> Result<PyStr, PyException>;
}

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn text(t: &[u32]) -> PyValue {
    PyValue::Str(t.to_vec())
}

/// `HookResult.empty("session_brief")`.
pub fn empty() -> HookResult {
    HookResult::new(Vec::new(), BRIEF_SURFACE, Vec::new(), 0, None, None)
}

/// `source if source in _SESSION_SOURCES else "startup"`.
pub fn opened_by(source: Option<&[u32]>) -> &'static str {
    SESSION_SOURCES
        .into_iter()
        .find(|s| source == Some(&cps(s)[..]))
        .unwrap_or("startup")
}

/// `_segment_compaction(opened_by, opened, view, agent)`.
pub fn segment_compaction(
    opened_by: &str,
    opened: bool,
    view: &SegmentView,
    agent: Option<&Subagent>,
) -> Fields {
    let mut out = Fields::new();
    if opened_by == "compact" {
        out.push(match (opened, &view.marker) {
            (true, m) => (s("marker"), m.as_deref().map_or(PyValue::None, text)),
            (false, _) => (s("marker_absent"), PyValue::Bool(true)),
        });
    }
    for (k, v) in agent.map(Subagent::fields).unwrap_or_default() {
        out.push((PyValue::Str(k), PyValue::Str(v)));
    }
    out
}

/// `_delivery_membership(resolution, admission)`.
pub fn delivery_membership(resolution: Option<&Resolution>, admitted: &Admitted) -> Fields {
    let rule = match (&admitted.nothing, resolution) {
        (Some(nothing), _) => text(nothing),
        (None, Some(r)) => text(&r.rule),
        (None, None) => s(NO_RESOLUTION),
    };
    let checkout = resolution
        .and_then(|r| r.checkout.as_deref())
        .map_or(PyValue::None, text);
    vec![(s("checkout"), checkout), (s("membership_rule"), rule)]
}

fn spec<'a>(start: &'a Start<'_>, telemetry: bool, root: Option<&'a [u32]>) -> RecorderSpec<'a> {
    RecorderSpec {
        session_id: &start.key.1,
        enabled: telemetry,
        worktree_root: root,
        triggered_from: &[],
    }
}

/// `_brief_in_segment(...)` up to the probe; the brief of a caller in a
/// project is the host's.
fn brief_in_segment<H: BriefHost + ?Sized>(
    host: &mut H,
    start: &Start<'_>,
    view: &SegmentView,
    compaction: &Fields,
    resolution: Option<&Resolution>,
) -> Result<HookResult, PyException> {
    if NO_BRIEF_SOURCES.contains(&start.opened_by) || !host.session_brief_on() {
        return Ok(empty());
    }
    let root = host.caller_root()?;
    if host.count_memories()? == 0 {
        return Ok(empty());
    }
    let admitted = host.admission(resolution)?;
    let membership = delivery_membership(resolution, &admitted);
    let event_id = host.ulid()?;
    let Some(nothing) = &admitted.nothing else {
        if !admitted.in_project {
            return Ok(empty());
        }
        return host.project_brief(start, resolution);
    };
    let (harness, session) = &start.key;
    let mut fields = vec![
        (s("event_id"), text(&event_id)),
        (s("session_id"), text(session)),
        (s("harness"), text(harness)),
        (s("source"), s(start.opened_by)),
        (s("segment"), view.segment.clone()),
        (s("ids"), PyValue::List(Vec::new())),
        (s("chars"), PyValue::int(0)),
        (s("omitted"), PyValue::List(Vec::new())),
        (
            s("membership"),
            PyValue::Str(cps(&admitted_nothing(
                &crate::unicode::to_string(nothing).unwrap_or_default(),
            ))),
        ),
        (s("rc3_admitted"), PyValue::List(Vec::new())),
    ];
    fields.extend(membership);
    fields.push((s("rule"), s(RULE)));
    fields.extend(compaction.iter().cloned());
    if let Some(t) = start.transcript_path.filter(|t| !t.is_empty()) {
        fields.push((s("transcript_path"), text(t)));
    }
    let telemetry = host.telemetry();
    host.bind_transcript(&start.key);
    host.record(
        &spec(start, telemetry, root.as_deref()),
        "session_brief",
        fields,
    )?;
    host.note_shown(&start.key, start.now, &event_id);
    Ok(HookResult::new(
        Vec::new(),
        BRIEF_SURFACE,
        Vec::new(),
        0,
        Some(event_id),
        None,
    ))
}

/// `_lead_brief(result, lines, store, resolution)`.
fn lead_brief<H: BriefHost + ?Sized>(
    host: &mut H,
    result: HookResult,
    lines: &[PyStr],
    resolution: Option<&Resolution>,
) -> Result<HookResult, PyException> {
    let newline = u32::from(b'\n');
    let before = |lead: &[u32], stdout: &[u32]| -> PyStr {
        if stdout.is_empty() {
            return lead.to_vec();
        }
        [lead, &[newline], stdout].concat()
    };
    let mut stdout = result.stdout.clone();
    let lead = lines.join(&newline);
    if !lead.is_empty() {
        stdout = before(&lead, &stdout);
    }
    let notice = host.orphan_notice()?;
    if !notice.is_empty() {
        stdout = before(&notice, &stdout);
    }
    let mut membership = result.membership.clone();
    if resolution.is_some_and(|r| r.remint_token) {
        membership = Some(PyValue::Dict(vec![(s("remint"), PyValue::Bool(true))]));
    }
    if stdout == result.stdout {
        return Ok(HookResult {
            membership,
            ..result
        });
    }
    let chars = stdout.len();
    Ok(HookResult::new(
        stdout,
        BRIEF_SURFACE,
        result.ids,
        chars,
        result.event_id,
        membership,
    ))
}

/// `session_brief` from `lines = _brief_lead_lines(...)` to its return.
pub fn brief_past_resolution<H: BriefHost + ?Sized>(
    host: &mut H,
    start: &Start<'_>,
    resolution: Option<&Resolution>,
) -> Result<HookResult, PyException> {
    let lines = host.lead_lines(resolution)?;
    let (view, opened) = host.open_segment(start)?;
    let compaction = segment_compaction(start.opened_by, opened, &view, start.agent.as_ref());
    let result = brief_in_segment(host, start, &view, &compaction, resolution)?;
    if result.event_id.is_none() && NEW_SEGMENT_SOURCES.contains(&start.opened_by) {
        let root = host.caller_root()?;
        let (harness, session) = &start.key;
        let mut fields = vec![
            (s("session_id"), text(session)),
            (s("harness"), text(harness)),
            (s("source"), s(start.opened_by)),
            (s("segment"), view.segment.clone()),
            (s("rule"), s(RULE)),
        ];
        fields.extend(compaction);
        let telemetry = host.telemetry();
        host.record(
            &spec(start, telemetry, root.as_deref()),
            "segment_opened",
            fields,
        )?;
    }
    lead_brief(host, result, &lines, resolution)
}

// -- the daemon's host --------------------------------------------------------

fn raised(class: &str, message: &str) -> PyException {
    PyException {
        class: class.to_owned(),
        message: cps(message),
    }
}

fn read_raised(e: &EventReadError) -> PyException {
    raised(&e.class(), &format!("{e:?}"))
}

/// The worker's store as the brief's segment reads it: the event log.
pub struct LogReads<'a>(pub &'a Deps);

impl LogReads<'_> {
    fn read(&self, read: impl FnOnce(&rusqlite::Connection) -> Read<PyValue>) -> Read<PyValue> {
        self.0.store.binding.with_connection(read)
    }
}

fn names(kinds: &[&str]) -> Vec<PyStr> {
    kinds.iter().map(|k| cps(k)).collect()
}

impl SessionEvents for LogReads<'_> {
    type Error = PyException;
    fn session_events_of_kinds(
        &mut self,
        session_id: &[u32],
        kinds: &[&str],
    ) -> (Vec<PyValue>, Option<PyException>) {
        let got = self.read(|c| event_reads::session_events_of_kinds(c, session_id, &names(kinds)));
        (got.items, got.error.as_ref().map(read_raised))
    }
}

impl SettleStore for LogReads<'_> {
    fn events_of_kinds(&mut self, kinds: &[&str], since: &DateTime) -> Vec<PyValue> {
        self.read(|c| event_reads::events_of_kinds(c, &names(kinds), since, None, &|_| None))
            .items
    }
    fn events_since(&mut self, since: &DateTime) -> Vec<PyValue> {
        self.read(|c| event_reads::events_since(c, since, &|_| None))
            .items
    }
    fn load_one(&mut self, id: &[u32]) -> Result<PyStr, LoadFailure> {
        let got = self
            .0
            .store
            .binding
            .with_connection(|c| crate::store::record_reads::load_one(c, id));
        got.map(|m| m.fields.body)
            .map_err(|_| LoadFailure::NotFound)
    }
}

/// `sessions.joined_sessions` over the events given.
pub struct Joins;

impl Sessions for Joins {
    fn joined_sessions(
        &mut self,
        events: &[PyValue],
        harness_session: &[u32],
        worktree_root: Option<&[u32]>,
    ) -> BTreeSet<PyStr> {
        crate::sessions::joined_sessions(events, Some(harness_session), worktree_root)
            .unwrap_or_default()
    }
}

/// The state `settle_unused` reads at a SessionStart: its closed segment.
struct Closed<'a>(&'a RecallState);

impl SettleState for Closed<'_> {
    fn segment(&mut self, _: &Key, _: &DateTime) -> Result<SegmentView, SettleError> {
        Err(SettleError::State)
    }
    fn take_closed(&mut self, key: &Key) -> Option<SegmentView> {
        self.0.take_closed(key)
    }
    fn note_settled(&mut self, _: &Key, _: &[PyStr], _: &DateTime) {}
    fn note_review_roots(&mut self, _: &Key, _: &[PyStr], _: &DateTime) {}
}

/// `events.Recorder(...)` over the tools' recorder bound to the worker's
/// store: the session, the telemetry switch, the worktree root and
/// `triggered_from` of `spec`; the first raise kept and nothing written
/// after it.
pub struct HookLog {
    recorder: LiveRecorder,
    triggered_from: PyStr,
    failed: Option<PyException>,
}

impl HookLog {
    pub fn new(base: &LiveRecorder, spec: &RecorderSpec<'_>, published: &Rc<Published>) -> Self {
        let mut recorder = base.clone();
        recorder.published = Rc::clone(published);
        recorder.session_id = spec.session_id.to_vec();
        recorder.enabled = spec.enabled;
        recorder.worktree_root = spec.worktree_root.map(<[u32]>::to_vec);
        HookLog {
            recorder,
            triggered_from: spec.triggered_from.to_vec(),
            failed: None,
        }
    }
}

impl Recorder for HookLog {
    fn record(&mut self, kind: &str, fields: Fields) {
        let _ = self.try_record(kind, fields);
    }
    fn try_record(&mut self, kind: &str, mut fields: Fields) -> Result<(), PyException> {
        if let Some(first) = &self.failed {
            return Err(first.clone());
        }
        let key = s("triggered_from");
        if !self.triggered_from.is_empty() && !fields.iter().any(|(k, _)| *k == key) {
            fields.push((key, text(&self.triggered_from)));
        }
        let got = self
            .recorder
            .with_log(|log| log.record(kind, fields))
            .map_err(|e| e.exception);
        if let Err(e) = &got {
            self.failed = Some(e.clone());
        }
        got
    }
}

#[cfg(unix)]
fn account_home(name: &[u32]) -> UserHome {
    let Some(text) = crate::unicode::to_string(name) else {
        return UserHome::Refused;
    };
    match bettermemory_sys::account_home(Some(text.as_bytes())) {
        Ok(Some(home)) => UserHome::Found(crate::fsutil::fsdecode(home.as_os_str())),
        Ok(None) => UserHome::Unknown,
        Err(_) => UserHome::Refused,
    }
}

#[cfg(not(unix))]
fn account_home(_: &[u32]) -> UserHome {
    UserHome::Unknown
}

#[cfg(unix)]
fn own_home() -> Option<PyStr> {
    match bettermemory_sys::account_home(None) {
        Ok(Some(home)) => Some(crate::fsutil::fsdecode(home.as_os_str())),
        _ => None,
    }
}

#[cfg(not(unix))]
fn own_home() -> Option<PyStr> {
    None
}

/// The daemon's brief host: the tools, the worker's store, the request's
/// cwd and the daemon's `RecallState`.
pub struct LiveBrief<'a> {
    pub tools: &'a LiveTools,
    pub deps: &'a Deps,
    pub state: &'a RecallState,
    pub cwd: Option<&'a [u32]>,
    /// The caller published on the request, `bind_transcript`'s once bound.
    pub published: Rc<Published>,
}

impl LiveBrief<'_> {
    fn call(&self) -> Call<'_> {
        Call {
            deps: self.deps,
            tools: self.tools,
            published: &self.published,
        }
    }

    fn model(&self) -> Result<LiveModel, PyException> {
        self.tools
            .host
            .reading_model(self.deps.store.binding.clone())
            .map_err(|e| raised("OSError", &format!("{e:?}")))
    }

    fn standing_line(&self, resolution: &Resolution) -> Result<PyStr, PyException> {
        let mut admission = admission_for(
            self.tools,
            self.deps,
            Surface::SearchAutoScope,
            Some(resolution),
        );
        let waiting = self
            .call()
            .standing(|reads, _| standing::backlog(reads, &mut admission))
            .map_err(failure)?;
        Ok(cps(&backlog_line(waiting.count() as i128)))
    }

    fn held_line(&self, resolution: &Resolution) -> Result<PyStr, PyException> {
        let held = self
            .call()
            .standing(|reads, tau| standing::held_ids(reads, None, tau))
            .map_err(failure)?;
        if held.is_empty() {
            return Ok(Vec::new());
        }
        let mut held: Vec<String> = held.into_iter().collect();
        held.sort();
        let admission = admission_for(
            self.tools,
            self.deps,
            Surface::SearchAutoScope,
            Some(resolution),
        );
        admission.try_prime(&held).map_err(handle)?;
        let rows = self
            .call()
            .standing(|reads, _| Ok(reads.standing_rows(Some(&held))))
            .map_err(failure)?;
        let mut ids = Vec::new();
        for row in rows {
            if admission.try_admits_id(&row.id).map_err(handle)? {
                ids.push(cps(&row.id));
            }
        }
        Ok(held_text(&ids))
    }

    fn capture_root(&self, cwd: Option<&[u32]>) -> Result<Option<PyStr>, PyException> {
        let origin = self.tools.host.capture_caller(cwd, &self.published)?;
        Ok(origin.origin.worktree_root)
    }
}

fn failure(f: crate::tool_handlers::Failure) -> PyException {
    raised("OperationalError", &format!("{f:?}"))
}

fn handle(e: crate::admission_handle::HandleError) -> PyException {
    raised("OperationalError", &format!("{e:?}"))
}

fn compact_raised(e: CompactError<PyException>) -> PyException {
    match e {
        CompactError::State(RebuildError::Read(e)) | CompactError::Raised(e) => e,
        CompactError::State(RebuildError::Raised(e)) => raised(e.name(), ""),
        CompactError::Settle(e) => settle_raised(e),
        CompactError::TypeError => raised("TypeError", ""),
    }
}

fn settle_raised(e: SettleError) -> PyException {
    raised(&format!("{e:?}"), "")
}

impl BriefHost for LiveBrief<'_> {
    fn lead_lines(&mut self, resolution: Option<&Resolution>) -> Result<Vec<PyStr>, PyException> {
        let Some(resolution) = resolution else {
            return Ok(Vec::new());
        };
        let model = self.model()?;
        let machine = &model.machine;
        let mut lines = model
            .model
            .borrow_mut()
            .first_output(resolution, &|view| {
                Machine::<crate::store::write::WriteError>::file(machine, view)
            })
            .map_err(|e| raised("OperationalError", &format!("{e:?}")))?;
        if !standing::asking(crate::live::standing::tau_set()) {
            return Ok(lines);
        }
        for line in [self.standing_line(resolution)?, self.held_line(resolution)?] {
            if !line.is_empty() {
                lines.push(line);
            }
        }
        Ok(lines)
    }

    fn open_segment(&mut self, start: &Start<'_>) -> Result<(SegmentView, bool), PyException> {
        let home = self.tools.host.home.clone();
        let mut lookup = |name: &[u32]| account_home(name);
        let mut leaves = TranscriptReads {
            fs: &StdFs,
            flavour: Flavour::host(),
            home: home.as_deref(),
            lookup: &mut lookup,
        };
        let scoped;
        let (state, marker_path) = match &start.agent {
            Some(agent) => {
                scoped = RecallState::new(
                    STATE_MAX_SESSIONS,
                    STATE_IDLE_SECONDS,
                    Some(agent.agent_id.clone()),
                );
                let path = leaves.subagent_transcript(start.transcript_path, &agent.agent_id)?;
                (&scoped, path)
            }
            None => (self.state, start.transcript_path.map(<[u32]>::to_vec)),
        };
        let telemetry = self.telemetry();
        let mut store = LogReads(self.deps);
        let triggered = cps(TRIGGERED_FROM);
        let (base, published) = (&self.deps.recorder, &self.published);
        let mut make = |spec: &RecorderSpec<'_>| HookLog::new(base, spec, published);
        {
            let this = &*self;
            let mut capture = |cwd: Option<&[u32]>| this.capture_root(cwd);
            let mut fx = Effects {
                leaves: &mut leaves,
                capture: &mut capture,
                make_recorder: &mut make,
            };
            let compaction = Compaction {
                key: &start.key,
                transcript_path: marker_path.as_deref(),
                telemetry,
                triggered_from: &triggered,
                now: start.now,
                origin: None,
                cwd: self.cwd,
                agent: start.agent.as_ref(),
            };
            confirm_compaction(&mut store, &mut Joins, state, &mut fx, &compaction)
                .map_err(compact_raised)?;
        }
        let marker = match start.opened_by {
            "compact" => leaves.marker_near(marker_path.as_deref(), &start.now)?,
            _ => None,
        };
        let (view, opened) = state
            .open_segment(
                &mut store,
                &start.key,
                &cps(start.opened_by),
                start.now,
                marker.as_ref(),
            )
            .map_err(|e| compact_raised(CompactError::State(e)))?;
        if opened && start.agent.is_none() {
            let root = self.capture_root(self.cwd)?;
            settle_unused(
                &mut store,
                &mut Closed(state),
                &mut Joins,
                &start.key,
                &start.now,
                root.as_deref(),
                &triggered,
                telemetry,
                |spec| HookLog::new(base, spec, published),
            )
            .map_err(settle_raised)?;
        }
        Ok((view, opened))
    }

    fn session_brief_on(&self) -> bool {
        self.tools.config.get("behavior", "session_brief").as_bool()
    }

    fn telemetry(&self) -> bool {
        self.tools.config.get("telemetry", "enabled").as_bool()
    }

    fn caller_root(&mut self) -> Result<Option<PyStr>, PyException> {
        self.capture_root(self.cwd)
    }

    fn count_memories(&mut self) -> Result<i64, PyException> {
        self.deps
            .store
            .binding
            .with_connection(crate::store::record_reads::count_memories)
            .map_err(|e| raised("OperationalError", &format!("{e:?}")))
    }

    fn admission(&mut self, resolution: Option<&Resolution>) -> Result<Admitted, PyException> {
        let handle = admission_for(self.tools, self.deps, Surface::SessionBrief, resolution);
        Ok(Admitted {
            nothing: handle.nothing(),
            in_project: handle.in_project(),
        })
    }

    fn ulid(&mut self) -> Result<PyStr, PyException> {
        crate::store::create::system_ulid()
            .map(|u| cps(&u))
            .map_err(|e| raised("OSError", &e.to_string()))
    }

    fn record(
        &mut self,
        spec: &RecorderSpec<'_>,
        kind: &str,
        fields: Fields,
    ) -> Result<(), PyException> {
        let triggered = cps(TRIGGERED_FROM);
        let spec = RecorderSpec {
            triggered_from: &triggered,
            ..*spec
        };
        HookLog::new(&self.deps.recorder, &spec, &self.published).try_record(kind, fields)
    }

    fn bind_transcript(&mut self, key: &Key) {
        let mut published = (*self.published).clone();
        let env = &self.tools.host.env;
        published.bind_transcript(
            Some(&key.1),
            None,
            Some(&key.0),
            &mut |name| env.get(name),
            &mut std_getcwd,
        );
        self.published = Rc::new(published);
    }

    fn note_shown(&mut self, key: &Key, now: DateTime, event_id: &[u32]) {
        let surface = cps(SURFACE_BRIEF);
        self.state
            .note_shown(key, &[], false, now, Some(&surface), Some(event_id));
    }

    fn project_brief(
        &mut self,
        _: &Start<'_>,
        _: Option<&Resolution>,
    ) -> Result<HookResult, PyException> {
        Err(not_bound(PROJECT_BRIEF))
    }

    fn orphan_notice(&mut self) -> Result<PyStr, PyException> {
        let cwd = std::env::current_dir()
            .map(|d| d.into_os_string().into_encoded_bytes())
            .unwrap_or_default();
        let home = self.tools.host.home.clone();
        let mut own = own_home;
        let mut host = NoticeHost {
            fs: &StdFs,
            flavour: Flavour::host(),
            cwd: &cwd,
            home: home.as_deref(),
            own_home: &mut own,
        };
        let path = self.deps.store.reader.path().to_path_buf();
        self.deps
            .store
            .binding
            .with_connection(|c| orphan_notice(c, &path, &mut host))
            .map_err(|e| match e {
                crate::recall_brief::orphan::OrphanError::Raised(e) => e,
                crate::recall_brief::orphan::OrphanError::Store(e) => {
                    raised("OperationalError", &format!("{e:?}"))
                }
            })
    }
}
