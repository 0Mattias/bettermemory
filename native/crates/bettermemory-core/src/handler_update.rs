//! The carried leaves of `handlers/update.py` (unit h_update-1): the
//! control-token hint, the memories an edit rests on the user's words for
//! (`_guarded_change`, rule S among them), the supersedes links an edit
//! drops, the guard's row once the change commits (`_words_written`), the
//! answer an edit is read on, `_BodyEdit`, the policy and request checks,
//! and the scopes and confidence an edit leaves.
//!
//! The store's reads come through [`UpdateReads`] (`standing.guarded_ids`,
//! `standing.answers`, `Store.has_memory`); [`OnStore`] answers them from a
//! [`StandingStore`]. The recorder and the guard's row go through
//! [`GuardDeps`]. The config's values, the request's actor and the rule
//! check are arguments. `_owed_reply`, `_standing_question` and
//! their constants are rebuilt to the ENG-408 design by unit h_update-4.

use std::collections::{BTreeSet, HashSet};

use crate::config::Config;
use crate::handler_checks::{
    validate_content_size, validate_scope, validate_scope_count, CheckError,
};
use crate::identity::Actor;
use crate::lifetimes::check_one_key;
use crate::policy::{check_overrides, check_overrides_with, PolicyRefusal};
use crate::pyvalue::{repr_str, PyError, PyStr, PyValue};
use crate::records::{Category, Confidence, LinkType, Memory, MemoryLink};
use crate::standing::SOURCE_UPDATE;
use crate::standing::{answer_of, answers, guarded_ids, is_standing, ReadError, StandingStore};
use crate::standing_guard::{GuardDeps, Held, Words};
use crate::store::home::Answer;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, is_space, to_string};

/// The tool these checks speak for.
pub const TOOL: &str = "memory_update";

/// `_CONTROL_TOKEN_HINT`.
pub const CONTROL_TOKEN_HINT: &str = "Not updated: the edited body carries a chat-template \
control token, named in `markers` by its template family and its bare name. A stored body is \
read back into later sessions' context, where the token can forge a turn boundary, so no flag \
passes this refusal. Write the token's bare name without its delimiters (`im_start`, `INST`) or \
describe the format in words. A marker of kind `anthropic` is `Human:` or `Assistant:` opening \
the body or a line after a blank line: quote the line (`> Human: ...`) or name the speaker \
another way. Then send the update again.";

/// What a check raises: the exception's class and its `str()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateError {
    pub class: PyError,
    pub text: PyStr,
}

impl UpdateError {
    fn value(text: PyStr) -> UpdateError {
        UpdateError {
            class: PyError::ValueError,
            text,
        }
    }

    /// The error as the tool body raises it: a `ValueError` (a
    /// `UnicodeEncodeError` is one) is `Failure::Value`; anything else
    /// passes the refusal wrapper, named.
    pub fn failure(self) -> Failure {
        match self.class {
            PyError::ValueError | PyError::UnicodeEncodeError => Failure::Value(self.text),
            other => Failure::Other(cps(other.name())),
        }
    }
}

impl From<CheckError> for UpdateError {
    fn from(e: CheckError) -> UpdateError {
        match e {
            CheckError::Value(text) => UpdateError::value(text),
            CheckError::Encode(text) => UpdateError {
                class: PyError::UnicodeEncodeError,
                text,
            },
        }
    }
}

/// The store's reads the leaves make.
pub trait UpdateReads {
    /// `standing.guarded_ids(store, ids)`.
    fn guarded_ids(&mut self, ids: &[PyStr]) -> Result<Vec<PyStr>, ReadError>;
    /// `standing.answers(store, ids)`, in the dict's order.
    fn answers(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, Option<f64>)>, ReadError>;
    /// `store.has_memory(id)`.
    fn has_memory(&mut self, id: &[u32]) -> Result<bool, ReadError>;
}

/// `Store.has_memory`, beside the reads [`StandingStore`] makes.
pub trait HoldsMemory {
    fn has_memory(&mut self, id: &str) -> Result<bool, ReadError>;
}

/// [`UpdateReads`] answered by the standing reads over a store.
pub struct OnStore<'a, S>(pub &'a mut S);

fn text_ids(ids: &[PyStr]) -> Result<Vec<String>, ReadError> {
    ids.iter()
        .map(|id| to_string(id).ok_or(ReadError::Unencodable))
        .collect()
}

