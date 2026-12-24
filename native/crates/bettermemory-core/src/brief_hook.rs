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

use std::collections::{BTreeSet, HashSet};
use std::num::NonZeroUsize;
use std::rc::Rc;

use crate::admission::admitted_nothing;
use crate::brief_select::{
    brief_layout, select_brief, suppressed_payload, BriefSelection, LiveSelect, Trust,
    BRIEF_PROBE_CHARS,
};
use crate::datetime::DateTime;
use crate::event_redact::redact_query;
use crate::fsdata::{Flavour, StdFs};
use crate::identity::Published;
use crate::live::host::LiveModel;
use crate::live::store::LiveRecorder;
use crate::live::{Call, Deps, LiveTools};
use crate::membership::caller::Machine;
use crate::membership::MembershipStore;
use crate::origin_capture::std_getcwd;
use crate::origin_model::CapturedOrigin;
use crate::owner_probe::probe;
use crate::owner_prompt::Reference;
use crate::pyvalue::{PyStr, PyValue};
use crate::recall::choose::HookResult;
use crate::recall::compact::TranscriptLeaves;
use crate::recall::compact::{confirm_compaction, CompactError, Compaction, Effects};
use crate::recall::render::disputed_marks;
use crate::recall::turn::{Admitted, BRIEF_SURFACE};
use crate::recall_brief::orphan::{orphan_notice, NoticeHost};
use crate::recall_brief::transcript_reads::TranscriptReads;
use crate::recall_hook::prompt::{rc3_admitted, search_settings};
use crate::recall_hook::{admission_for, not_bound};
use crate::recall_prompt::PyException;
use crate::recall_settle::interrupted::host_bytes;
use crate::recall_settle::{
    settle_unused, Key, LoadFailure, Recorder, RecorderSpec, SegmentView, Sessions, SettleError,
    SettleState, SettleStore, RULE,
};
use crate::recall_state::{RebuildError, RecallState, SessionEvents, Subagent, SURFACE_BRIEF};
use crate::recall_state::{STATE_IDLE_SECONDS, STATE_MAX_SESSIONS};
use crate::records::Memory;
use crate::rules::RuleView;
use crate::standing::{self, backlog_line, held_line as held_text, StandingStore};
use crate::store::caller;
use crate::store::caller::{Resolution, Surface, NO_RESOLUTION};
use crate::store::event_reads::{self, EventReadError, Read};
use crate::store::pool::PoolReader;
use crate::store_bind::{Marks as StandingMarks, StandingReads, StoreMarks};
use crate::transcript::reverse::FsOpener;
use crate::transcript::{owner_words, CHUNK_BYTES, WALK_BYTES};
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
    /// `orphan_notice(store)`.
    fn orphan_notice(&mut self) -> Result<PyStr, PyException>;
    /// `owner_words(Path(transcript_path).expanduser(),
    /// chars=BRIEF_PROBE_CHARS)`.
    fn owner_words(&mut self, _transcript_path: &[u32]) -> Result<PyStr, PyException> {
        Err(not_bound(PROJECT_BRIEF))
    }
    /// `_select_brief(store, admission=, probe=, cfg=, now=)` under the
    /// SESSION_BRIEF admission of `resolution`.
    fn select_brief(
        &mut self,
        _probe: &[u32],
        _resolution: Option<&Resolution>,
        _now: &DateTime,
    ) -> Result<BriefSelection, PyException> {
        Err(not_bound(PROJECT_BRIEF))
    }
    /// `store.record_membership("recall_suppressed", payload,
    /// session=session)`.
    fn record_suppressed(
        &mut self,
        _session: &[u32],
        _payload: PyValue,
    ) -> Result<(), PyException> {
        Err(not_bound(PROJECT_BRIEF))
    }
    /// `store.pending_conflict_pairs()`.
    fn pending_conflict_pairs(&mut self) -> Result<Vec<(PyStr, PyStr, PyStr)>, PyException> {
        Err(not_bound(PROJECT_BRIEF))
    }
    /// `state.claim_brief(key, standing, work, now=, event_id=)` on the
    /// scope's state.
    fn claim_brief(
        &mut self,
        _key: &Key,
        _standing: &[PyStr],
        _work: &[PyStr],
        _now: DateTime,
        _event_id: &[u32],
    ) -> Result<(Vec<PyStr>, Vec<PyStr>, PyValue), PyException> {
        Err(not_bound(PROJECT_BRIEF))
    }
    /// `state.forget(key)` on the scope's state.
    fn forget(&mut self, _key: &Key) {}
    /// `_rc3_admitted(memories, caller, project_only=True)` for the
    /// caller `caller_root` captured.
    fn rc3_admitted(&mut self, _memories: &[Memory]) -> Result<Vec<PyStr>, PyException> {
        Err(not_bound(PROJECT_BRIEF))
    }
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
    let row = Row {
        start,
        event_id: &event_id,
        membership,
        compaction,
        root: root.as_deref(),
    };
    let Some(nothing) = &admitted.nothing else {
        if !admitted.in_project {
            return Ok(empty());
        }
        return project_brief(host, &row, &view.shown, resolution);
    };
    let membership = PyValue::Str(cps(&admitted_nothing(
        &crate::unicode::to_string(nothing).unwrap_or_default(),
    )));
    let extra = vec![
        (s("omitted"), PyValue::List(Vec::new())),
        (s("membership"), membership),
        (s("rc3_admitted"), PyValue::List(Vec::new())),
    ];
    record_brief(host, &row, view.segment.clone(), &[], 0, extra)?;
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

