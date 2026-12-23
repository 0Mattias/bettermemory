//! `recall.py`'s `_caller_resolution` (1612-1633), `_prompt_turn`
//! (1636-1732) and the head of `session_brief` (727-800, to its
//! `Exchange` answer), with `recall_admission._resolve_caller`'s `where`
//! (190-225): the decisions a hook makes before it reads any record.
//!
//! The machine is a [`TurnHost`]: the caller's resolution
//! (`location.resolve_hook`), `WORDS.remember`, the admission of a
//! surface and `origin.capture_caller(cwd)`. The daemon passes no
//! `resolution`, `origin` or `store=None`, so the branches for them are
//! not taken here.

use crate::hook_stop_side::DEFAULT_HARNESS;
use crate::location_answer::Exchange;
use crate::owner_probe::{owner_text, EngineStop};
use crate::pyvalue::{PyStr, PyValue};
use crate::recall::choose::HookResult;
use crate::recall_prompt::PyException;
use crate::recall_settle::Key;
use crate::store::caller::{Resolution, Surface};
use crate::unicode::cps;

/// The surface names of the two hooks' results.
pub const PROMPT_SURFACE: &str = "prompt_recall";
pub const BRIEF_SURFACE: &str = "session_brief";

/// What `_resolve_caller` answers: a resolution, the next question of the
/// witness exchange, or None where the resolution raised (logged).
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Resolved {
    Resolution(Resolution),
    Asked(Exchange),
    Raised,
}

impl Resolved {
    /// The resolution, where there is one.
    pub fn resolution(&self) -> Option<&Resolution> {
        match self {
            Resolved::Resolution(r) => Some(r),
            _ => None,
        }
    }
}

/// What a turn reads of `admission_for(surface, store, resolution)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admitted {
    pub nothing: Option<PyStr>,
    pub in_project: bool,
}

/// The machine a hook's turn reads.
pub trait TurnHost {
    /// `origin.capture_caller(cwd)`'s answer.
    type Caller;
    /// `_caller_resolution(None, store=..., cwd=..., posted=...,
    /// session_id=...)`.
    fn resolve(&mut self) -> Result<Resolved, PyException>;
    /// `WORDS.remember(store.path, checkout, words)`.
    fn remember(&mut self, checkout: &[u32], words: &[u32]);
    /// `admission_for(surface, store, resolution)`.
    fn admission(
        &mut self,
        surface: Surface,
        resolution: Option<&Resolution>,
    ) -> Result<Admitted, PyException>;
    /// `origin.capture_caller(cwd)`.
    fn capture_caller(&mut self) -> Result<Self::Caller, PyException>;
}

/// `_resolve_caller`'s `where`: the hook's cwd, else the origin's, else
/// the request's declaration (`identity.workspace_declaration()`), else
/// None.
pub fn caller_where(
    cwd: Option<&[u32]>,
    origin_cwd: Option<&[u32]>,
    declared: impl FnOnce() -> Option<PyStr>,
) -> Option<PyStr> {
    if let Some(cwd) = cwd {
        return Some(cwd.to_vec());
    }
    if let Some(c) = origin_cwd.filter(|c| !c.is_empty()) {
        return Some(c.to_vec());
    }
    declared()
}

/// The warning `_resolve_caller` logs for a resolution that raised.
pub fn resolution_failed_line(exc: &PyException) -> PyStr {
    let mut line = cps(&format!("membership resolution failed: {}: ", exc.class));
    line.extend_from_slice(&exc.message);
    line
}

fn engine(e: EngineStop) -> PyException {
    PyException {
        class: "NotImplementedError".to_owned(),
        message: cps(&e.0),
    }
}

/// The result that carries the exchange's next question.
fn asked(surface: &str, exchange: &Exchange) -> Result<HookResult, PyException> {
    let reply = exchange.to_reply().map_err(|e| PyException {
        class: e.name().to_owned(),
        message: Vec::new(),
    })?;
    let membership = PyValue::Dict(vec![(PyValue::str("ask"), reply)]);
    Ok(HookResult::new(
        Vec::new(),
        surface,
        Vec::new(),
        0,
        None,
        Some(membership),
    ))
}

