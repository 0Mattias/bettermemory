//! `handlers/record_use.py`: `memory_record_use` over a live call.

use std::collections::BTreeSet;

use crate::control_tokens::{refuse_control_tokens, BARE_NAME_REMEDY, FIELD_WHY};
use crate::live::{dict, text, text_list, texts, value_error, Call};
use crate::pyvalue::{repr_str, PyStr, PyValue};
use crate::records::is_valid_ulid;
use crate::tool_handlers::forwarders::RecordUseArgs;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, py_strip};

/// `_USE_OUTCOMES`, sorted.
pub const USE_OUTCOMES: [&str; 4] = ["applied", "contradicted", "corrected", "ignored"];
/// `_NOTE_MAX_LEN`.
pub const NOTE_MAX_LEN: usize = 800;
/// The cap of one claim excerpt.
pub const EXCERPT_MAX_LEN: usize = 500;

/// `refuse_control_tokens(field, text)` with the default words.
pub(crate) fn refuse_tokens(field: &str, given: Option<&[u32]>) -> Result<(), Failure> {
    refuse_control_tokens(&cps(field), given, &cps(BARE_NAME_REMEDY), &cps(FIELD_WHY))
        .map_err(|e| Failure::Value(e.message))
}

/// The excerpts as recorded: each stripped, None kept.
fn excerpts(given: &PyValue, ids: usize) -> Result<Option<Vec<PyValue>>, Failure> {
    let PyValue::List(items) = given else {
        return Ok(None);
    };
    if items.len() != ids {
        return Err(value_error(&format!(
            "claim_excerpts length {} does not match memory_ids length {ids}",
            items.len()
        )));
    }
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let Some(excerpt) = text(item) else {
            out.push(PyValue::None);
            continue;
        };
        let excerpt = py_strip(excerpt);
        if excerpt.is_empty() {
            return Err(value_error(&format!(
                "claim_excerpts[{i}] is empty \u{2014} pass None for 'no specific claim' instead of \
                 an empty string"
            )));
        }
        if excerpt.len() > EXCERPT_MAX_LEN {
            return Err(value_error(&format!(
                "claim_excerpts[{i}] is {} chars \u{2014} cap is {EXCERPT_MAX_LEN}. Quote the \
                 load-bearing phrase, not the whole body.",
                excerpt.len()
            )));
        }
        refuse_tokens(&format!("claim_excerpts[{i}]"), Some(excerpt))?;
        out.push(PyValue::Str(excerpt.to_vec()));
    }
    Ok(Some(out))
}

/// `memory_record_use(deps, memory_ids, outcome, note, claim_excerpts)`.
pub fn memory_record_use(call: Call<'_>, args: &RecordUseArgs) -> Result<PyValue, Failure> {
    let ids: Vec<PyStr> = text_list(&args.memory_ids).unwrap_or_default();
    if ids.is_empty() {
        return Err(value_error("memory_ids must contain at least one entry"));
    }
    let outcome = text(&args.outcome).cloned().unwrap_or_default();
    if !USE_OUTCOMES.iter().any(|o| cps(o) == outcome) {
        return Err(value_error(&format!(
            "outcome must be one of ['{}']",
            USE_OUTCOMES.join("', '")
        )));
    }
    if let Some(bad) = ids.iter().find(|id| !is_valid_ulid(id)) {
        let mut message = cps("invalid memory id: ");
        message.extend(repr_str(bad));
        return Err(Failure::Value(message));
    }
    let note = text(&args.note);
    if let Some(note) = note.filter(|n| n.len() > NOTE_MAX_LEN) {
        return Err(value_error(&format!(
            "note is {} chars \u{2014} cap is {NOTE_MAX_LEN}. The note is a short rationale for the \
             outcome, not a place to paste prose; trim it before recording.",
            note.len()
        )));
    }
    refuse_tokens("note", note.map(Vec::as_slice))?;
    let recorded = excerpts(&args.claim_excerpts, ids.len())?;

    let settled: BTreeSet<PyStr> = ids.iter().cloned().collect();
    let state = call.state();
    call.advance(&state, Some(&settled))?;
    {
        let mut st = state.lock();
        for id in &ids {
            st.purge_use_token(id);
        }
    }
    let mut fields = vec![
        ("ids", texts(&ids)),
        ("outcome", PyValue::Str(outcome.clone())),
        ("note", args.note.clone()),
        ("attribution", PyValue::str("model")),
    ];
    let mut result = vec![
        ("recorded", texts(&ids)),
        ("outcome", PyValue::Str(outcome)),
    ];
    if let Some(recorded) = recorded {
        fields.push(("claim_excerpts", PyValue::List(recorded.clone())));
        result.push(("claim_excerpts", PyValue::List(recorded)));
    }
    call.record("use", fields)?;
    Ok(dict(result))
}
