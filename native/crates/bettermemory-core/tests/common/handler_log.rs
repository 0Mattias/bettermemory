//! `gen_handler_log`'s scripted store, declaration and warning handler
//! around the real `Recorder`, and each step of a case run through
//! [`HostLog`].

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use bettermemory_core::event_hook::HookScope;
use bettermemory_core::event_recorder::{
    Dispatch, EventActor, EventSink, PyException, Recorder, RecorderWarning,
};
use bettermemory_core::handler_log::{recorder_failure, EventsBackward, HostLog, Visit};
use bettermemory_core::handlers::search_request::event::{record_search, EventError, SearchEvent};
use bettermemory_core::handlers::search_request::TopExpansion;
use bettermemory_core::identity::Published;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::{PendingUseToken, SessionState};
use bettermemory_core::store::event_reads::EventReadError;
use bettermemory_core::store::exception::StoreException;
use bettermemory_core::store::reads::retryable_code;
use bettermemory_core::store::recorder::secret_spans;
use bettermemory_core::tool_handlers::{refusals_as_tool_errors, Failure, SqliteFailure};
use bettermemory_core::use_tokens::{self, UseTokenError};
use serde_json::{json, Value};

use super::session::{cps, float, snap, text, Fx};

pub const LOCKED: &str = "database is locked";
pub const FULL: &str = "database or disk is full";
pub const REFUSED: &str = "the store refuses this kind";

/// A named error as the store's `record_event` raises it.
pub fn store_error(name: &str) -> StoreException {
    let (class, message, code) = match name {
        "locked" => ("OperationalError", LOCKED, Some(5)),
        "full" => ("OperationalError", FULL, Some(13)),
        "value" => ("ValueError", REFUSED, None),
        "runtime" => ("RuntimeError", "raised", None),
        other => panic!("{other}"),
    };
    let mut e = StoreException::from(PyException {
        class: class.into(),
        message: cps(message),
    });
    e.sqlite_code = code;
    e
}

/// A named error as the backward read raises it.
pub fn read_error(name: &str) -> EventReadError {
    let sqlite = |code: i32, msg: &str| {
        EventReadError::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            Some(msg.to_owned()),
        ))
    };
    match name {
        "locked" => sqlite(5, LOCKED),
        "full" => sqlite(13, FULL),
        "type" => EventReadError::Raised("TypeError"),
        other => panic!("{other}"),
    }
}

/// `gen_handler_log._Store`: each call logged, the chosen kinds failing,
/// the rows read newest first and then the read's error.
#[derive(Default)]
pub struct Sink {
    pub w: Rc<RefCell<Vec<Value>>>,
    pub fail: HashMap<String, String>,
    pub rows: Vec<PyValue>,
    pub rerr: Option<String>,
    /// How many times the sink's connection was read.
    pub reads: Rc<Cell<usize>>,
    /// The sink holds no connection (a keyless store).
    pub keyless: bool,
    /// The exception a failing kind raises, when not one of the named.
    pub fault: Option<StoreException>,
}

impl EventSink for Sink {
    fn record_event(
        &mut self,
        _: &[u32],
        _: PyValue,
        _: EventActor,
        _: Option<bool>,
        _: Option<u32>,
        _: Option<f64>,
        _: Vec<(PyStr, PyValue)>,
    ) -> Result<(), PyException> {
        unreachable!("the recorder calls record_event_typed")
    }

    fn record_event_typed(&mut self, event: Dispatch<'_>) -> Result<(), StoreException> {
        let kind = text(event.kind);
        let mut names = vec!["session".to_owned(), "actor".to_owned()];
        if event.best_effort.is_some() {
            names.push("best_effort".into());
        }
        if event.attempts.is_some() {
            names.push("attempts".into());
        }
        if event.deadline.is_some() {
            names.push("deadline".into());
        }
        names.extend(event.fields.iter().map(|(k, _)| text(k)));
        let fail = self.fail.get(&kind).cloned();
        self.w
            .borrow_mut()
            .push(json!([kind, names, fail.as_deref().unwrap_or("ok")]));
        match (fail, &self.fault) {
            (Some(_), Some(fault)) => Err(fault.clone()),
            (Some(name), None) => Err(store_error(&name)),
            (None, _) => Ok(()),
        }
    }
}

