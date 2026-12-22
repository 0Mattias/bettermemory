//! `handlers/standing.py`: `memory_admin(action="answer_standing")` over a
//! live call. Every answer is checked before any is written; the ones that
//! would make a record standing while the write review is in force are left
//! to `memory_update`, whose review shows the roster; the rest are written
//! in one transaction, and the reply carries the next records.

use crate::live::guard::Guard;
use crate::live::standing::tau_set;
use crate::live::{dict, failure, spelled, texts, value_error, Call};
use crate::pyvalue::{repr_str, PyStr, PyValue};
use crate::records::Memory;
use crate::review::STANDING_STATEMENT;
use crate::standing::{self, StandingError, SOURCE_ASKED};
use crate::store::caller::Surface;
use crate::store::home::Answer;
use crate::store::record_reads;
use crate::store::writers::RecordWriteError;
use crate::tool_handlers::Failure;
use crate::unicode::cps;

/// An answered record: its id, the probability given and its category.
struct Checked {
    id: PyStr,
    probability: f64,
    category: Option<PyStr>,
}

impl Checked {
    fn is_standing(&self) -> bool {
        standing::is_standing(self.category.as_deref(), Some(self.probability))
    }
}

fn refused(e: StandingError) -> Failure {
    failure::raised(e.class.name(), &cps(&e.text))
}

/// `_read(deps, standing)`: every answer checked, or a teaching ValueError
/// naming the first that is not one. A key given twice keeps its first
/// place and its last value, as the mapping does.
fn read(call: Call<'_>, given: &PyValue) -> Result<Vec<Checked>, Failure> {
    let PyValue::Dict(items) = given else {
        return Err(value_error(
            "standing must be an object of memory id to a probability from 0 to 1",
        ));
    };
    let mut checked: Vec<Checked> = Vec::with_capacity(items.len());
    for (key, value) in items {
        let PyValue::Str(id) = key else {
            return Err(value_error("standing names an id that is not a string"));
        };
        let shown = repr_str(id);
        let name = spelled(id);
        let active = call
            .deps
            .store
            .binding
            .with_connection(|c| record_reads::has_memory(c, &name))
            .map_err(failure::read)?;
        if !active {
            let text = [
                cps("standing names "),
                shown,
                cps(", which is not an active memory; nothing was written"),
            ];
            return Err(Failure::Value(text.concat()));
        }
        let field = format!("standing[{}]", spelled(&shown));
        let probability = standing::check_probability(value, &field).map_err(refused)?;
        checked.push(Checked {
            id: id.clone(),
            probability,
            category: None,
        });
    }
    // The categories are read once every answer is checked.
    for one in &mut checked {
        let memory = call
            .deps
            .store
            .binding
            .with_connection(|c| record_reads::load_one(c, &one.id))
            .map_err(failure::read)?;
        one.category = category(&memory);
    }
    Ok(checked)
}

/// The record's category value.
fn category(memory: &Memory) -> Option<PyStr> {
    memory.fields.category.as_ref().map(|c| cps(c.value()))
}

/// `_to_roster(deps, checked)`: the answered records an answer would make
/// standing while the write review is in force.
fn to_roster(call: Call<'_>, checked: &[Checked]) -> Result<Vec<PyStr>, Failure> {
    if !standing::asking(tau_set()) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for one in checked {
        let category = one.category.as_deref().map(spelled);
        let makes = call.standing(|reads, _| {
            standing::makes_standing(
                reads,
                &spelled(&one.id),
                category.as_deref(),
                Some(one.probability),
                false,
            )
        })?;
        if makes {
            out.push(one.id.clone());
        }
    }
    Ok(out)
}

/// `_sent_on_hint(ids)`.
fn sent_on_hint(ids: &[PyStr]) -> PyStr {
    let mut out = cps("Not recorded for ");
    out.extend(ids.join(&cps(", ")[..]));
    out.extend(cps(
        ": each answer makes its memory standing, so it is read against the standing memories in \
force first. Answer each one with memory_update(id, standing=<0 to 1>), whose review shows them; \
the call's other answers are recorded. ",
    ));
    out
}

/// The answers written, in one transaction.
fn write(call: Call<'_>, answers: &[(String, Answer)]) -> Result<(), Failure> {
    if answers.is_empty() {
        return Ok(());
    }
    call.deps
        .store
        .binding
        .in_transaction::<_, RecordWriteError>(
            |tx| {
                for (id, answer) in answers {
                    tx.put_standing(id, answer, None)?;
                }
                Ok(())
            },
            |store, provider| {
                let mut tx = store.begin(provider)?;
                for (id, answer) in answers {
                    tx.put_standing(id, answer, None)?;
                }
                Ok(((), tx.commit()?))
            },
        )
        .map(|_| ())
        .map_err(failure::record_write)
}

