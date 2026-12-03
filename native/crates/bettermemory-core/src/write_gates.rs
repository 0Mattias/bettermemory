//! `handlers/write_gates.py`'s first unit: the gate chain's context and
//! results (`GateContext`, `Continue`, `Reject`), the gate base
//! (`WriteGate`), the four gates that read the body alone or the store's
//! scopes (`CredentialGate`, `ControlTokenGate` with
//! `_CONTROL_TOKEN_HINT`, `TransientGate`, `ScopeMismatchGate`) and the
//! dependencies the chain reads (`GateDeps`).
//!
//! A refusal's response is the dict the tool returns (T2); its event
//! fields go into the signed log row the write records (T1); the hits a
//! gate stores on the context are read by the commit row (T1). Each is
//! built in the reference's key order. The response shaping is the free
//! functions of `response_write` (`credential_to_dict`,
//! `transient_to_dict`), which read none of the builder's state.

use std::any::Any;

use crate::control_tokens::{find_control_tokens, Hit};
use crate::credentials::spans::{find_credential_markers, CredentialMatch};
use crate::durability::TransientMatch;
use crate::durability::{find_transient_markers, MarkerError};
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::response_write::{credential_to_dict, transient_to_dict};
use crate::scope_match::detect::{detect_scope_mismatch, project_scopes_and_roots, ScopeStore};
use crate::scope_match::{Probe, ScopeError, ScopeMismatchEntry};
use crate::search_dedup::SimilarHit;

/// The credential refusal's hint, verbatim.
pub const CREDENTIAL_HINT: &str = "The body contains a secret-shaped token (API key, \
private-key PEM, JWT, or a `password=\u{2026}`-style assignment). Describe the secret \
without embedding it (e.g. 'the deploy uses an AWS key, stored in 1Password'), or pass \
acknowledge_credential=True if the value is a documented public/example credential. The \
value is redacted from this warning and the event log regardless.";

/// `_CONTROL_TOKEN_HINT`, verbatim.
pub const CONTROL_TOKEN_HINT: &str = "Not written: the body carries a chat-template control \
token, named in `markers` by its template family and its bare name. A stored body is read \
back into later sessions' context, where the token can forge a turn boundary, so no flag \
passes this refusal. Write the token's bare name without its delimiters (`im_start`, \
`INST`) or describe the format in words. A marker of kind `anthropic` is `Human:` or \
`Assistant:` opening the body or a line after a blank line: quote the line (`> Human: \
...`) or name the speaker another way. Then write it again.";

/// The transient refusal's hint, verbatim.
pub const TRANSIENT_HINT: &str = "The body contains transient-state markers that won't be \
true in a week. Three remedies: rephrase to the durable level-up version (extract the \
architectural decision, the why, what-was-built \u{2014} discard the timestamp/state); route \
genuine run-state to episode_write, the journal tier built for exactly this content (no \
durability gate there); or pass acknowledge_transient=True if the marker is genuinely \
durable in context.";

/// The scope mismatch refusal's hint, verbatim.
pub const SCOPE_MISMATCH_HINT: &str = "The body cites paths or project names that suggest \
this memory belongs to a different scope. Either add one of `suggested_scopes` to the \
declared scope list, or pass acknowledge_scope_mismatch=True if the cross-reference is \
intentional (e.g. an infrastructure note that mentions multiple projects by design).";

/// `UserClaimHit`: one sentence of a body that reads as a claim about the
/// user. The detector that makes it is a later unit's; the context holds
/// its hits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserClaimHit {
    pub phrase: PyStr,
    pub sentence: PyStr,
}

/// `GateContext`: the payload fields the gates read, the caller's flags,
/// the capture batch, and what the gates accumulate. The lists start
/// empty (`__post_init__`); `active_snapshot` starts None.
#[derive(Debug, Default)]
pub struct GateContext {
    /// `payload["content"]`.
    pub content: PyStr,
    /// `payload["scopes"]`, as the payload lists them.
    pub scopes: Vec<PyStr>,
    /// `payload["category"]`, read by a later unit's gate.
    pub category: PyStr,
    pub force: bool,
    pub acknowledge_transient: bool,
    pub acknowledge_scope_mismatch: bool,
    pub acknowledge_credential: bool,
    pub acknowledge_user_claim: bool,
    /// The open batch a capture write's token named (`capture.Batch`), or
    /// None for every other write. Opaque here: the capture gates that
    /// read it are a later unit's.
    pub capture: Option<CaptureBatch>,
    pub credential_hits: Vec<CredentialMatch>,
    pub transient_hits: Vec<TransientMatch>,
    pub user_claim_hits: Vec<UserClaimHit>,
    /// The mismatches `acknowledge_scope_mismatch` waved through.
    pub scope_mismatch_hits: Vec<ScopeMismatchEntry>,
    pub related: Vec<SimilarHit>,
    pub removed_related: Vec<SimilarHit>,
    pub active_snapshot: Option<Vec<Memory>>,
}

