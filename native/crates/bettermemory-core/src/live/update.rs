//! `memory_update` over a live call, built to the ENG-408 design on the
//! leaves of [`handler_update`](crate::handler_update) and
//! [`handler_update_edit`](crate::handler_update_edit).
//!
//! What differs from the reference: an edit that makes a standing
//! statement is read against the other standing rules by the store's own
//! check, the cue code the write settles with
//! (`supersession.detect_supersession`), not by a roster the caller
//! answers. A rule the new text disagrees with or replaces refuses the
//! edit, quoting the rule with no id, unless `said` carries the user's
//! words; the edit then replaces it. The reply that names what an edit
//! still owes asks the standing question with no page beside it, and
//! `review` is not read.
//!
//! The edit's checks, its commit, its row and the stale reply are the
//! reference's.

use std::cell::Cell;

use super::caller::model_failure;
use super::digest::Actives;
use super::fault::Fault;
use super::guard::{guard_failure, label_outside, rule_line, sentence_with, Guard};
use super::write::{clear_verification, link, slot, slot_holder, HUNCH_REPLACES_NOTHING};
use super::{dict, failure, flag, spelled, text, text_list, texts, value_error, Call};
use crate::handler_update::{
    answer_for, check_update_policy, check_update_request, dropped_supersedes, new_confidence,
    new_scopes, words_written, Acknowledge, BodyEdit, Change, StandingRoster, UpdateError,
    UpdateRequest,
};
use crate::handler_update_edit::{
    asks_standing, gate_body_edit, guard_change, new_category, new_links, parse_link, EditError,
    ROW,
};
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{Category, LinkType, Memory, MemoryLink};
use crate::response_write::{committed, CommittedExtras};
use crate::review::{self, REVIEW_LINK_NOTE, STANDING_STATEMENT};
use crate::standing::{self, ReadError};
use crate::standing_guard::{read_words, GuardDeps, Words};
use crate::store::caller::Val;
use crate::store::home::Answer;
use crate::store::record_reads;
use crate::store::writers::{RecordWriteError, Update};
use crate::store_bind::errors;
use crate::tool_handlers::forwarders::UpdateArgs;
use crate::tool_handlers::Failure;
use crate::unicode::cps;

/// `_STANDING_HINT` of `handlers/update.py`.
pub const STANDING_HINT: &str = "Not updated. Re-send this same call, with the same arguments and \
acknowledge flags, adding standing=<0 to 1>: the probability that the statement holds of the new \
content.";
/// `_STANDING_ALSO`.
pub const STANDING_ALSO: &str = "In that same call add standing=<0 to 1>: the probability that \
the statement holds of the new content.";
/// `_STANDING_QUESTION`.
const STANDING_QUESTION: &str = "standing_question";
/// The hint of an edit that disagrees with a rule or replaces it
/// (ENG-408; the reference's roster refusal names ids to answer).
pub const RULE_CONFLICT_HINT: &str = "Not updated. Each rule under `standing` directs work in its \
scope until the user changes it, and this edit conflicts with it or replaces it. If the user \
changed it in this conversation, re-send this same call with said, the user's words as they typed \
them, and it takes the rule's place; otherwise leave this memory as it is, or change it to comply.";
/// What `verified=True` beside a change answers.
const VERIFIED_ALONE: &str = "verified=True says the memory holds as it stands, so it takes no \
other change: send the change alone, or verified=True alone";
/// The stale reply's hint.
const STALE_HINT: &str = "Memory was updated concurrently. Re-fetch with memory_show and retry \
your edit on top of the current snapshot.";

/// What the store's check of a standing statement found: the rules the
/// edit replaces on the user's words, and whether the read releases the
/// record's own hold.
#[derive(Default)]
struct RuleCheck {
    replaces: Vec<PyStr>,
    words: Option<Words>,
    releases: bool,
}

impl StandingRoster for RuleCheck {
    fn words(&self) -> Option<&Words> {
        self.words.as_ref()
    }
    fn rests(&self) -> bool {
        !self.replaces.is_empty()
    }
}

fn edit_failure(e: EditError<Failure>) -> Failure {
    match e {
        EditError::Update(e) => e.failure(),
        EditError::Read(e) => read_failure(e),
        EditError::Guard(e) => guard_failure(e),
        EditError::Marker(e) => Failure::Other(cps(&format!("{e:?}"))),
        EditError::Claim(e) => Failure::Other(cps(&format!("{e:?}"))),
    }
}

