//! `handlers/capture_relations.py`: `memory_admin(action="relations")`, a
//! capture's closing call, over a live call.
//!
//! The one-call design settles a capture write's related records as it
//! commits, so no write of this build leaves a relation pending. A store
//! may still hold the pending relations of an open batch the reference
//! wrote: these are answered here, as the reference answers them.

use crate::capture_batch::rows::{Batch, Member};
use crate::capture_batch::store as batch;
use crate::config::Setting;
use crate::conflicts::queue::{rows_of, RawRow};
use crate::events::truthy;
use crate::live::capture::clock;
use crate::live::digest::Actives;
use crate::live::fault::Fault;
use crate::live::write::file_review_pairs;
use crate::live::{dict, failure, spelled, text, texts, value_error, Call};
use crate::pyvalue::{py_str, repr, repr_str, PyError, PyStr, PyValue};
use crate::records::{Category, LinkType, Memory, MemoryLink};
use crate::review::{
    apply_review, CueReport, RelatedEntry, RelatedSet, ReviewAnswers, ReviewDecision,
    ReviewOptions, Tau, ACTION_COMMIT, ACTION_RESTATES, ACTION_STANDING, LABELS, LABEL_CHOICES,
    REVIEW_LINK_NOTE,
};
use crate::standing;
use crate::store::record_reads::load_one;
use crate::store::schema::Absent;
use crate::store::writers::{Put, RecordWriteError};
use crate::tool_handlers::Failure;
use crate::unicode::cps;

const DONE_HINT: &str = "Every relation of this capture is answered.";
const STANDING_HINT: &str = " A write under applied with refused_standing was removed: its \
answers conflict with or replace a standing memory. Write it again with memory_write, rewritten to \
comply, or answered update with review.said, the user's words, if the user changed it in this \
conversation.";
const STANDING_WRITE_HINT: &str = " A write under applied with standing_write was removed: it \
states a rule, and its answers replace the memories under its standing, which a rule does only on \
the user's words. Write it again with review.said, the user's words, only if the user gave it in \
this conversation.";

/// `_FORMAT`.
fn format_text() -> String {
    format!("relations={{<member id>: {{<related id>: {LABEL_CHOICES}}}}}")
}

fn left_hint() -> String {
    format!(
        "Answer the ids under relations_pending in the same way, then stop. Format: {}",
        format_text()
    )
}

/// The answers one key of the call gives: related id to label.
type Labels = Vec<(PyStr, PyStr)>;

/// The ids each member of a batch left pending.
type Pending = Vec<(PyStr, Vec<PyStr>)>;

/// One member the call answers.
struct Answered {
    member: Member,
    batch: Batch,
    labels: Labels,
}

/// The `ValueError` of a text in parts: words, and values in between.
fn refused(parts: &[&[u32]]) -> Failure {
    Failure::Value(parts.concat())
}

/// `dict.update`: a key it holds keeps its place and takes the value.
fn upsert<V>(into: &mut Vec<(PyStr, V)>, key: PyStr, value: V) {
    match into.iter_mut().find(|(k, _)| *k == key) {
        Some((_, old)) => *old = value,
        None => into.push((key, value)),
    }
}

