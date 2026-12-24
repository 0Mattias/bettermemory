//! `handlers/write.py` unit h_write-1: the leaves of `memory_write` the
//! ENG-408 design carries with the reference's behaviour. The capture
//! token and its admission (`capture.token_of`, `_admit_capture`,
//! `_CaptureWrite`, `_CAPTURE_TOKEN_HINTS`, `_END_CAPTURE`), the policy
//! check (`_check_write_policy`), the payload (`_write_payload`), the
//! duplicate's corroboration (`_corroborate_duplicate`), the capture
//! refusal hints (`_CAPTURE_REFUSAL_HINTS`, `_capture_refusal_hint`) and
//! the commit's arguments (`_commit_args`, `_CommitArgs`).
//!
//! `memory_write` itself is rebuilt to the ENG-408 design by a later
//! unit. Everything these leaves read of the store, the request and the
//! units not yet built comes through [`WriteDeps`].

use crate::handler_checks::{validate_write_payload, WriteArgs, WritePayload};
use crate::handler_log::recorder_failure;
use crate::identity::Actor;
use crate::origin_model::CapturedOrigin;
use crate::policy::PolicyRefusal;
use crate::pyvalue::{PyStr, PyValue};
use crate::search_dedup::SimilarHit;
use crate::store::exception::StoreException;
use crate::tool_handlers::Failure;
use crate::unicode::cps;
use crate::write_gates::{GateContext, Reject};

/// `capture.py`'s names `handler_write` uses, defined in
/// [`crate::capture_batch`].
pub use crate::capture_batch::{
    token_of, BATCH_CLOSED, BATCH_EXPIRED, SOURCE_PREFIX, TOKEN_UNKNOWN,
};
/// The rule `_admit_capture` names when the session does not join.
pub const SESSION_MISMATCH: &str = "capture_session_mismatch";

/// The gate refusals a write passes with an acknowledge flag, sorted. The
/// reference names them no more: no refusal carries related memories.
pub const ACKNOWLEDGEABLE: [&str; 3] =
    ["scope_mismatch", "transient_warning", "user_claim_warning"];

macro_rules! end_capture {
    () => {
        "Do not write it without the capture: source. End the capture: write nothing more, \
         stop, and tell the user in one short line what you saved."
    };
}

/// `_END_CAPTURE`.
pub const END_CAPTURE: &str = end_capture!();

/// `_CAPTURE_TOKEN_HINTS`, in the reference's order.
pub const CAPTURE_TOKEN_HINTS: [(&str, &str); 4] = [
    (
        TOKEN_UNKNOWN,
        "Not written. No capture batch has this token. Copy the token exactly from the \
         capture instruction. If you were not asked to capture, drop the capture: source.",
    ),
    (
        BATCH_CLOSED,
        concat!(
            "Not written. This capture batch has settled and takes no more writes. ",
            end_capture!()
        ),
    ),
    (
        BATCH_EXPIRED,
        concat!(
            "Not written. This capture batch expired before it settled. ",
            end_capture!()
        ),
    ),
    (
        SESSION_MISMATCH,
        concat!(
            "Not written. This capture batch belongs to another conversation. ",
            end_capture!()
        ),
    ),
];

/// `_CAPTURE_REFUSAL_HINTS`, in the reference's order.
pub const CAPTURE_REFUSAL_HINTS: [(&str, &str); 7] = [
    (
        "credential_warning",
        "Not written. The body holds a secret-shaped value (an API key, private key, token or \
         password). Leave the value out of the body and write it again with the same source, \
         or skip it.",
    ),
    (
        "control_token_warning",
        "Not written. The body holds a model's chat-template control token. Write the token's \
         bare name without its delimiters, or leave it out; for a `Human:` or `Assistant:` line \
         (kind `anthropic`), quote the line or name the speaker another way. Write it again with \
         the same source, or skip it.",
    ),
    (
        "transient_warning",
        "Not written. The body holds state that will not be true in a week. Write only the \
         durable part, without the time-bound words, and with the same source, or skip it.",
    ),
    (
        "user_claim_warning",
        "Not written. The body reads as a claim about the user. When it records a project or \
         tool fact, rephrase it with that subject instead of the user (\"the tool needs ...\", \
         not \"the user wants ...\"). When it is about the user, write it again with \
         category=\"user-inference\" (rule 8). Either way, keep the same source.",
    ),
    (
        "scope_mismatch",
        "The body cites paths or project names that suggest this memory belongs to another \
         scope as well. Add the scope of the project the body names from `suggested_scopes` to \
         the declared list, or leave that reference out of the body when the claim does not \
         need it, and write it again with the same source.",
    ),
    (
        "duplicate",
        "Not written. The store already holds this memory. Skip it: a capture does not update \
         stored memories.",
    ),
    (
        "previously_removed",
        "Not written. A memory saying this was removed before. Skip it.",
    ),
];

