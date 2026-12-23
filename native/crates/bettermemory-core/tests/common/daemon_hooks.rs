//! What the daemon_hooks tests share: a hook pool that runs each job at
//! once (or refuses as a stopped pool), the bodies the generator's
//! stand-ins script (`tests/contract/gen_daemon_hooks.py`), recording
//! each call as the stand-ins spell it, and the request bodies' spellings.

#![allow(dead_code)]

use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use bettermemory_core::daemon_hooks::{
    capture_hook_output, rule_answer, AuditArgs, BriefArgs, Heard, HookBodies, HookPool, Job,
    PromptArgs, PyException, RuleArgs, StopStep, Unanswered,
};
use bettermemory_core::handler_claims::posix_path_text;
use bettermemory_core::json::{dumps, loads, DumpOptions};
use bettermemory_core::pyvalue::{py_str, PyStr, PyValue};
use bettermemory_core::recall::choose::HookResult;
use bettermemory_core::unicode::cps;
use serde_json::Value;

/// The store path the double keys its notes by.
pub const STORE: &str = "<store>";

/// A future polled to its end without a runtime.
pub fn now<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = future.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

/// The worker's store: nothing.
pub struct Conn;

/// Runs each job at once, or refuses as the reference's stopped pool.
pub struct Pool {
    pub stopped: bool,
    pub base: bool,
    pub runs: Mutex<usize>,
}

impl Pool {
    pub fn new(stopped: bool) -> Self {
        Pool {
            stopped,
            base: false,
            runs: Mutex::new(0),
        }
    }
}

impl HookPool<Conn> for Pool {
    fn run<T: Send + 'static>(
        &self,
        job: Job<Conn, T>,
    ) -> impl Future<Output = Result<T, Unanswered>> + Send {
        *self.runs.lock().unwrap() += 1;
        let answer = if self.base {
            Err(Unanswered::Base)
        } else if self.stopped {
            Err(Unanswered::Raised(PyException {
                class: "RuntimeError".into(),
                message: cps("the daemon's hook workers are stopped"),
            }))
        } else {
            Ok(job(&mut Conn))
        };
        std::future::ready(answer)
    }
}

/// A Python text from the script: text, or its code points.
fn text_of(v: &PyValue) -> PyStr {
    match v {
        PyValue::Str(s) => s.clone(),
        PyValue::List(items) => items
            .iter()
            .map(|i| match i {
                PyValue::Int(t) => t.parse().unwrap(),
                _ => panic!("a code point"),
            })
            .collect(),
        other => panic!("no text {other:?}"),
    }
}

fn raised(spec: &PyValue) -> PyException {
    let PyValue::List(parts) = spec else {
        panic!("raise spec")
    };
    let PyValue::Str(class) = &parts[0] else {
        panic!("class")
    };
    let message = text_of(&parts[1]);
    let class: String = class.iter().map(|&c| char::from_u32(c).unwrap()).collect();
    // `str(KeyError(m))` is the repr of `m`.
    let message = if class == "KeyError" {
        bettermemory_core::pyvalue::repr_str(&message)
    } else {
        message
    };
    PyException { class, message }
}

fn opt(v: &Option<PyStr>) -> PyValue {
    v.clone().map_or(PyValue::None, PyValue::Str)
}

fn path(v: &Option<PyStr>) -> PyValue {
    v.as_ref()
        .map_or(PyValue::None, |p| PyValue::Str(posix_path_text(p)))
}

/// The scripted bodies.
pub struct Scripted {
    pub script: PyValue,
    pub calls: Mutex<Vec<String>>,
    pub heard: Heard,
}

impl Scripted {
    /// Over the row's script, `json.dumps` of the stand-ins' actions.
    pub fn new(script: &str) -> Self {
        Scripted {
            script: loads(&cps(script)).expect("a script"),
            calls: Mutex::new(Vec::new()),
            heard: Heard::new(),
        }
    }

    fn spec(&self, name: &str) -> Option<&PyValue> {
        self.script.get(name)
    }

    fn record(&self, items: Vec<(&str, PyValue)>) {
        let value = PyValue::Dict(
            items
                .into_iter()
                .map(|(k, v)| (PyValue::str(k), v))
                .collect(),
        );
        let text = dumps(&value, DumpOptions::DEFAULT).expect("a call");
        self.calls
            .lock()
            .unwrap()
            .push(text.iter().map(|&c| char::from_u32(c).unwrap()).collect());
    }

    fn result(&self, name: &str, surface: &str) -> Result<HookResult, PyException> {
        let spec = self.spec(name).expect("a scripted body");
        if let Some(r) = spec.get("raise") {
            return Err(raised(r));
        }
        let f = spec.get("ret").unwrap();
        let ids = match f.get("ids") {
            Some(PyValue::List(ids)) => ids.iter().map(text_of).collect(),
            _ => Vec::new(),
        };
        let chars = match f.get("chars") {
            Some(PyValue::Int(n)) => n.parse().unwrap(),
            _ => 0,
        };
        let event_id = match f.get("event_id") {
            Some(PyValue::Str(s)) => Some(s.clone()),
            _ => None,
        };
        let membership = match f.get("membership") {
            None | Some(PyValue::None) => None,
            Some(m) => Some(m.clone()),
        };
        let stdout = f.get("stdout").map(text_of).unwrap_or_default();
        Ok(HookResult::new(
            stdout, surface, ids, chars, event_id, membership,
        ))
    }
}

