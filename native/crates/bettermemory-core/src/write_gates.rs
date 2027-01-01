//! `handlers/write_gates.py`'s gate chain: the context and results
//! (`GateContext`, `Continue`, `Reject`), the gate base (`WriteGate`), the
//! nine gates (`CredentialGate`, `ControlTokenGate` with
//! `_CONTROL_TOKEN_HINT`, `CaptureRulesGate`, `PreviouslyUndoneGate`,
//! `TransientGate`, `UserClaimGate`, `ScopeMismatchGate`,
//! `DedupActiveGate`, `DedupTombstoneGate`), their order (`_WRITE_GATES`,
//! [`write_gates`]), the dependencies the chain reads (`GateDeps`) and
//! `apply_write_gates`.
//!
//! A refusal's response is the dict the tool returns (T2); its event
//! fields go into the signed log row the write records (T1); the hits a
//! gate stores on the context are read by the commit row (T1). Each is
//! built in the reference's key order. The response shaping is the free
//! functions of `response_write` (`credential_to_dict`,
//! `transient_to_dict`), which read none of the builder's state.

use std::any::Any;
use std::collections::BTreeSet;

use crate::control_tokens::{find_control_tokens, Hit};
use crate::credentials::spans::{find_credential_markers, CredentialMatch};
use crate::durability::TransientMatch;
use crate::durability::{find_capture_rule_hits, CaptureError};
use crate::durability::{find_transient_markers, MarkerError};
use crate::lifetimes::key_of;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{Category, Memory};
use crate::response_write::{add_similar, credential_to_dict, transient_to_dict};
use crate::scope_match::detect::{detect_scope_mismatch, project_scopes_and_roots, ScopeStore};
use crate::scope_match::{Probe, ScopeError, ScopeMismatchEntry};
use crate::search_dedup::{DedupError, SimilarHit};
use crate::unicode;
use crate::user_claims::{user_claim_gate, UserClaimError};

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
architectural decision, the why, what-was-built \u{2014} discard the timestamp/state); file \
work in progress under a key:<name> scope, which this check lets through and the next write \
with the key replaces; or pass acknowledge_transient=True if the marker is genuinely \
durable in context.";

/// The scope mismatch refusal's hint, verbatim.
pub const SCOPE_MISMATCH_HINT: &str = "Not written. The body has the name or a path of a \
project that its scopes don't name. \
If it only mentions that project, or the word means something else here, send it again \
with acknowledge_scope_mismatch=True. Add one of `suggested_scopes` only when the \
memory is about that project, be it the one you work in: written in no project's \
folder, it is then shown in that project's sessions.";

/// What that hint adds for a write with a ``key:``, verbatim: a project scope
/// makes it another slot, and the value the key holds stays beside it.
pub const KEYED_MISMATCH_NOTE: &str = " With such a scope the text is that project's own \
value of the key, and what the key holds here stays as it is.";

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
    /// The dedup reads raised (`KeyError`, `TypeError`).
    Dedup(DedupError),
    /// `find_capture_rule_hits` answered no value (a fault of the port).
    Capture(CaptureError),
    /// The user-claim detector answered no value (a fault of the port).
    UserClaim(UserClaimError),
    /// `UnicodeEncodeError`: `capture.body_hash` of a body holding a lone
    /// surrogate, raised out of the chain as the reference raises it.
    Encode,
    /// `payload["category"]` names no `Category` member. `memory_write`
    /// validates the payload first, so it never reaches the chain.
    Category(PyStr),
    /// A `GateDeps` method this deps does not answer (its default body).
    Unbound(&'static str),
}

impl From<DedupError> for GateError {
    fn from(e: DedupError) -> Self {
        GateError::Dedup(e)
    }
}

impl From<CaptureError> for GateError {
    fn from(e: CaptureError) -> Self {
        GateError::Capture(e)
    }
}

impl From<UserClaimError> for GateError {
    fn from(e: UserClaimError) -> Self {
        GateError::UserClaim(e)
    }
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

    /// `find_similar_in(store, body)`: the active records like the body,
    /// most similar first.
    fn find_similar(&mut self, _body: &[u32]) -> Result<Vec<SimilarHit>, GateError> {
        Err(GateError::Unbound("find_similar"))
    }