fn lookup(table: &[(&str, &'static str)], key: &[u32]) -> Option<&'static str> {
    table.iter().find(|(k, _)| cps(k) == key).map(|&(_, v)| v)
}

/// The capture batch `capture.Batch` names by its `batch` field.
pub trait CaptureBatchId {
    /// `batch.batch`.
    fn batch(&self) -> PyStr;
}

/// `_CaptureWrite`: the batch a capture write joined and the session
/// evidence its member row records. `review` is None: the reference's
/// deferred review left with the capture's closing call.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptureWrite<B> {
    pub batch: B,
    pub harness_session: Option<PyStr>,
    pub server_session: Option<PyStr>,
    pub joined_by: PyStr,
    pub review: Option<PyValue>,
}

/// What `_admit_capture` answers: the refusal to return, or the batch.
#[derive(Clone, Debug, PartialEq)]
pub enum Admission<B> {
    Refused(PyValue),
    Joined(CaptureWrite<B>),
}

/// The config values `_validate_write_payload` is handed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WriteLimits {
    pub allowed_scopes: Vec<PyStr>,
    pub max_content_bytes: i64,
    pub min_content_tokens: i64,
    pub max_scopes_per_write: i64,
}

/// `force` and the four acknowledge flags of the call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub force: bool,
    pub acknowledge_transient: bool,
    pub acknowledge_scope_mismatch: bool,
    pub acknowledge_credential: bool,
    pub acknowledge_user_claim: bool,
}

/// The payload `_write_payload` builds: the validated fields, then the
/// keys it sets (`capture`, `origin`, `caller`, `actor`, `claims`,
/// `links`; None where the dict lacks the key, except `origin` and
/// `actor`, which it always holds).
#[derive(Clone, Debug, PartialEq)]
pub struct Payload<B, C> {
    pub checked: WritePayload,
    pub capture: Option<CaptureWrite<B>>,
    pub origin: Option<CapturedOrigin>,
    pub caller: Option<C>,
    pub actor: Option<Actor>,
    pub claims: Option<Vec<PyStr>>,
    pub links: Option<Vec<PyValue>>,
}

/// The call's own arguments `_write_payload` validates.
#[derive(Clone, Copy, Debug)]
pub struct WriteCall<'a> {
    pub content: &'a [u32],
    pub scopes: &'a [PyStr],
    pub confidence: &'a [u32],
    pub source: &'a [u32],
    pub category: &'a [u32],
}