impl HookBodies for Scripted {
    type Conn = Conn;
    fn store_path(&self, _: &Conn) -> PyStr {
        cps(STORE)
    }
    fn heard(&self) -> &Heard {
        &self.heard
    }
    fn session_brief(&self, _: &mut Conn, a: BriefArgs) -> Result<HookResult, PyException> {
        self.record(vec![
            ("fn", PyValue::str("session_brief")),
            ("session_id", PyValue::Str(a.session_id)),
            ("source", opt(&a.source)),
            ("harness", opt(&a.harness)),
            ("transcript_path", opt(&a.transcript_path)),
            ("agent_id", opt(&a.agent_id)),
            ("agent_type", opt(&a.agent_type)),
            ("cwd", path(&a.cwd)),
            ("posted", a.posted),
        ]);
        self.result("session_brief", "session_brief")
    }
    fn prompt_recall(&self, _: &mut Conn, a: PromptArgs) -> Result<HookResult, PyException> {
        self.record(vec![
            ("fn", PyValue::str("prompt_recall")),
            ("prompt", PyValue::Str(a.prompt)),
            ("session_id", PyValue::Str(a.session_id)),
            ("harness", opt(&a.harness)),
            ("prompt_id", opt(&a.prompt_id)),
            ("transcript_path", opt(&a.transcript_path)),
            ("cwd", path(&a.cwd)),
            ("posted", a.posted),
        ]);
        self.result("prompt_recall", "prompt_recall")
    }
    fn rule_check(&self, _: &mut Conn, a: RuleArgs) -> Result<PyValue, PyException> {
        self.record(vec![
            ("fn", PyValue::str("rule_check")),
            ("payload", a.payload),
            ("session_id", PyValue::Str(py_str(&a.session_id).unwrap())),
            ("cwd", path(&a.cwd)),
            ("posted", a.posted),
        ]);
        match self.spec("rule_check").unwrap() {
            PyValue::Str(_) => Ok(rule_answer()),
            spec => Err(raised(spec.get("raise").unwrap())),
        }
    }
    fn on_stop(&self, _: &mut Conn, payload: &PyValue) -> Result<Option<StopStep>, PyException> {
        self.record(vec![
            ("fn", PyValue::str("on_stop")),
            ("payload", payload.clone()),
        ]);
        let Some(spec) = self.spec("on_stop").filter(|s| !matches!(s, PyValue::None)) else {
            return Ok(None);
        };
        if let Some(r) = spec.get("raise") {
            return Err(raised(r));
        }
        let PyValue::List(ret) = spec.get("ret").unwrap() else {
            panic!("a step")
        };
        Ok(Some(StopStep {
            action: text_of(&ret[0]),
            batch: text_of(&ret[1]),
            instruction: match &ret[2] {
                PyValue::None => None,
                i => Some(text_of(i)),
            },
        }))
    }
    fn audit_transcript(&self, _: &mut Conn, a: AuditArgs) -> Result<Option<PyValue>, PyException> {
        self.record(vec![
            ("fn", PyValue::str("audit_transcript")),
            (
                "transcript_path",
                PyValue::Str(posix_path_text(&a.transcript_path)),
            ),
            ("session_id", PyValue::Str(a.session_id)),
            ("cwd", path(&a.cwd)),
            ("dry_run", PyValue::Bool(a.dry_run)),
            ("assistant_message", opt(&a.assistant_message)),
            ("harness", opt(&a.harness)),
            ("prompt_id", opt(&a.prompt_id)),
            ("posted", a.posted),
        ]);
        let spec = self.spec("audit").unwrap();
        if let Some(r) = spec.get("raise") {
            return Err(raised(r));
        }
        Ok(match spec.get("ret").unwrap() {
            PyValue::None => None,
            v => Some(v.clone()),
        })
    }
    fn hook_output(&self, instruction: &[u32]) -> Result<PyStr, PyException> {
        self.record(vec![
            ("fn", PyValue::str("hook_output")),
            ("instruction", PyValue::Str(instruction.to_vec())),
        ]);
        match self.spec("hook_output") {
            Some(spec) => Err(raised(spec.get("raise").unwrap())),
            None => capture_hook_output(instruction),
        }
    }
    fn close_failed(&self, _: &mut Conn, batch: &[u32]) -> Result<(), PyException> {
        self.record(vec![
            ("fn", PyValue::str("close_failed")),
            ("batch", PyValue::Str(batch.to_vec())),
        ]);
        match self.spec("close_failed") {
            Some(spec) => Err(raised(spec.get("raise").unwrap())),
            None => Ok(()),
        }
    }
}

/// A row's request body: `b` (text), `bx` (hex) or `bp` (pieces).
pub fn body_of(row: &Value) -> Vec<u8> {
    if let Some(b) = row.get("b") {
        return b.as_str().unwrap().as_bytes().to_vec();
    }
    if let Some(x) = row.get("bx") {
        let x = x.as_str().unwrap().as_bytes();
        return x
            .chunks(2)
            .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect();
    }
    row["bp"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|p| {
            p[0].as_str()
                .unwrap()
                .repeat(p[1].as_u64().unwrap() as usize)
                .into_bytes()
        })
        .collect()
}
