//! The scripted fakes of `tests/contract/gen_recall_compact.py`: the
//! store (the state's session read and the settlement's reads), the join,
//! the transcript reads, the capture and the recorders, each logging its
//! calls in the generator's compact form (`_plain`, read back by
//! `settle::plain`).

use std::cell::RefCell;
use std::collections::BTreeSet;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall::compact::{
    confirm_compaction, CompactError, Compaction, Effects, TranscriptLeaves,
};
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::recall_settle::{
    Key, LoadFailure, Recorder, RecorderSpec, SegmentView, Sessions, SettleError, SettleStore,
};
use bettermemory_core::recall_state::{
    RebuildError, RecallState, SessionEvents, Subagent, AGENT_FROM_TRANSCRIPT, STATE_IDLE_SECONDS,
    STATE_KINDS, STATE_MAX_SESSIONS,
};
use bettermemory_core::transcript::CompactMarker;
use bettermemory_core::unicode::cps;
use serde_json::{json, Value};

use super::recall_state::{dt, events, held_form, s, view_form};
use super::settle::plain;

pub const HARNESS: &str = "claude-code";
pub const SESSION: &str = "S1";
pub const NOW: &str = "2026-01-01T12:06:00+00:00";
pub const TP: &str = "/t/S1.jsonl";

pub fn key() -> Key {
    (cps(HARNESS), cps(SESSION))
}

/// One case's fakes over a shared log.
pub struct World<'a> {
    pub case: &'a Value,
    pub state: &'a RecallState,
    pub log: RefCell<Vec<PyValue>>,
}

fn st(text: &[u32]) -> PyValue {
    PyValue::Str(text.to_vec())
}

fn opt(text: Option<&[u32]>) -> PyValue {
    text.map_or(PyValue::None, st)
}

fn list(items: Vec<PyValue>) -> PyValue {
    PyValue::List(items)
}

fn raised(class: &str, message: &str) -> PyException {
    PyException {
        class: class.into(),
        message: cps(message),
    }
}

impl<'a> World<'a> {
    pub fn new(case: &'a Value, state: &'a RecallState) -> Self {
        World {
            case,
            state,
            log: RefCell::new(Vec::new()),
        }
    }

    fn push(&self, items: Vec<PyValue>) {
        self.log.borrow_mut().push(list(items));
    }

    fn events(&self, name: &str) -> Vec<PyValue> {
        self.case[name]
            .as_array()
            .map(|a| a.iter().map(plain).collect())
            .unwrap_or_default()
    }

    fn text(&self, name: &str) -> Option<PyStr> {
        self.case.get(name).and_then(Value::as_str).map(cps)
    }
}

/// The store: the state's session read and the settlement's reads.
pub struct Store<'w, 'a>(pub &'w World<'a>);

impl SessionEvents for Store<'_, '_> {
    type Error = &'static str;
    fn session_events_of_kinds(
        &mut self,
        session_id: &[u32],
        kinds: &[&str],
    ) -> (Vec<PyValue>, Option<&'static str>) {
        assert_eq!(kinds, STATE_KINDS);
        self.0.push(vec![PyValue::str("sev"), st(session_id)]);
        let rows = events(self.0.case["rows"].as_str().expect("rows as text"));
        match self.0.case.get("fail").and_then(Value::as_u64) {
            Some(n) => (
                rows.into_iter().take(n as usize).collect(),
                Some("OperationalError"),
            ),
            None => (rows, None),
        }
    }
}

impl SettleStore for Store<'_, '_> {
    fn events_of_kinds(&mut self, kinds: &[&str], since: &DateTime) -> Vec<PyValue> {
        let kinds = list(kinds.iter().map(|k| PyValue::str(k)).collect());
        self.0
            .push(vec![PyValue::str("eok"), kinds, PyValue::DateTime(*since)]);
        self.0.events("ev")
    }

    fn session_events_of_kinds(&mut self, _: &[u32], _: &[&str], _: &DateTime) -> Vec<PyValue> {
        unreachable!()
    }

    fn events_since(&mut self, since: &DateTime) -> Vec<PyValue> {
        self.0
            .push(vec![PyValue::str("es"), PyValue::DateTime(*since)]);
        self.0.events("recent")
    }

    fn load_one(&mut self, _id: &[u32]) -> Result<PyStr, LoadFailure> {
        unreachable!("settle_unused loads no record")
    }
}

/// `joined_sessions`.
pub struct Joins<'w, 'a>(pub &'w World<'a>);

impl Sessions for Joins<'_, '_> {
    fn joined_sessions(
        &mut self,
        events: &[PyValue],
        harness_session: &[u32],
        worktree_root: Option<&[u32]>,
    ) -> BTreeSet<PyStr> {
        self.0.push(vec![
            PyValue::str("joined"),
            PyValue::int(events.len() as i128),
            st(harness_session),
            opt(worktree_root),
        ]);
        self.0.case["joined"]
            .as_array()
            .map(|a| a.iter().map(|x| cps(x.as_str().unwrap())).collect())
            .unwrap_or_default()
    }
}