/// What the carried leaves read beyond their arguments. The binding
/// implements it over the store, the config and the request.
pub trait WriteDeps {
    /// `capture.Batch`.
    type Batch: CaptureBatchId;
    /// `location.Caller`, kept in the payload by `_payload_caller`.
    type Caller;
    /// `recorder.record(kind, **fields)`, `fields` a dict in order: `Err`
    /// with what the recorder raises (`write` is a state row, so its
    /// sink's failure too), the exception itself so a busy store stays
    /// retryable ([`recorder_failure`]).
    fn record(&mut self, kind: &str, fields: PyValue) -> Result<(), StoreException>;
    /// `config.scopes.allowed` and three `config.behavior` values.
    fn limits(&self) -> WriteLimits;
    /// `policy.check_overrides(config, tool, force=, acknowledge=)`.
    fn check_overrides(
        &self,
        tool: &str,
        force: bool,
        acknowledge: &dyn Fn(&str) -> bool,
    ) -> Result<(), PolicyRefusal>;
    /// `capture.batch_for_token(store, token)`: (batch, why).
    fn batch_for_token(&mut self, token: &[u32]) -> (Option<Self::Batch>, Option<PyStr>);
    /// `capture.joined_by(store, batch, harness_session=, server_session=)`.
    fn joined_by(
        &mut self,
        batch: &Self::Batch,
        harness_session: Option<&[u32]>,
        server_session: &[u32],
    ) -> Option<PyStr>;
    /// `identity.current()`'s `harness_session`.
    fn current_harness_session(&mut self) -> Option<PyStr>;
    /// `identity.current_actor()`.
    fn current_actor(&mut self) -> Option<Actor>;
    /// `_handlers.capture_origin()`.
    fn capture_origin(&mut self) -> Option<CapturedOrigin>;
    /// `origin.follow_unsettled(origin)`.
    fn follow_unsettled(&mut self, origin: &CapturedOrigin) -> bool;
    /// `_payload_caller(deps, payload)` (h_write-4): resolves the caller
    /// and keeps it in the payload.
    fn payload_caller(
        &mut self,
        payload: &mut Payload<Self::Batch, Self::Caller>,
    ) -> Result<(), Failure>;
    /// `_validate_declared_claims(claims, worktree_root=, surface=, refusal=)`.
    fn validate_declared_claims(
        &mut self,
        claims: &[PyStr],
        worktree_root: Option<&[u32]>,
        surface: &str,
        refusal: Option<&[u32]>,
    ) -> Result<Vec<PyStr>, Failure>;
    /// `_validate_declared_supersedes(deps, ids)` (h_write-4): the link dicts.
    fn validate_declared_supersedes(&mut self, ids: &[PyStr]) -> Result<Vec<PyValue>, Failure>;
    /// `store.record_corroboration(id, session=)`: the new total, None
    /// when this session already counted, or `str()` of what it raised.
    fn record_corroboration(
        &mut self,
        memory_id: &[u32],
        session: &[u32],
    ) -> Result<Option<PyValue>, PyStr>;
}

fn other(class: &str) -> Failure {
    Failure::Other(cps(class))
}

fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        items
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

fn set_key(items: &mut Vec<(PyValue, PyValue)>, key: &str, value: PyValue) {
    let key = PyValue::str(key);
    match items.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value,
        None => items.push((key, value)),
    }
}

/// Python's truth value.
fn truthy(v: &PyValue) -> bool {
    match v {
        PyValue::None => false,
        PyValue::Bool(b) => *b,
        PyValue::Int(s) => s != "0",
        PyValue::Float(f) => *f != 0.0,
        PyValue::Str(s) => !s.is_empty(),
        PyValue::List(x) | PyValue::Tuple(x) => !x.is_empty(),
        PyValue::Dict(x) => !x.is_empty(),
        PyValue::DateTime(_) | PyValue::Path(_) => true,
    }
}

fn equals_zero(k: &PyValue) -> bool {
    matches!(k, PyValue::Bool(false))
        || matches!(k, PyValue::Int(s) if s == "0")
        || matches!(k, PyValue::Float(f) if *f == 0.0)
}

/// `_admit_capture(deps, state, token, scopes)`: the batch the token
/// names joined by this session, or the refusal with its write row.
pub fn admit_capture<D: WriteDeps>(
    deps: &mut D,
    session_id: &[u32],
    token: &[u32],
    scopes: &[PyStr],
) -> Result<Admission<D::Batch>, Failure> {
    let (batch, mut why) = deps.batch_for_token(token);
    let harness_session = deps.current_harness_session();
    let mut joined = None;
    if let Some(b) = &batch {
        joined = deps.joined_by(b, harness_session.as_deref(), session_id);
        if joined.is_none() {
            why = Some(cps(SESSION_MISMATCH));
        }
    }
    let batch = match (batch, joined) {
        (Some(batch), Some(joined_by)) => {
            return Ok(Admission::Joined(CaptureWrite {
                batch,
                harness_session,
                server_session: Some(session_id.to_vec()),
                joined_by,
                review: None,
            }));
        }
        (batch, _) => batch,
    };
    let rule = why
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| cps(TOKEN_UNKNOWN));
    let mut fields = vec![
        ("status", PyValue::str("capture_refused")),
        (
            "scopes",
            PyValue::List(scopes.iter().cloned().map(PyValue::Str).collect()),
        ),
        ("forced", PyValue::Bool(false)),
        ("capture_rule", PyValue::Str(rule.clone())),
    ];
    if let Some(b) = &batch {
        fields.push(("capture_batch", PyValue::Str(b.batch())));
    }
    deps.record("write", dict(fields))
        .map_err(recorder_failure)?;
    let hint = lookup(&CAPTURE_TOKEN_HINTS, &rule).ok_or_else(|| other("KeyError"))?;
    Ok(Admission::Refused(dict(vec![
        ("status", PyValue::str("capture_refused")),
        ("rule", PyValue::Str(rule)),
        ("hint", PyValue::str(hint)),
    ])))
}