/// What `_record_brief`'s partial holds for the segment.
struct Row<'r, 's> {
    start: &'r Start<'s>,
    event_id: &'r [u32],
    membership: Fields,
    compaction: &'r Fields,
    root: Option<&'r [u32]>,
}

fn strs(ids: &[PyStr]) -> PyValue {
    PyValue::List(ids.iter().map(|i| text(i)).collect())
}

/// `_record_brief(ids, chars=, extra=, event_id=, segment=, ...)`.
fn record_brief<H: BriefHost + ?Sized>(
    host: &mut H,
    row: &Row<'_, '_>,
    segment: PyValue,
    ids: &[PyStr],
    chars: usize,
    extra: Fields,
) -> Result<(), PyException> {
    let start = row.start;
    host.bind_transcript(&start.key);
    let (harness, session) = &start.key;
    let mut fields = vec![
        (s("event_id"), text(row.event_id)),
        (s("session_id"), text(session)),
        (s("harness"), text(harness)),
        (s("source"), s(start.opened_by)),
        (s("segment"), segment),
        (s("ids"), strs(ids)),
        (s("chars"), PyValue::int(chars as i128)),
    ];
    fields.extend(extra);
    fields.extend(row.membership.iter().cloned());
    fields.push((s("rule"), s(RULE)));
    fields.extend(row.compaction.iter().cloned());
    if let Some(t) = start.transcript_path.filter(|t| !t.is_empty()) {
        fields.push((s("transcript_path"), text(t)));
    }
    let telemetry = host.telemetry();
    host.record(&spec(start, telemetry, row.root), "session_brief", fields)
}

/// `_brief_in_segment` from the probe on, with `_note_brief_suppressed`.
fn project_brief<H: BriefHost + ?Sized>(
    host: &mut H,
    row: &Row<'_, '_>,
    shown: &BTreeSet<PyStr>,
    resolution: Option<&Resolution>,
) -> Result<HookResult, PyException> {
    let probe = match row.start.transcript_path.filter(|t| !t.is_empty()) {
        Some(path) => host.owner_words(path)?,
        None => PyStr::new(),
    };
    let selection = host.select_brief(&probe, resolution, &row.start.now)?;
    if selection.standing.is_empty() && selection.work.is_empty() {
        if let Some(payload) = suppressed_payload(resolution, &selection) {
            host.record_suppressed(&row.start.key.1, payload)?;
        }
        return Ok(empty());
    }
    print_brief(host, row, &selection, shown, &probe)
}

