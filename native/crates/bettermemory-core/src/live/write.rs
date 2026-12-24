//! `memory_write` over a live call, built to the ENG-408 design on the
//! leaves of [`handler_write`](crate::handler_write),
//! [`handler_write_review`](crate::handler_write_review) and
//! [`write_gates`](crate::write_gates): the gates, then one decision and
//! the commit, with no page of related records between them.
//!
//! What this module decides that the reference does not:
//!
//! * A call whose `review` lacks a score is answered with the three
//!   questions alone; one that carries them commits or is refused.
//! * The store settles the related records. The cue code
//!   (`supersession.detect_supersession`) names what the body replaces
//!   (`update`) and what it disagrees with; a disagreement with a standing
//!   rule is a conflict and refuses the write, quoting the rule's sentence
//!   with no id, and any other is filed as the reference files it. A
//!   `review.relation` the call gives is read for the active records it
//!   names.
//! * A body that reads like a stored memory and states another value is no
//!   duplicate of it: a rule is read as any rule the write disagrees with,
//!   and for any other memory the reply says so and counts no recurrence.
//! * In a store that is open for reading only, a repeat is answered as one;
//!   the reference refuses it for the store, as it does any other write.
//! * A write is decided on the records as they stand when it commits: one
//!   that another write overtook is decided again, so a body said at once
//!   by many callers is kept once and a slot has one holder.
//! * A `key:<name>` scope is a slot: a write whose key an active record of
//!   the same project holds replaces that record in place, its id kept.
//! * The commit's row names the slot (`key`) and what the store settled
//!   (`review_settled`), after the reference's review fields.
//!
//! The commit itself (`_persist`, `_file_conflicts`, `_commit_write`, unit
//! h_write-4) is the reference's.
//!
//! A capture write (`source="capture:<token>"`) is admitted, gated and
//! recorded as the reference's is. The store settles its related records
//! too, so it leaves none pending for the closing call and its member row
//! holds no review. It replaces a slot's holder by a new record that
//! supersedes it, not in place: an undo of the batch removes what the
//! batch wrote, and the old value then stands again.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use rusqlite::Connection;

use super::caller::model_failure;
use super::capture::clock;
use super::digest::Actives;
use super::fault::Fault;
use super::guard::{label_outside, rule_line, sentence_with, Guard, SharedCaller};
use super::{dict, failure, flag, not_ported, spelled, text, text_list, texts, Call};
use crate::admission::EveryRecord;
use crate::capture_batch::rows::Batch;
use crate::capture_batch::store as batch;
use crate::claims::oracle::check_claim;
use crate::conflicts::queue::{Batched, QueueError};
use crate::conflicts::{pair_id, ConflictCandidate, ConflictQueue};
use crate::fsdata::StdFs;
use crate::git_read_budget::Scope;
use crate::gitfile_rule::follow::fsencode;
use crate::handler_checks::AMBIENT_LONG_BODY_WORDS;
use crate::handler_claims::{validate_declared_claims, ClaimsError};
use crate::handler_write::{
    admit_capture, capture_refusal_hint, check_write_policy, commit_args, corroborate_duplicate,
    token_of, write_payload, Admission, CommitArgs, Flags, Payload, WriteCall, WriteDeps,
    WriteLimits,
};
use crate::handler_write_review::{
    decided_review_id, questions_page, review_fields, review_refusal, standing_guard, Fields,
    Refusal, ReviewDeps,
};
use crate::identity::Actor;
use crate::in_force::in_force;
use crate::lifetimes::check_one_key;
use crate::origin_capture::std_getcwd;
use crate::origin_model::CapturedOrigin;
use crate::policy::{check_overrides, PolicyRefusal};
use crate::pysyntax::names::ParsedModules;
use crate::pyvalue::{repr_str, PyStr, PyValue};
use crate::records::{is_valid_ulid, Category, Memory, MemoryLink};
use crate::response_write::{committed, CommittedExtras};
use crate::review::{
    self, apply_review, related_entry, AnswerFault, CueReport, RelatedSet, ReviewAnswers,
    ReviewDecision, ReviewOptions, LABEL_CONFLICT, LABEL_UPDATE,
};
use crate::scope_match::{volume_probe, Probe};
use crate::search_dedup::{RawTokenCache, SimilarHit};
use crate::session::SessionState;
use crate::standing;
use crate::store::create::system_ulid;
use crate::store::exception::StoreException;
use crate::store::home::Answer;
use crate::store::record_reads;
use crate::store::writers::{RecordWriteError, Update, WriteArgs as StoreWrite};
use crate::supersession::{SupersessionMatch, SupersessionReport};
use crate::symbols::Machine;
use crate::tool_handlers::forwarders::WriteArgs;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, to_string};
use crate::write_gates::{
    apply_write_gates, write_gates, CaptureBatch, GateContext, GateDeps, GateError,
};

/// `HUNCH_REPLACES_NOTHING`.
pub const HUNCH_REPLACES_NOTHING: &str = "a hunch replaces nothing and disputes nothing, so it \
carries no `supersedes` or `contradicts` link: leave the link out, or say `extends`; once the \
hunch is established, memory_update(category='fact') confirms it and takes the link";
/// `MAX_DECLARED_SUPERSEDES`.
const MAX_DECLARED_SUPERSEDES: usize = 16;
/// `_CONFLICTS_FILED_HINT`.
const CONFLICTS_FILED_HINT: &str = "Each pair under `conflicts_filed` disagrees with this write \
on a value and nothing in the body says which side is current. `bettermemory review conflicts` \
lists them; confirm or dismiss there.";
/// The prefix of a slot's scope (ENG-408 item 1).
pub const KEY_SCOPE: &str = "key:";

/// What the write's leaves read, over a live call.
struct Writing<'a> {
    guard: Guard<'a>,
    active: Actives<'a>,
    /// The record whose slot this write replaces, which no gate reads as
    /// its duplicate.
    holder: Option<PyStr>,
    /// The records the duplicate check found that state another value.
    disputed: Vec<PyStr>,
    /// The log's last row before the first read of `active`.
    read_at: i64,
    /// Whether a record changed between that read and the commit, which
    /// was then not made.
    overtaken: &'a Cell<bool>,
    /// The caller, where it was resolved before the decision.
    known: Option<Known>,
    /// Where the write is made from, once its payload is checked.
    origin: Option<CapturedOrigin>,
}

/// A caller resolved before the store's write lock was taken. Resolving
/// one holds the process's lock on its checkout while it waits for the
/// store's, so none is resolved the other way round.
#[derive(Clone)]
struct Known {
    origin: CapturedOrigin,
    caller: SharedCaller,
}

impl Known {
    fn of(call: Call<'_>) -> Result<Known, Failure> {
        Known::at(call, call.capture_origin()?)
    }

    fn at(call: Call<'_>, origin: CapturedOrigin) -> Result<Known, Failure> {
        let caller = Rc::new(RefCell::new(call.resolve_caller(&origin)?));
        Ok(Known { origin, caller })
    }
}