/// `_check_write_policy(deps, force=, acknowledge_*=)`: a flag `[policy]`
/// forbids records its write row and raises the refusal as a ValueError.
pub fn check_write_policy<D: WriteDeps>(deps: &mut D, flags: Flags) -> Result<(), Failure> {
    let acknowledge = |name: &str| match name {
        "credential" => flags.acknowledge_credential,
        "transient" => flags.acknowledge_transient,
        "scope_mismatch" => flags.acknowledge_scope_mismatch,
        "user_claim" => flags.acknowledge_user_claim,
        _ => false,
    };
    match deps.check_overrides("memory_write", flags.force, &acknowledge) {
        Ok(()) => Ok(()),
        Err(refused) => {
            deps.record("write", refused.event_fields())
                .map_err(recorder_failure)?;
            Err(Failure::Value(cps(&refused.to_string())))
        }
    }
}

/// `_write_payload(deps, ...)`: the validated payload with the capture,
/// the origin (captured again after the caller's resolution when
/// `follow_unsettled` says so), the actor, the checked claims and the
/// supersedes links, in the reference's order.
pub fn write_payload<D: WriteDeps>(
    deps: &mut D,
    call: WriteCall<'_>,
    captured: Option<CaptureWrite<D::Batch>>,
    claims: Option<&[PyStr]>,
    supersedes: Option<&[PyStr]>,
) -> Result<Payload<D::Batch, D::Caller>, Failure> {
    let limits = deps.limits();
    let checked = validate_write_payload(&WriteArgs {
        content: call.content,
        scopes: call.scopes,
        confidence: call.confidence,
        source: call.source,
        allowed_scopes: &limits.allowed_scopes,
        category: call.category,
        max_content_bytes: limits.max_content_bytes,
        min_content_tokens: limits.min_content_tokens,
        max_scopes_per_write: limits.max_scopes_per_write,
        capture: captured.is_some(),
    })
    // `UnicodeEncodeError` is a `ValueError` too.
    .map_err(|e| Failure::Value(e.message().to_vec()))?;
    let mut payload = Payload {
        checked,
        capture: captured,
        origin: deps.capture_origin(),
        caller: None,
        actor: None,
        claims: None,
        links: None,
    };
    let follow = match &payload.origin {
        Some(found) => deps.follow_unsettled(found),
        None => false,
    };
    if follow {
        deps.payload_caller(&mut payload)?;
        payload.origin = deps.capture_origin();
    }
    payload.actor = deps.current_actor();
    if let Some(claims) = claims.filter(|c| !c.is_empty()) {
        let origin = payload.origin.as_ref();
        let root = origin.and_then(|o| o.origin.worktree_root.clone());
        let refusal = origin.and_then(|o| o.git_refusal.clone());
        payload.claims = Some(deps.validate_declared_claims(
            claims,
            root.as_deref(),
            "memory_write",
            refusal.as_deref(),
        )?);
    }
    if let Some(ids) = supersedes.filter(|s| !s.is_empty()) {
        payload.links = Some(deps.validate_declared_supersedes(ids)?);
    }
    Ok(payload)
}

/// `_CommitArgs`: what the gates hand the commit.
#[derive(Clone, Debug, PartialEq)]
pub struct CommitArgs {
    pub related: Vec<SimilarHit>,
    pub removed_related: Vec<SimilarHit>,
    pub forced: bool,
    pub acknowledged: Vec<PyStr>,
    pub credentials_acknowledged: Vec<&'static str>,
    pub user_claims_acknowledged: Vec<PyStr>,
    pub scope_mismatches_acknowledged: Vec<&'static str>,
}