/// The capture batch a context carries, held without reading it.
pub struct CaptureBatch(pub Box<dyn Any>);

impl std::fmt::Debug for CaptureBatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CaptureBatch(..)")
    }
}

impl GateContext {
    /// A context over a payload's three fields, every flag False and every
    /// list empty.
    pub fn new(content: PyStr, scopes: Vec<PyStr>, category: PyStr) -> GateContext {
        GateContext {
            content,
            scopes,
            category,
            ..GateContext::default()
        }
    }
}

/// `Reject`: the dict the handler returns, and the fields of the write
/// event, as ordered pairs in the reference's order.
#[derive(Clone, Debug, PartialEq)]
pub struct Reject {
    pub response: PyValue,
    pub event_kwargs: Vec<(&'static str, PyValue)>,
}

/// `GateResult`: `Continue()` (pass to the next gate, or commit) or a
/// `Reject`.
#[derive(Clone, Debug, PartialEq)]
pub enum GateResult {
    Continue,
    Reject(Reject),
}

/// What a gate answers instead of a result: the detectors' own errors,
/// passed up unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateError {
    /// `find_transient_markers` answered no value (a fault of the port).
    Marker(MarkerError),
    /// The scope detectors raised (`RuntimeError`, `IndexError`) or
    /// declined (`ScopeError::NotPorted`, `ScopeError::Regex`).
    Scope(ScopeError),
}

impl From<MarkerError> for GateError {
    fn from(e: MarkerError) -> Self {
        GateError::Marker(e)
    }
}

impl From<ScopeError> for GateError {
    fn from(e: ScopeError) -> Self {
        GateError::Scope(e)
    }
}

/// `GateDeps`: what the gates read beyond the context. The reference's
/// protocol names `store`, `config` and `responses`; the response shaping
/// is free functions here, and the store's scope read takes the home and
/// the probe the scope detectors read, so one method lends all three.
pub trait GateDeps {
    /// The store `project_scopes_and_roots` reads.
    type Store: ScopeStore;