/// How often a write is decided without the store's write lock. One that
/// others overtook each time is decided a last time under it, where none
/// can: a rename of a large scope commits once for each record, faster than
/// a write beside it is decided.
const DECISIONS_UNLOCKED: usize = 3;

/// The rows that change what a write is decided on.
const RECORDS_CHANGED: &str = "SELECT 1 FROM log WHERE seq > ? AND kind IN \
('memory_put', 'memory_delete', 'standing_put', 'standing_delete') LIMIT 1";

fn log_end(call: Call<'_>) -> Result<i64, Failure> {
    let read =
        |c: &Connection| c.query_row("SELECT coalesce(max(seq), 0) FROM log", [], |r| r.get(0));
    call.deps
        .store
        .binding
        .with_connection(read)
        .map_err(|e| failure::sqlite(&e))
}

fn debugged(e: impl std::fmt::Debug) -> Failure {
    Failure::Other(cps(&format!("{e:?}")))
}

impl Writing<'_> {
    fn call(&self) -> Call<'_> {
        self.guard.call
    }

    /// Those of `hits` that the cue code says the body replaces or
    /// disagrees with, however alike the two read.
    fn disputed_among(&self, body: &[u32], hits: &[SimilarHit]) -> Result<Vec<PyStr>, GateError> {
        let config = &self.call().deps.config;
        if hits.is_empty() || !config.get("behavior", "write_supersession").as_bool() {
            return Ok(Vec::new());
        }
        let report = self
            .active
            .settled_by_cues(body, &[])
            .map_err(|_| GateError::Unbound("detect_supersession"))?;
        Ok(report
            .conflicts
            .into_iter()
            .chain(report.supersedes)
            .map(|m| m.memory_id)
            .filter(|id| hits.iter().any(|h| h.id == *id))
            .collect())
    }
}

impl WriteDeps for Writing<'_> {
    type Batch = Batch;
    type Caller = SharedCaller;

    fn record(&mut self, kind: &str, fields: PyValue) -> Result<(), StoreException> {
        let PyValue::Dict(row) = &fields else {
            return Ok(());
        };
        self.guard
            .call
            .deps
            .recorder
            .with_log(|log| log.record(kind, row.clone()))
    }

    fn limits(&self) -> WriteLimits {
        self.call().limits()
    }

    fn check_overrides(
        &self,
        tool: &str,
        force: bool,
        acknowledge: &dyn Fn(&str) -> bool,
    ) -> Result<(), PolicyRefusal> {
        check_overrides(&self.call().deps.config, tool, force, acknowledge)
    }

    fn batch_for_token(&mut self, token: &[u32]) -> (Option<Batch>, Option<PyStr>) {
        let mut rows = self.call().captures();
        let found = batch::batch_for_token(&mut rows, &mut clock(), token, None);
        let (found, why) = self.guard.keep(rows.done(found));
        (found, why.map(cps))
    }

    fn joined_by(
        &mut self,
        batch: &Batch,
        harness_session: Option<&[u32]>,
        server_session: &[u32],
    ) -> Option<PyStr> {
        let mut rows = self.call().captures();
        let how = batch::joined_by(&mut rows, batch, harness_session, Some(server_session));
        self.guard.keep(rows.done(how)).map(cps)
    }

    fn current_harness_session(&mut self) -> Option<PyStr> {
        self.call()
            .published
            .current_harness_session()
            .map(<[u32]>::to_vec)
    }

    fn current_actor(&mut self) -> Option<Actor> {
        self.call().published.current_actor().cloned()
    }

    fn capture_origin(&mut self) -> Option<CapturedOrigin> {
        if let Some(known) = &self.known {
            return Some(known.origin.clone());
        }
        let found = self.call().capture_origin().map(Some);
        self.guard.keep(found)
    }

    fn follow_unsettled(&mut self, origin: &CapturedOrigin) -> bool {
        let host = &self.call().tools.host;
        let found = host.follow_unsettled(&Scope::default(), origin);
        self.guard.keep(found)
    }

    fn payload_caller(
        &mut self,
        payload: &mut Payload<Batch, SharedCaller>,
    ) -> Result<(), Failure> {
        if payload.caller.is_some() {
            return Ok(());
        }
        let found = match &self.known {
            Some(known) => Rc::clone(&known.caller),
            None => {
                let origin = payload.origin.clone().unwrap_or_default();
                Rc::new(RefCell::new(self.call().resolve_caller(&origin)?))
            }
        };
        self.guard.caller = Some(Rc::clone(&found));
        payload.caller = Some(found);
        Ok(())
    }

    fn validate_declared_claims(
        &mut self,
        claims: &[PyStr],
        worktree_root: Option<&[u32]>,
        surface: &str,
        refusal: Option<&[u32]>,
    ) -> Result<Vec<PyStr>, Failure> {
        let cwd = std_getcwd()
            .as_deref()
            .and_then(fsencode)
            .unwrap_or_else(|| b"/".to_vec());
        let machine = Machine {
            fs: &StdFs,
            flavour: super::host::FLAVOUR,
            cwd: &cwd,
        };
        let (modules, declined) = (ParsedModules::default(), Cell::new(false));
        let isdir = |root: &[u32]| {
            crate::unicode::to_string(root).is_some_and(|r| std::path::Path::new(&r).is_dir())
        };
        let checked = validate_declared_claims(
            super::host::FLAVOUR,
            claims,
            worktree_root,
            surface,
            None,
            refusal,
            isdir,
            |claim, root| {
                check_claim(claim, root, &machine, &modules).unwrap_or_else(|_| {
                    declined.set(true);
                    None
                })
            },
        );
        if modules.declined() {
            return Err(not_ported("a claim on this source"));
        }
        if declined.get() {
            return Err(not_ported("checking a claim"));
        }
        checked.map_err(|e| match e {
            ClaimsError::Value(text) => Failure::Value(text),
            e => debugged(e),
        })
    }

    /// `_validate_declared_supersedes`.
    fn validate_declared_supersedes(&mut self, ids: &[PyStr]) -> Result<Vec<PyValue>, Failure> {
        let mut unique: Vec<&PyStr> = Vec::new();
        for id in ids {
            if !unique.contains(&id) {
                unique.push(id);
            }
        }
        if unique.len() > MAX_DECLARED_SUPERSEDES {
            return Err(super::value_error(&format!(
                "supersedes lists at most {MAX_DECLARED_SUPERSEDES} ids (got {})",
                unique.len()
            )));
        }
        let entry = |id: &PyStr, rest: &[u32]| {
            let mut m = cps("supersedes entry ");
            m.extend(repr_str(id));
            m.extend_from_slice(rest);
            Failure::Value(m)
        };
        let mut links = Vec::new();
        for id in unique {
            if !is_valid_ulid(id) {
                return Err(entry(id, &cps(" is not a memory id")));
            }
            let binding = &self.guard.call.deps.store.binding;
            match binding.with_connection(|c| record_reads::load_one(c, id)) {
                Ok(_) => {}
                Err(record_reads::ReadError::Raised {
                    class: "MemoryNotFoundError" | "TombstonedError",
                    message,
                }) => {
                    let mut rest = cps(" is not an active memory: ");
                    rest.extend(message);
                    return Err(entry(id, &rest));
                }
                Err(e) => return Err(failure::read(e)),
            }
            links.push(link("supersedes", id, &cps("declared at write time")));
        }
        Ok(links)
    }

    fn record_corroboration(
        &mut self,
        memory_id: &[u32],
        session: &[u32],
    ) -> Result<Option<PyValue>, PyStr> {
        let (id, session) = (spelled(memory_id), spelled(session));
        self.guard
            .call
            .deps
            .store
            .binding
            .in_transaction::<_, RecordWriteError>(
                |tx| tx.record_corroboration(&id, Some(&session)),
                |store, provider| {
                    store
                        .record_corroboration(provider, &id, Some(&session))
                        .map(|done| (done.value, done.committed))
                },
            )
            .map(|(bumped, _)| bumped.map(|m| PyValue::Int(m.corroborations)))
            .map_err(|e| e.text().unwrap_or_else(|| cps(&e.class())))
    }
}

