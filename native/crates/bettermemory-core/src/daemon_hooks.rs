//! The daemon's hook routes (`daemon.py` 368-398, 701-713, 747-936): the
//! request helpers (`_json_body`, `_cwd_of`, `_posted`, `_text`), the
//! failure reply (`_failed`) and the four route bodies, each over the
//! request's body bytes, the hook pool ([`HookPool`]) and the bodies the
//! routes call ([`HookBodies`]).
//!
//! What runs here is the routes' own logic: the payload's reading, the
//! gates the routes and the bodies' first lines take before any store
//! read (`session_brief` without a session id, `pre_tool_check` without a
//! session id and on an outside call), the Stop's order of the capture
//! half and the audit with each `except` branch, and every reply's fields,
//! order and status. The bodies themselves (`recall.session_brief` past
//! its first gate, `recall.prompt_recall`, `rule_check.pre_tool_check`
//! past its outside note, `capture_hook.on_stop`, `hook.audit_transcript`,
//! `capture_hook.close_failed`) are the binding's: a body not bound
//! raises, and the route answers as the reference does when that body
//! raises.
//!
//! The process's own notes, the prompts the hooks saw (`recall.WORDS`) and
//! the outside tools each session called (`outside_input.OUTSIDE`), are
//! [`Heard`], read by the tool side through [`HeardReads`].

use std::future::Future;
use std::sync::Arc;

use crate::daemon_guards::{internal_error, json_reply, Reply};
use crate::daemon_workers::WorkersLog;
use crate::events::truthy;
use crate::json::{dumps, loads_bytes, DumpOptions};
use crate::outside_input::{note_pre_tool, OutsideSeen};
use crate::pyvalue::{py_str_limited, PyError, PyStr, PyValue};
use crate::recall::choose::HookResult;
use crate::recall::words::WordsSeen;
use crate::unicode::cps;

pub use crate::recall_prompt::PyException;

/// The surfaces the routes answer for.
pub const SESSION_BRIEF: &str = "session_brief";
pub const PROMPT_RECALL: &str = "prompt_recall";
/// `rule_check.SURFACE`.
pub const RULE_CHECK: &str = "rule_check";
pub const TURN_AUDIT: &str = "turn_audit";
/// `capture_hook.SETTLED`: a Stop that ended a capture turn.
pub const SETTLED: &str = "settled";

/// The prompts the hooks saw and the outside tools each session called,
/// in this process only (`recall.WORDS`, `outside_input.OUTSIDE`), and
/// the recall surface's per-session state the hook routes share
/// (`build_app`'s one `RecallState`, `daemon.py` 1050).
#[derive(Debug, Default)]
pub struct Heard {
    pub words: WordsSeen,
    pub outside: OutsideSeen,
    pub recall: crate::recall_state::RecallState,
}

/// What the tool side reads of [`Heard`]; `store_path` is
/// `str(store.path)` throughout.
pub trait HeardReads {
    /// `WORDS.seen(store_path, checkout)`.
    fn words_seen(&self, store_path: &[u32], checkout: &[u32]) -> bool;
    /// `WORDS.holds(store_path, checkout, quote)`.
    fn words_hold(&self, store_path: &[u32], checkout: &[u32], quote: &[u32]) -> bool;
    /// `OUTSIDE.tools(store_path, session)`.
    fn outside_tools(&self, store_path: &[u32], session: Option<&[u32]>) -> Vec<PyStr>;
}

impl HeardReads for Heard {
    fn words_seen(&self, store_path: &[u32], checkout: &[u32]) -> bool {
        self.words.seen(store_path, checkout)
    }
    fn words_hold(&self, store_path: &[u32], checkout: &[u32], quote: &[u32]) -> bool {
        self.words.holds(store_path, checkout, quote)
    }
    fn outside_tools(&self, store_path: &[u32], session: Option<&[u32]>) -> Vec<PyStr> {
        self.outside.tools(store_path, session)
    }
}

impl Heard {
    pub fn new() -> Self {
        Self::default()
    }
}

/// `_json_body`: the body's JSON object, or an empty dict where it is
/// malformed, over-deep, not UTF-8, UTF-16 or UTF-32, or not an object.
pub fn json_body(body: &[u8]) -> PyValue {
    match loads_bytes(body) {
        Ok(value @ PyValue::Dict(_)) => value,
        _ => PyValue::Dict(Vec::new()),
    }
}

