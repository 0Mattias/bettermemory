//! `handlers/show.py` (unit h_show-1): `memory_show` of one id (under
//! `git_read_budget.async_call`; the list of ids is not here), `_apply_objection` (80-101),
//! `_show_verdict` (104-141), `_show_response` (144-188),
//! `_apply_show_trust_and_standing` (191-236) and `_links_payload`
//! (239-291), with `DESC_MEMORY_SHOW`.
//!
//! Effects are arguments ([`Show`]): the store's reads through
//! [`ShowStore`] and `standing::reads::StandingStore`, the objections
//! (`_response.contradicting_ids` and the marks of a use) through
//! [`ShowObjections`], the recorder as a `UseLog`, the session's clock and
//! random source, the call's budget scope, the caller ([`ShowCaller`]:
//! `caller_anchoring`, `Admission.of` and `capture_origin`, called once
//! the record is loaded, as `_show_verdict` calls them), the commit legs'
//! passes (built from the admission the caller resolved, so the legs, the
//! passes and the objections read one object), the path-drift read, and
//! the clock.

use std::collections::BTreeSet;
use std::hash::Hash;

use crate::admission::DriftScope;
use crate::answer_size::{OutOfText, Room};
use crate::claims::literal::parse_claim;
use crate::commit_legs::{unchecked_verdict, Bound, CommitLegs, LegAnchoring, LegError, Passes};
use crate::datetime::DateTime;
use crate::fsdata::Flavour;
use crate::git_read_budget::{self, Progresses, Scope};
use crate::in_force::RecordView;
use crate::marked_wrong::marked_wrong;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{Memory, Origin};
use crate::response_counts::{apply_commit_drift_unchecked, apply_commit_drift_unread};
use crate::response_reason::{verdict_and_reason, Raised};
use crate::response_render::{render_show, ClaimRejected, Fault, PathDriftLists};
use crate::response_trust::{
    apply_trust, apply_trust_unavailable, get, set, Row, TRUST_UNAVAILABLE_RECOMMENDATION,
};
use crate::response_write::{actor_to_dict, origin_to_dict};
use crate::session::{Effects, SessionState};
use crate::standing::{
    answers, asking, held_ids, out_of_force, question, recorded_everywhere, ReadError,
    StandingStore,
};
use crate::store::exception::StoreException;
use crate::store::provenance::TrustRow;
use crate::unicode::cps;
use crate::use_tokens::{advance_turn, UseLog, UseTokenError};
use crate::verdict::{memory_verdict, PathDriftFn, Reads, VerdictError, VerdictMemory};
use crate::verify_anchoring::anchor::ClaimAnchor;
use crate::verify_anchoring::report::{DictField, PathDriftReport, ZipLengthError};

/// `DESC_MEMORY_SHOW`.
pub const DESC_MEMORY_SHOW: &str =
    "A memory in full, or several (`id`: a list). `start` reads on in a cut one.";

/// The name `async_call` opens the call's budget scope under.
pub const QUALIFIED: &str = "bettermemory.handlers.show.memory_show";

/// What `Store.links_with_status(id)` answers that the show reads: the
/// inbound rows `(type, source_id, note)` as stored, and the trust row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShowLinks {
    pub inbound: Vec<(PyValue, PyValue, PyValue)>,
    pub trust: Option<TrustRow>,
}

/// The store's reads the show makes besides the standing ones.
pub trait ShowStore {
    /// What a read raises (`MemoryNotFoundError`, `TombstonedError`, the
    /// links query's errors), passed up as it is.
    type Error;
    /// `Store.load_one(id)`.
    fn load_one(&mut self, id: &[u32]) -> Result<Memory, Self::Error>;
    /// `Store.links_with_status(id)`.
    fn links_with_status(&mut self, id: &str) -> Result<ShowLinks, Self::Error>;
    /// `Store.can_verify`.
    fn can_verify(&mut self) -> bool;
}