/// `_print_brief(store, state, key, selection, shown=, ...)`: the text laid
/// out for what the segment has not `shown`, then claimed.
fn print_brief<H: BriefHost + ?Sized>(
    host: &mut H,
    row: &Row<'_, '_>,
    selection: &BriefSelection,
    shown: &BTreeSet<PyStr>,
    probe: &[u32],
) -> Result<HookResult, PyException> {
    let start = row.start;
    let disputed: HashSet<PyStr> = disputed_marks(&host.pending_conflict_pairs()?)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let shown: HashSet<PyStr> = shown.iter().cloned().collect();
    let layout = brief_layout(selection, &disputed, &shown)?;
    let fits: HashSet<PyStr> = layout.ids().into_iter().collect();
    let fitting = |list: &[Memory]| -> Vec<PyStr> {
        let ids = list.iter().map(|m| &m.fields.id);
        ids.filter(|id| fits.contains(*id)).cloned().collect()
    };
    // An id that found no room is not claimed: it was not shown.
    let (kept_standing, kept_work, segment) = host.claim_brief(
        &start.key,
        &fitting(&selection.standing),
        &fitting(&selection.work),
        start.now,
        row.event_id,
    )?;
    let kept: HashSet<PyStr> = kept_standing.into_iter().chain(kept_work).collect();
    let keep = |list: &[Memory]| -> Vec<Memory> {
        list.iter()
            .filter(|m| kept.contains(&m.fields.id))
            .cloned()
            .collect()
    };
    let (standing, work) = (keep(&selection.standing), keep(&selection.work));
    let omitted: Vec<PyStr> = selection
        .standing
        .iter()
        .chain(&selection.work)
        .map(|m| &m.fields.id)
        .filter(|id| shown.contains(*id) || (fits.contains(*id) && !kept.contains(*id)))
        .cloned()
        .collect();
    let values: Vec<PyStr> = work
        .iter()
        .map(|m| &m.fields.id)
        .filter(|id| selection.values.contains(*id))
        .cloned()
        .collect();
    let stdout = layout.text(Some(&kept));
    let printed = [standing.clone(), work.clone()].concat();
    let ids = ids_of(&printed);
    if stdout.is_empty() && omitted.is_empty() {
        return Ok(empty());
    }
    let recorded = host.rc3_admitted(&printed).and_then(|rc3| {
        let extra = vec![
            (s("standing"), strs(&ids_of(&standing))),
            (s("work"), strs(&ids_of(&work))),
            (s("values"), strs(&values)),
            (s("left_out"), PyValue::int(layout.left_out as i128)),
            (s("omitted"), strs(&omitted)),
            (
                s("probe_query"),
                redact_query(probe, &mut crate::store::recorder::secret_spans),
            ),
            (s("ranked_by"), s(selection.ranked_by)),
            (s("rc3_admitted"), strs(&rc3)),
        ];
        record_brief(host, row, segment, &ids, stdout.len(), extra)
    });
    if let Err(e) = recorded {
        host.forget(&start.key);
        return Err(e);
    }
    let chars = stdout.len();
    Ok(HookResult::new(
        stdout,
        BRIEF_SURFACE,
        ids,
        chars,
        Some(row.event_id.to_vec()),
        None,
    ))
}

fn ids_of(memories: &[Memory]) -> Vec<PyStr> {
    memories.iter().map(|m| m.fields.id.clone()).collect()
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
    /// A subagent's own state, which its SessionStart opens and reads.
    pub scoped: Option<RecallState>,
    /// The caller `caller_root` captured last.
    pub caller: Option<CapturedOrigin>,
}