/// `_text(payload, name)`: a non-empty `str` field.
pub fn text(payload: &PyValue, name: &str) -> Option<PyStr> {
    match payload.get(name) {
        Some(PyValue::Str(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// `_cwd_of(payload)`: the `cwd` text the route makes its `Path` of. The
/// `Path` (its spelling on the platform's flavour) is the body's.
pub fn cwd_of(payload: &PyValue) -> Option<PyStr> {
    text(payload, "cwd")
}

/// `_posted(payload)`: `location`, `machine` and `answers`, in that order,
/// each where it is a dict.
pub fn posted(payload: &PyValue) -> PyValue {
    PyValue::Dict(
        ["location", "machine", "answers"]
            .into_iter()
            .filter_map(|name| match payload.get(name) {
                Some(v @ PyValue::Dict(_)) => Some((PyValue::str(name), v.clone())),
                _ => None,
            })
            .collect(),
    )
}

/// `f"{exc.__class__.__name__}: {exc}"`.
pub fn error_text(exc: &PyException) -> PyStr {
    let mut out = cps(&exc.class);
    out.extend(cps(": "));
    out.extend_from_slice(&exc.message);
    out
}

/// A `str()` the route takes of a payload value, raising as `str` does.
fn str_of(value: &PyValue) -> Result<PyStr, PyException> {
    py_str_limited(value).map_err(|e| PyException {
        class: e.name().to_owned(),
        message: cps(match e {
            PyError::RecursionError => "maximum recursion depth exceeded while getting the repr of an object",
            _ => "Exceeds the limit (4300 digits) for integer string conversion; use sys.set_int_max_str_digits() to increase the limit",
        }),
    })
}

fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        items
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

fn texts(items: &[PyStr]) -> PyValue {
    PyValue::List(items.iter().cloned().map(PyValue::Str).collect())
}

fn opt(text: Option<&PyStr>) -> PyValue {
    text.map_or(PyValue::None, |t| PyValue::Str(t.clone()))
}

/// Whether a float `JSONResponse` refuses (`allow_nan=False`) is anywhere
/// in `value`.
fn non_finite(value: &PyValue) -> bool {
    let mut todo = vec![value];
    while let Some(v) = todo.pop() {
        match v {
            PyValue::Float(f) if !f.is_finite() => return true,
            PyValue::Tuple(items) | PyValue::List(items) => todo.extend(items),
            PyValue::Dict(items) => todo.extend(items.iter().flat_map(|(k, v)| [k, v])),
            _ => {}
        }
    }
    false
}

/// `JSONResponse(value, status)`, its `allow_nan=False` raise included.
pub fn json_response(status: u16, value: &PyValue) -> Reply {
    if non_finite(value) {
        return internal_error();
    }
    json_reply(status, value)
}

/// `_failed(surface, exc)`: the 500 a hook body's raise answers.
pub fn failed(surface: &str, exc: &PyException) -> Reply {
    json_response(
        500,
        &dict(vec![
            ("stdout", PyValue::str("")),
            ("surface", PyValue::str(surface)),
            ("ids", PyValue::List(Vec::new())),
            ("chars", PyValue::int(0)),
            ("rule", PyValue::None),
            ("event_id", PyValue::None),
            ("error", PyValue::Str(error_text(exc))),
        ]),
    )
}

/// `HookResult.to_response()`.
pub fn hook_response(result: &HookResult) -> PyValue {
    let mut items = vec![
        ("stdout", PyValue::Str(result.stdout.clone())),
        ("surface", PyValue::Str(result.surface.clone())),
        ("ids", texts(&result.ids)),
        ("chars", PyValue::int(result.chars as i128)),
        ("rule", PyValue::Str(result.rule.clone())),
        ("event_id", opt(result.event_id.as_ref())),
    ];
    if let Some(m) = result.membership.as_ref().filter(|m| truthy(m)) {
        items.push(("membership", m.clone()));
    }
    dict(items)
}

/// `HookResult.empty(surface)`.
pub fn empty(surface: &str) -> HookResult {
    HookResult::new(Vec::new(), surface, Vec::new(), 0, None, None)
}

/// `rule_check._answer()` with nothing to say.
pub fn rule_answer() -> PyValue {
    dict(vec![
        ("stdout", PyValue::str("")),
        ("surface", PyValue::str(RULE_CHECK)),
        ("ids", PyValue::List(Vec::new())),
        ("hook_output", PyValue::str("")),
    ])
}

/// `capture_hook.hook_output(instruction)`: `json.dumps` of the Stop's
/// `hookSpecificOutput`, ASCII, with `, ` and `: `.
pub fn capture_hook_output(instruction: &[u32]) -> Result<PyStr, PyException> {
    let value = dict(vec![(
        "hookSpecificOutput",
        dict(vec![
            ("hookEventName", PyValue::str("Stop")),
            ("additionalContext", PyValue::Str(instruction.to_vec())),
        ]),
    )]);
    dumps(&value, DumpOptions::DEFAULT).map_err(|e| PyException {
        class: e.name().to_owned(),
        message: Vec::new(),
    })
}

/// `capture_hook.StopStep`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopStep {
    pub action: PyStr,
    pub batch: PyStr,
    pub instruction: Option<PyStr>,
}

impl StopStep {
    /// `to_dict()`.
    pub fn to_dict(&self) -> PyValue {
        dict(vec![
            ("action", PyValue::Str(self.action.clone())),
            ("batch", PyValue::Str(self.batch.clone())),
        ])
    }
}

/// `recall.session_brief`'s keyword arguments from the payload.
#[derive(Clone, Debug, PartialEq)]
pub struct BriefArgs {
    pub session_id: PyStr,
    pub source: Option<PyStr>,
    pub harness: Option<PyStr>,
    pub transcript_path: Option<PyStr>,
    pub agent_id: Option<PyStr>,
    pub agent_type: Option<PyStr>,
    pub cwd: Option<PyStr>,
    pub posted: PyValue,
}

/// `recall.prompt_recall`'s keyword arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct PromptArgs {
    pub prompt: PyStr,
    /// `str(session_id)`.
    pub session_id: PyStr,
    pub harness: Option<PyStr>,
    pub prompt_id: Option<PyStr>,
    pub transcript_path: Option<PyStr>,
    pub cwd: Option<PyStr>,
    pub posted: PyValue,
}

/// What `pre_tool_check` holds past its outside note.
#[derive(Clone, Debug, PartialEq)]
pub struct RuleArgs {
    pub payload: PyValue,
    /// The payload's `session_id`, a truthy value of any type.
    pub session_id: PyValue,
    pub cwd: Option<PyStr>,
    pub posted: PyValue,
}

/// `hook.audit_transcript`'s keyword arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct AuditArgs {
    /// `str(transcript)`, the text the route makes its `Path` of.
    pub transcript_path: PyStr,
    /// `str(session_id)`.
    pub session_id: PyStr,
    pub cwd: Option<PyStr>,
    pub dry_run: bool,
    pub assistant_message: Option<PyStr>,
    pub harness: Option<PyStr>,
    pub prompt_id: Option<PyStr>,
    pub posted: PyValue,
}

/// What a body not bound raises.
pub fn not_ported(what: &str) -> PyException {
    PyException {
        class: "NotImplementedError".to_owned(),
        message: cps(&format!("{what} is not ported to the native daemon")),
    }
}

/// The bodies the hook routes call, each on a hook worker with its store
/// (`Conn`); the configuration and the recall state are the implementor's.
/// Each default raises [`not_ported`].
pub trait HookBodies: Send + Sync + 'static {
    type Conn;
    /// `str(store.path)`, the key of the process's notes.
    fn store_path(&self, conn: &Self::Conn) -> PyStr;
    /// The process's notes the bodies keep.
    fn heard(&self) -> &Heard;
    /// `recall.session_brief` past `if not session_id`.
    fn session_brief(&self, _: &mut Self::Conn, _: BriefArgs) -> Result<HookResult, PyException> {
        Err(not_ported("recall.session_brief"))
    }
    /// `recall.prompt_recall`.
    fn prompt_recall(&self, _: &mut Self::Conn, _: PromptArgs) -> Result<HookResult, PyException> {
        Err(not_ported("recall.prompt_recall"))
    }
    /// `rule_check.pre_tool_check` from `checked_targets` on.
    fn rule_check(&self, _: &mut Self::Conn, _: RuleArgs) -> Result<PyValue, PyException> {
        Err(not_ported("rule_check.pre_tool_check"))
    }
    /// `capture_hook.on_stop(config, store, payload)`.
    fn on_stop(&self, _: &mut Self::Conn, _: &PyValue) -> Result<Option<StopStep>, PyException> {
        Err(not_ported("capture_hook.on_stop"))
    }
    /// `hook.audit_transcript`.
    fn audit_transcript(
        &self,
        _: &mut Self::Conn,
        _: AuditArgs,
    ) -> Result<Option<PyValue>, PyException> {
        Err(not_ported("hook.audit_transcript"))
    }
    /// `capture_hook.hook_output`, run off the pool.
    fn hook_output(&self, instruction: &[u32]) -> Result<PyStr, PyException> {
        capture_hook_output(instruction)
    }
    /// `capture_hook.close_failed(store, batch_id)`.
    fn close_failed(&self, _: &mut Self::Conn, _: &[u32]) -> Result<(), PyException> {
        Err(not_ported("capture_hook.close_failed"))
    }
}