impl<S: StandingStore + HoldsMemory> UpdateReads for OnStore<'_, S> {
    fn guarded_ids(&mut self, ids: &[PyStr]) -> Result<Vec<PyStr>, ReadError> {
        Ok(guarded_ids(self.0, &text_ids(ids)?)?
            .iter()
            .map(|id| cps(id))
            .collect())
    }
    fn answers(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, Option<f64>)>, ReadError> {
        Ok(answers(self.0, &text_ids(ids)?)?
            .into_iter()
            .map(|(id, p)| (cps(&id), p))
            .collect())
    }
    fn has_memory(&mut self, id: &[u32]) -> Result<bool, ReadError> {
        let id = to_string(id).ok_or(ReadError::Unencodable)?;
        self.0.has_memory(&id)
    }
}

/// `standing.answers(store, [id]).get(id)`.
fn current_answer<R: UpdateReads + ?Sized>(
    reads: &mut R,
    id: &[u32],
) -> Result<Option<f64>, ReadError> {
    let found = reads.answers(&[id.to_vec()])?;
    Ok(found
        .into_iter()
        .find(|(k, _)| k == id)
        .and_then(|(_, p)| p))
}

/// What an edit leaves, as `_guarded_change` reads it.
#[derive(Clone, Copy, Debug)]
pub struct Change<'a> {
    pub new_body: &'a [u32],
    pub new_scopes: &'a [PyStr],
    pub new_category: Option<Category>,
    pub new_links: &'a [MemoryLink],
    /// The call's `standing_answer.probability`, if it gave one.
    pub standing_answer: Option<f64>,
}

fn supersedes(links: &[MemoryLink]) -> impl Iterator<Item = &PyStr> {
    links
        .iter()
        .filter(|link| link.link_type == LinkType::Supersedes)
        .map(|link| &link.target_id)
}

/// `_guarded_change`: the standing memories the edit changes (the record
/// itself when it is guarded and the edit changes its body, drops a scope
/// or leaves it not standing; then each added supersedes target that is
/// guarded), and the ones rule S guards (each added target the store holds
/// that is not guarded, when the record stands after the edit). The added
/// targets are the set difference, sorted by code point.
pub fn guarded_change<R: UpdateReads + ?Sized>(
    reads: &mut R,
    existing: &Memory,
    change: &Change<'_>,
) -> Result<(Vec<PyStr>, Vec<PyStr>), ReadError> {
    let kept: BTreeSet<&PyStr> = supersedes(&existing.links).collect();
    let added: Vec<PyStr> = supersedes(change.new_links)
        .collect::<BTreeSet<_>>()
        .difference(&kept)
        .map(|t| (*t).clone())
        .collect();
    let id = &existing.fields.id;
    let asked: Vec<PyStr> = std::iter::once(id.clone())
        .chain(added.iter().cloned())
        .collect();
    let guarded: HashSet<PyStr> = reads.guarded_ids(&asked)?.into_iter().collect();
    let edited = change.new_body != existing.fields.body.as_slice();
    let answer = match change.standing_answer {
        Some(p) => Some(p),
        None => current_answer(reads, id)?,
    };
    let category = change.new_category.map(|c| cps(c.value()));
    let stands = is_standing(category.as_deref(), answer);
    let mut out = Vec::new();
    if guarded.contains(id) {
        let new: HashSet<&PyStr> = change.new_scopes.iter().collect();
        let lost = existing.fields.scopes.iter().any(|s| !new.contains(s));
        if edited || lost || !stands {
            out.push(id.clone());
        }
    }
    out.extend(added.iter().filter(|t| guarded.contains(*t)).cloned());
    let mut rule_s = Vec::new();
    for target in &added {
        if stands && !guarded.contains(target) && reads.has_memory(target)? {
            rule_s.push(target.clone());
        }
    }
    Ok((out, rule_s))
}

/// `_dropped_supersedes`: the supersedes targets `existing` held and
/// `updated` does not, in `existing`'s order, repeats kept.
pub fn dropped_supersedes(existing: &Memory, updated: &Memory) -> Vec<PyStr> {
    let kept: HashSet<&PyStr> = supersedes(&updated.links).collect();
    supersedes(&existing.links)
        .filter(|t| !kept.contains(t))
        .cloned()
        .collect()
}

/// What `_words_written` reads of the check of an edit against the rules
/// in force (`standing_review.RuleCheck`).
pub trait StandingRoster {
    /// `check.words`.
    fn words(&self) -> Option<&Words>;
    /// Whether the change rests on them: always, for a check that holds
    /// words.
    fn rests(&self) -> bool;
}