/// `_response.contradicting_ids` and what else objects to one record.
pub trait ShowObjections<D> {
    type Error;
    /// `contradicting_ids(store, [id], admission=, excluded_scopes=)
    /// .get(id, [])`.
    fn contradicting_ids(
        &mut self,
        id: &str,
        admission: &mut D,
        excluded: &BTreeSet<PyStr>,
    ) -> Result<Vec<PyValue>, Self::Error>;
    /// `superseding_ids(store, [id], admission=, excluded_scopes=)
    /// .get(id, [])`, less those that hold only elsewhere
    /// (`_response_objections.holding_here`).
    fn superseding_ids(
        &mut self,
        id: &str,
        admission: &mut D,
        excluded: &BTreeSet<PyStr>,
    ) -> Result<Vec<PyValue>, Self::Error>;
    /// `disputing(store, [id], admission=, excluded_scopes=).get(id, [])`:
    /// the open pairs, each the other id and the pair's.
    fn disputing(
        &mut self,
        id: &str,
        admission: &mut D,
        excluded: &BTreeSet<PyStr>,
    ) -> Result<Vec<PyValue>, Self::Error>;
    /// `partly_superseding(store, id, admission, excluded)`: the record that
    /// says a value of this one changed.
    fn partly_superseding(
        &mut self,
        id: &str,
        admission: &mut D,
        excluded: &BTreeSet<PyStr>,
    ) -> Result<Vec<PyValue>, Self::Error>;
    /// `store.contradicted_at([id]).get(id)`: when a use last marked it wrong.
    fn contradicted_at(&mut self, id: &str) -> Result<Option<DateTime>, Self::Error>;
}

/// The caller `_show_verdict` resolves once the record is loaded: its
/// anchoring and LINKS admission, then its origin. `E` is what the
/// resolution raises, the store's errors (`caller_anchoring` reads the
/// store), passed up as it is.
pub trait ShowCaller<E> {
    /// A handle whose clones share their state: the legs hold one clone
    /// and the verdict's path-drift read the other.
    type Anchoring: LegAnchoring + Clone;
    /// A handle whose clones share their state: the legs, the passes and
    /// the objections read one object.
    type Admission: DriftScope + RecordView + Clone;
    /// `caller_anchoring(store, config)`, then `Admission.of(LINKS,
    /// caller)`.
    fn resolve(&mut self) -> Result<(Self::Anchoring, Self::Admission), E>;
    /// `_handlers.capture_origin()`.
    fn capture_origin(&mut self) -> Option<Origin>;
}

/// What escapes `memory_show`, each where the reference raises it.
#[derive(Debug)]
pub enum ShowError<S, O, L> {
    UseToken(UseTokenError),
    Store(S),
    /// What resolving the caller raises (`caller_anchoring`), after the
    /// record is loaded.
    Caller(S),
    Legs(LegError<L>),
    Verdict(VerdictError),
    /// `PathDriftReport.to_dict`'s `zip(strict=True)`.
    Drift(ZipLengthError),
    Standing(ReadError),
    Objections(O),
    /// The `ValueError` of a `start` that is no place in the text.
    Start(OutOfText),
    /// What a response applier or `render_show` raises.
    Render(Fault),
    /// What `recorder.record("show", ...)` raised, as it was raised.
    Recorder(StoreException),
}

impl<S, O, L> From<Raised> for ShowError<S, O, L> {
    fn from(r: Raised) -> Self {
        ShowError::Render(Fault::from(r))
    }
}

/// The budget scope `async_call` opens around the call: the scope the
/// caller holds, the process's progress table and the store it is keyed
/// on.
pub struct Budget<'c, K> {
    pub scope: &'c mut Scope,
    pub progresses: &'c Progresses<K>,
    pub store: &'c git_read_budget::Store<K>,
}

/// One call's effects. The caller is resolved inside the call, after the
/// record is loaded (`caller`); `passes` builds the legs' passes from the
/// admission it resolved (`drift_host::drift_passes` over the host), as
/// the reference passes one object to the legs, the passes and the
/// objections.
pub struct Show<'c, C, P> {
    pub state: &'c SessionState,
    pub fx: &'c mut dyn Effects,
    pub log: &'c mut dyn UseLog,
    pub caller: C,
    pub passes: P,
    pub flavour: Flavour,
    pub path_drift: &'c mut PathDriftFn<'c, ClaimAnchor>,
    /// `models.utcnow`, the verdict's.
    pub now: &'c mut dyn FnMut() -> DateTime,
    /// `config.behavior.verification_stale_days`, also the builder's.
    pub stale_after_days: i64,
    /// `review.current_tau() is not None`.
    pub tau_set: bool,
    /// `start`: the character the text is read from.
    pub start: i64,
}