/// Why `await workers.run(body)` gave no value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unanswered {
    /// An `Exception`: the pool stopped (RuntimeError), the worker's store
    /// would not open, or the body raised.
    Raised(PyException),
    /// A `BaseException` no route catches (the job cancelled or dropped):
    /// Starlette's `ServerErrorMiddleware` answers.
    Base,
}

/// A job for the hook pool.
pub type Job<C, T> = Box<dyn FnOnce(&mut C) -> T + Send>;

/// `await workers.run(body)` over the hook pool.
pub trait HookPool<C>: Send + Sync {
    fn run<T: Send + 'static>(
        &self,
        job: Job<C, T>,
    ) -> impl Future<Output = Result<T, Unanswered>> + Send;
}

/// The four routes over one set of bodies and the daemon's log.
pub struct HookRoutes<B: HookBodies> {
    pub bodies: Arc<B>,
    pub log: Arc<dyn WorkersLog>,
}

impl<B: HookBodies> Clone for HookRoutes<B> {
    fn clone(&self) -> Self {
        HookRoutes {
            bodies: Arc::clone(&self.bodies),
            log: Arc::clone(&self.log),
        }
    }
}

fn warn(log: &dyn WorkersLog, what: &str, exc: &PyException) {
    let error = crate::json::utf8_text(&error_text(exc));
    log.warning(&format!("{what}: {error}"));
}