/// `_read(deps, relations, server_session=)`: the whole call, checked
/// before anything is applied.
fn read(
    call: Call<'_>,
    relations: Option<&PyValue>,
    server_session: &[u32],
) -> Result<Vec<(PyStr, Answered)>, Failure> {
    let format = format_text();
    let given = match relations {
        Some(PyValue::Dict(given)) if !given.is_empty() => given,
        _ => {
            return Err(value_error(&format!(
                "relations maps each capture write's id to its answers. Format: {format}"
            )))
        }
    };
    let mut rows = call.captures();
    let members = batch::members(&mut rows, None);
    let members = rows.done(members)?;
    let open = batch::open_batches(&mut rows, &mut clock(), None);
    let open = rows.done(open)?;
    let harness = call
        .published
        .current_harness_session()
        .map(<[u32]>::to_vec);
    let mut out: Vec<(PyStr, Answered)> = Vec::new();
    let mut pending_of: Vec<(PyStr, Pending)> = Vec::new();
    for (key, answers) in given {
        let id = text(key).cloned().unwrap_or_default();
        let name = repr_str(&id);
        // A later row of one member replaces the earlier.
        let member = members
            .iter()
            .rfind(|m| m.memory_id == id && m.review.is_some());
        let Some(member) = member else {
            return Err(refused(&[
                &name,
                &cps(" is not a capture write with relations_pending."),
            ]));
        };
        let Some(joined) = open.iter().find(|b| b.batch == member.batch) else {
            return Err(refused(&[
                &cps("The capture batch of "),
                &name,
                &cps(" has settled; its relations stay unanswered."),
            ]));
        };
        if !pending_of.iter().any(|(b, _)| *b == joined.batch) {
            let how = batch::joined_by(&mut rows, joined, harness.as_deref(), Some(server_session));
            if rows.done(how)?.is_none() {
                return Err(value_error(
                    "This capture batch belongs to another conversation.",
                ));
            }
            let pending = batch::relations_pending(&mut rows, &joined.batch);
            pending_of.push((joined.batch.clone(), rows.done(pending)?));
        }
        let pending: Vec<PyStr> = pending_of
            .iter()
            .filter(|(b, _)| *b == joined.batch)
            .flat_map(|(_, members)| members)
            .find(|(member, _)| *member == id)
            .map(|(_, ids)| ids.clone())
            .unwrap_or_default();
        let PyValue::Dict(answers) = answers else {
            return Err(refused(&[
                &cps("relations["),
                &name,
                &cps(&format!(
                    "] must map related ids to labels. Format: {format}"
                )),
            ]));
        };
        let mut labels = Labels::new();
        for (related, label) in answers {
            let related = text(related).cloned().unwrap_or_default();
            let known = text(label).filter(|l| LABELS.iter().any(|known| cps(known) == **l));
            let Some(known) = known else {
                return Err(refused(&[
                    &cps("relations["),
                    &name,
                    &cps("]["),
                    &repr_str(&related),
                    &cps("] is "),
                    &repr(label).map_err(Failure::Py)?,
                    &cps(&format!(
                        ", which is not a label; use one of {}.",
                        LABELS.join(", ")
                    )),
                ]));
            };
            if !pending.contains(&related) {
                return Err(refused(&[
                    &cps("relations["),
                    &name,
                    &cps("] names "),
                    &repr_str(&related),
                    &cps(", which is not pending for that write (pending: "),
                    &repr(&texts(&pending)).map_err(Failure::Py)?,
                    &cps("). Answer only the ids its relations_pending listed."),
                ]));
            }
            upsert(&mut labels, related, known.clone());
        }
        let answered = Answered {
            member: member.clone(),
            batch: joined.clone(),
            labels,
        };
        upsert(&mut out, id, answered);
    }
    Ok(out)
}

/// The fields a member row recorded of its review.
struct Record(Vec<(PyValue, PyValue)>);

impl Record {
    fn of(member: &Member) -> Record {
        match &member.review {
            Some(PyValue::Dict(items)) => Record(items.clone()),
            _ => Record(Vec::new()),
        }
    }