fn read_failure(e: ReadError) -> Failure {
    super::standing::bound(&errors::standing(e))
}

/// The edit a call asks for, resolved.
struct Edit {
    body: PyStr,
    scopes: Vec<PyStr>,
    category: Option<Category>,
    links: Vec<MemoryLink>,
}

/// `standing_review.review_change`, as ENG-408 has it: None for an edit
/// that makes no standing statement; else the refusal its rules call for,
/// or what the edit replaces.
fn check_rules(
    call: Call<'_>,
    guard: &mut Guard<'_>,
    existing: &Memory,
    edit: &Edit,
    probability: Option<f64>,
    said: Option<&[u32]>,
) -> Result<(Option<PyValue>, RuleCheck), Failure> {
    let mut check = RuleCheck::default();
    let id = spelled(&existing.fields.id);
    let category = edit.category.map(|c| c.value());
    let changed = edit.body != existing.fields.body;
    let stands = review::current_tau().is_some()
        && call.standing(|reads, _| {
            standing::makes_standing(reads, &id, category, probability, changed)
        })?;
    if !stands {
        return Ok((None, check));
    }
    let asked = [id];
    check.releases = call.standing(|reads, _| {
        Ok(!standing::StandingStore::returned_rows(reads, Some(&asked)).is_empty())
    })?;
    let mut exclude: Vec<PyStr> = edit.links.iter().map(|l| l.target_id.clone()).collect();
    exclude.push(existing.fields.id.clone());
    let records = Actives::new(call);
    let report = records.settled_by_cues(&edit.body, &exclude)?;
    let found: Vec<_> = report.supersedes.iter().chain(&report.conflicts).collect();
    let ids: Vec<PyStr> = found.iter().map(|m| m.memory_id.clone()).collect();
    let rules = GuardDeps::guarded_ids(guard, &ids);
    guard.settle()?;
    if rules.is_empty() {
        return Ok((None, check));
    }
    let checkout = guard.resolved()?.borrow().resolution().checkout.clone();
    let words = read_words(guard, checkout.as_deref(), said, &cps("said"));
    guard.settle()?;
    if let Some(words) = words.map_err(Failure::Value)? {
        check.words = Some(words);
        check.replaces = rules;
        return Ok((None, check));
    }
    let mut lines = Vec::new();
    for m in found.iter().filter(|m| rules.contains(&m.memory_id)) {
        if let Some(memory) = records.get(&m.memory_id)? {
            lines.push(rule_line(&memory, sentence_with(&memory, &m.old_value)));
        }
    }
    let refusal = dict(vec![
        (
            ROW,
            dict(vec![("status", PyValue::str("refused_standing"))]),
        ),
        ("status", PyValue::str("refused_standing")),
        ("standing", PyValue::List(lines)),
        ("hint", PyValue::str(RULE_CONFLICT_HINT)),
    ]);
    Ok((Some(refusal), check))
}

/// `write_settle.check_slot_free`: an edit that gives the memory a slot
/// another memory of its own project holds is refused, as a slot has one
/// holder.
fn check_slot_free(
    call: Call<'_>,
    guard: &mut Guard<'_>,
    existing: &Memory,
    scopes: &[PyStr],
    category: Option<Category>,
) -> Result<(), Failure> {
    let Some(key) = slot(scopes) else {
        return Ok(());
    };
    let caller = guard.resolved()?;
    let f = &existing.fields;
    let takes = Some(key) != slot(&f.scopes) || f.category == Some(Category::Hunch);
    if category == Some(Category::Hunch) || !takes {
        return Ok(());
    }
    let project = {
        let caller = caller.borrow();
        let mut model = caller.caller.model.model.borrow_mut();
        model.home(&f.id).map_err(model_failure)?
    };
    let project = project.and_then(|h| match h.home.project {
        Val::Text(project) => Some(project),
        _ => None,
    });
    let holder = slot_holder(&Actives::new(call), key, &caller, project.as_ref())?;
    let Some(holder) = holder.filter(|h| *h != f.id) else {
        return Ok(());
    };
    let mut message = key.clone();
    message.extend(cps(" is the slot of the memory "));
    message.extend(holder);
    message.extend(cps(
        ". To change its value, write the new one with memory_write and the scope ",
    ));
    message.extend_from_slice(key);
    message.push(u32::from(b'.'));
    Err(Failure::Value(message))
}