impl<B: HookBodies> HookRoutes<B> {
    pub fn new(bodies: Arc<B>, log: Arc<dyn WorkersLog>) -> Self {
        HookRoutes { bodies, log }
    }

    /// The answer of a route whose body gives a `HookResult`.
    fn recall_reply(
        &self,
        route: &str,
        surface: &str,
        outcome: Result<Result<HookResult, PyException>, Unanswered>,
    ) -> Reply {
        match flatten(outcome) {
            Ok(result) => json_response(200, &hook_response(&result)),
            Err(Unanswered::Raised(exc)) => {
                warn(&*self.log, &format!("hook {route} failed"), &exc);
                failed(surface, &exc)
            }
            Err(Unanswered::Base) => internal_error(),
        }
    }

    /// `POST /api/v1/hook/session-start`.
    pub async fn session_start<P: HookPool<B::Conn>>(&self, pool: &P, body: &[u8]) -> Reply {
        let payload = json_body(body);
        let bodies = Arc::clone(&self.bodies);
        let job: Job<B::Conn, _> = Box::new(move |conn| {
            // `session_brief`'s first gate: no session, nothing shown.
            let Some(session_id) = text(&payload, "session_id") else {
                return Ok(empty(SESSION_BRIEF));
            };
            bodies.session_brief(
                conn,
                BriefArgs {
                    session_id,
                    source: text(&payload, "source"),
                    harness: text(&payload, "harness"),
                    transcript_path: text(&payload, "transcript_path"),
                    agent_id: text(&payload, "agent_id"),
                    agent_type: text(&payload, "agent_type"),
                    cwd: cwd_of(&payload),
                    posted: posted(&payload),
                },
            )
        });
        let outcome = pool.run(job).await;
        self.recall_reply("session-start", SESSION_BRIEF, outcome)
    }