impl<'a> GateDeps for Writing<'a> {
    type Store = Actives<'a>;

    fn with_scope_world<R>(
        &mut self,
        f: impl FnOnce(&mut Actives<'a>, Option<&[u32]>, &mut Probe<'_>) -> R,
    ) -> R {
        let home = self.guard.call.tools.host.home.clone();
        let mut probe = volume_probe(&StdFs);
        let out = f(&mut self.active.clone(), home.as_deref(), &mut probe);
        let read = self.active.settled(());
        self.guard.keep(read);
        out
    }

    fn find_similar(&mut self, body: &[u32]) -> Result<Vec<SimilarHit>, GateError> {
        let hits = self.active.similar(body);
        let mut hits = self.guard.keep(hits.map(Some)).unwrap_or(Ok(Vec::new()))?;
        hits.retain(|h| Some(&h.id) != self.holder.as_ref());
        // A repeat is read for the writing caller, who is resolved for it.
        if self.known.is_none() && hits.iter().any(|h| h.relevance == "high") {
            let origin = self.origin.clone().unwrap_or_default();
            let known = Known::at(self.call(), origin).map(Some);
            self.known = self.guard.keep(known);
            self.guard.caller = self.known.as_ref().map(|k| Rc::clone(&k.caller));
        }
        self.disputed = self.disputed_among(body, &hits)?;
        let rules = crate::standing_guard::GuardDeps::guarded_ids(&mut self.guard, &self.disputed);
        hits.retain(|h| !rules.contains(&h.id));
        Ok(hits)
    }

    fn find_similar_tombstones(&mut self, body: &[u32]) -> Result<Vec<SimilarHit>, GateError> {
        let hits = self.active.removed_similar(body);
        Ok(self.guard.keep(hits.map(Some)).unwrap_or(Ok(Vec::new()))?)
    }

    fn undone_hashes(&mut self) -> Result<BTreeSet<String>, GateError> {
        let mut rows = self.call().captures();
        let undone = batch::undone_hashes(&mut rows);
        let undone = self.guard.keep(rows.done(undone));
        Ok(undone.iter().filter_map(|h| to_string(h)).collect())
    }

    fn capture_batch_id(&mut self, batch: &CaptureBatch) -> Result<PyStr, GateError> {
        let batch = batch.0.downcast_ref::<Batch>();
        Ok(batch.map(|b| b.batch.clone()).unwrap_or_default())
    }
}

impl crate::standing_guard::GuardDeps for Writing<'_> {
    type Caller = SharedCaller;
    type Error = Failure;
    fn guarded_ids(&mut self, ids: &[PyStr]) -> Vec<PyStr> {
        crate::standing_guard::GuardDeps::guarded_ids(&mut self.guard, ids)
    }
    fn asking(&mut self) -> bool {
        self.guard.asking()
    }
    fn caller(&mut self) -> Result<(Option<PyStr>, SharedCaller), Failure> {
        self.guard.caller()
    }
    fn refusal_rows(&mut self, ids: &[PyStr], caller: &SharedCaller) -> PyValue {
        self.guard.refusal_rows(ids, caller)
    }
    fn same_repository(&mut self, checkout: &[u32]) -> Vec<PyStr> {
        self.guard.same_repository(checkout)
    }
    fn words_seen(&mut self, checkout: &[u32]) -> bool {
        self.guard.words_seen(checkout)
    }
    fn words_hold(&mut self, checkout: &[u32], quote: &[u32]) -> bool {
        self.guard.words_hold(checkout, quote)
    }
    fn record_row(&mut self, kind: &str, fields: Vec<(&'static str, PyValue)>) {
        self.guard.record_row(kind, fields);
    }
}

impl ReviewDeps for Writing<'_> {
    fn mint_id(&mut self) -> PyStr {
        let minted = system_ulid().map_err(debugged);
        cps(&self.guard.keep(minted))
    }
}

/// One link as the store's arguments take it.
pub(super) fn link(kind: &str, target: &[u32], note: &[u32]) -> PyValue {
    dict(vec![
        ("type", PyValue::str(kind)),
        ("target_id", PyValue::Str(target.to_vec())),
        ("note", PyValue::Str(note.to_vec())),
    ])
}