/// One of the next records, as a review shows a stored statement.
fn row(memory: &Memory) -> Result<PyValue, Failure> {
    let updated = memory
        .fields
        .updated
        .to_utc()
        .ok_or_else(|| Failure::Other(cps("a naive updated")))?
        .map_err(|e| failure::raised(e.name(), &[]))?;
    let day: String = updated.isoformat().chars().take(10).collect();
    Ok(dict(vec![
        ("id", PyValue::Str(memory.fields.id.clone())),
        ("scopes", texts(&memory.fields.scopes)),
        (
            "category",
            category(memory).map_or(PyValue::None, PyValue::Str),
        ),
        ("updated", PyValue::str(&day)),
        (
            "text",
            PyValue::Str(standing::record_text(&memory.fields.body)),
        ),
    ]))
}

/// `answer_standing(deps, standing, said=)`. An answer that takes a
/// standing record out of standing rests on the user's words in `said`;
/// without them none of the call's answers is written.
pub fn answer_standing(
    call: Call<'_>,
    given: Option<&PyValue>,
    said: Option<&PyStr>,
) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    let mut answered = 0;
    let mut roster: Vec<PyStr> = Vec::new();
    if let Some(given) = given.filter(|g| crate::events::truthy(g)) {
        let checked = read(call, given)?;
        let ids: Vec<String> = checked.iter().map(|c| spelled(&c.id)).collect();
        let demoted: Vec<PyStr> = call
            .guarded_ids(&ids)?
            .iter()
            .map(|id| cps(id))
            .filter(|id| checked.iter().any(|c| c.id == *id && !c.is_standing()))
            .collect();
        if let Some(refusal) = call.guard_all("answer_standing", &demoted, said)? {
            call.record(
                "answer_standing",
                vec![
                    ("status", PyValue::str("refused_standing")),
                    ("standing", texts(&demoted)),
                ],
            )?;
            return Ok(refusal);
        }
        roster = to_roster(call, &checked)?;
        let actor = call.published.current_actor();
        let answers = checked
            .iter()
            .filter(|c| !roster.contains(&c.id))
            .map(|c| {
                let value = PyValue::Float(c.probability);
                standing::answer_of(&value, &cps(SOURCE_ASKED), actor)
                    .map(|answer| (spelled(&c.id), answer))
                    .map_err(refused)
            })
            .collect::<Result<Vec<_>, _>>()?;
        write(call, &answers)?;
        answered = answers.len();
    }
    let mut admission = Guard::new(call)
        .resolved()?
        .borrow()
        .admission(Surface::SearchAutoScope);
    let waiting = call.standing(|reads, _| standing::backlog(reads, &mut admission))?;
    let count = waiting.count();
    // The ids sent on still wait, and are counted, but are not offered
    // again in the reply that sends them to memory_update.
    let offered: Vec<String> = waiting
        .ids
        .into_iter()
        .filter(|id| !roster.contains(&cps(id)))
        .take(standing::BATCH)
        .collect();
    let records = call
        .deps
        .store
        .binding
        .with_connection(|c| record_reads::get_many(c, &offered))
        .map_err(failure::read)?
        .iter()
        .map(row)
        .collect::<Result<Vec<_>, _>>()?;
    let status = PyValue::str(if answered > 0 { "answered" } else { "waiting" });
    let answered = PyValue::Int(answered.to_string());
    let mut out = vec![
        ("status", status.clone()),
        ("answered", answered.clone()),
        ("waiting", PyValue::Int(count.to_string())),
    ];
    let mut event = vec![("status", status), ("answered", answered)];
    let mut hint = PyStr::new();
    if !roster.is_empty() {
        out.push(("standing_review", texts(&roster)));
        event.push(("standing_review", texts(&roster)));
        hint = sent_on_hint(&roster);
    }
    if !records.is_empty() {
        out.push((
            "question",
            dict(vec![
                ("type", PyValue::str("probability")),
                ("instructions", PyValue::str(STANDING_STATEMENT)),
            ]),
        ));
        out.push(("records", PyValue::List(records)));
    }
    hint.extend(cps(&standing::batch_hint(count as i128)));
    out.push(("hint", PyValue::Str(hint)));
    call.record("answer_standing", event)?;
    Ok(dict(out))
}