/// `memory_update(deps, id, ...)`.
pub fn memory_update(call: Call<'_>, args: &UpdateArgs) -> Result<PyValue, Failure> {
    let id = text(&args.id).cloned().unwrap_or_default();
    let given = |v: &PyValue| !matches!(v, PyValue::None);
    if flag(&args.verified) {
        let changes = [
            &args.content,
            &args.scopes,
            &args.confidence,
            &args.category,
            &args.links,
            &args.standing,
        ];
        if changes.into_iter().any(given) {
            return Err(value_error(VERIFIED_ALONE));
        }
        return super::verify::memory_confirm(call, &id);
    }
    let state = call.state();
    call.advance(&state, None)?;
    let ack = Acknowledge {
        credential: flag(&args.acknowledge_credential),
        transient: flag(&args.acknowledge_transient),
        user_claim: flag(&args.acknowledge_user_claim),
        truncation: flag(&args.acknowledge_truncation),
    };
    let mut guard = Guard::new(call);
    let allowed = check_update_policy(&mut guard, &call.deps.config, &id, ack);
    guard.settle()?;
    allowed.map_err(UpdateError::failure)?;
    let limits = call.limits();
    let content = text(&args.content).map(Vec::as_slice);
    let (metadata_only, answer) = check_update_request(
        &UpdateRequest {
            content,
            scopes: given(&args.scopes),
            confidence: given(&args.confidence),
            category: given(&args.category),
            links: given(&args.links),
            standing: Some(&args.standing).filter(|v| given(v)),
        },
        limits.max_content_bytes,
        call.published.current_actor(),
    )
    .map_err(UpdateError::failure)?;
    let probability = answer.as_ref().and_then(|a| match a.probability {
        PyValue::Float(p) => Some(p),
        _ => None,
    });
    let existing = call
        .deps
        .store
        .binding
        .with_connection(|c| record_reads::load_one(c, &id))
        .map_err(failure::read)?;
    let said = text(&args.said).map(Vec::as_slice);

    let scopes = text_list(&args.scopes);
    let scopes = new_scopes(
        &existing,
        scopes.as_deref(),
        limits.max_scopes_per_write,
        &limits.allowed_scopes,
    )
    .map_err(UpdateError::failure)?;
    let confidence = new_confidence(&existing, text(&args.confidence).map(Vec::as_slice))
        .map_err(UpdateError::failure)?;
    let category = new_category(&existing, text(&args.category).map(Vec::as_slice))
        .map_err(UpdateError::failure)?;
    check_slot_free(call, &mut guard, &existing, &scopes, category)?;
    let gated: BodyEdit =
        gate_body_edit(&existing, content, &scopes, category, ack).map_err(edit_failure)?;
    let status = gated.refusal.as_ref().and_then(|r| r.get("status"));
    if status == Some(&PyValue::str("control_token_warning")) {
        let refusal = gated.refusal.clone();
        return owed_reply(call, &id, refusal.into_iter().collect(), false);
    }
    let links = match &args.links {
        PyValue::List(items) => Some(items.as_slice()),
        _ => None,
    };
    let links = new_links(&id, &existing, links).map_err(UpdateError::failure)?;
    let edit = Edit {
        body: gated.body.clone(),
        scopes,
        category,
        links,
    };
    let barred =
        |l: &MemoryLink| matches!(l.link_type, LinkType::Supersedes | LinkType::Contradicts);
    if !metadata_only && category == Some(Category::Hunch) && edit.links.iter().any(barred) {
        return Err(value_error(HUNCH_REPLACES_NOTHING));
    }

    let mut refusals: Vec<PyValue> = gated.refusal.iter().cloned().collect();
    let guarded = guard_change(
        &mut guard,
        &existing,
        &Change {
            new_body: &edit.body,
            new_scopes: &edit.scopes,
            new_category: edit.category,
            new_links: &edit.links,
            standing_answer: probability,
        },
        said,
    );
    guard.settle()?;
    let (refused, held) = guarded.map_err(edit_failure)?;
    refusals.extend(refused);
    let asks = asks_standing(&mut guard, &existing, &edit.body, probability);
    let reads_as = answer_for(&mut guard, &existing, probability).map_err(read_failure)?;
    guard.settle()?;
    let (refused, check) = check_rules(call, &mut guard, &existing, &edit, reads_as, said)?;
    refusals.extend(refused);
    if !refusals.is_empty() || asks {
        return owed_reply(call, &id, refusals, asks);
    }

    let mut merged = existing.clone();
    merged.links = edit.links.clone();
    for (i, target) in check.replaces.iter().enumerate() {
        let added = link("supersedes", target, &cps(REVIEW_LINK_NOTE));
        merged
            .links
            .push(parse_link(i, &added).map_err(UpdateError::failure)?);
    }
    let answered_only = metadata_only && check.replaces.is_empty();
    let f = &mut merged.fields;
    f.body.clone_from(&edit.body);
    f.scopes.clone_from(&edit.scopes);
    f.confidence = confidence;
    f.category = edit.category;
    if content.is_some() {
        clear_verification(f);
        f.claims = Vec::new();
    }
    let done = commit(
        call,
        &existing,
        &merged,
        content.is_none(),
        answered_only,
        answer.as_ref(),
        &check,
    )?;
    let updated = match done {
        Committed::Record(memory) => *memory,
        Committed::Stale(reply) => return Ok(reply),
    };
    if let Some(words) = check.words.as_ref() {
        crate::standing_guard::record(&mut guard, &cps("memory_update"), &check.replaces, words);
    }
    record_update(
        call,
        &updated,
        &gated,
        args,
        answer.as_ref(),
        &check,
        metadata_only,
    )?;
    label_outside(call, &updated, "update", || Ok(guard.caller()?.0))?;

    let replaced: Vec<PyValue> = check
        .replaces
        .iter()
        .map(|t| {
            dict(vec![
                ("id", PyValue::Str(t.clone())),
                ("evidence", PyValue::str("review")),
            ])
        })
        .collect();
    let mut response = committed(
        &updated,
        &CommittedExtras {
            supersedes: Some(replaced),
            ..CommittedExtras::default()
        },
    );
    let unchecked = words_written(&mut guard, held.as_ref(), Some(&check));
    guard.settle()?;
    if let (PyValue::Dict(out), PyValue::Dict(extra)) = (&mut response, &unchecked) {
        out.extend(extra.iter().cloned());
    }
    let dropped: Vec<String> = dropped_supersedes(&existing, &updated)
        .iter()
        .map(|i| spelled(i))
        .collect();
    call.with_held(response, &dropped)
}