fn strs(items: &[&'static str]) -> PyValue {
    PyValue::List(items.iter().map(|s| PyValue::str(s)).collect())
}

/// What an answer the review could not read raised.
pub(super) fn answer_failure(e: AnswerFault) -> Failure {
    match e {
        AnswerFault::Teach(text) => Failure::Value(text),
        AnswerFault::Py(e) => Failure::Other(cps(e.name())),
    }
}

/// What the store settled of the related records.
struct Settlement {
    report: Option<SupersessionReport>,
    related: RelatedSet,
    answers: ReviewAnswers,
}

/// The store's settlement (ENG-408 item 4): the holder of the slot is an
/// update; each record the cue code says disagrees is a conflict when it
/// is standing; the call's own answers win for the records they name.
fn settle(
    writing: &mut Writing<'_>,
    body: &[u32],
    mut answers: ReviewAnswers,
    declared: &[PyStr],
) -> Result<Settlement, Failure> {
    let on = writing
        .call()
        .deps
        .config
        .get("behavior", "write_supersession")
        .as_bool();
    let exclude: Vec<PyStr> = declared.iter().chain(&writing.holder).cloned().collect();
    let report = on
        .then(|| writing.active.settled_by_cues(body, &exclude))
        .transpose()?;
    let mut entries = Vec::new();
    let mut entry = |id: &PyStr| -> Result<(), Failure> {
        if let Some(m) = writing.active.get(id)? {
            entries.push(related_entry(body, &m).map_err(debugged)?);
        }
        Ok(())
    };
    let given: Vec<PyStr> = answers.relation.iter().map(|(id, _)| id.clone()).collect();
    for id in &given {
        entry(id)?;
    }
    let disputed: Vec<PyStr> = report
        .iter()
        .flat_map(|r| &r.conflicts)
        .map(|m| m.memory_id.clone())
        .filter(|id| !given.contains(id))
        .collect();
    let standing = crate::standing_guard::GuardDeps::guarded_ids(&mut writing.guard, &disputed);
    // The user's words change the rule the write disagrees with.
    let label = match answers.said {
        Some(_) => LABEL_UPDATE,
        None => LABEL_CONFLICT,
    };
    let mut entry = |id: &PyStr, label: &str| -> Result<(), Failure> {
        if let Some(m) = writing.active.get(id)? {
            entries.push(related_entry(body, &m).map_err(debugged)?);
            answers.relation.push((id.clone(), cps(label)));
        }
        Ok(())
    };
    for id in &standing {
        entry(id, label)?;
    }
    if let Some(holder) = writing.holder.clone().filter(|h| !given.contains(h)) {
        entry(&holder, LABEL_UPDATE)?;
    }
    let shown: Vec<PyStr> = entries.iter().map(|e| e.id.clone()).collect();
    review::check_answered_ids(&answers, &shown).map_err(answer_failure)?;
    let cue = report.as_ref().map(|r| CueReport {
        supersedes: r.supersedes.iter().map(|m| m.memory_id.clone()).collect(),
        conflicts: r.conflicts.iter().map(|m| m.memory_id.clone()).collect(),
    });
    Ok(Settlement {
        report,
        related: RelatedSet {
            entries,
            report: cue,
        },
        answers,
    })
}

/// The slot a write names: the first `key:` scope's name.
pub(super) fn slot(scopes: &[PyStr]) -> Option<&PyStr> {
    let prefix = cps(KEY_SCOPE);
    scopes
        .iter()
        .find(|s| s.len() > prefix.len() && s.starts_with(&prefix))
}

/// `slot_holder` in `project`: the memory in force that holds the slot of
/// the scope `key`, the last one updated where an older store has several. A
/// hunch holds nothing, nor does a memory another one replaced.
pub(super) fn slot_holder(
    active: &Actives<'_>,
    key: &PyStr,
    caller: &SharedCaller,
    project: Option<&PyStr>,
) -> Result<Option<PyStr>, Failure> {
    let Some(project) = project else {
        return Ok(None);
    };
    let caller = caller.borrow();
    let mut model = caller.caller.model.model.borrow_mut();
    let mut found = Vec::new();
    for memory in active.scoped(key)? {
        if memory.fields.category == Some(Category::Hunch) {
            continue;
        }
        let home = model.home(&memory.fields.id).map_err(model_failure)?;
        if home.is_some_and(|h| h.home.project.is_text(project)) {
            found.push(memory);
        }
    }
    let ids: Vec<String> = found.iter().map(|m| spelled(&m.fields.id)).collect();
    let forced = active
        .caller()
        .standing(|reads, _| Ok(in_force(reads, &ids, &mut EveryRecord)))?;
    let replaced = |id: &str| forced.iter().any(|f| f.asked == id && f.history());
    Ok(found
        .iter()
        .filter(|m| !replaced(&spelled(&m.fields.id)))
        .max_by(|a, b| {
            let at = |m: &Memory| m.fields.updated.instant_us();
            (at(a), &a.fields.id).cmp(&(at(b), &b.fields.id))
        })
        .map(|m| m.fields.id.clone()))
}

/// `memory_write(deps, content, scopes, ...)`.
pub fn memory_write(call: Call<'_>, args: &WriteArgs) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    for _ in 0..DECISIONS_UNLOCKED {
        let overtaken = Cell::new(false);
        let answered = decide(call, args, &state, &overtaken, None);
        if !overtaken.get() {
            return answered;
        }
    }
    // A decision that raised keeps what it had recorded, as one that is
    // decided without the lock does.
    let known = Known::of(call)?;
    let decided = &mut || {
        let never = Cell::new(false);
        Ok(decide(call, args, &state, &never, Some(known.clone())))
    };
    let binding = &call.deps.store.binding;
    binding.batch_with::<_, Fault>(decided).map_err(|e| e.0)?
}