/// What `memory_show` answers.
pub type Shown<S, O, X> = Result<Row, ShowError<S, O, X>>;

/// `memory_show(deps, id)`: the rendered response, inside the call's
/// budget scope.
#[allow(clippy::type_complexity)]
pub fn memory_show<S, O, C, P, X, K>(
    budget: Budget<'_, K>,
    call: Show<'_, C, P>,
    store: &mut S,
    objections: &mut O,
    id: &[u32],
) -> Shown<S::Error, O::Error, X::Error>
where
    S: ShowStore + StandingStore,
    C: ShowCaller<S::Error>,
    O: ShowObjections<C::Admission>,
    P: FnOnce(C::Admission) -> X,
    X: Passes,
    K: Hash + Eq + Clone,
{
    let Budget {
        scope,
        progresses,
        store: keyed,
    } = budget;
    git_read_budget::call(scope, progresses, keyed, QUALIFIED, |scope| {
        show(scope, call, store, objections, id)
    })
}

/// The record's fields the verdict reads.
pub fn verdict_memory(memory: &Memory) -> VerdictMemory {
    let f = &memory.fields;
    let origin = f.origin.as_ref();
    VerdictMemory {
        id: text(&f.id),
        body: f.body.clone(),
        last_verified_at: f.last_verified_at,
        worktree_root: origin.and_then(|o| o.worktree_root.clone()),
        record: crate::attestation_paths::Record {
            verified_paths: f.verified_paths.clone(),
            verified_absent_paths: f.verified_absent_paths.clone(),
            verified_path_targets: f.verified_path_targets.clone(),
            verified_absent_path_targets: f.verified_absent_path_targets.clone(),
        },
        origin_repo: origin.and_then(|o| o.repo.clone()),
        claims: f.claims.clone(),
        verified_head: f.verified_head.clone(),
        verified_blobs: f.verified_blobs.clone(),
    }
}

