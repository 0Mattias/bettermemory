//! `recall.py`'s compaction unit: `confirm_compaction`, which resolves a
//! session's pending compact signal against the transcript (the segment
//! it opens, with its settlement and its `segment_opened` row, or the
//! wait), and `_attribute_compaction`, which takes the signal back for
//! the subagent whose transcript holds its marker (ENG-150, ENG-186).
//!
//! The three transcript reads of `recall_brief` (`_marker_near`,
//! `_session_went_on`, `_subagent_marker_near`) are the trait
//! [`TranscriptLeaves`], which `recall_brief::TranscriptReads`
//! implements; `origin.capture_caller(cwd)` is a closure
//! answering the caller's worktree root; the recorder is built by
//! `make_recorder` as `settle_unused` builds its own. The clock is an
//! argument. The `segment_opened` rows and the `unused` rows are signed
//! log payloads (T1); the view answered is T3.

use crate::datetime::DateTime;
use crate::pyvalue::{integer, PyError, PyStr, PyValue};
use crate::recall_brief::HOOK_TIMEOUT_SECONDS;
use crate::recall_prompt::PyException;
use crate::recall_settle::{
    settle_unused, Key, Recorder, RecorderSpec, SegmentView, Sessions, SettleError, SettleState,
    SettleStore, RULE,
};
use crate::recall_state::{
    RebuildError, RecallState, SessionEvents, Subagent, STATE_IDLE_SECONDS, STATE_MAX_SESSIONS,
    WITHDRAWN_FIELD,
};
use crate::transcript::CompactMarker;

/// `recall_brief.SUBAGENT_WAIT_SECONDS`, defined in `recall_brief`.
pub use crate::recall_brief::SUBAGENT_WAIT_SECONDS;

/// The three transcript reads of `recall_brief`, each answering what it
/// raises as the reference does.
pub trait TranscriptLeaves {
    /// `_marker_near(transcript_path, at)`.
    fn marker_near(
        &mut self,
        path: Option<&[u32]>,
        at: &DateTime,
    ) -> Result<Option<CompactMarker>, PyException>;
    /// `_session_went_on(transcript_path, at, opened_on)`.
    fn session_went_on(
        &mut self,
        path: Option<&[u32]>,
        at: &DateTime,
        opened_on: Option<&[u32]>,
    ) -> Result<bool, PyException>;
    /// `_subagent_marker_near(transcript_path, at)`.
    fn subagent_marker_near(
        &mut self,
        path: Option<&[u32]>,
        at: &DateTime,
    ) -> Result<Option<(Subagent, CompactMarker)>, PyException>;
}

/// What `confirm_compaction` raises.
#[derive(Clone, Debug, PartialEq)]
pub enum CompactError<E> {
    /// A `RecallState` read raised: the session's rebuild from the store,
    /// or the sweep's date arithmetic.
    State(RebuildError<E>),
    /// A transcript read, `capture_caller` or the recorder raised.
    Raised(PyException),
    /// `settle_unused` raised.
    Settle(SettleError),
    /// `now - at` of a naive and an aware datetime.
    TypeError,
}

/// The keyword arguments of `confirm_compaction` past the store, the
/// state and the effects. `cfg` is read only for `telemetry.enabled`.
/// `origin` is the given caller's worktree root (`Some(None)`: an origin
/// with no root); `None` captures the caller from `cwd`.
pub struct Compaction<'a> {
    pub key: &'a Key,
    pub transcript_path: Option<&'a [u32]>,
    pub telemetry: bool,
    pub triggered_from: &'a [u32],
    pub now: DateTime,
    pub origin: Option<Option<&'a [u32]>>,
    pub cwd: Option<&'a [u32]>,
    pub agent: Option<&'a Subagent>,
}

/// `origin.capture_caller(cwd)`: the caller's worktree root, or its raise.
pub type Capture<'e> = dyn FnMut(Option<&[u32]>) -> Result<Option<PyStr>, PyException> + 'e;

/// The effects `confirm_compaction` reaches through: the transcript's
/// reads, `capture_caller(cwd)` and the recorder's constructor.
pub struct Effects<'e, R> {
    pub leaves: &'e mut dyn TranscriptLeaves,
    pub capture: &'e mut Capture<'e>,
    pub make_recorder: &'e mut dyn FnMut(&RecorderSpec<'_>) -> R,
}

/// The state `settle_unused` reads, which is only `take_closed`: the
/// caller's own `RecallState`, whose store the settlement holds as its
/// `SettleStore`. Its `segment` is never called by `settle_unused` and
/// answers the state's raise.
struct Closed<'a>(&'a RecallState);