    /// `POST /api/v1/hook/prompt`.
    pub async fn prompt<P: HookPool<B::Conn>>(&self, pool: &P, body: &[u8]) -> Reply {
        let payload = json_body(body);
        let prompt = text(&payload, "prompt");
        let session = payload.get("session_id").cloned().unwrap_or(PyValue::None);
        let Some(prompt) = prompt.filter(|_| truthy(&session)) else {
            return json_response(200, &hook_response(&empty(PROMPT_RECALL)));
        };
        let bodies = Arc::clone(&self.bodies);
        let job: Job<B::Conn, _> = Box::new(move |conn| {
            let args = PromptArgs {
                prompt,
                session_id: str_of(&session)?,
                harness: text(&payload, "harness"),
                prompt_id: text(&payload, "prompt_id"),
                transcript_path: text(&payload, "transcript_path"),
                cwd: cwd_of(&payload),
                posted: posted(&payload),
            };
            bodies.prompt_recall(conn, args)
        });
        let outcome = pool.run(job).await;
        self.recall_reply("prompt", PROMPT_RECALL, outcome)
    }

    /// `POST /api/v1/hook/pre-tool`.
    pub async fn pre_tool<P: HookPool<B::Conn>>(&self, pool: &P, body: &[u8]) -> Reply {
        let payload = json_body(body);
        let bodies = Arc::clone(&self.bodies);
        let job: Job<B::Conn, _> = Box::new(move |conn| {
            let session_id = payload.get("session_id").cloned().unwrap_or(PyValue::None);
            if !truthy(&session_id) {
                return Ok(rule_answer());
            }
            let store_path = bodies.store_path(conn);
            if note_pre_tool(&bodies.heard().outside, &store_path, &payload) {
                return Ok(rule_answer());
            }
            let cwd = cwd_of(&payload);
            let posted = posted(&payload);
            bodies.rule_check(
                conn,
                RuleArgs {
                    payload,
                    session_id,
                    cwd,
                    posted,
                },
            )
        });
        match flatten(pool.run(job).await) {
            Ok(result) => json_response(200, &result),
            Err(Unanswered::Raised(exc)) => {
                warn(&*self.log, "hook pre-tool failed", &exc);
                failed(RULE_CHECK, &exc)
            }
            Err(Unanswered::Base) => internal_error(),
        }
    }