fn marker(key: &Value, at: &Value) -> CompactMarker {
    CompactMarker {
        key: cps(key.as_str().expect("a marker key")),
        at: dt(at.as_str().expect("a marker time")),
    }
}

/// The transcript reads.
pub struct Leaves<'w, 'a>(pub &'w World<'a>);

impl TranscriptLeaves for Leaves<'_, '_> {
    fn marker_near(
        &mut self,
        path: Option<&[u32]>,
        at: &DateTime,
    ) -> Result<Option<CompactMarker>, PyException> {
        self.0.push(vec![
            PyValue::str("near"),
            opt(path),
            PyValue::DateTime(*at),
        ]);
        if self.0.text("during").as_deref() == Some(&cps("forget_near")[..]) {
            self.0.state.forget(&key());
        }
        match &self.0.case["near"] {
            Value::String(t) if t == "!raise" => Err(raised("OSError", "transcript")),
            Value::Array(m) => Ok(Some(marker(&m[0], &m[1]))),
            _ => Ok(None),
        }
    }

    fn session_went_on(
        &mut self,
        path: Option<&[u32]>,
        at: &DateTime,
        opened_on: Option<&[u32]>,
    ) -> Result<bool, PyException> {
        self.0.push(vec![
            PyValue::str("on"),
            opt(path),
            PyValue::DateTime(*at),
            opt(opened_on),
        ]);
        match &self.0.case["on"] {
            Value::String(t) if t == "!raise" => Err(raised("OSError", "transcript")),
            Value::Bool(b) => Ok(*b),
            _ => Ok(false),
        }
    }

    fn subagent_marker_near(
        &mut self,
        path: Option<&[u32]>,
        at: &DateTime,
    ) -> Result<Option<(Subagent, CompactMarker)>, PyException> {
        self.0
            .push(vec![PyValue::str("sub"), opt(path), PyValue::DateTime(*at)]);
        if self.0.text("during").as_deref() == Some(&cps("forget")[..]) {
            self.0.state.forget(&key());
        }
        match &self.0.case["sub"] {
            Value::String(t) if t == "!raise" => Err(raised("OSError", "subagents")),
            Value::Array(m) => Ok(Some((
                Subagent {
                    agent_id: cps(m[0].as_str().unwrap()),
                    agent_type: m[1].as_str().map(cps),
                    found_by: cps(AGENT_FROM_TRANSCRIPT),
                },
                marker(&m[2], &m[3]),
            ))),
            _ => Ok(None),
        }
    }
}

/// The recorder both `confirm_compaction` and `settle_unused` build.
pub struct Rec<'w, 'a>(pub &'w World<'a>);

impl Recorder for Rec<'_, '_> {
    fn record(&mut self, kind: &str, fields: Vec<(PyValue, PyValue)>) {
        self.0.push(vec![
            PyValue::str("rec"),
            PyValue::str(kind),
            PyValue::Dict(fields),
        ]);
    }

    fn try_record(
        &mut self,
        kind: &str,
        fields: Vec<(PyValue, PyValue)>,
    ) -> Result<(), PyException> {
        self.record(kind, fields);
        if kind == "segment_opened" && self.0.case["rec_raise"] == json!(true) {
            return Err(raised("RuntimeError", "store"));
        }
        Ok(())
    }
}

/// The caller's state a case names (`state`: `max`, `idle`, `agent`).
pub fn state_of(case: &Value) -> RecallState {
    let spec = &case["state"];
    RecallState::new(
        spec.get("max")
            .and_then(Value::as_u64)
            .map_or(STATE_MAX_SESSIONS, |n| n as usize),
        spec.get("idle")
            .and_then(Value::as_i64)
            .unwrap_or(STATE_IDLE_SECONDS),
        spec.get("agent").and_then(Value::as_str).map(cps),
    )
}

/// What `confirm_compaction` raised, as the generator's `{"err": class}`.
pub fn err_form(e: &CompactError<&'static str>) -> Value {
    let class = match e {
        CompactError::State(RebuildError::Raised(e)) => e.name().to_string(),
        CompactError::State(RebuildError::Read(name)) => name.to_string(),
        CompactError::Raised(exc) => exc.class.clone(),
        CompactError::Settle(SettleError::OverflowError) => "OverflowError".into(),
        CompactError::Settle(SettleError::TypeError) | CompactError::TypeError => {
            "TypeError".into()
        }
        CompactError::Settle(SettleError::State) => "State".into(),
        CompactError::Settle(SettleError::Recorded) => "Recorded".into(),
    };
    json!({ "err": class })
}