impl SettleState for Closed<'_> {
    fn segment(&mut self, _key: &Key, _now: &DateTime) -> Result<SegmentView, SettleError> {
        Err(SettleError::State)
    }

    fn take_closed(&mut self, key: &Key) -> Option<SegmentView> {
        self.0.take_closed(key)
    }

    fn note_settled(&mut self, _key: &Key, _ids: &[PyStr], _now: &DateTime) {}

    fn note_review_roots(&mut self, _key: &Key, _roots: &[PyStr], _now: &DateTime) {}
}

/// `now - at` in microseconds: by instant when both are aware, by wall
/// clock when both are naive; a naive against an aware raises `TypeError`,
/// as Python's subtraction does.
fn since(now: &DateTime, at: &DateTime) -> Result<i128, PyError> {
    match (now.instant_us(), at.instant_us()) {
        (Some(n), Some(a)) => Ok(n - a),
        (None, None) => Ok(now.wall_micros() - at.wall_micros()),
        _ => Err(PyError::TypeError),
    }
}

/// `timedelta(seconds=seconds)` in microseconds.
fn micros(seconds: i64) -> i128 {
    i128::from(seconds) * 1_000_000
}

fn text(value: &[u32]) -> PyValue {
    PyValue::Str(value.to_vec())
}

fn pair(name: &str, value: PyValue) -> (PyValue, PyValue) {
    (PyValue::str(name), value)
}

/// The fields every `segment_opened` row of a compaction starts with.
fn head(key: &Key, segment: PyValue, marker: PyValue, at: &DateTime) -> Vec<(PyValue, PyValue)> {
    vec![
        pair("session_id", text(&key.1)),
        pair("harness", text(&key.0)),
        pair("source", PyValue::str("compact")),
        pair("segment", segment),
        pair("marker", marker),
        pair("opened_at", PyValue::str(&at.isoformat_utc())),
    ]
}

fn agent_fields(agent: &Subagent) -> impl Iterator<Item = (PyValue, PyValue)> {
    agent
        .fields()
        .into_iter()
        .map(|(k, v)| (PyValue::Str(k), PyValue::Str(v)))
}

/// `caller = origin if origin is not None else capture_caller(cwd)`, its
/// worktree root.
fn caller_root<R>(
    c: &Compaction<'_>,
    fx: &mut Effects<'_, R>,
) -> Result<Option<PyStr>, PyException> {
    match c.origin {
        Some(root) => Ok(root.map(<[u32]>::to_vec)),
        None => (fx.capture)(c.cwd),
    }
}

/// `Recorder(store=, session_id=key[1], enabled=, worktree_root=,
/// triggered_from=).record("segment_opened", **fields)`.
fn record<R: Recorder>(
    c: &Compaction<'_>,
    fx: &mut Effects<'_, R>,
    root: Option<&[u32]>,
    fields: Vec<(PyValue, PyValue)>,
) -> Result<(), PyException> {
    let mut recorder = (fx.make_recorder)(&RecorderSpec {
        session_id: &c.key.1,
        enabled: c.telemetry,
        worktree_root: root,
        triggered_from: c.triggered_from,
    });
    recorder.try_record("segment_opened", fields)
}

/// `confirm_compaction`: the segment the last of the session's pending
/// compact signals to open one opens, each read in turn, oldest first
/// (`confirm_signal`), or None.
pub fn confirm_compaction<S, R>(
    store: &mut S,
    joins: &mut dyn Sessions,
    state: &RecallState,
    fx: &mut Effects<'_, R>,
    c: &Compaction<'_>,
) -> Result<Option<SegmentView>, CompactError<S::Error>>
where
    S: SessionEvents + SettleStore,
    R: Recorder,
{
    let mut opened = None;
    let mut after = None;
    while let Some(at) = state
        .pending_compaction(store, c.key, c.now, after)
        .map_err(CompactError::State)?
    {
        after = Some(at);
        if !state.looks_for_marker(c.key, at) {
            continue;
        }
        opened = confirm_signal(store, joins, state, fx, c, at)?.or(opened);
    }
    Ok(opened)
}