/// One decision over the records as they stand, and its commit.
fn decide(
    call: Call<'_>,
    args: &WriteArgs,
    state: &SessionState,
    overtaken: &Cell<bool>,
    known: Option<Known>,
) -> Result<PyValue, Failure> {
    let given = |v: &PyValue| text(v).cloned().unwrap_or_default();
    let session = cps(&state.lock().session_id);
    let source = given(&args.source);
    let mut flags = Flags {
        force: flag(&args.force),
        acknowledge_transient: flag(&args.acknowledge_transient),
        acknowledge_scope_mismatch: flag(&args.acknowledge_scope_mismatch),
        acknowledge_credential: flag(&args.acknowledge_credential),
        acknowledge_user_claim: flag(&args.acknowledge_user_claim),
    };
    let read_at = log_end(call)?;
    let mut writing = Writing {
        guard: Guard::new(call),
        active: Actives::new(call),
        holder: None,
        disputed: Vec::new(),
        read_at,
        overtaken,
        known,
        origin: None,
    };
    writing.guard.caller = writing.known.as_ref().map(|k| Rc::clone(&k.caller));
    let mut captured = None;
    if let Some(token) = token_of(&source) {
        let scopes = text_list(&args.scopes).unwrap_or_default();
        let admitted = admit_capture(&mut writing, &session, &token, &scopes);
        writing.guard.settle()?;
        match admitted? {
            Admission::Refused(reply) => return Ok(reply),
            Admission::Joined(joined) => captured = Some(joined),
        }
        // No flag passes the capture bar.
        flags = Flags::default();
    }
    check_write_policy(&mut writing, flags)?;
    let (claims, supersedes) = (text_list(&args.claims), text_list(&args.supersedes));
    let category = given(&args.category);
    if category == cps(Category::Hunch.value())
        && supersedes.as_ref().is_some_and(|s| !s.is_empty())
    {
        return Err(super::value_error(HUNCH_REPLACES_NOTHING));
    }
    let payload = write_payload(
        &mut writing,
        WriteCall {
            content: &given(&args.content),
            scopes: &text_list(&args.scopes).unwrap_or_default(),
            confidence: &given(&args.confidence),
            source: &source,
            category: &category,
        },
        captured.clone(),
        claims.as_deref(),
        supersedes.as_deref(),
    );
    writing.guard.settle()?;
    let mut payload = payload?;
    check_one_key(&payload.checked.scopes).map_err(Failure::Value)?;
    writing.origin.clone_from(&payload.origin);
    let key = slot(&payload.checked.scopes).cloned();
    if let Some(key) = &key {
        writing.payload_caller(&mut payload)?;
        let caller = payload
            .caller
            .clone()
            .expect("the caller was just resolved");
        // A hunch replaces nothing, so it takes no slot.
        if payload.checked.category != Category::Hunch {
            let project = caller.borrow().resolution().project.clone();
            writing.holder = slot_holder(&writing.active, key, &caller, project.as_ref())?;
        }
    }

    let mut gc = GateContext::new(
        payload.checked.content.clone(),
        payload.checked.scopes.clone(),
        cps(payload.checked.category.value()),
    );
    gc.force = flags.force;
    gc.acknowledge_transient = flags.acknowledge_transient;
    gc.acknowledge_scope_mismatch = flags.acknowledge_scope_mismatch;
    gc.acknowledge_credential = flags.acknowledge_credential;
    gc.acknowledge_user_claim = flags.acknowledge_user_claim;
    gc.capture = captured
        .as_ref()
        .map(|c| CaptureBatch(Box::new(c.batch.clone())));
    let refused = apply_write_gates(&mut writing, &mut gc, &write_gates());
    writing.guard.settle()?;
    if let Some(mut refused) = refused.map_err(debugged)? {
        if let Some(joined) = &captured {
            if !refused
                .event_kwargs
                .iter()
                .any(|(k, _)| *k == "capture_batch")
            {
                let batch = PyValue::Str(joined.batch.batch.clone());
                refused.event_kwargs.push(("capture_batch", batch));
            }
            capture_refusal_hint(&mut refused.response)?;
        } else if disputes_its_match(&refused.response, &writing.disputed) {
            set_hint(&mut refused.response, DISPUTED_HINT);
        } else if refused.response.get("status") == Some(&PyValue::str("duplicate")) {
            if let Some(line) = corroborate_duplicate(&mut writing, &session, &mut refused)? {
                call.log_line("bettermemory.handlers.write", &line);
            }
        }
        call.record("write", refused.event_kwargs)?;
        return Ok(refused.response);
    }
    let commit = commit_args(&gc, flags);
    let declared: Vec<PyStr> = supersedes_of(&payload);

    let Some(tau) = review::current_tau() else {
        let settled = Settled::default();
        return persist(&mut writing, payload, &commit, declared, settled);
    };
    if let Some(page) =
        questions_page(&mut writing, args.review.as_ref()).map_err(answer_failure)?
    {
        writing.guard.settle()?;
        return Ok(page);
    }
    let answers = review::parse_answers(args.review.as_ref())
        .map_err(answer_failure)?
        .ok_or_else(|| Failure::Other(cps("AssertionError")))?;
    let content = payload.checked.content.clone();
    let Settlement {
        report,
        related,
        answers,
    } = settle(&mut writing, &content, answers, &declared)?;
    writing.payload_caller(&mut payload)?;
    let checkout = payload
        .caller
        .as_ref()
        .and_then(|c| c.borrow().resolution().checkout.clone());
    let actor = payload.actor.clone();
    let worktree = payload
        .origin
        .as_ref()
        .and_then(|o| o.origin.worktree_root.clone());
    let subject = review::subject_digest(
        "memory_write",
        &content,
        &payload.checked.scopes,
        Some(&category),
        worktree.as_deref(),
        &declared,
    )
    .map_err(|e| Failure::Other(cps(e.name())))?;
    let review_id = decided_review_id(
        &mut writing,
        actor.as_ref(),
        &answers,
        &related,
        Some(&cps(&subject)),
    );
    let write_standing = standing::is_standing(Some(&category), answers.standing);
    let guarded = standing_guard(
        &mut writing,
        checkout.as_deref(),
        &answers,
        &related,
        &declared,
        &[],
        write_standing,
    );
    writing.guard.settle()?;
    let (standing_ids, rests, words) = guarded.map_err(Failure::Value)?;
    let decision = apply_review(
        &answers,
        &related,
        &ReviewOptions {
            tau,
            write_claim_sized: crate::supersession::claim_sized(&content),
            write_supersession: report.is_some(),
            declared_ids: &declared,
            standing_ids: &standing_ids,
            said: words.is_some(),
            restates_refuses: true,
            write_standing,
        },
    );
    let (mut fields, standing) = review_fields(&review_id, &answers, &decision, actor.as_ref())
        .map_err(|e| Failure::Value(cps(&e.text)))?;
    if let Some(key) = &key {
        fields.push(("key", PyValue::Str(key[KEY_SCOPE.len()..].to_vec())));
    }
    if !answers.relation.is_empty() {
        let settled = answers
            .relation
            .iter()
            .map(|(id, label)| (PyValue::Str(id.clone()), PyValue::Str(label.clone())))
            .collect();
        fields.push(("review_settled", PyValue::Dict(settled)));
    }
    let lines = rule_lines(&writing.active, &decision, report.as_ref(), &related)?;
    let refusal = review_refusal(
        &mut writing,
        &payload.checked.scopes,
        &decision,
        &fields,
        &lines,
    );
    writing.guard.settle()?;
    match refusal {
        Refusal::Reply(mut reply) => {
            if captured.is_some() {
                capture_refusal_hint(&mut reply)?;
            }
            return Ok(reply);
        }
        Refusal::Restates => return restated(&mut writing, &session, &payload, &decision, fields),
        Refusal::Commit => {}
    }
    let mut response = persist(
        &mut writing,
        payload,
        &commit,
        declared,
        Settled {
            report,
            decision: Some(decision),
            standing,
            fields,
        },
    )?;
    if let Some(words) = words {
        crate::standing_guard::record(&mut writing, &cps("memory_write"), &rests, &words);
        writing.guard.settle()?;
        if let (false, PyValue::Dict(items)) = (words.checked, &mut response) {
            items.push((PyValue::str("said_checked"), PyValue::Bool(false)));
        }
    }
    Ok(response)
}

/// The hint of a write that reads like a stored memory and states another
/// value: no recurrence of it.
const DISPUTED_HINT: &str = "Not written. The first memory under `matches` says nearly the same \
with another value, so this was not counted as a repeat of it. If this write is the newer one, use \
memory_update on that id. If both hold, re-send this same call with force=True.";

/// Whether a duplicate reply's first match states another value.
fn disputes_its_match(reply: &PyValue, disputed: &[PyStr]) -> bool {
    let Some(PyValue::List(matches)) = reply.get("matches") else {
        return false;
    };
    reply.get("status") == Some(&PyValue::str("duplicate"))
        && matches
            .first()
            .and_then(|m| m.get("id"))
            .and_then(text)
            .is_some_and(|id| disputed.contains(id))
}

fn set_hint(reply: &mut PyValue, hint: &str) {
    if let PyValue::Dict(items) = reply {
        items.retain(|(k, _)| *k != PyValue::str("hint"));
        items.push((PyValue::str("hint"), PyValue::str(hint)));
    }
}