/// `HookResult.empty(surface)`.
fn empty(surface: &str, membership: Option<PyValue>) -> HookResult {
    HookResult::new(Vec::new(), surface, Vec::new(), 0, None, membership)
}

/// A prompt turn `_prompt_turn` let through to the probe.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn<C> {
    pub mode: PyStr,
    pub query: PyStr,
    pub resolution: Option<Resolution>,
    pub surface: Surface,
    pub remint: Option<PyValue>,
    pub key: Key,
    pub caller: C,
    /// The empty answer, carrying the re-mint where there is one.
    pub empty: HookResult,
}

/// What `_prompt_turn` answers.
#[derive(Clone, Debug, PartialEq)]
pub enum Front<C> {
    /// An early answer.
    Answer(HookResult),
    Turn(Box<Turn<C>>),
}

/// `_prompt_turn(empty, prompt=..., session_id=..., harness=..., ...)`
/// with `config.behavior.prompt_recall` as `mode` (None where it is not a
/// text).
pub fn prompt_turn<H: TurnHost>(
    host: &mut H,
    mode: Option<&[u32]>,
    prompt: &[u32],
    session_id: &[u32],
    harness: Option<&[u32]>,
) -> Result<Front<H::Caller>, PyException> {
    let surface_name = PROMPT_SURFACE;
    let Some(mode) = mode.filter(|m| *m == cps("project") || *m == cps("everywhere")) else {
        return Ok(Front::Answer(empty(surface_name, None)));
    };
    let Some(query) = owner_text(prompt, true).map_err(engine)? else {
        return Ok(Front::Answer(empty(surface_name, None)));
    };
    let resolved = host.resolve()?;
    if let Resolved::Asked(exchange) = &resolved {
        return asked(surface_name, exchange).map(Front::Answer);
    }
    let resolution = resolved.resolution().cloned();
    if let Some(checkout) = resolution.as_ref().and_then(|r| r.checkout.as_ref()) {
        if let Some(whole) = owner_text(prompt, false).map_err(engine)? {
            if !whole.is_empty() {
                host.remember(checkout, &whole);
            }
        }
    }
    let surface = if mode == cps("project") {
        Surface::PromptRecall
    } else {
        Surface::SearchUnscoped
    };
    let admitted = host.admission(surface, resolution.as_ref())?;
    if admitted.nothing.is_some() {
        let said = match &resolution {
            Some(r) => r.lines.join(&u32::from(b'\n')),
            None => Vec::new(),
        };
        let chars = said.len();
        return Ok(Front::Answer(HookResult::new(
            said,
            surface_name,
            Vec::new(),
            chars,
            None,
            None,
        )));
    }
    let remint = resolution
        .as_ref()
        .filter(|r| r.remint_token)
        .map(|_| PyValue::Dict(vec![(PyValue::str("remint"), PyValue::Bool(true))]));
    let empty = empty(surface_name, remint.clone());
    let key = (
        harness.map_or_else(|| cps(DEFAULT_HARNESS), <[u32]>::to_vec),
        session_id.to_vec(),
    );
    let caller = host.capture_caller()?;
    if surface == Surface::PromptRecall && !admitted.in_project {
        return Ok(Front::Answer(empty));
    }
    Ok(Front::Turn(Box::new(Turn {
        mode: mode.to_vec(),
        query,
        resolution,
        surface,
        remint,
        key,
        caller,
        empty,
    })))
}

/// What the head of `session_brief` answers.
#[derive(Clone, Debug, PartialEq)]
pub enum BriefFront {
    /// The exchange's next question.
    Answer(HookResult),
    /// The caller's resolution, None where it raised.
    Resolved(Option<Resolution>),
}

/// `session_brief` from its configuration through `_caller_resolution`
/// and the `Exchange` answer.
pub fn brief_head<H: TurnHost>(host: &mut H) -> Result<BriefFront, PyException> {
    match host.resolve()? {
        Resolved::Asked(exchange) => asked(BRIEF_SURFACE, &exchange).map(BriefFront::Answer),
        Resolved::Resolution(r) => Ok(BriefFront::Resolved(Some(r))),
        Resolved::Raised => Ok(BriefFront::Resolved(None)),
    }
}