    /// `POST /api/v1/hook/stop`: the capture half, then the turn audit.
    pub async fn stop<P: HookPool<B::Conn>>(&self, pool: &P, body: &[u8]) -> Reply {
        let payload = json_body(body);
        let none = PyValue::None;
        let transcript = payload.get("transcript_path").unwrap_or(&none).clone();
        let session = payload.get("session_id").unwrap_or(&none).clone();
        let mut quiet: Vec<(&str, PyValue)> = vec![
            ("stdout", PyValue::str("")),
            ("result", PyValue::None),
            ("surface", PyValue::str(TURN_AUDIT)),
            ("ids", PyValue::List(Vec::new())),
            ("chars", PyValue::int(0)),
            ("rule", PyValue::None),
            ("event_id", PyValue::None),
        ];
        if !truthy(&transcript) || !truthy(&session) {
            return json_response(200, &dict(quiet));
        }
        let bodies = Arc::clone(&self.bodies);
        let log = Arc::clone(&self.log);
        let held = payload.clone();
        let job: Job<B::Conn, _> =
            Box::new(move |conn| stop_body(&*bodies, &*log, conn, &held, &transcript, &session));
        let (result, step, audit_error) = match flatten(pool.run(job).await) {
            Ok(answer) => answer,
            Err(Unanswered::Raised(exc)) => {
                warn(&*self.log, "hook stop failed", &exc);
                quiet.push(("error", PyValue::Str(error_text(&exc))));
                return json_response(500, &dict(quiet));
            }
            Err(Unanswered::Base) => return internal_error(),
        };
        if let Some(step) = step {
            quiet.push(("capture", step.to_dict()));
            if let Some(instruction) = &step.instruction {
                match self.bodies.hook_output(instruction) {
                    Ok(output) => quiet.push(("hook_output", PyValue::Str(output))),
                    Err(exc) => {
                        let error = error_text(&exc);
                        self.log.warning(&format!(
                            "capture reply failed: {}",
                            crate::json::utf8_text(&error)
                        ));
                        let bodies = Arc::clone(&self.bodies);
                        let batch = step.batch.clone();
                        let job: Job<B::Conn, _> =
                            Box::new(move |conn| bodies.close_failed(conn, &batch));
                        // `contextlib.suppress(Exception)`: a BaseException
                        // still reaches Starlette.
                        if let Err(Unanswered::Base) = pool.run(job).await {
                            return internal_error();
                        }
                        quiet.push(("error", PyValue::Str(error)));
                        return json_response(500, &dict(quiet));
                    }
                }
            }
        }
        if let Some(error) = audit_error {
            quiet.push(("error", PyValue::Str(error)));
        }
        let Some(result) = result else {
            return json_response(200, &dict(quiet));
        };
        let stdout = if truthy(payload.get("quiet").unwrap_or(&PyValue::Bool(true))) {
            Vec::new()
        } else {
            let options = DumpOptions {
                sort_keys: true,
                ..DumpOptions::DEFAULT
            };
            match dumps(&result, options) {
                Ok(text) => text,
                Err(_) => return internal_error(),
            }
        };
        // `result.get(...)`: AttributeError on anything but a dict.
        let Some(rule) = (match &result {
            PyValue::Dict(_) => Some(
                result
                    .get("threshold_rule")
                    .cloned()
                    .unwrap_or(PyValue::None),
            ),
            _ => None,
        }) else {
            return internal_error();
        };
        let chars = stdout.len();
        for (name, value) in quiet.iter_mut() {
            match *name {
                "stdout" => *value = PyValue::Str(stdout.clone()),
                "result" => *value = result.clone(),
                "chars" => *value = PyValue::int(chars as i128),
                "rule" => *value = rule.clone(),
                _ => {}
            }
        }
        json_response(200, &dict(quiet))
    }
}

type StopAnswer = (Option<PyValue>, Option<StopStep>, Option<PyStr>);

/// The Stop's body on the worker: the capture half, whose raise is
/// logged and costs nothing, then the audit, whose raise is the route's
/// unless an opened capture has an instruction to hand over.
fn stop_body<B: HookBodies>(
    bodies: &B,
    log: &dyn WorkersLog,
    conn: &mut B::Conn,
    payload: &PyValue,
    transcript: &PyValue,
    session: &PyValue,
) -> Result<StopAnswer, PyException> {
    let step = match bodies.on_stop(conn, payload) {
        Ok(step) => step,
        Err(exc) => {
            warn(log, "capture at stop failed", &exc);
            None
        }
    };
    if step.as_ref().is_some_and(|s| is_settled(&s.action)) {
        return Ok((None, step, None));
    }
    let audited = (|| {
        let args = AuditArgs {
            transcript_path: str_of(transcript)?,
            session_id: str_of(session)?,
            cwd: cwd_of(payload),
            dry_run: truthy(payload.get("dry_run").unwrap_or(&PyValue::Bool(false))),
            assistant_message: text(payload, "last_assistant_message"),
            harness: text(payload, "harness"),
            prompt_id: text(payload, "prompt_id"),
            posted: posted(payload),
        };
        bodies.audit_transcript(conn, args)
    })();
    match audited {
        Ok(result) => Ok((result, step, None)),
        Err(exc) => {
            if step.as_ref().is_none_or(|s| s.instruction.is_none()) {
                return Err(exc);
            }
            warn(log, "hook stop audit failed", &exc);
            Ok((None, step, Some(error_text(&exc))))
        }
    }
}

fn is_settled(action: &[u32]) -> bool {
    action.iter().copied().eq(SETTLED.chars().map(u32::from))
}

fn flatten<T>(outcome: Result<Result<T, PyException>, Unanswered>) -> Result<T, Unanswered> {
    outcome.and_then(|r| r.map_err(Unanswered::Raised))
}