    /// `store.get_many([id])`'s body: None for a record that is not active.
    fn body_of(&mut self, _id: &[u32]) -> Result<Option<PyStr>, GateError> {
        Err(GateError::Unbound("body_of"))
    }

    /// `find_similar_tombstones_in(store, body)`: the tombstones like the
    /// body, most similar first.
    fn find_similar_tombstones(&mut self, _body: &[u32]) -> Result<Vec<SimilarHit>, GateError> {
        Err(GateError::Unbound("find_similar_tombstones"))
    }

    /// `capture.undone_hashes(store)`: every body hash a capture undo
    /// reverted. Its store read is `capture.py`'s unit.
    fn undone_hashes(&mut self) -> Result<BTreeSet<String>, GateError> {
        Err(GateError::Unbound("undone_hashes"))
    }

    /// `batch.batch`: the id of the capture batch a context carries.
    fn capture_batch_id(&mut self, _batch: &CaptureBatch) -> Result<PyStr, GateError> {
        Err(GateError::Unbound("capture_batch_id"))
    }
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
    refusal_of(response, hint, gc, event)
}

/// [`refusal`] over a response already holding its status and items.
fn refusal_of(
    mut response: Vec<(PyValue, PyValue)>,
    hint: &str,
    gc: &GateContext,
    event: Vec<(&'static str, PyValue)>,
) -> GateResult {
    let status = response[0].1.clone();
    response.push((s("hint"), s(hint)));
    let mut event_kwargs = vec![
        ("status", status),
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

/// `slot_lifts`: whether a ``key:`` scope lets work in progress through the
/// durability check. A hunch takes no slot, and an ambient memory is a rule
/// with no end, so the key lifts nothing for either.
pub fn slot_lifts(scopes: &[PyStr], category: Option<Category>) -> bool {
    key_of(scopes).is_some() && !matches!(category, Some(Category::Hunch | Category::Ambient))
}

/// `TransientGate`: the body's transient markers, stored on the context;
/// none, or `acknowledge_transient`, passes, and so does a body filed under
/// a ``key:<name>`` scope, whose markers are not read, where the category
/// has a slot (`slot_lifts`).
#[derive(Clone, Copy, Debug, Default)]
pub struct TransientGate;

impl<D: GateDeps> WriteGate<D> for TransientGate {
    fn evaluate(&self, _deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError> {
        // A name that is no category has a slot, as no category at all does.
        let named = |(value, _): &&(&str, Category)| unicode::cps(value) == gc.category;
        let category = Category::MEMBERS.iter().find(named).map(|(_, c)| *c);
        if slot_lifts(&gc.scopes, category) {
            return Ok(GateResult::Continue);
        }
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
        let mut hint = SCOPE_MISMATCH_HINT.to_owned();
        if key_of(&gc.scopes).is_some() {
            hint.push_str(KEYED_MISMATCH_NOTE);
        }
        Ok(refusal(
            "scope_mismatch",
            vec![
                ("matches", PyValue::List(matches)),
                ("suggested_scopes", texts(&mismatch.suggested_scopes)),
            ],
            &hint,
            gc,
            vec![
                ("suggested_scopes", texts(&mismatch.suggested_scopes)),
                ("mismatch_kinds", kinds),
            ],
        ))
    }
}

/// The active duplicate refusal's hint, verbatim.
pub const DUPLICATE_HINT: &str = "Not written. The first memory under `matches` says nearly \
this. If yours says it better, use memory_update on its id. If it says something else, send \
this call again with force=True.";

/// The same for a text that is stored already (`write_gates.SAME_WORDS_HINT`).
pub const SAME_WORDS_HINT: &str = "Not written. The first memory under `matches` says this \
already, in the same words. There is nothing left to do.";

/// `_words(body)`: a text without what case, line breaks and the last full
/// stop change.
fn words(body: &[u32]) -> PyStr {
    let space = |c: &u32| unicode::py_strip(std::slice::from_ref(c)).is_empty();
    let mut out = PyStr::new();
    for word in body.split(space).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(u32::from(' '));
        }
        out.extend_from_slice(word);
    }
    while out.last() == Some(&u32::from('.')) {
        out.pop();
    }
    unicode::casefold(&out)
}

/// The tombstone refusal's hint, verbatim.
pub const PREVIOUSLY_REMOVED_HINT: &str = "A previously-removed memory has high content \
overlap with this write. Inspect each `removed_reason` \u{2014} if the rejection still \
applies, drop the write; if the fact is now correct, `bettermemory \
tombstones restore <id>` brings the memory back instead of a parallel entry. Pass force=True to bypass \
when the new memory is meaningfully different from the removed one.";

/// The capture rule refusal's hint, verbatim.
pub const CAPTURE_RULE_HINT: &str = "Not written. The body breaks the capture rules named \
by number above. Rephrase it to meet them, or skip it; no flag passes a capture rule.";

/// The previously-undone refusal's hint, verbatim.
pub const PREVIOUSLY_UNDONE_HINT: &str =
    "Not written. The owner undid a capture of this body before; do not capture it again.";

/// `UserClaimGate`: `user_claims::user_claim_gate` over the context. The
/// hits are stored only where the detector ran (not for
/// `user-inference`); the refusal is the decision's, unchanged. The
/// decision is asked with an empty scope list and the payload's scopes
/// are copied into the refusal's event only when it refuses, so a pass
/// copies nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct UserClaimGate;

impl<D: GateDeps> WriteGate<D> for UserClaimGate {
    fn evaluate(&self, _deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError> {
        let category = Category::MEMBERS
            .iter()
            .find(|(value, _)| unicode::cps(value) == gc.category)
            .map(|&(_, c)| c)
            .ok_or_else(|| GateError::Category(gc.category.clone()))?;
        let verdict = user_claim_gate(
            category,
            &gc.content,
            &PyValue::List(Vec::new()),
            gc.acknowledge_user_claim,
        )?;
        if let Some(hits) = verdict.hits {
            gc.user_claim_hits = hits;
        }
        Ok(verdict.reject.map_or(GateResult::Continue, |mut reject| {
            for (key, value) in &mut reject.event_kwargs {
                if *key == "scopes" {
                    *value = texts(&gc.scopes);
                }
            }
            GateResult::Reject(reject)
        }))
    }
}

/// The two dedup gates: skipped under `force`; the hits of relevance
/// `high` refuse with `status` and the first five under `key` (the rest
/// counted), the event naming every one's id; else the `medium` hits are
/// what the context keeps.
fn dedup(
    gc: &GateContext,
    hits: &[SimilarHit],
    (hi, med): (&str, &str),
    (status, key, hint): (&str, &'static str, &str),
) -> (Option<GateResult>, Vec<SimilarHit>) {
    let high: Vec<SimilarHit> = hits.iter().filter(|h| h.relevance == hi).cloned().collect();
    if high.is_empty() {
        let kept = hits.iter().filter(|h| h.relevance == med).cloned();
        return (None, kept.collect());
    }
    let mut response = vec![(s("status"), s(status))];
    add_similar(&mut response, key, &high);
    let ids = PyValue::List(high.iter().map(|h| PyValue::Str(h.id.clone())).collect());
    (
        Some(refusal_of(response, hint, gc, vec![(key, ids)])),
        Vec::new(),
    )
}

/// `DedupActiveGate`: `duplicate` on a `high` active hit; else the
/// `medium` hits become `related`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DedupActiveGate;

impl<D: GateDeps> WriteGate<D> for DedupActiveGate {
    fn evaluate(&self, deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError> {
        if gc.force {
            return Ok(GateResult::Continue);
        }
        let hits = deps.find_similar(&gc.content)?;
        let hint = match hits.iter().find(|h| h.relevance == "high") {
            Some(top) => match deps.body_of(&top.id)? {
                Some(body) if words(&body) == words(&gc.content) => SAME_WORDS_HINT,
                _ => DUPLICATE_HINT,
            },
            None => DUPLICATE_HINT,
        };
        let spec = ("duplicate", "matches", hint);
        match dedup(gc, &hits, ("high", "medium"), spec) {
            (Some(reject), _) => Ok(reject),
            (None, related) => {
                gc.related = related;
                Ok(GateResult::Continue)
            }
        }
    }
}

/// `DedupTombstoneGate`: `previously_removed` on a `high-removed` hit;
/// else the `medium-removed` hits become `removed_related`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DedupTombstoneGate;

impl<D: GateDeps> WriteGate<D> for DedupTombstoneGate {
    fn evaluate(&self, deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError> {
        if gc.force {
            return Ok(GateResult::Continue);
        }
        let hits = deps.find_similar_tombstones(&gc.content)?;
        let spec = (
            "previously_removed",
            "removed_matches",
            PREVIOUSLY_REMOVED_HINT,
        );
        match dedup(gc, &hits, ("high-removed", "medium-removed"), spec) {
            (Some(reject), _) => Ok(reject),
            (None, related) => {
                gc.removed_related = related;
                Ok(GateResult::Continue)
            }
        }
    }
}

/// `CaptureRulesGate`: on a capture write only, every capture rule the
/// body breaks refuses, whatever the flags.
#[derive(Clone, Copy, Debug, Default)]
pub struct CaptureRulesGate;

impl<D: GateDeps> WriteGate<D> for CaptureRulesGate {
    fn evaluate(&self, deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError> {
        let Some(batch) = &gc.capture else {
            return Ok(GateResult::Continue);
        };
        let hits = find_capture_rule_hits(&gc.content)?;
        if hits.is_empty() {
            return Ok(GateResult::Continue);
        }
        let batch = PyValue::Str(deps.capture_batch_id(batch)?);
        Ok(refusal(
            "capture_rule",
            vec![(
                "rules",
                PyValue::List(hits.iter().map(|h| h.to_dict()).collect()),
            )],
            CAPTURE_RULE_HINT,
            gc,
            vec![
                ("capture_batch", batch),
                ("capture_rules", strs(hits.iter().map(|h| h.name))),
            ],
        ))
    }
}

/// `capture.body_hash` ([`crate::capture_batch::body_hash`]); a lone
/// surrogate fails its encode: `GateError::Encode`.
fn body_hash(body: &[u32]) -> Result<String, GateError> {
    crate::capture_batch::body_hash(body).map_err(|_| GateError::Encode)
}

/// `PreviouslyUndoneGate`: on a capture write only, a body whose
/// normalised hash a capture undo reverted refuses. The hash is taken
/// before the undone set is read.
#[derive(Clone, Copy, Debug, Default)]
pub struct PreviouslyUndoneGate;

impl<D: GateDeps> WriteGate<D> for PreviouslyUndoneGate {
    fn evaluate(&self, deps: &mut D, gc: &mut GateContext) -> Result<GateResult, GateError> {
        let Some(batch) = &gc.capture else {
            return Ok(GateResult::Continue);
        };
        let digest = body_hash(&gc.content)?;
        if !deps.undone_hashes()?.contains(&digest) {
            return Ok(GateResult::Continue);
        }
        let batch = PyValue::Str(deps.capture_batch_id(batch)?);
        let rule = || s("previously_undone");
        Ok(refusal(
            "capture_refused",
            vec![("rule", rule())],
            PREVIOUSLY_UNDONE_HINT,
            gc,
            vec![("capture_batch", batch), ("capture_rule", rule())],
        ))
    }
}

/// `_WRITE_GATES`: the nine gates in the reference's order. Credential
/// and control token first (a secret or a token is refused before any
/// other gate records the body), the capture gates next, transient and
/// user claim before scope mismatch, and the dedup gates last.
pub fn write_gates<D: GateDeps>() -> Vec<Box<dyn WriteGate<D>>> {
    vec![
        Box::new(CredentialGate),
        Box::new(ControlTokenGate),
        Box::new(CaptureRulesGate),
        Box::new(PreviouslyUndoneGate),
        Box::new(TransientGate),
        Box::new(UserClaimGate),
        Box::new(ScopeMismatchGate),
        Box::new(DedupActiveGate),
        Box::new(DedupTombstoneGate),
    ]
}

/// `apply_write_gates(deps, gc, gates=...)`: the gates in turn; the first
/// refusal, or None when every gate passed. An error stops the chain.
pub fn apply_write_gates<D: GateDeps>(
    deps: &mut D,
    gc: &mut GateContext,
    gates: &[Box<dyn WriteGate<D>>],
) -> Result<Option<Reject>, GateError> {
    for gate in gates {
        if let GateResult::Reject(r) = gate.evaluate(deps, gc)? {
            return Ok(Some(r));
        }
    }
    Ok(None)
}