/// The answer's form: the view, null, or the error's class.
pub fn answer_form(got: &Result<Option<SegmentView>, CompactError<&'static str>>) -> Value {
    match got {
        Ok(Some(view)) => view_form(view),
        Ok(None) => Value::Null,
        Err(e) => err_form(e),
    }
}

/// Every held entry of the caller's state, as `[key, _held_form]`.
pub fn end_form(state: &RecallState) -> Value {
    Value::Array(
        state
            .entries()
            .iter()
            .map(|((h, k), e)| json!([[s(h), s(k)], held_form(e)]))
            .collect(),
    )
}

/// The generator's `_run` over a given state: the answer, the log and the
/// state's entries afterwards.
pub fn run_on(case: &Value, state: &RecallState) -> (Value, PyValue, Value) {
    let world = World::new(case, state);
    let agent = case["agent"].as_array().map(|a| {
        Subagent::from_payload(
            a[0].as_str().map(cps).as_deref(),
            a[1].as_str().map(cps).as_deref(),
        )
        .expect("a subagent")
    });
    let tp = match case.get("tp") {
        Some(Value::Null) => None,
        Some(v) => Some(cps(v.as_str().unwrap())),
        None => Some(cps(TP)),
    };
    let origin = case.get("origin").map(|o| o.as_str().map(cps));
    let cwd = world.text("cwd");
    let tf = world.text("tf").unwrap_or_else(|| cps("prompt_hook"));
    let key = key();
    let c = Compaction {
        key: &key,
        transcript_path: tp.as_deref(),
        telemetry: case["tel"].as_bool().unwrap_or(true),
        triggered_from: &tf,
        now: dt(case["now"].as_str().unwrap_or(NOW)),
        origin: origin.as_ref().map(|o| o.as_deref()),
        cwd: cwd.as_deref(),
        agent: agent.as_ref(),
    };
    let mut store = Store(&world);
    let mut joins = Joins(&world);
    let mut leaves = Leaves(&world);
    let mut capture = |cwd: Option<&[u32]>| {
        world.push(vec![PyValue::str("cap"), opt(cwd)]);
        match case.get("cap") {
            None => Ok(Some(cps("/w"))),
            Some(Value::String(t)) if t == "!raise" => Err(raised("OSError", "capture")),
            Some(Value::Null) => Ok(None),
            Some(Value::String(t)) => Ok(Some(cps(t))),
            Some(other) => panic!("a capture answer: {other}"),
        }
    };
    let mut make_recorder = |spec: &RecorderSpec<'_>| {
        world.push(vec![
            PyValue::str("recorder"),
            st(spec.session_id),
            PyValue::Bool(spec.enabled),
            opt(spec.worktree_root),
            st(spec.triggered_from),
        ]);
        Rec(&world)
    };
    let mut fx = Effects {
        leaves: &mut leaves,
        capture: &mut capture,
        make_recorder: &mut make_recorder,
    };
    let mut got = confirm_compaction(&mut store, &mut joins, state, &mut fx, &c);
    for _ in 1..case["hooks"].as_u64().unwrap_or(1) {
        got = confirm_compaction(&mut store, &mut joins, state, &mut fx, &c);
    }
    let answer = answer_form(&got);
    let log = PyValue::List(world.log.take());
    (answer, log, end_form(state))
}

/// The generator's `_run`: a fresh caller's state.
pub fn run(case: &Value) -> (Value, PyValue, Value) {
    let state = state_of(case);
    run_on(case, &state)
}

/// The `rec` rows of a log with the given kind, each its fields.
pub fn recorded(log: &PyValue, kind: &str) -> Vec<Vec<(PyValue, PyValue)>> {
    let PyValue::List(calls) = log else {
        panic!("a log")
    };
    calls
        .iter()
        .filter_map(|call| match call {
            PyValue::List(items)
                if items[0] == PyValue::str("rec") && items[1] == PyValue::str(kind) =>
            {
                match &items[2] {
                    PyValue::Dict(fields) => Some(fields.clone()),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect()
}

/// The names of the calls a log holds, in order.
pub fn calls(log: &PyValue) -> Vec<String> {
    let PyValue::List(calls) = log else {
        panic!("a log")
    };
    calls
        .iter()
        .map(|call| match call {
            PyValue::List(items) => match &items[0] {
                PyValue::Str(t) => t.iter().map(|&c| char::from_u32(c).unwrap()).collect(),
                _ => panic!("a call name"),
            },
            _ => panic!("a call"),
        })
        .collect()
}

/// One field of a row, by name.
pub fn field<'f>(fields: &'f [(PyValue, PyValue)], name: &str) -> Option<&'f PyValue> {
    fields
        .iter()
        .find(|(k, _)| *k == PyValue::str(name))
        .map(|(_, v)| v)
}