impl EventsBackward for Sink {
    fn events_backward(&self, visit: &mut Visit<'_>) -> Option<Option<EventReadError>> {
        if self.keyless {
            return None;
        }
        self.reads.set(self.reads.get() + 1);
        for row in &self.rows {
            if visit(row.clone()).is_break() {
                return Some(None);
            }
        }
        Some(self.rerr.as_deref().map(read_error))
    }
}

/// The declaration's calls that raise (`decl`) and that answer a
/// declaration whose capture raises (`cap`), 1-based.
pub fn recorder(sink: Sink, on: bool, decl: Vec<u64>, cap: Vec<u64>) -> Recorder<Sink> {
    let n = Rc::new(Cell::new(0u64));
    let raise = |what: &str| PyException {
        class: "RuntimeError".into(),
        message: cps(what),
    };
    Recorder {
        store: sink,
        session_id: cps("proc"),
        enabled: on,
        worktree_root: Some(cps("/w/proc")),
        attribution: vec![],
        triggered_from: vec![],
        secret_spans: Box::new(secret_spans),
        declaration: Box::new(move |_| {
            n.set(n.get() + 1);
            if decl.contains(&n.get()) {
                return Err(raise("the declaration failed"));
            }
            Ok(cap
                .contains(&n.get())
                .then(|| (cps("/w/declared"), cps("file"))))
        }),
        capture_worktree: Box::new(move |_| Err(raise("the capture failed"))),
        warn: Box::new(|_| panic!("HostLog passes its own logger")),
    }
}

fn u64s(v: &Value) -> Vec<u64> {
    v.as_array()
        .map(|a| a.iter().map(|x| x.as_u64().unwrap()).collect())
        .unwrap_or_default()
}

/// A JSON value as `json.loads` gives it (the rows' values are strings
/// and lists of strings).
pub fn pyv(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => PyValue::int(i128::from(n.as_i64().unwrap())),
        Value::String(s) => PyValue::str(s),
        Value::Array(a) => PyValue::List(a.iter().map(pyv).collect()),
        Value::Object(m) => {
            PyValue::Dict(m.iter().map(|(k, v)| (PyValue::str(k), pyv(v))).collect())
        }
    }
}

/// The tool error `_refusals_as_tool_errors` makes of a raise.
pub fn tool(e: StoreException) -> Value {
    let retry = |f: &SqliteFailure| retryable_code("OperationalError", f.code);
    match refusals_as_tool_errors(|| Err(recorder_failure(e)), &retry) {
        Err(Failure::Tool(r)) => {
            json!({"class": r.class.name(), "text": text(&r.text), "code": r.code})
        }
        Err(Failure::Sqlite(_)) => json!({"raise": "OperationalError"}),
        Err(Failure::Other(c)) => json!({"raise": text(&c)}),
        other => panic!("{other:?}"),
    }
}

/// `n` served rows as the generator's `_served` builds them.
pub fn served(n: usize) -> Vec<PyValue> {
    (0..n)
        .map(|i| {
            PyValue::Dict(vec![
                (PyValue::str("id"), PyValue::str(&format!("m{i}"))),
                (PyValue::str("relevance"), PyValue::str("high")),
                (
                    PyValue::str("match_terms"),
                    PyValue::List(vec![PyValue::str("a")]),
                ),
                (PyValue::str("score"), PyValue::Float(1.5)),
            ])
        })
        .collect()
}

/// `_record_search` as the generator calls it.
pub fn search(log: &mut dyn use_tokens::UseLog, n: usize) -> Result<(), EventError> {
    let expansion = TopExpansion {
        expanded_id: None,
        drift_missing: "0".into(),
        commit_drift_status: None,
        commits_since_verify: None,
    };
    let ev = SearchEvent {
        query: &cps("q"),
        scopes: None,
        exclude_scopes: None,
        client: None,
        model: None,
        max_results: 5,
        expand_top: false,
        expansion: &expansion,
        auto_scope: false,
        surface: "global",
        nothing: None,
        since_prior_session: false,
        prior_boundary: None,
        whole: &[],
    };
    record_search(log, &served(n), &[], &ev)
}

fn strs(v: &Value) -> Vec<PyStr> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| cps(x.as_str().unwrap()))
        .collect()
}