impl LiveBrief<'_> {
    /// The scope's state: a subagent's own, else the daemon's.
    fn scope(&self) -> &RecallState {
        self.scoped.as_ref().unwrap_or(self.state)
    }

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
        self.scoped = start.agent.as_ref().map(|agent| {
            RecallState::new(
                STATE_MAX_SESSIONS,
                STATE_IDLE_SECONDS,
                Some(agent.agent_id.clone()),
            )
        });
        let marker_path = match &start.agent {
            Some(agent) => leaves.subagent_transcript(start.transcript_path, &agent.agent_id)?,
            None => start.transcript_path.map(<[u32]>::to_vec),
        };
        let state = self.scope();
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
        let caller = self.tools.host.capture_caller(self.cwd, &self.published)?;
        let root = caller.origin.worktree_root.clone();
        self.caller = Some(caller);
        Ok(root)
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
        self.scope()
            .note_shown(key, &[], false, now, Some(&surface), Some(event_id));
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

    fn owner_words(&mut self, transcript_path: &[u32]) -> Result<PyStr, PyException> {
        let home = self.tools.host.home.clone();
        let mut lookup = |name: &[u32]| account_home(name);
        let mut leaves = TranscriptReads {
            fs: &StdFs,
            flavour: Flavour::host(),
            home: home.as_deref(),
            lookup: &mut lookup,
        };
        let expanded = leaves.path_of(transcript_path)?;
        let Ok(Some(path)) = host_bytes::<()>(&expanded, false) else {
            return Ok(PyStr::new());
        };
        owner_words(
            &FsOpener(&StdFs),
            &Reference { probe: &probe },
            &path,
            BRIEF_PROBE_CHARS,
            NonZeroUsize::new(CHUNK_BYTES).expect("a chunk"),
            WALK_BYTES,
        )
        .map_err(|e| raised("RecursionError", &format!("{e:?}")))
    }

    fn select_brief(
        &mut self,
        probe: &[u32],
        resolution: Option<&Resolution>,
        now: &DateTime,
    ) -> Result<BriefSelection, PyException> {
        let (tools, store) = (self.tools, &self.deps.store);
        let conn = store.reader.connection();
        let call = self.call();
        let ring = call.key_ring().map_err(failure)?;
        let trust = call.provenance(&ring).ok();
        let path = crate::json::utf8_text(&store.path);
        let model = caller::Membership::read(conn);
        let prefilter = caller::Admission::new(Surface::PoolPrefilter, resolution, &model)
            .pool_admission(conn)
            .map_err(|e| raised("OperationalError", &format!("{e:?}")))?;
        let pools = PoolReader::new(&store.reader);
        let settings = search_settings(self.telemetry());
        let admission = admission_for(tools, self.deps, Surface::SessionBrief, resolution);
        let mut reads = LiveSelect {
            conn,
            store,
            trust: Trust(trust),
            links: StandingReads::new(
                conn,
                &path,
                crate::live::standing::tau_set(),
                StandingMarks::Store(StoreMarks::new(store)),
            ),
            view: RuleView::new(&admission, conn),
            admission,
            pools: &pools,
            prefilter: &prefilter,
            settings: &settings,
            now: *now,
            stats: None,
            seeds: crate::search::Seeds::new(),
        };
        select_brief(&mut reads, probe)
    }

    fn record_suppressed(&mut self, session: &[u32], payload: PyValue) -> Result<(), PyException> {
        self.deps
            .store
            .binding
            .record_membership(&cps("recall_suppressed"), &payload, Some(session))
            .map(|_| ())
            .map_err(|e| raised("OperationalError", &format!("{e:?}")))
    }

    fn pending_conflict_pairs(&mut self) -> Result<Vec<(PyStr, PyStr, PyStr)>, PyException> {
        let conn = self.deps.store.reader.connection();
        crate::use_reads::pending_conflict_pairs(conn)
            .map(|pairs| {
                pairs
                    .into_iter()
                    .map(|(a, b, id)| (cps(&a), cps(&b), cps(&id)))
                    .collect()
            })
            .map_err(|e| read_raised(&e))
    }

    fn claim_brief(
        &mut self,
        key: &Key,
        standing: &[PyStr],
        work: &[PyStr],
        now: DateTime,
        event_id: &[u32],
    ) -> Result<(Vec<PyStr>, Vec<PyStr>, PyValue), PyException> {
        Ok(self
            .scope()
            .claim_brief(key, standing, work, now, Some(event_id)))
    }

    fn forget(&mut self, key: &Key) {
        self.scope().forget(key);
    }

    fn rc3_admitted(&mut self, memories: &[Memory]) -> Result<Vec<PyStr>, PyException> {
        let Some(caller) = &self.caller else {
            return Ok(Vec::new());
        };
        Ok(rc3_admitted(
            memories
                .iter()
                .map(|m| (&m.fields.id, m.fields.origin.as_ref())),
            caller,
            true,
        ))
    }
}