/// `_words_written`: the guard's row written for the committed change;
/// `{"said_checked": False}` when any words the change rests on, the
/// guard's or the check's (read only when it rests), were unchecked.
pub fn words_written<D: GuardDeps + ?Sized, R: StandingRoster + ?Sized>(
    deps: &mut D,
    held: Option<&Held>,
    roster: Option<&R>,
) -> PyValue {
    if let Some(held) = held {
        held.write(deps);
    }
    let from_roster = roster.filter(|r| r.rests()).and_then(|r| r.words());
    let words = held.map(|h| &h.words).into_iter().chain(from_roster);
    let mut fields = Vec::new();
    if words.into_iter().any(|w| !w.checked) {
        fields.push((PyValue::str("said_checked"), PyValue::Bool(false)));
    }
    PyValue::Dict(fields)
}

/// `_answer_for`: the call's answer, else the record's current one.
pub fn answer_for<R: UpdateReads + ?Sized>(
    reads: &mut R,
    existing: &Memory,
    standing_answer: Option<f64>,
) -> Result<Option<f64>, ReadError> {
    match standing_answer {
        Some(p) => Ok(Some(p)),
        None => current_answer(reads, &existing.fields.id),
    }
}

/// `_BodyEdit`: the body an edit leaves and the gates' override evidence,
/// or a refusal.
#[derive(Clone, Debug, PartialEq)]
pub struct BodyEdit {
    pub body: PyStr,
    pub refusal: Option<PyValue>,
    pub credentials_acknowledged: Vec<PyStr>,
    pub user_claims_acknowledged: Vec<PyStr>,
    pub truncation_acknowledged: bool,
    pub markers_acknowledged: Vec<PyStr>,
}

/// The call's acknowledge flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Acknowledge {
    pub credential: bool,
    pub transient: bool,
    pub user_claim: bool,
    pub truncation: bool,
}

impl Acknowledge {
    /// The mapping `_check_update_policy` passes, read as `get(name, False)`.
    pub fn get(&self, name: &str) -> bool {
        match name {
            "credential" => self.credential,
            "transient" => self.transient,
            "user_claim" => self.user_claim,
            "truncation" => self.truncation,
            _ => false,
        }
    }
}

/// The keys of `PolicyRefusal.event_fields()`, as the recorder takes them.
const EVENT_KEYS: [&str; 4] = ["status", "policy_flags", "policy_keys", "policy_managed"];

/// The refusal's ``update`` row, `id` first, then its text as a
/// `ValueError`. Each of `event_fields`' keys is named by [`EVENT_KEYS`];
/// a key outside it is not written (the golden rows, made by the
/// reference, then differ).
fn refuse<D: GuardDeps + ?Sized>(
    deps: &mut D,
    id: &[u32],
    checked: Result<(), PolicyRefusal>,
) -> Result<(), UpdateError> {
    let Err(refused) = checked else {
        return Ok(());
    };
    let mut fields = vec![("id", PyValue::Str(id.to_vec()))];
    if let PyValue::Dict(ref items) = refused.event_fields() {
        for (key, value) in items {
            if let Some(name) = EVENT_KEYS.into_iter().find(|k| PyValue::str(k) == *key) {
                fields.push((name, value.clone()));
            }
        }
    }
    deps.record_row("update", fields);
    Err(UpdateError::value(cps(&refused.to_string())))
}

/// `_check_update_policy` over the switches as values (`policy.forbid_force`,
/// `policy.forbid_acknowledge`, the managed test): a refusal records its
/// ``update`` row, `id` first, then raises its text as a `ValueError`.
pub fn check_update_policy_with<D: GuardDeps + ?Sized>(
    deps: &mut D,
    forbid_force: bool,
    forbid_acknowledge: &[String],
    is_managed: &dyn Fn(&str) -> bool,
    id: &[u32],
    ack: Acknowledge,
) -> Result<(), UpdateError> {
    let checked = check_overrides_with(
        forbid_force,
        forbid_acknowledge,
        is_managed,
        TOOL,
        false,
        &|name| ack.get(name),
    );
    refuse(deps, id, checked)
}

/// `_check_update_policy(deps, id, acknowledge_...)` with the config:
/// `policy.check_overrides` reads its switches.
pub fn check_update_policy<D: GuardDeps + ?Sized>(
    deps: &mut D,
    config: &Config,
    id: &[u32],
    ack: Acknowledge,
) -> Result<(), UpdateError> {
    let checked = check_overrides(config, TOOL, false, &|name| ack.get(name));
    refuse(deps, id, checked)
}