/// A case's sink, as its `fail`, `log` and `rerr` script it.
pub fn sink_of(case: &Value) -> Sink {
    Sink {
        fail: case
            .get("fail")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                    .collect()
            })
            .unwrap_or_default(),
        rows: case
            .get("log")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(pyv).collect())
            .unwrap_or_default(),
        rerr: case.get("rerr").and_then(Value::as_str).map(str::to_owned),
        ..Sink::default()
    }
}

/// Each step's `{"r", "w", "warn", "raise", "tool", "st"}`.
pub fn run(case: &Value) -> Vec<Value> {
    let sink = sink_of(case);
    let w = Rc::clone(&sink.w);
    let mut rec = recorder(
        sink,
        case["on"].as_bool().unwrap(),
        u64s(&case["decl"]),
        u64s(&case["cap"]),
    );
    let warn_raises = case.get("warn").and_then(Value::as_bool).unwrap_or(false);
    let warned: Rc<RefCell<Vec<String>>> = Rc::default();
    let mut fx = Fx {
        now: 0.0,
        n: case.get("seed").and_then(Value::as_u64).unwrap_or(0),
        reads: 0,
        draws: 0,
    };
    let st = SessionState::new(&mut fx);
    let scope = HookScope::new();
    let published = Published::default();
    let mut out = Vec::new();
    for step in case["s"].as_array().unwrap() {
        if let Some(t) = step.get("t") {
            fx.now = float(t);
        }
        w.borrow_mut().clear();
        warned.borrow_mut().clear();
        let sink_warned = Rc::clone(&warned);
        let mut logger = move |warning: RecorderWarning<'_>| {
            sink_warned.borrow_mut().push(text(&warning.message()));
            if warn_raises {
                return Err(store_error("runtime"));
            }
            Ok(())
        };
        let mut log = HostLog {
            recorder: &mut rec,
            scope: &scope,
            published: &published,
            warn: &mut logger,
            keyless: None,
        };
        let op = step["do"].as_array().unwrap();
        let a = &op[1..];
        let mut r = Value::Null;
        let got: Result<(), StoreException> = match op[0].as_str().unwrap() {
            "iss" => {
                st.lock().issue_use_tokens(&strs(&a[0]), &mut fx);
                Ok(())
            }
            "adv" => use_tokens::advance_turn(&st, &mut log, None, &mut fx).map_err(store_of),
            "emit" => {
                let toks: Vec<PendingUseToken> = a[0]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| PendingUseToken {
                        token: t[1].as_str().unwrap().to_owned(),
                        memory_id: cps(t[0].as_str().unwrap()),
                        issued_at: float(&t[2]),
                        issued_at_turn: t[3].as_i64().unwrap(),
                    })
                    .collect();
                let g = st.lock();
                use_tokens::emit_expired_use_tokens(&g, &mut log, &toks, &mut fx).map_err(store_of)
            }
            "scan" => {
                let allowed: BTreeSet<PyStr> = strs(&a[0]).into_iter().collect();
                let pending: HashMap<PyStr, f64> = a[1]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| (cps(p[0].as_str().unwrap()), float(&p[1])))
                    .collect();
                use_tokens::scan_settled_use_events(&mut log, &allowed, &pending, float(&a[2]))
                    .map(|ids| r = json!(ids.iter().map(|x| text(x)).collect::<Vec<_>>()))
                    .map_err(store_of)
            }
            "search" => search(&mut log, a[0].as_u64().unwrap() as usize).map_err(|e| match e {
                EventError::Recorder(e) => e,
                other => panic!("{other:?}"),
            }),
            other => panic!("{other}"),
        };
        let (raised, tool) = match got {
            Ok(()) => (Value::Null, Value::Null),
            Err(e) => (json!(e.exception.class), tool(e)),
        };
        out.push(json!({
            "r": r,
            "w": w.borrow().clone(),
            "warn": warned.borrow().clone(),
            "raise": raised,
            "tool": tool,
            "st": snap(&st.lock()),
        }));
    }
    out
}

fn store_of(e: UseTokenError) -> StoreException {
    match e {
        UseTokenError::Store(e) => e,
        other => panic!("{other:?}"),
    }
}