/// `_owed_reply`, with no page: one reply carrying everything the change
/// still owes, and one row.
fn owed_reply(
    call: Call<'_>,
    id: &PyStr,
    refusals: Vec<PyValue>,
    asks_standing: bool,
) -> Result<PyValue, Failure> {
    fn set_default(to: &mut Vec<(PyValue, PyValue)>, key: &PyValue, value: &PyValue) {
        if !to.iter().any(|(k, _)| k == key) {
            to.push((key.clone(), value.clone()));
        }
    }
    let (row_key, status_key, hint_key) = (
        PyValue::str(ROW),
        PyValue::str("status"),
        PyValue::str("hint"),
    );
    let mut row = vec![(PyValue::str("id"), PyValue::Str(id.clone()))];
    let (mut out, mut owed, mut hints) = (Vec::new(), Vec::new(), Vec::new());
    for part in &refusals {
        let PyValue::Dict(items) = part else { continue };
        for (key, value) in items {
            if *key == row_key {
                let PyValue::Dict(fields) = value else {
                    continue;
                };
                owed.extend(value.get("status").cloned());
                fields.iter().for_each(|(k, v)| set_default(&mut row, k, v));
            } else if *key == hint_key {
                hints.extend(text(value).cloned());
            } else {
                set_default(&mut out, key, value);
            }
        }
    }
    if asks_standing {
        owed.push(PyValue::str(STANDING_QUESTION));
        set_default(&mut row, &status_key, &PyValue::str(STANDING_QUESTION));
    }
    if owed.len() > 1 {
        row.push((PyValue::str("owed"), PyValue::List(owed)));
    }
    call.deps
        .recorder
        .with_log(|log| log.record("update", row))
        .map_err(crate::handler_log::recorder_failure)?;
    let question = dict(vec![(
        "standing",
        dict(vec![
            ("type", PyValue::str("probability")),
            ("instructions", PyValue::str(STANDING_STATEMENT)),
        ]),
    )]);
    if refusals.is_empty() {
        return Ok(dict(vec![
            ("status", PyValue::str("review")),
            ("written", PyValue::Bool(false)),
            ("questions", question),
            ("hint", PyValue::str(STANDING_HINT)),
        ]));
    }
    if asks_standing {
        out.push((PyValue::str("questions"), question));
        hints.push(cps(STANDING_ALSO));
    }
    out.push((hint_key, PyValue::Str(hints.join(&u32::from(b' ')))));
    Ok(PyValue::Dict(out))
}