/// `_confirm_signal`: the segment the compact signal held since `at`
/// opens when the transcript holds a marker within its window other than
/// the one the segments last opened on, or None. Without such a marker,
/// a session's signal (no `agent`) held for `SUBAGENT_WAIT_SECONDS` whose
/// conversation went on is read against its subagents' transcripts and
/// taken back for the one that compacted (`attribute_compaction`). With
/// `agent`, `state` is that subagent's scope and nothing is settled.
fn confirm_signal<S, R>(
    store: &mut S,
    joins: &mut dyn Sessions,
    state: &RecallState,
    fx: &mut Effects<'_, R>,
    c: &Compaction<'_>,
    at: DateTime,
) -> Result<Option<SegmentView>, CompactError<S::Error>>
where
    S: SessionEvents + SettleStore,
    R: Recorder,
{
    let key = c.key;
    let opened_on = state
        .segment(store, key, c.now)
        .map_err(CompactError::State)?
        .marker;
    let found = fx
        .leaves
        .marker_near(c.transcript_path, &at)
        .map_err(CompactError::Raised)?;
    let marker = found.filter(|m| Some(&m.key) != opened_on.as_ref());
    let Some(marker) = marker else {
        if c.agent.is_none()
            && since(&c.now, &at).map_err(|_| CompactError::TypeError)?
                >= micros(SUBAGENT_WAIT_SECONDS)
            && fx
                .leaves
                .session_went_on(c.transcript_path, &at, opened_on.as_deref())
                .map_err(CompactError::Raised)?
        {
            attribute_compaction(store, state, fx, c, at)?;
        }
        return Ok(None);
    };
    let Some(opened) = state.resolve_compaction(key, at, Some(&marker)) else {
        return Ok(None);
    };
    let root = caller_root(c, fx).map_err(CompactError::Raised)?;
    if c.agent.is_none() {
        settle_unused(
            store,
            &mut Closed(state),
            joins,
            key,
            &c.now,
            root.as_deref(),
            c.triggered_from,
            c.telemetry,
            |spec| (fx.make_recorder)(spec),
        )
        .map_err(CompactError::Settle)?;
    }
    let mut fields = head(
        key,
        opened.segment.clone(),
        opened.marker.clone().map_or(PyValue::None, PyValue::Str),
        &at,
    );
    fields.push(pair("rule", PyValue::str(RULE)));
    fields.extend(c.agent.into_iter().flat_map(agent_fields));
    record(c, fx, root.as_deref(), fields).map_err(CompactError::Raised)?;
    Ok(Some(opened))
}

/// `scope.segment if scope.marker == marker.key else scope.segment + 1`.
fn scope_segment(scope: &SegmentView, marker: &CompactMarker) -> PyValue {
    if scope.marker.as_ref() == Some(&marker.key) {
        return scope.segment.clone();
    }
    match &scope.segment {
        PyValue::Int(digits) => PyValue::Int(integer::sum(digits, "1")),
        other => other.clone(),
    }
}

/// `_attribute_compaction`: the signal held since `at` taken back for the
/// subagent whose transcript holds its marker, if one does. The
/// subagent's scope is a fresh `RecallState(agent_id=...)` with the
/// class's own bounds, read before the take-back; a take-back that finds
/// no signal held since `at` records nothing. With no such transcript, past
/// the hooks' timeout, no later hook looks for the marker (`stop_looking`).
fn attribute_compaction<S, R>(
    store: &mut S,
    state: &RecallState,
    fx: &mut Effects<'_, R>,
    c: &Compaction<'_>,
    at: DateTime,
) -> Result<(), CompactError<S::Error>>
where
    S: SessionEvents,
    R: Recorder,
{
    let Some((agent, marker)) = fx
        .leaves
        .subagent_marker_near(c.transcript_path, &at)
        .map_err(CompactError::Raised)?
    else {
        if since(&c.now, &at).map_err(|_| CompactError::TypeError)? > micros(HOOK_TIMEOUT_SECONDS) {
            state.stop_looking(c.key, at);
        }
        return Ok(());
    };
    let scope = RecallState::new(
        STATE_MAX_SESSIONS,
        STATE_IDLE_SECONDS,
        Some(agent.agent_id.clone()),
    )
    .segment(store, c.key, c.now)
    .map_err(CompactError::State)?;
    let Some((withdrawn, brief_event_id)) = state.attribute_compaction(c.key, at) else {
        return Ok(());
    };
    let mut fields = head(
        c.key,
        scope_segment(&scope, &marker),
        text(&marker.key),
        &at,
    );
    fields.push(pair(
        WITHDRAWN_FIELD,
        PyValue::List(withdrawn.iter().map(|id| text(id)).collect()),
    ));
    fields.push(pair("rule", PyValue::str(RULE)));
    fields.extend(agent_fields(&agent));
    if let Some(event) = brief_event_id.filter(|_| !withdrawn.is_empty()) {
        fields.push(pair("brief_event_id", PyValue::Str(event)));
    }
    let root = caller_root(c, fx).map_err(CompactError::Raised)?;
    record(c, fx, root.as_deref(), fields).map_err(CompactError::Raised)
}