/// The rules a refusal quotes: for one the cue code disputes, the sentence
/// that states the other value; else the text the settlement chose.
fn rule_lines(
    active: &Actives<'_>,
    decision: &ReviewDecision,
    report: Option<&SupersessionReport>,
    related: &RelatedSet,
) -> Result<Vec<PyValue>, Failure> {
    let mut lines = Vec::new();
    for id in &decision.standing {
        let Some(memory) = active.get(id)? else {
            continue;
        };
        let disputed = report
            .iter()
            .flat_map(|r| r.conflicts.iter().chain(&r.supersedes))
            .find(|m| m.memory_id == *id);
        let text = match (disputed, related.entries.iter().find(|e| e.id == *id)) {
            (Some(m), _) => sentence_with(&memory, &m.old_value),
            (None, Some(e)) => e.text.clone(),
            (None, None) => standing::record_text(&memory.fields.body),
        };
        lines.push(rule_line(&memory, text));
    }
    Ok(lines)
}

/// A write its own answer says a stored record already says: the
/// recurrence counted on that record (ENG-408 item 3), nothing written.
fn restated(
    writing: &mut Writing<'_>,
    session: &[u32],
    payload: &Payload<Batch, SharedCaller>,
    decision: &ReviewDecision,
    fields: Fields,
) -> Result<PyValue, Failure> {
    let matches: Vec<PyValue> = decision
        .restated
        .iter()
        .map(|id| dict(vec![("id", PyValue::Str(id.clone()))]))
        .collect();
    let mut event = vec![
        ("status", PyValue::str("duplicate")),
        ("scopes", texts(&payload.checked.scopes)),
        ("forced", PyValue::Bool(false)),
        ("matches", texts(&decision.restated)),
    ];
    event.extend(fields);
    let mut refused = crate::write_gates::Reject {
        response: dict(vec![
            ("status", PyValue::str("duplicate")),
            ("matches", PyValue::List(matches)),
            ("hint", PyValue::str(RESTATES_HINT)),
        ]),
        event_kwargs: event,
    };
    if payload.capture.is_some() {
        capture_refusal_hint(&mut refused.response)?;
    } else if let Some(line) = corroborate_duplicate(writing, session, &mut refused)? {
        writing
            .call()
            .log_line("bettermemory.handlers.write", &line);
    }
    writing.call().record("write", refused.event_kwargs)?;
    Ok(refused.response)
}

/// `_REVIEW_RESTATES_HINT`.
const RESTATES_HINT: &str = "Not written. The review answered that a stored memory already says \
this; the recurrence is recorded on it. Use memory_update on the matched id to change what it says.";

fn supersedes_of<B, C>(payload: &Payload<B, C>) -> Vec<PyStr> {
    payload
        .links
        .iter()
        .flatten()
        .filter_map(|l| l.get("target_id").and_then(text).cloned())
        .collect()
}

/// What the review hands the commit.
#[derive(Default)]
struct Settled {
    report: Option<SupersessionReport>,
    decision: Option<ReviewDecision>,
    standing: Option<Answer>,
    fields: Fields,
}

/// `_match_row`.
fn match_row(m: &SupersessionMatch) -> Vec<(&'static str, PyValue)> {
    let s = |t: &PyStr| PyValue::Str(t.clone());
    let mut row = vec![
        ("id", s(&m.memory_id)),
        ("summary", s(&m.summary)),
        ("evidence", s(&m.evidence)),
        ("new_value", s(&m.new_value)),
        ("old_value", s(&m.old_value)),
    ];
    if let Some(cue) = &m.cue {
        row.push(("cue", s(cue)));
    }
    row
}