enum Committed {
    Record(Box<Memory>),
    Stale(PyValue),
}

/// `_commit_update` with the hold's release in the same transaction; the
/// answer alone where the edit changes nothing else.
fn commit(
    call: Call<'_>,
    existing: &Memory,
    merged: &Memory,
    preserve_verification: bool,
    answered_only: bool,
    answer: Option<&Answer>,
    check: &RuleCheck,
) -> Result<Committed, Failure> {
    let binding = &call.deps.store.binding;
    let id = spelled(&existing.fields.id);
    let stale = Cell::new(None);
    let done = binding.batch_with::<Memory, Fault>(&mut || {
        let updated = match answer.filter(|_| answered_only) {
            Some(answer) => {
                binding.in_transaction::<_, Fault>(
                    |tx| Ok(tx.put_standing(&id, answer, None)?),
                    |s, p| Ok(s.put_standing(&id, answer, None, p)?),
                )?;
                existing.clone()
            }
            None => {
                let how = Update {
                    preserve_verification,
                    standing: answer,
                    ..Update::default()
                };
                let done = binding.in_transaction::<_, RecordWriteError>(
                    |tx| tx.update(merged, how),
                    |s, p| s.update(p, merged, how).map(|d| (d.value, d.committed)),
                );
                match done {
                    Ok((memory, _)) => memory,
                    Err(RecordWriteError::Concurrent {
                        memory_id,
                        current_updated,
                    }) => {
                        stale.set(Some((memory_id, current_updated)));
                        return Err(Fault(value_error("stale")));
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        };
        if check.releases {
            binding.in_transaction::<_, Fault>(
                |tx| Ok(tx.release_returned(&id, None)?),
                |s, p| Ok(s.release_returned(&id, None, p)?),
            )?;
        }
        Ok(updated)
    });
    if let Some((memory_id, at)) = stale.take() {
        let (id, at) = (PyValue::Str(memory_id), PyValue::str(&at.isoformat_utc()));
        call.record(
            "update",
            vec![
                ("status", PyValue::str("stale")),
                ("id", id.clone()),
                ("current_updated", at.clone()),
            ],
        )?;
        return Ok(Committed::Stale(dict(vec![
            ("status", PyValue::str("stale")),
            ("memory_id", id),
            ("current_updated", at),
            ("hint", PyValue::str(STALE_HINT)),
        ])));
    }
    done.map(|m| Committed::Record(Box::new(m)))
        .map_err(|e| e.0)
}

/// `_record_update`, or `_answer_standing_only`'s row for a call that
/// gives the answer alone.
fn record_update(
    call: Call<'_>,
    updated: &Memory,
    gated: &BodyEdit,
    args: &UpdateArgs,
    answer: Option<&Answer>,
    check: &RuleCheck,
    metadata_only: bool,
) -> Result<(), Failure> {
    let f = &updated.fields;
    let mut fields: Vec<PyValue> = [
        ("content", &args.content),
        ("scopes", &args.scopes),
        ("confidence", &args.confidence),
        ("category", &args.category),
        ("links", &args.links),
        ("standing", &args.standing),
    ]
    .iter()
    .filter(|(_, v)| !matches!(v, PyValue::None))
    .map(|(name, _)| PyValue::str(name))
    .collect();
    let links = PyValue::str("links");
    if !check.replaces.is_empty() && !fields.contains(&links) {
        fields.push(links);
    }
    let mut row = vec![
        ("id", PyValue::Str(f.id.clone())),
        ("fields", PyValue::List(fields)),
    ];
    if !metadata_only {
        row.extend([
            ("scopes", texts(&f.scopes)),
            ("confidence", PyValue::str(f.confidence.value())),
            (
                "category",
                f.category
                    .map_or(PyValue::None, |c| PyValue::str(c.value())),
            ),
            (
                "credentials_acknowledged",
                texts(&gated.credentials_acknowledged),
            ),
            (
                "user_claims_acknowledged",
                texts(&gated.user_claims_acknowledged),
            ),
            (
                "truncation_acknowledged",
                PyValue::Bool(gated.truncation_acknowledged),
            ),
            ("markers_acknowledged", texts(&gated.markers_acknowledged)),
        ]);
    }
    if let Some(a) = answer {
        row.push(("standing", a.probability.clone()));
    }
    call.record("update", row)
}