    /// Calls `f` with the store, the home (what `~` expands to; None when
    /// unknown) and `_home_ignores_case`.
    fn with_scope_world<R>(
        &mut self,
        f: impl FnOnce(&mut Self::Store, Option<&[u32]>, &mut Probe<'_>) -> R,
    ) -> R;
}

/// `WriteGate`: one gate of the chain.
pub trait WriteGate<D: GateDeps> {
    /// `evaluate(deps, gc)`.
    fn evaluate(&self, deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError>;
}

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn texts(values: &[PyStr]) -> PyValue {
    PyValue::List(values.iter().map(|v| PyValue::Str(v.clone())).collect())
}

fn strs<'a>(values: impl IntoIterator<Item = &'a str>) -> PyValue {
    PyValue::List(values.into_iter().map(s).collect())
}

/// A refusal: `{"status", <key>: <items>, ..., "hint"}` and the event's
/// `status`, `scopes`, `forced` (False) and its own fields.
fn refusal(
    status: &str,
    items: Vec<(&str, PyValue)>,
    hint: &str,
    gc: &GateContext,
    event: Vec<(&'static str, PyValue)>,
) -> GateResult {
    let mut response = vec![(s("status"), s(status))];
    response.extend(items.into_iter().map(|(k, v)| (s(k), v)));
    response.push((s("hint"), s(hint)));
    let mut event_kwargs = vec![
        ("status", s(status)),
        ("scopes", texts(&gc.scopes)),
        ("forced", PyValue::Bool(false)),
    ];
    event_kwargs.extend(event);
    GateResult::Reject(Reject {
        response: PyValue::Dict(response),
        event_kwargs,
    })
}

/// `CredentialGate`: the body's credential markers, stored on the context;
/// none, or `acknowledge_credential`, passes.
#[derive(Clone, Copy, Debug, Default)]
pub struct CredentialGate;

impl<D: GateDeps> WriteGate<D> for CredentialGate {
    fn evaluate(&self, _deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError> {
        gc.credential_hits = find_credential_markers(&gc.content);
        if gc.credential_hits.is_empty() || gc.acknowledge_credential {
            return Ok(GateResult::Continue);
        }
        let markers = gc
            .credential_hits
            .iter()
            .map(|h| credential_to_dict(&crate::unicode::cps(h.kind), &h.snippet))
            .collect();
        let kinds = strs(gc.credential_hits.iter().map(|h| h.kind));
        Ok(refusal(
            "credential_warning",
            vec![("markers", PyValue::List(markers))],
            CREDENTIAL_HINT,
            gc,
            vec![("credential_kinds", kinds)],
        ))
    }
}

/// `ControlTokenHit.to_dict()`: `{"kind", "token"}`.
pub fn control_token_to_dict(hit: &Hit) -> PyValue {
    PyValue::Dict(vec![
        (s("kind"), s(hit.kind)),
        (s("token"), PyValue::Str(hit.token.clone())),
    ])
}

/// `ControlTokenGate`: the body's control tokens, kept local (the context
/// has no field for them); any refuses, with no flag that passes.
#[derive(Clone, Copy, Debug, Default)]
pub struct ControlTokenGate;

impl<D: GateDeps> WriteGate<D> for ControlTokenGate {
    fn evaluate(&self, _deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError> {
        let hits = find_control_tokens(&gc.content);
        if hits.is_empty() {
            return Ok(GateResult::Continue);
        }
        // `list(dict.fromkeys(...))`: each family once, in first order.
        let mut kinds: Vec<&str> = Vec::new();
        for h in &hits {
            if !kinds.contains(&h.kind) {
                kinds.push(h.kind);
            }
        }
        Ok(refusal(
            "control_token_warning",
            vec![(
                "markers",
                PyValue::List(hits.iter().map(control_token_to_dict).collect()),
            )],
            CONTROL_TOKEN_HINT,
            gc,
            vec![("control_token_kinds", strs(kinds))],
        ))
    }
}

/// `TransientGate`: the body's transient markers, stored on the context;
/// none, or `acknowledge_transient`, passes.
#[derive(Clone, Copy, Debug, Default)]
pub struct TransientGate;

impl<D: GateDeps> WriteGate<D> for TransientGate {
    fn evaluate(&self, _deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError> {
        gc.transient_hits = find_transient_markers(&gc.content)?;
        if gc.transient_hits.is_empty() || gc.acknowledge_transient {
            return Ok(GateResult::Continue);
        }
        let markers = gc.transient_hits.iter().map(transient_to_dict).collect();
        let names = PyValue::List(
            gc.transient_hits
                .iter()
                .map(|h| PyValue::Str(h.marker.clone()))
                .collect(),
        );
        Ok(refusal(
            "transient_warning",
            vec![("markers", PyValue::List(markers))],
            TRANSIENT_HINT,
            gc,
            vec![("markers", names)],
        ))
    }
}

/// `ScopeMismatchGate`: the store's project scopes and roots, then
/// `detect_scope_mismatch` of the body against the declared scopes. No
/// mismatch passes and stores nothing; an acknowledged one stores the
/// matches and passes; else a refusal.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScopeMismatchGate;

impl<D: GateDeps> WriteGate<D> for ScopeMismatchGate {
    fn evaluate(&self, deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError> {
        let (body, declared) = (&gc.content, &gc.scopes);
        let mismatch = deps.with_scope_world(|store, home, probe| {
            let (scopes, roots) = project_scopes_and_roots(store, home, probe)?;
            let scopes: Vec<PyStr> = scopes.into_iter().collect();
            detect_scope_mismatch(body, declared, &scopes, &roots, home, probe)
        })?;
        if !mismatch.has_mismatch() {
            return Ok(GateResult::Continue);
        }
        if gc.acknowledge_scope_mismatch {
            gc.scope_mismatch_hits = mismatch.matches;
            return Ok(GateResult::Continue);
        }
        let matches = mismatch
            .matches
            .iter()
            .map(|m| {
                PyValue::Dict(
                    m.to_dict()
                        .into_iter()
                        .map(|(k, v)| (s(k), PyValue::Str(v)))
                        .collect(),
                )
            })
            .collect();
        let kinds = strs(mismatch.matches.iter().map(|m| m.kind.as_str()));
        Ok(refusal(
            "scope_mismatch",
            vec![
                ("matches", PyValue::List(matches)),
                ("suggested_scopes", texts(&mismatch.suggested_scopes)),
            ],
            SCOPE_MISMATCH_HINT,
            gc,
            vec![
                ("suggested_scopes", texts(&mismatch.suggested_scopes)),
                ("mismatch_kinds", kinds),
            ],
        ))
    }
}