/// `_persist` and `_commit_write`: the record with its links, its home and
/// the caller's HEAD in one transaction, the disagreements filed, the row,
/// and the committed response.
fn persist(
    writing: &mut Writing<'_>,
    mut payload: Payload<Batch, SharedCaller>,
    commit: &CommitArgs,
    declared: Vec<PyStr>,
    settled: Settled,
) -> Result<PyValue, Failure> {
    writing.payload_caller(&mut payload)?;
    let caller = payload
        .caller
        .clone()
        .expect("the caller was just resolved");
    let checked = &payload.checked;
    let hunch = checked.category == Category::Hunch;
    let decision = settled.decision.unwrap_or_default();
    let mut report = settled.report;
    let on = writing
        .call()
        .deps
        .config
        .get("behavior", "write_supersession")
        .as_bool();
    let mut suggested = decision.update_suggested.clone();
    if hunch {
        for m in report.take().iter().flat_map(|r| &r.supersedes) {
            if !decision.cue_dropped.contains(&m.memory_id) && !suggested.contains(&m.memory_id) {
                suggested.push(m.memory_id.clone());
            }
        }
    } else if report.is_none() && on {
        let exclude: Vec<PyStr> = declared.iter().chain(&writing.holder).cloned().collect();
        report = Some(writing.active.settled_by_cues(&checked.content, &exclude)?);
    }
    let (all, disagreements) =
        report.map_or_else(Default::default, |r| (r.supersedes, r.conflicts));
    let (cue_dropped, detected): (Vec<_>, Vec<_>) = all
        .into_iter()
        .partition(|m| decision.cue_dropped.contains(&m.memory_id));
    let linked: Vec<&PyStr> = declared
        .iter()
        .chain(detected.iter().map(|m| &m.memory_id))
        .chain(&writing.holder)
        .collect();
    let mut reviewed: Vec<PyStr> = decision
        .links
        .iter()
        .filter(|t| !linked.contains(t))
        .cloned()
        .collect();
    if payload.capture.is_some() {
        let held = writing.holder.iter().filter(|h| !declared.contains(h));
        reviewed.extend(held.cloned());
    }
    let disagreements: Vec<SupersessionMatch> = disagreements
        .into_iter()
        .filter(|m| !linked.contains(&&m.memory_id) && !reviewed.contains(&m.memory_id))
        .collect();
    let extended: Vec<PyStr> = decision
        .extends
        .iter()
        .filter(|t| !linked.contains(t))
        .cloned()
        .collect();
    suggested.retain(|t| Some(t) != writing.holder.as_ref());
    if hunch {
        for target in reviewed.drain(..) {
            if !suggested.contains(&target) {
                suggested.push(target);
            }
        }
    }
    let note = cps(review::REVIEW_LINK_NOTE);
    let mut links: Vec<PyValue> = payload.links.clone().unwrap_or_default();
    links.extend(
        detected
            .iter()
            .map(|m| link("supersedes", &m.memory_id, &m.note())),
    );
    links.extend(reviewed.iter().map(|t| link("supersedes", t, &note)));
    links.extend(extended.iter().map(|t| link("extends", t, &note)));

    let memory = put(
        writing,
        &payload,
        &links,
        settled.standing.as_ref(),
        &caller,
    )?;
    let conflicts = if hunch {
        Vec::new()
    } else {
        file_conflicts(writing.call(), &writing.active, &memory, &disagreements)
    };
    let filed = if hunch {
        Vec::new()
    } else {
        let seen = conflicts.iter().map(|c| c.0.clone()).collect();
        file_review_pairs(
            writing.call(),
            &writing.active,
            &memory,
            &decision.filings,
            seen,
        )
    };

    let mut warnings = Vec::new();
    let words = memory
        .fields
        .body
        .split(|&c| crate::unicode::is_space(c))
        .filter(|w| !w.is_empty())
        .count();
    if checked.category == Category::Ambient && words > AMBIENT_LONG_BODY_WORDS {
        warnings.push(cps("ambient_body_long"));
    }
    let f = &memory.fields;
    let ids = |hits: &[SimilarHit]| {
        PyValue::List(hits.iter().map(|h| PyValue::Str(h.id.clone())).collect())
    };
    let detected_ids: Vec<PyStr> = detected.iter().map(|m| m.memory_id.clone()).collect();
    let mut row = vec![
        ("status", PyValue::str("committed")),
        ("id", PyValue::Str(f.id.clone())),
        ("category", PyValue::str(checked.category.value())),
        ("scopes", texts(&f.scopes)),
        ("confidence", PyValue::str(f.confidence.value())),
        ("source", PyValue::str(f.source.value())),
        ("forced", PyValue::Bool(commit.forced)),
        ("related", ids(&commit.related)),
        ("removed_related", ids(&commit.removed_related)),
        ("markers_acknowledged", texts(&commit.acknowledged)),
        (
            "credentials_acknowledged",
            strs(&commit.credentials_acknowledged),
        ),
        (
            "user_claims_acknowledged",
            texts(&commit.user_claims_acknowledged),
        ),
        (
            "scope_mismatches_acknowledged",
            strs(&commit.scope_mismatches_acknowledged),
        ),
        ("warnings", texts(&warnings)),
    ];
    if !f.claims.is_empty() {
        row.push(("claims", texts(&f.claims)));
    }
    if let Some(joined) = &payload.capture {
        row.push(("capture_batch", PyValue::Str(joined.batch.batch.clone())));
    }
    let mut listed = |name, ids: Vec<&PyStr>| {
        if !ids.is_empty() {
            row.push((name, texts(ids)));
        }
    };
    listed(
        "supersedes",
        declared
            .iter()
            .chain(&detected_ids)
            .chain(&reviewed)
            .collect(),
    );
    listed("supersedes_detected", detected_ids.iter().collect());
    listed("supersedes_reviewed", reviewed.iter().collect());
    listed("extends_reviewed", extended.iter().collect());
    listed("update_suggested", suggested.iter().collect());
    listed("conflicts_filed", conflicts.iter().map(|c| &c.0).collect());
    let filed_rows: Vec<PyValue> = filed
        .iter()
        .map(|(pair, target, detector)| {
            dict(vec![
                ("pair_id", PyValue::Str(pair.clone())),
                ("id", PyValue::Str(target.clone())),
                ("detector", PyValue::Str(detector.clone())),
            ])
        })
        .collect();
    if !filed_rows.is_empty() {
        row.push(("review_filings", PyValue::List(filed_rows.clone())));
    }
    if !cue_dropped.is_empty() {
        row.push((
            "supersedes_cue_dropped",
            texts(cue_dropped.iter().map(|m| &m.memory_id)),
        ));
    }
    row.extend(settled.fields);
    writing.call().record("write", row)?;
    label_outside(writing.call(), &memory, "write", || {
        Ok(caller.borrow().resolution().checkout.clone())
    })?;

    let evidence = |ids: &[PyStr], said: &str| -> Vec<PyValue> {
        ids.iter()
            .map(|t| {
                dict(vec![
                    ("id", PyValue::Str(t.clone())),
                    ("evidence", PyValue::str(said)),
                ])
            })
            .collect()
    };
    let mut supersedes = evidence(&declared, "declared");
    supersedes.extend(detected.iter().map(|m| dict(match_row(m))));
    supersedes.extend(evidence(&reviewed, "review"));
    let mut pairs: Vec<PyValue> = conflicts
        .iter()
        .map(|(pair, m)| {
            let mut items = vec![("pair_id", PyValue::Str(pair.clone()))];
            items.extend(match_row(m));
            dict(items)
        })
        .collect();
    pairs.extend(filed_rows);
    Ok(committed(
        &memory,
        &CommittedExtras {
            related: Some(commit.related.clone()),
            removed_related: Some(commit.removed_related.clone()),
            warnings: Some(warnings),
            supersedes: Some(supersedes),
            hint: (!pairs.is_empty()).then(|| cps(CONFLICTS_FILED_HINT)),
            conflicts_filed: Some(pairs),
            update_suggested: Some(suggested),
            extends: Some(evidence(&extended, "review")),
        },
    ))
}

/// `Store.write` with the caller's home and HEAD, or, for a held slot, the
/// holder rewritten in place.
fn put(
    writing: &Writing<'_>,
    payload: &Payload<Batch, SharedCaller>,
    links: &[PyValue],
    standing: Option<&Answer>,
    caller: &SharedCaller,
) -> Result<Memory, Failure> {
    let checked = &payload.checked;
    let binding = &writing.call().deps.store.binding;
    let held = writing
        .holder
        .as_ref()
        .filter(|_| payload.capture.is_none());
    let holder = held.map(|id| writing.active.get(id)).transpose()?.flatten();
    let replaced = holder
        .map(|held| rewritten(&held, payload, links))
        .transpose()?;
    let (content, scopes) = (
        PyValue::Str(checked.content.clone()),
        texts(&checked.scopes),
    );
    let (confidence, source, category) = (
        PyValue::str(checked.confidence.value()),
        PyValue::str(checked.source.value()),
        PyValue::str(checked.category.value()),
    );
    let origin = payload.origin.as_ref().map(|o| o.origin.dump(false));
    let actor = payload.actor.as_ref().map(Actor::to_record);
    let claims = payload.claims.as_ref().map(texts);
    let links = PyValue::List(links.to_vec());
    let done = binding.batch_with::<Memory, Fault>(&mut || {
        // Under the store's write lock: what this write was decided on
        // still stands, or it is decided again.
        let changed = binding
            .with_connection(|c| c.prepare_cached(RECORDS_CHANGED)?.exists([writing.read_at]))
            .map_err(|e| Fault(failure::sqlite(&e)))?;
        if changed {
            writing.overtaken.set(true);
            return Err(Fault(Failure::Other(cps("overtaken"))));
        }
        let mut caller = caller.borrow_mut();
        let memory = match &replaced {
            Some(memory) => {
                let how = Update {
                    standing,
                    ..Update::default()
                };
                binding
                    .in_transaction::<_, RecordWriteError>(
                        |tx| tx.update(memory, how),
                        |s, p| s.update(p, memory, how).map(|d| (d.value, d.committed)),
                    )?
                    .0
            }
            None => {
                let home = caller.stored_home()?;
                let args = StoreWrite {
                    content: &content,
                    scopes: &scopes,
                    confidence: Some(&confidence),
                    source: Some(&source),
                    origin: origin.as_ref(),
                    category: Some(&category),
                    claims: claims.as_ref(),
                    links: Some(&links),
                    actor: actor.as_ref(),
                    session: None,
                    home: Some(&home),
                    standing,
                };
                binding
                    .in_transaction::<_, RecordWriteError>(
                        |tx| tx.write(args),
                        |s, p| s.write(p, args).map(|d| (d.value, d.committed)),
                    )?
                    .0
            }
        };
        caller.caller.add_head_witness(&cps("write"))?;
        // The record and its member row commit together, so an undo finds
        // every record an interrupted batch wrote.
        if let Some(joined) = &payload.capture {
            let mut rows = writing.call().captures();
            let member = batch::record_member(
                &mut rows,
                &joined.batch,
                &memory.fields.id,
                &memory.fields.body,
                joined.harness_session.as_deref(),
                joined.server_session.as_deref(),
                &joined.joined_by,
                None,
            );
            rows.done(member).map_err(Fault)?;
        }
        Ok(memory)
    });
    done.map_err(|e| e.0)
}