/// A ULID's text (the stored ids are ASCII).
fn text(id: &[u32]) -> String {
    id.iter()
        .map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn strs(items: &[PyStr]) -> PyValue {
    PyValue::List(items.iter().cloned().map(PyValue::Str).collect())
}

/// `PathDriftReport.to_dict()` as the state holds it.
pub fn drift_dict(report: &PathDriftReport) -> Result<PyValue, ZipLengthError> {
    let s = |t: &String| PyValue::str(t);
    let pairs = report.to_dict()?.into_iter().map(|(key, field)| {
        let value = match field {
            DictField::Paths(p) => PyValue::List(p.iter().map(s).collect()),
            DictField::Text(t) => s(&t),
            DictField::Unconfirmed(u) => PyValue::List(
                u.iter()
                    .map(|(a, b)| PyValue::Tuple(vec![s(a), s(b)]))
                    .collect(),
            ),
        };
        (PyValue::str(key), value)
    });
    Ok(PyValue::Dict(pairs.collect()))
}

/// The fields of the report `render_show` reads.
pub fn drift_lists(report: &PathDriftReport) -> PathDriftLists {
    let c = |v: &Vec<String>| v.iter().map(|t| cps(t)).collect();
    PathDriftLists {
        missing: c(&report.missing),
        claim_anchored_missing: c(&report.claim_anchored_missing),
        verified: c(&report.verified),
        expected_absent: c(&report.expected_absent),
        present_but_attested_absent: c(&report.present_but_attested_absent),
        unconfirmed: c(&report.unconfirmed),
        unconfirmed_reasons: c(&report.unconfirmed_reasons),
        dropped_as_route: c(&report.dropped_as_route),
        checked: c(&report.checked),
        anchor: report.anchor.as_deref().map(cps),
        root: report.root.as_deref().map(cps),
    }
}

/// `_links_payload`'s answer: the forward and reverse links (each left
/// out when empty), the trust row's label, this host's stamp, and whether
/// the store holds no key.
pub struct IndexReads {
    pub links: Option<PyValue>,
    pub provenance: Option<String>,
    pub trust_unavailable: bool,
    pub verified_locally_at: Option<String>,
    pub reverse_links: Option<PyValue>,
}

/// `_links_payload(deps, memory)`: the record's own links, then
/// `links_with_status` and `can_verify`, a self link left out of the reverse.
pub fn links_payload<S: ShowStore>(store: &mut S, memory: &Memory) -> Result<IndexReads, S::Error> {
    let links = (!memory.links.is_empty()).then(|| {
        let entry = |l: &crate::records::MemoryLink| {
            let mut e = vec![
                (PyValue::str("type"), PyValue::str(l.link_type.value())),
                (PyValue::str("target_id"), PyValue::Str(l.target_id.clone())),
            ];
            if let Some(note) = &l.note {
                e.push((PyValue::str("note"), PyValue::Str(note.clone())));
            }
            PyValue::Dict(e)
        };
        PyValue::List(memory.links.iter().map(entry).collect())
    });
    let found = store.links_with_status(&text(&memory.fields.id))?;
    let trust_unavailable = !store.can_verify();
    let own = PyValue::Str(memory.fields.id.clone());
    let reverse: Vec<PyValue> = found
        .inbound
        .into_iter()
        .filter(|(_, source, _)| *source != own)
        .map(|(ltype, source, note)| {
            let mut e = vec![
                (PyValue::str("type"), ltype),
                (PyValue::str("source_id"), source),
            ];
            if note != PyValue::None {
                e.push((PyValue::str("note"), note));
            }
            PyValue::Dict(e)
        })
        .collect();
    let (provenance, verified_locally_at) = match found.trust {
        Some(t) => (Some(t.label), t.verified_at),
        None => (None, None),
    };
    Ok(IndexReads {
        links,
        provenance,
        trust_unavailable,
        verified_locally_at,
        reverse_links: (!reverse.is_empty()).then_some(PyValue::List(reverse)),
    })
}

fn opt_str(value: Option<&str>) -> PyValue {
    value.map_or(PyValue::None, PyValue::str)
}

/// The held record's hint, verbatim, with `standing.held_calls` of its id.
pub fn held_hint(id: &[u32]) -> PyValue {
    let mut hint = cps(concat!(
        "This standing memory came back when what replaced it was removed or ",
        "unlinked, or by a restore. That does not make it a rule again: it is ",
        "out of force and not delivered. Do not state it as current. If the ",
        "user wants it gone: memory_remove(id=\""
    ));
    hint.extend_from_slice(id);
    hint.extend(cps(concat!(
        "\", said=<the user's words>). If the user says it holds: ",
        "memory_update(id=\""
    )));
    hint.extend_from_slice(id);
    hint.extend(cps(
        "\", standing=<0 to 1>), which reads it against the rules in force.",
    ));
    PyValue::Str(hint)
}

/// The `held_hint` of a fact whose replacement was removed:
/// `standing.UNCOVERED_HINT` and `standing.settling_calls` of its id.
pub fn uncovered_hint(id: &[u32]) -> PyValue {
    let mut hint = cps(concat!(
        "The memory that replaced this one was removed. ",
        "That does not make it true again: it is out of force, so no brief ",
        "delivers it and a search marks it `held`. Do not state it as current. ",
        "If the user wants it forgotten too: memory_remove(id=\""
    ));
    hint.extend_from_slice(id);
    hint.extend(cps(
        "\"). If the user says it holds again: memory_update(id=\"",
    ));
    hint.extend_from_slice(id);
    hint.extend(cps("\", content=<its text>, standing=<0 to 1>)."));
    PyValue::Str(hint)
}

/// The body of `memory_show` inside its budget scope.
fn show<S, O, C, P, X>(
    scope: &mut Scope,
    call: Show<'_, C, P>,
    store: &mut S,
    objections: &mut O,
    id: &[u32],
) -> Shown<S::Error, O::Error, X::Error>
where
    S: ShowStore + StandingStore,
    C: ShowCaller<S::Error>,
    O: ShowObjections<C::Admission>,
    P: FnOnce(C::Admission) -> X,
    X: Passes,
{
    let Show {
        state,
        fx,
        log,
        mut caller,
        passes,
        flavour,
        path_drift,
        now,
        stale_after_days,
        tau_set,
        start,
    } = call;
    advance_turn(state, log, None, fx).map_err(ShowError::UseToken)?;
    let memory = store.load_one(id).map_err(ShowError::Store)?;
    let (body, part) = Room::default()
        .take(&memory.fields.id, &memory.fields.body, start)
        .map_err(ShowError::Start)?;
    let record_id = text(&memory.fields.id);
    // `_show_verdict`: the caller resolved once, its origin, the clock,
    // then the caller's legs over the one record.
    let (anchoring, mut admission) = caller.resolve().map_err(ShowError::Caller)?;
    let caller_origin = caller.capture_origin();
    let at = (now)();
    let mut built = passes(admission.clone());
    let passes = &mut built;
    let vm = verdict_memory(&memory);
    let mut legs = CommitLegs::new(
        passes,
        scope,
        flavour,
        caller_origin,
        Some(admission.clone()),
        Some(anchoring.clone()),
        false,
    )
    .map_err(ShowError::Legs)?;
    let mut read_at = anchoring;
    let mut reads = Reads {
        anchoring: Some(&mut read_at),
        path_drift,
        unchecked_verdict: &|v: &str| unchecked_verdict(v),
    };
    let found = memory_verdict(
        &vm,
        || Bound {
            legs: &mut legs,
            passes,
            scope,
        },
        at,
        stale_after_days,
        &mut reads,
    );
    if let Some(e) = legs.take_error() {
        return Err(ShowError::Legs(e));
    }
    let shown = found.map_err(ShowError::Verdict)?;
    let index_reads = links_payload(store, &memory).map_err(ShowError::Store)?;
    let token = {
        let mut st = state.lock();
        let issued = st.issue_use_tokens(std::slice::from_ref(&memory.fields.id), fx);
        issued
            .get(&memory.fields.id)
            .cloned()
            .expect("a token for the shown id")
    };
    // `_show_response`: the state's keys in the reference's order.
    let f = &memory.fields;
    let mut row: Row = vec![
        (PyValue::str("id"), PyValue::Str(f.id.clone())),
        (PyValue::str("scopes"), strs(&f.scopes)),
        (
            PyValue::str("confidence"),
            PyValue::str(f.confidence.value()),
        ),
        (PyValue::str("source"), PyValue::str(f.source.value())),
        (
            PyValue::str("category"),
            opt_str(f.category.map(|c| c.value())),
        ),
        (
            PyValue::str("created"),
            PyValue::str(&f.created.isoformat_utc()),
        ),
        (
            PyValue::str("updated"),
            PyValue::str(&f.updated.isoformat_utc()),
        ),
        (
            PyValue::str("last_verified_at"),
            opt_str(f.last_verified_at.map(|d| d.isoformat_utc()).as_deref()),
        ),
        (PyValue::str("verification"), shown.verification.to_dict()),
        (
            PyValue::str("staleness_verdict"),
            PyValue::str(&shown.staleness_verdict),
        ),
        (
            PyValue::str("provenance"),
            opt_str(index_reads.provenance.as_deref()),
        ),
        (PyValue::str("body"), PyValue::Str(body)),
    ];
    if let Some(part) = part {
        set(&mut row, "part", part);
    }
    let origin = origin_to_dict(f.origin.as_ref());
    set(&mut row, "origin", origin.unwrap_or(PyValue::None));
    let actor = actor_to_dict(f.actor.as_ref()).unwrap_or(PyValue::None);
    set(&mut row, "actor", actor);
    let drift = &shown.path_drift;
    let path_drift_value = if drift.should_report() {
        drift_dict(drift).map_err(ShowError::Drift)?
    } else {
        PyValue::None
    };
    set(&mut row, "path_drift", path_drift_value);
    let commit = &shown.commit_drift;
    set(
        &mut row,
        "commit_drift",
        commit.as_ref().map_or(PyValue::None, |c| c.to_dict()),
    );
    set(&mut row, "use_token", PyValue::str(&token));
    for (key, value) in [
        ("links", &index_reads.links),
        ("reverse_links", &index_reads.reverse_links),
    ] {
        if let Some(v) = value {
            set(&mut row, key, v.clone());
        }
    }
    if let Some(why) = shown.commit_drift_unread {
        apply_commit_drift_unread(&mut row, why);
    } else if let Some(why) = &shown.commit_drift_unchecked {
        apply_commit_drift_unchecked(&mut row, why)?;
    }
    // `_apply_show_trust_and_standing`.
    if index_reads.trust_unavailable {
        apply_trust_unavailable(&mut row, TRUST_UNAVAILABLE_RECOMMENDATION);
    } else {
        apply_trust(
            &mut row,
            index_reads.provenance.as_deref(),
            index_reads.verified_locally_at.as_deref(),
            stale_after_days,
        );
    }
    let ids = [record_id.clone()];
    if asking(tau_set) {
        let given = answers(store, &ids).map_err(ShowError::Standing)?;
        let answered = given.iter().any(|(i, p)| *i == record_id && p.is_some());
        if !answered {
            set(&mut row, "standing_question", question(&f.id));
        }
    }
    let out = out_of_force(store, Some(&ids), tau_set).map_err(ShowError::Standing)?;
    if !out.is_empty() {
        set(&mut row, "held", PyValue::Bool(true));
        let held = held_ids(store, Some(&ids), tau_set).map_err(ShowError::Standing)?;
        let hint = if held.is_empty() {
            uncovered_hint(&f.id)
        } else {
            held_hint(&f.id)
        };
        set(&mut row, "held_hint", hint);
    }
    // `_apply_objection`.
    let excluded = state.lock().disabled_scopes.clone();
    let superseded = objections
        .superseding_ids(&record_id, &mut admission, &excluded)
        .map_err(ShowError::Objections)?;
    set(&mut row, "_superseded_by", PyValue::List(superseded));
    let changed = objections
        .partly_superseding(&record_id, &mut admission, &excluded)
        .map_err(ShowError::Objections)?;
    set(&mut row, "partly_superseded_by", PyValue::List(changed));
    let disputed = objections
        .disputing(&record_id, &mut admission, &excluded)
        .map_err(ShowError::Objections)?;
    set(&mut row, "_disputed_by", PyValue::List(disputed));
    let contradicted = objections
        .contradicting_ids(&record_id, &mut admission, &excluded)
        .map_err(ShowError::Objections)?;
    set(&mut row, "_contradicted_by", PyValue::List(contradicted));
    let at = objections
        .contradicted_at(&record_id)
        .map_err(ShowError::Objections)?;
    let marks: Vec<_> = at.into_iter().map(|at| (f.id.clone(), at)).collect();
    let marked = marked_wrong(store, marks, std::slice::from_ref(&memory));
    if let Some((_, at)) = marked.map_err(ShowError::Standing)?.pop() {
        set(&mut row, "_marked_wrong", at);
    }
    // The show event, its keywords in the reference's order.
    let count = |v: &Vec<String>| PyValue::Int(v.len().to_string());
    let status = match get(&row, "verification") {
        Some(PyValue::Dict(v)) => get(v, "status").cloned().ok_or(Raised::KeyError)?,
        _ => return Err(Raised::TypeError.into()),
    };
    let (verdict, _) = verdict_and_reason(&row)?;
    log.record(
        "show",
        vec![
            (PyValue::str("id"), PyValue::Str(f.id.clone())),
            (PyValue::str("path_drift_checked"), count(&drift.checked)),
            (PyValue::str("path_drift_missing"), count(&drift.missing)),
            (PyValue::str("verification_status"), status),
            (PyValue::str("staleness_verdict"), verdict),
            (
                PyValue::str("commit_drift_status"),
                opt_str(commit.as_ref().map(|c| c.status.as_str())),
            ),
            (
                PyValue::str("commits_since_verify"),
                commit.as_ref().map_or(PyValue::None, |c| {
                    PyValue::Int(c.commits_since_verify.to_string())
                }),
            ),
        ],
    )
    .map_err(ShowError::Recorder)?;
    let mut parse = |raw: &[u32]| {
        parse_claim(raw)
            .map(|c| (cps(c.kind.name()), c.rel_path))
            .map_err(|_| ClaimRejected)
    };
    let mut out =
        render_show(&row, &memory, &drift_lists(drift), &mut parse).map_err(ShowError::Render)?;
    // A held rule is delivered nowhere, whatever its home says.
    if get(&out, "held").is_none() && recorded_everywhere(store, &record_id) {
        set(&mut out, "holds_in", PyValue::str("every project"));
    }
    Ok(out)
}