/// `_commit_args(gc, ...)`: the context's related lists and, for each
/// flag the call passed, what its gate waved through.
pub fn commit_args(gc: &GateContext, flags: Flags) -> CommitArgs {
    fn when<T, U>(on: bool, hits: &[T], f: impl Fn(&T) -> U) -> Vec<U> {
        if on {
            hits.iter().map(f).collect()
        } else {
            Vec::new()
        }
    }
    CommitArgs {
        related: gc.related.clone(),
        removed_related: gc.removed_related.clone(),
        forced: flags.force,
        acknowledged: when(flags.acknowledge_transient, &gc.transient_hits, |h| {
            h.marker.clone()
        }),
        credentials_acknowledged: when(flags.acknowledge_credential, &gc.credential_hits, |h| {
            h.kind
        }),
        user_claims_acknowledged: when(flags.acknowledge_user_claim, &gc.user_claim_hits, |h| {
            h.phrase.clone()
        }),
        scope_mismatches_acknowledged: when(
            flags.acknowledge_scope_mismatch,
            &gc.scope_mismatch_hits,
            |m| m.kind.as_str(),
        ),
    }
}

/// Whether `hash(v)` raises: a list or a dict, or a tuple holding one at
/// any depth.
fn unhashable(v: &PyValue) -> bool {
    match v {
        PyValue::List(_) | PyValue::Dict(_) => true,
        PyValue::Tuple(x) => x.iter().any(unhashable),
        _ => false,
    }
}

/// `_capture_refusal_hint(response)`: a capture refusal's hint swapped
/// for the one a capture can follow. A `status` that cannot key a dict
/// raises `TypeError`, as the reference's lookup does.
pub fn capture_refusal_hint(response: &mut PyValue) -> Result<(), Failure> {
    let PyValue::Dict(items) = response else {
        return Err(other("AttributeError"));
    };
    let hint = match items.iter().find(|(k, _)| *k == PyValue::str("status")) {
        None => None,
        Some((_, PyValue::Str(status))) => lookup(&CAPTURE_REFUSAL_HINTS, status),
        Some((_, status)) if unhashable(status) => return Err(other("TypeError")),
        Some(_) => None,
    };
    if let Some(hint) = hint {
        set_key(items, "hint", PyValue::str(hint));
    }
    Ok(())
}

/// `_corroborate_duplicate(deps, state, result)`: the top match's
/// recurrence counted once per session, the response and event amended.
/// A bump that raises leaves both alone and answers the warning the
/// reference logs.
pub fn corroborate_duplicate<D: WriteDeps>(
    deps: &mut D,
    session_id: &[u32],
    result: &mut Reject,
) -> Result<Option<PyStr>, Failure> {
    let PyValue::Dict(items) = &mut result.response else {
        return Err(other("AttributeError"));
    };
    let matches = match items.iter().find(|(k, _)| *k == PyValue::str("matches")) {
        Some((_, m)) if truthy(m) => m,
        _ => return Ok(None),
    };
    let first = match matches {
        PyValue::List(x) | PyValue::Tuple(x) => &x[0],
        PyValue::Str(_) => return Ok(None),
        PyValue::Dict(d) => match d.iter().find(|(k, _)| equals_zero(k)) {
            Some((_, v)) => v,
            None => return Err(other("KeyError")),
        },
        _ => return Err(other("TypeError")),
    };
    let top_id = match first {
        PyValue::Dict(d) => match d.iter().find(|(k, _)| *k == PyValue::str("id")) {
            Some((_, PyValue::Str(id))) if !id.is_empty() => id.clone(),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    match deps.record_corroboration(&top_id, session_id) {
        Err(raised) => {
            let mut warning = cps("corroboration bump for ");
            warning.extend_from_slice(&top_id);
            warning.extend(cps(" failed: "));
            warning.extend(raised);
            Ok(Some(warning))
        }
        Ok(None) => {
            set_key(items, "corroboration_recorded", PyValue::Bool(false));
            Ok(None)
        }
        Ok(Some(total)) => {
            set_key(items, "corroboration_recorded", PyValue::Bool(true));
            set_key(items, "corroborations", total);
            match result
                .event_kwargs
                .iter_mut()
                .find(|(k, _)| *k == "corroborated_id")
            {
                Some(slot) => slot.1 = PyValue::Str(top_id),
                None => result
                    .event_kwargs
                    .push(("corroborated_id", PyValue::Str(top_id))),
            }
            Ok(None)
        }
    }
}