/// The record that holds a slot with this write's words: its id, its
/// creation and its links kept, what was verified of the old words gone.
fn rewritten(
    held: &Memory,
    payload: &Payload<Batch, SharedCaller>,
    links: &[PyValue],
) -> Result<Memory, Failure> {
    let checked = &payload.checked;
    let mut new = held.clone();
    for (i, entry) in links.iter().enumerate() {
        let link: MemoryLink = crate::handler_update_edit::parse_link(i, entry)
            .map_err(crate::handler_update::UpdateError::failure)?;
        let have = |l: &MemoryLink| l.link_type == link.link_type && l.target_id == link.target_id;
        if link.target_id != held.fields.id && !new.links.iter().any(have) {
            new.links.push(link);
        }
    }
    let f = &mut new.fields;
    f.body = crate::unicode::py_strip(&checked.content).to_vec();
    f.body.push(0x0A);
    f.scopes = checked.scopes.clone();
    f.confidence = checked.confidence;
    f.source = checked.source;
    f.category = Some(checked.category);
    f.origin = payload.origin.as_ref().map(|o| o.origin.clone());
    f.actor = payload.actor.clone().map(stored_actor);
    f.claims = payload.claims.clone().unwrap_or_default();
    clear_verification(f);
    Ok(new)
}

/// The caller's actor as a record stores it.
fn stored_actor(a: Actor) -> crate::records::Actor {
    crate::records::Actor {
        client: a.client,
        client_version: a.client_version,
        model: a.model,
        principal: a.principal,
        session: a.session,
        sources: a.sources,
    }
}

/// The stamp of a body that is gone.
pub(super) fn clear_verification(f: &mut crate::records::RecordFields) {
    f.last_verified_at = None;
    f.verified_head = None;
    f.verified_paths = Vec::new();
    f.verified_commits = Vec::new();
    f.verified_versions = Vec::new();
    f.verified_absent_paths = Vec::new();
    f.verified_path_targets = None;
    f.verified_absent_path_targets = None;
}

fn warn(call: Call<'_>, what: &str, a: &[u32], b: &[u32], why: &QueueError) {
    let mut line = cps(&format!("{what} for "));
    line.extend_from_slice(a);
    line.extend(cps(" / "));
    line.extend_from_slice(b);
    line.extend(cps(&format!(" failed ({}): ", why.class())));
    line.extend(why.text().unwrap_or_default());
    call.log_line("bettermemory.handlers.write", &line);
}

/// One pair filed, best effort.
#[allow(clippy::too_many_arguments)]
fn file_pair(
    call: Call<'_>,
    what: &str,
    memory: &Memory,
    target: &[u32],
    summary: PyStr,
    similarity: f64,
    detector: &[u32],
    created: &[u32],
) -> Option<PyStr> {
    let id = cps(&pair_id(&memory.fields.id, target).ok()?);
    let pair = ConflictCandidate {
        id: id.clone(),
        a_id: memory.fields.id.clone(),
        b_id: target.to_vec(),
        summary_a: snippet(&memory.fields.body),
        summary_b: summary,
        similarity,
        method: cps("jaccard"),
        detector: detector.to_vec(),
        created: created.to_vec(),
        status: cps("pending"),
        verdict_ts: None,
        note: None,
        verdict_hash_a: None,
        verdict_hash_b: None,
    };
    let binding = &call.deps.store.binding;
    let done = binding.in_transaction::<_, QueueError>(
        |tx| ConflictQueue::new(tx).file_pair(&pair, None),
        |store, provider| {
            let mut own = Batched::new(store, provider);
            let filed = ConflictQueue::new(&mut own).file_pair(&pair, None)?;
            let committed = own.committed.pop();
            Ok((filed, committed.expect("a pair is filed in a batch")))
        },
    );
    match done {
        Ok(_) => Some(id),
        Err(e) => {
            warn(call, what, &memory.fields.id, target, &e);
            None
        }
    }
}

/// `snippet_for(body, max_chars=100)`.
fn snippet(body: &[u32]) -> PyStr {
    crate::models_text::snippet_for(body, 100)
}

/// `_file_conflicts`.
fn file_conflicts(
    call: Call<'_>,
    active: &Actives<'_>,
    memory: &Memory,
    matches: &[SupersessionMatch],
) -> Vec<(PyStr, SupersessionMatch)> {
    let created = cps(&super::host::now().isoformat());
    let mut filed = Vec::new();
    for m in matches {
        let other = active.get(&m.memory_id).ok().flatten();
        if other.is_none_or(|o| o.fields.category == Some(Category::Hunch)) {
            continue;
        }
        let Ok(detector) = m.detector() else { continue };
        let pair = file_pair(
            call,
            "conflict filing",
            memory,
            &m.memory_id,
            m.summary.clone(),
            m.similarity,
            &cps(detector),
            &created,
        );
        if let Some(id) = pair {
            filed.push((id, m.clone()));
        }
    }
    filed
}

/// `_file_review_pairs`: into the held batch where one is open. `seen`
/// holds the pairs already filed.
pub(crate) fn file_review_pairs(
    call: Call<'_>,
    active: &Actives<'_>,
    memory: &Memory,
    filings: &[(PyStr, PyStr)],
    mut seen: Vec<PyStr>,
) -> Vec<(PyStr, PyStr, PyStr)> {
    let cache = RawTokenCache::default();
    let created = cps(&super::host::now().isoformat());
    let mut filed = Vec::new();
    for (target, detector) in filings {
        let Ok(Some(other)) = active.get(target) else {
            continue;
        };
        let Ok(id) = pair_id(&memory.fields.id, target).map(|p| cps(&p)) else {
            continue;
        };
        if seen.contains(&id) || other.fields.category == Some(Category::Hunch) {
            continue;
        }
        seen.push(id);
        let (Ok(a), Ok(b)) = (
            cache.tokens(&memory.fields.body),
            cache.tokens(&other.fields.body),
        ) else {
            continue;
        };
        let score = crate::search_dedup::pairwise_content_jaccard(&a, &b);
        let pair = file_pair(
            call,
            "review filing",
            memory,
            target,
            snippet(&other.fields.body),
            crate::search::num::round4(score),
            detector,
            &created,
        );
        if let Some(id) = pair {
            filed.push((id, target.clone(), detector.clone()));
        }
    }
    filed
}