/// The arguments `_check_update_request` reads: `content` and `standing`
/// as given, the rest by whether they were given.
#[derive(Clone, Copy, Debug)]
pub struct UpdateRequest<'a> {
    pub content: Option<&'a [u32]>,
    pub scopes: bool,
    pub confidence: bool,
    pub category: bool,
    pub links: bool,
    pub standing: Option<&'a PyValue>,
}

/// `_check_update_request`: whether the call is metadata-only, and its
/// standing answer (answered by `actor`). The order: nothing to change,
/// the answer, the empty content, the content's size.
pub fn check_update_request(
    request: &UpdateRequest<'_>,
    max_content_bytes: i64,
    actor: Option<&Actor>,
) -> Result<(bool, Option<Answer>), UpdateError> {
    let metadata_only = request.content.is_none()
        && !request.scopes
        && !request.confidence
        && !request.category
        && !request.links;
    if metadata_only && request.standing.is_none() {
        return Err(UpdateError::value(cps(
            "memory_update needs at least one of content, scopes, confidence, category, \
links, standing, or verified",
        )));
    }
    let answer = match request.standing {
        None => None,
        Some(value) => {
            Some(
                answer_of(value, &cps(SOURCE_UPDATE), actor).map_err(|e| UpdateError {
                    class: e.class,
                    text: cps(&e.text),
                })?,
            )
        }
    };
    if let Some(content) = request.content {
        if content.iter().all(|&c| is_space(c)) {
            return Err(UpdateError::value(cps(
                "content must be non-empty if provided",
            )));
        }
        validate_content_size(content, max_content_bytes, &cps("content"))?;
    }
    Ok((metadata_only, answer))
}

fn list_repr(items: &[&PyStr]) -> PyStr {
    let mut out = cps("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.extend(cps(", "));
        }
        out.extend(repr_str(item));
    }
    out.push(u32::from(b']'));
    out
}

/// `_new_scopes`: the record's scopes when the call gives none; else the
/// call's, after the empty-list error, the count cap, each scope's check,
/// and `[scopes] allowed` (when set) applied to the scopes the record
/// does not already hold.
pub fn new_scopes(
    existing: &Memory,
    scopes: Option<&[PyStr]>,
    max_scopes_per_write: i64,
    allowed: &[PyStr],
) -> Result<Vec<PyStr>, UpdateError> {
    let Some(scopes) = scopes else {
        return Ok(existing.fields.scopes.clone());
    };
    if scopes.is_empty() {
        return Err(UpdateError::value(cps(
            "scopes must contain at least one entry if provided",
        )));
    }
    validate_scope_count(scopes.len(), max_scopes_per_write)?;
    let new = scopes
        .iter()
        .map(|s| validate_scope(s))
        .collect::<Result<Vec<_>, _>>()?;
    check_one_key(&new).map_err(UpdateError::value)?;
    if !allowed.is_empty() {
        let allowed_set: HashSet<&PyStr> = allowed.iter().collect();
        let present: HashSet<&PyStr> = existing.fields.scopes.iter().collect();
        let unknown: Vec<&PyStr> = new
            .iter()
            .filter(|s| !allowed_set.contains(s) && !present.contains(s))
            .collect();
        if !unknown.is_empty() {
            let mut sorted: Vec<&PyStr> = allowed.iter().collect();
            sorted.sort();
            let mut text = cps("scope(s) not in allowed list: ");
            text.extend(list_repr(&unknown));
            text.extend(cps(". Allowed: "));
            text.extend(list_repr(&sorted));
            return Err(UpdateError::value(text));
        }
    }
    Ok(new)
}

/// `_new_confidence`: the record's confidence when the call gives none;
/// else the member whose value the call names.
pub fn new_confidence(
    existing: &Memory,
    confidence: Option<&[u32]>,
) -> Result<Confidence, UpdateError> {
    let Some(given) = confidence else {
        return Ok(existing.fields.confidence);
    };
    if let Some((_, member)) = Confidence::MEMBERS.iter().find(|(v, _)| cps(v) == given) {
        return Ok(*member);
    }
    let values: Vec<PyStr> = Confidence::MEMBERS.iter().map(|(v, _)| cps(v)).collect();
    let mut text = cps("confidence must be one of ");
    text.extend(list_repr(&values.iter().collect::<Vec<_>>()));
    Err(UpdateError::value(text))
}