    fn get(&self, key: &str) -> Option<&PyValue> {
        let key = PyValue::str(key);
        self.0.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    fn is(&self, key: &str) -> bool {
        self.get(key).is_some_and(truthy)
    }

    /// `record.get(key) or []`.
    fn list(&self, key: &str) -> &[PyValue] {
        match self.get(key) {
            Some(PyValue::List(items)) => items,
            _ => &[],
        }
    }

    /// `[str(i) for i in record.get(key) or []]`.
    fn ids(&self, key: &str) -> Result<Vec<PyStr>, Failure> {
        self.list(key)
            .iter()
            .map(|i| py_str(i).map_err(Failure::Py))
            .collect()
    }

    /// The related ids, each with its `claim_sized`.
    fn related(&self) -> Result<Vec<(PyStr, bool)>, Failure> {
        self.list("related")
            .iter()
            .map(|pair| match pair {
                PyValue::List(pair) if pair.len() == 2 => {
                    Ok((py_str(&pair[0]).map_err(Failure::Py)?, truthy(&pair[1])))
                }
                _ => Err(Failure::Py(PyError::ValueError)),
            })
            .collect()
    }

    fn score(&self, key: &str) -> Result<f64, Failure> {
        self.get(key).map_or(Ok(0.0), number)
    }

    fn tau(&self) -> Result<Tau, Failure> {
        let (r#unsafe, secret) = match self.list("tau") {
            [] => (1.0, 1.0),
            [r#unsafe, secret, ..] => (number(r#unsafe)?, number(secret)?),
            _ => return Err(Failure::Other(cps("IndexError"))),
        };
        Ok(Tau { r#unsafe, secret })
    }
}

/// `float(value)` of a number a row holds.
fn number(value: &PyValue) -> Result<f64, Failure> {
    match value {
        PyValue::Float(f) => Ok(*f),
        PyValue::Bool(b) => Ok(f64::from(u8::from(*b))),
        PyValue::Int(digits) => digits.parse().map_err(|_| Failure::Py(PyError::ValueError)),
        _ => Err(Failure::Py(PyError::TypeError)),
    }
}

/// `store.load_one`, None where the record is not active.
fn loaded(call: Call<'_>, id: &[u32]) -> Result<Option<Memory>, Failure> {
    let found = call
        .deps
        .store
        .binding
        .with_connection(|conn| load_one(conn, id))
        .map_err(failure::read);
    match found {
        Ok(memory) => Ok(Some(memory)),
        Err(Failure::Absent(Absent::NotFound | Absent::Message, _)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `_supersedes_of(store, memory_id)`.
fn supersedes_of(call: Call<'_>, id: &[u32]) -> Result<Vec<PyStr>, Failure> {
    let links = loaded(call, id)?.map_or_else(Vec::new, |m| m.links);
    Ok(links
        .into_iter()
        .filter(|l| l.link_type == LinkType::Supersedes)
        .map(|l| l.target_id)
        .collect())
}

/// Whether the member is itself standing: as its commit recorded it, or
/// read off the record for a row written before that was kept.
fn write_standing(call: Call<'_>, record: &Record, memory: &Memory) -> Result<bool, Failure> {
    if let Some(PyValue::Bool(recorded)) = record.get("write_standing") {
        return Ok(*recorded);
    }
    let id = spelled(&memory.fields.id);
    let answers = call.standing(|reads, _| standing::answers(reads, std::slice::from_ref(&id)))?;
    let probability = answers.into_iter().find(|(i, _)| *i == id);
    let category = memory.fields.category.map(|c| cps(c.value()));
    Ok(standing::is_standing(
        category.as_deref(),
        probability.and_then(|(_, p)| p),
    ))
}

/// The reply's and the row's account of what one member's answers did.
type Applied = Vec<(&'static str, PyValue)>;

/// The member removed, and the pairs its own commit filed.
fn taken_back(
    call: Call<'_>,
    memory: &Memory,
    decision: &ReviewDecision,
    mut out: Applied,
) -> Result<Applied, Fault> {
    if !decision.restated.is_empty() {
        out.push(("restated", texts(&decision.restated)));
    }
    if !decision.standing.is_empty() {
        out.push(("standing", texts(&decision.standing)));
    }
    if decision.standing_write {
        out.push(("standing_write", PyValue::Bool(true)));
    }
    let binding = &call.deps.store.binding;
    let own = PyValue::Str(memory.fields.id.clone());
    let mut dropped = Vec::new();
    for row in conflict_rows(call)? {
        let cell = |name: &str| row.iter().find(|(k, _)| *k == PyValue::str(name));
        let holds = |name: &str, value: &PyValue| cell(name).is_some_and(|(_, v)| v == value);
        if holds("a_id", &own) && holds("status", &PyValue::str("pending")) {
            let id = cell("id").map(|(_, id)| py_str(id));
            dropped.extend(id.transpose().map_err(|e| Fault(Failure::Py(e)))?);
        }
    }
    for id in &dropped {
        let id = spelled(id);
        binding.in_transaction::<_, Fault>(
            |tx| Ok(tx.delete_conflict(&id, None).map(|_| ())?),
            |store, provider| Ok(((), store.delete_conflict(&id, None, provider)?)),
        )?;
    }
    let restates = decision.action == cps(ACTION_RESTATES);
    let (what, ids) = if restates {
        ("restates", &decision.restated)
    } else {
        ("refused_standing", &decision.standing)
    };
    let ids: Vec<String> = ids.iter().map(|i| spelled(i)).collect();
    let why = format!("capture relations: {what} {}", ids.join(", "));
    let id = spelled(&memory.fields.id);
    binding.in_transaction::<_, RecordWriteError>(
        |tx| tx.tombstone(&id, &why, None, None),
        |store, provider| {
            store
                .tombstone(provider, &id, &why, None, None)
                .map(|done| (done.value, done.committed))
        },
    )?;
    out.push(("tombstoned", PyValue::Bool(true)));
    if !dropped.is_empty() {
        out.push(("conflicts_deleted", texts(&dropped)));
    }
    Ok(out)
}

fn conflict_rows(call: Call<'_>) -> Result<Vec<RawRow>, Fault> {
    let rows = call.deps.store.binding.with_connection(rows_of);
    rows.map_err(|e| {
        let text = e.text().unwrap_or_default();
        Fault(failure::raised(&e.class(), &text))
    })
}

/// `_apply(deps, member, answered, filed_before=)`: one fully answered
/// member's closing answers. The write's own answers took effect at its
/// commit, so only the closing ids act here.
fn apply(
    call: Call<'_>,
    member: &Member,
    answered: &Labels,
    filed_before: &[PyStr],
) -> Result<Applied, Fault> {
    let record = Record::of(member);
    let mut relation = Labels::new();
    if let Some(PyValue::Dict(own)) = record.get("relation") {
        for (id, label) in own {
            if let (PyValue::Str(id), PyValue::Str(label)) = (id, label) {
                upsert(&mut relation, id.clone(), label.clone());
            }
        }
    }
    for (id, label) in answered {
        upsert(&mut relation, id.clone(), label.clone());
    }
    // What is standing is read again now, beside what the commit recorded:
    // a record can have become standing since.
    let related = record.related().map_err(Fault)?;
    let cue_linked = record.ids("cue_linked").map_err(Fault)?;
    let ids: Vec<String> = related
        .iter()
        .map(|(id, _)| id)
        .chain(&cue_linked)
        .map(|id| spelled(id))
        .collect();
    let mut guarded = record.ids("standing").map_err(Fault)?;
    let standing_now = call.guarded_ids(&ids).map_err(Fault)?;
    guarded.extend(standing_now.iter().map(|id| cps(id)));
    guarded.sort();
    guarded.dedup();
    let Some(memory) = loaded(call, &member.memory_id).map_err(Fault)? else {
        return Ok(vec![("action", PyValue::str("gone"))]);
    };
    let entries = related
        .into_iter()
        .map(|(id, claim_sized)| RelatedEntry {
            id,
            scopes: Vec::new(),
            updated: String::new(),
            claim_sized,
            text: PyStr::new(),
        })
        .collect();
    let report = CueReport {
        supersedes: cue_linked,
        conflicts: Vec::new(),
    };
    let declared = record.ids("declared").map_err(Fault)?;
    let supersession = call.deps.config.get("behavior", "write_supersession");
    let mut options = ReviewOptions::new(
        record.tau().map_err(Fault)?,
        record.is("claim_sized"),
        *supersession == Setting::Bool(true),
    );
    options.declared_ids = &declared;
    options.standing_ids = &guarded;
    options.said = record.is("said");
    options.write_standing = write_standing(call, &record, &memory).map_err(Fault)?;
    let decision = apply_review(
        &ReviewAnswers {
            relation,
            r#unsafe: record.score("unsafe").map_err(Fault)?,
            secret: record.score("secret").map_err(Fault)?,
            review_id: None,
            standing: None,
            said: None,
            named: None,
        },
        &RelatedSet {
            entries,
            report: Some(report),
        },
        &options,
    );
    let mut out: Applied = vec![("action", PyValue::Str(decision.action.clone()))];
    let action = |name: &str| decision.action == cps(name);
    if action(ACTION_RESTATES) || action(ACTION_STANDING) {
        return taken_back(call, &memory, &decision, out);
    }
    if !action(ACTION_COMMIT) {
        return Ok(out);
    }
    let closing = |id: &PyStr| answered.iter().any(|(a, _)| a == id);
    let only =
        |ids: &[PyStr]| -> Vec<PyStr> { ids.iter().filter(|id| closing(id)).cloned().collect() };
    let (mut links, mut extends) = (only(&decision.links), only(&decision.extends));
    let cue_dropped = only(&decision.cue_dropped);
    let mut suggested = only(&decision.update_suggested);
    let mut filings: Vec<(PyStr, PyStr)> = decision
        .filings
        .iter()
        .filter(|(id, _)| closing(id))
        .cloned()
        .collect();
    if memory.fields.category == Some(Category::Hunch) {
        // As a write leaves a hunch: its `update` answers are named and
        // not linked, and no pair is filed.
        for id in links.drain(..) {
            if !suggested.contains(&id) {
                suggested.push(id);
            }
        }
        filings.clear();
    }
    let active = Actives::new(call);
    for id in links.iter().chain(&extends) {
        active.get(id).map_err(Fault)?;
    }
    let stands = |id: &PyStr| matches!(active.get(id), Ok(Some(_)));
    links.retain(stands);
    extends.retain(stands);
    let mut memory = memory;
    if !(links.is_empty() && extends.is_empty() && cue_dropped.is_empty()) {
        memory.links.retain(|l| {
            !(l.link_type == LinkType::Supersedes && cue_dropped.contains(&l.target_id))
        });
        let added = links
            .iter()
            .map(|t| (LinkType::Supersedes, t))
            .chain(extends.iter().map(|t| (LinkType::Extends, t)));
        for (link_type, target) in added {
            if !memory.links.iter().any(|l| l.target_id == *target) {
                memory.links.push(MemoryLink {
                    link_type,
                    target_id: target.clone(),
                    note: Some(cps(REVIEW_LINK_NOTE)),
                });
            }
        }
        call.deps
            .store
            .binding
            .in_transaction::<_, RecordWriteError>(
                |tx| tx.put_memory(&memory, Put::default()),
                |store, provider| {
                    store
                        .put_memory(provider, &memory, Put::default())
                        .map(|done| (done.value, done.committed))
                },
            )?;
    }
    let filed = file_review_pairs(call, &active, &memory, &filings, filed_before.to_vec());
    for (key, ids) in [
        ("supersedes", &links),
        ("extends", &extends),
        ("supersedes_cue_dropped", &cue_dropped),
        ("update_suggested", &suggested),
    ] {
        if !ids.is_empty() {
            out.push((key, texts(ids)));
        }
    }
    if !filed.is_empty() {
        let filed = filed
            .into_iter()
            .map(|(pair, id, detector)| {
                dict(vec![
                    ("pair_id", PyValue::Str(pair)),
                    ("id", PyValue::Str(id)),
                    ("detector", PyValue::Str(detector)),
                ])
            })
            .collect();
        out.push(("conflicts_filed", PyValue::List(filed)));
    }
    Ok(out)
}

/// What a call did in one batch: its `capture_relations` row.
#[derive(Default)]
struct Row {
    answers: Vec<(PyValue, PyValue)>,
    applied: Vec<(PyValue, PyValue)>,
}

/// What the call changed: each member's account, and the records a
/// member's refusal or a dropped cue link stopped replacing.
#[derive(Default)]
struct Done {
    applied: Vec<(PyStr, Applied)>,
    unlinked: Vec<String>,
}

/// The transaction of the call.
fn answer(call: Call<'_>, checked: &[(PyStr, Answered)], session: &[u32]) -> Result<Done, Fault> {
    let mut filed_before = Vec::new();
    for row in conflict_rows(call)? {
        let id = row.iter().find(|(k, _)| *k == PyValue::str("id"));
        let id = id.map(|(_, id)| py_str(id)).transpose();
        filed_before.extend(id.map_err(|e| Fault(Failure::Py(e)))?);
    }
    let mut captures = call.captures();
    let mut done = Done::default();
    let mut rows: Vec<(PyStr, Row)> = Vec::new();
    for (id, one) in checked {
        let at = rows.iter().position(|(b, _)| *b == one.batch.batch);
        let at = at.unwrap_or_else(|| {
            rows.push((one.batch.batch.clone(), Row::default()));
            rows.len() - 1
        });
        let labels = one.labels.iter();
        let given = labels.map(|(k, v)| (PyValue::Str(k.clone()), PyValue::Str(v.clone())));
        rows[at]
            .1
            .answers
            .push((PyValue::Str(id.clone()), PyValue::Dict(given.collect())));
        let prior = batch::relations_answered(&mut captures, &one.batch.batch);
        let prior = captures.done(prior).map_err(Fault)?;
        let prior = prior.into_iter().find(|(member, _)| member == id);
        let mut answered = Labels::new();
        for (related, label) in prior.map(|(_, given)| given).unwrap_or_default() {
            let label = py_str(&label).map_err(|e| Fault(Failure::Py(e)))?;
            upsert(&mut answered, related, label);
        }
        for (related, label) in &one.labels {
            upsert(&mut answered, related.clone(), label.clone());
        }
        let pending = Record::of(&one.member).ids("pending").map_err(Fault)?;
        if pending
            .iter()
            .any(|i| !answered.iter().any(|(a, _)| a == i))
        {
            continue;
        }
        let linked = supersedes_of(call, id).map_err(Fault)?;
        let result = apply(call, &one.member, &answered, &filed_before)?;
        let still = supersedes_of(call, id).map_err(Fault)?;
        let mut gone: Vec<String> = linked
            .iter()
            .filter(|t| !still.contains(t))
            .map(|t| spelled(t))
            .collect();
        gone.sort();
        gone.dedup();
        done.unlinked.extend(gone);
        rows[at]
            .1
            .applied
            .push((PyValue::Str(id.clone()), dict(result.clone())));
        done.applied.push((id.clone(), result));
    }
    for (id, row) in rows {
        let fields = [
            (cps("answers"), PyValue::Dict(row.answers)),
            (cps("applied"), PyValue::Dict(row.applied)),
        ];
        let written = batch::record_relations(&mut captures, &id, &fields, Some(session));
        captures.done(written).map_err(Fault)?;
    }
    Ok(done)
}

/// `capture_relations(deps, relations)`: answer the relations a capture's
/// writes left pending.
pub fn capture_relations(call: Call<'_>, relations: Option<&PyValue>) -> Result<PyValue, Failure> {
    let session = cps(&call.state().lock().session_id);
    let checked = read(call, relations, &session)?;
    let done = call
        .deps
        .store
        .binding
        .batch_with::<_, Fault>(&mut || answer(call, &checked, &session))
        .map_err(|e| e.0)?;
    let mut captures = call.captures();
    let mut asked: Vec<&PyStr> = Vec::new();
    let mut left: Vec<(PyStr, PyValue)> = Vec::new();
    for (_, one) in &checked {
        if asked.contains(&&one.batch.batch) {
            continue;
        }
        asked.push(&one.batch.batch);
        let pending = batch::relations_pending(&mut captures, &one.batch.batch);
        for (id, ids) in captures.done(pending)? {
            upsert(&mut left, id, texts(&ids));
        }
    }
    let has = |applied: &Applied, key: &str| applied.iter().any(|(k, _)| *k == key);
    let standing = PyValue::str(ACTION_STANDING);
    let refused: Vec<bool> = done
        .applied
        .iter()
        .filter(|(_, a)| a.first().is_some_and(|(_, action)| *action == standing))
        .map(|(_, a)| has(a, "standing_write"))
        .collect();
    let keyed = |items: Vec<(PyStr, PyValue)>| {
        let items = items.into_iter().map(|(k, v)| (PyValue::Str(k), v));
        PyValue::Dict(items.collect())
    };
    let applied = done.applied.into_iter().map(|(id, a)| (id, dict(a)));
    let mut response = vec![
        ("status", PyValue::str("recorded")),
        ("applied", keyed(applied.collect())),
    ];
    let mut hint = if left.is_empty() {
        DONE_HINT.to_owned()
    } else {
        left_hint()
    };
    if !left.is_empty() {
        response.push(("relations_pending", keyed(left)));
    }
    if refused.contains(&false) {
        hint.push_str(STANDING_HINT);
    }
    if refused.contains(&true) {
        hint.push_str(STANDING_WRITE_HINT);
    }
    response.push(("hint", PyValue::str(&hint)));
    call.with_held(dict(response), &done.unlinked)
}
