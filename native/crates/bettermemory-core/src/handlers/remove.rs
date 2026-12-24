//! `handlers/remove.py`: `memory_remove` over a live call.

use super::record_use::refuse_tokens;
use crate::credentials::spans::{find_credential_markers, secret_spans, CredentialMatch};
use crate::live::{dict, failure, flag, spelled, text, value_error, Call};
use crate::pyvalue::{PyStr, PyValue};
use crate::response_write::credential_to_dict;
use crate::store::write::WriteBoundary;
use crate::store::writers::Relink;
use crate::tool_handlers::forwarders::RemoveArgs;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, py_strip};

/// `FOR_GOOD`: what every reply to a forget says.
pub const FOR_GOOD: &str = "Permanent: its text is gone from the store and its log, and nothing \
restores it. A removal memory_admin can restore takes restorable=True and a reason.";

/// `PENDING_CLEAR`.
pub const PENDING_CLEAR: &str = "Forgotten: nothing reads it any more. Another connection kept \
the store from clearing the freed space on disk; the next memory_remove does it.";

/// The credential refusal's hint.
pub const CREDENTIAL_HINT: &str = "The removal reason contains a secret-shaped token (API key, \
private-key PEM, JWT, or a `password=\u{2026}`-style assignment). The reason is kept in the \
tombstone: describe the secret without embedding it, or pass acknowledge_credential=True if the \
value is a documented public/example credential. The value is redacted from this warning and the \
event log regardless.";

fn kinds(hits: &[CredentialMatch]) -> PyValue {
    PyValue::List(hits.iter().map(|h| PyValue::str(h.kind)).collect())
}

/// `memory_remove(deps, id, reason, said, acknowledge_credential,
/// restorable)`.
pub fn memory_remove(call: Call<'_>, args: &RemoveArgs) -> Result<PyValue, Failure> {
    let id = text(&args.id).cloned().unwrap_or_default();
    let said = text(&args.said);
    let state = call.state();
    call.advance(&state, None)?;
    let session = state.lock().session_id.clone();
    if !flag(&args.restorable) {
        return forget(call, &id, said, &session);
    }
    let reason = text(&args.reason).cloned().unwrap_or_default();
    if py_strip(&reason).is_empty() {
        return Err(value_error("restorable=True needs a non-empty reason"));
    }
    refuse_tokens("reason", Some(&reason))?;
    let hits = find_credential_markers(&reason);
    if !hits.is_empty() && !flag(&args.acknowledge_credential) {
        call.record(
            "remove",
            vec![
                ("id", PyValue::Str(id)),
                ("status", PyValue::str("credential_warning")),
                ("credential_kinds", kinds(&hits)),
            ],
        )?;
        let markers = hits
            .iter()
            .map(|h| credential_to_dict(&cps(h.kind), &h.snippet))
            .collect();
        return Ok(dict(vec![
            ("status", PyValue::str("credential_warning")),
            ("markers", PyValue::List(markers)),
            ("hint", PyValue::str(CREDENTIAL_HINT)),
        ]));
    }
    if let Some(refusal) = guarded(call, &id, said)? {
        return Ok(refusal);
    }
    let name = spelled(&id);
    let written = spelled(&reason);
    call.deps
        .store
        .binding
        .in_transaction(
            |tx| tx.tombstone(&name, &written, Some(&session), None),
            |store, provider| {
                store
                    .tombstone(provider, &name, &written, Some(&session), None)
                    .map(|done| (done.value, done.committed))
            },
        )
        .map_err(|e| not_removed(&id, failure::record_write(e)))?;
    if hits.is_empty() {
        call.record(
            "remove",
            vec![
                ("id", PyValue::Str(id.clone())),
                ("reason", PyValue::Str(reason)),
            ],
        )?;
    } else {
        let mut logged = reason.clone();
        for (start, end, kind) in secret_spans(&reason).into_iter().rev() {
            logged.splice(start..end, cps(&format!("[redacted:{kind}]")));
        }
        call.record(
            "remove",
            vec![
                ("id", PyValue::Str(id.clone())),
                ("reason", PyValue::Str(logged)),
                ("credentials_acknowledged", kinds(&hits)),
            ],
        )?;
    }
    with_held(call, &name, vec![("removed", PyValue::Str(id))])
}

/// `_guard.guard` for `memory_remove`, with the refused row recorded.
fn guarded(call: Call<'_>, id: &PyStr, said: Option<&PyStr>) -> Result<Option<PyValue>, Failure> {
    let refusal = call.guard("memory_remove", id, said)?;
    if refusal.is_some() {
        call.record(
            "remove",
            vec![
                ("id", PyValue::Str(id.clone())),
                ("status", PyValue::str("refused_standing")),
            ],
        )?;
    }
    Ok(refusal)
}

/// The tombstone's `ValueError` with the way out, as the reference words
/// it; any other failure as it is.
fn not_removed(id: &[u32], failure: Failure) -> Failure {
    let Failure::Value(why) = failure else {
        return failure;
    };
    let mut message = cps("cannot tombstone memory ");
    message.extend_from_slice(id);
    message.extend(cps(
        ": even trimmed removal metadata does not fit \u{2014} the record sits within the \
         removal-metadata headroom of the frontmatter-YAML cap or the absolute file cap. Shrink it \
         first \u{2014} memory_verify with empty verified_* lists to shrink the frontmatter, or \
         memory_update with a shorter body \u{2014} then retry the removal. (",
    ));
    message.extend(why);
    message.push(u32::from(b')'));
    Failure::Value(message)
}

/// `_standing_review.with_held(reply, held_reply(deps, held))` over the
/// standing memories the removal of `id` brought back.
fn with_held(call: Call<'_>, id: &str, reply: Vec<(&str, PyValue)>) -> Result<PyValue, Failure> {
    let held = call.held_by_removal(id)?;
    call.with_held(dict(reply), &held)
}

/// `_forget(deps, id, said, session=)`.
fn forget(
    call: Call<'_>,
    id: &PyStr,
    said: Option<&PyStr>,
    session: &str,
) -> Result<PyValue, Failure> {
    if let Some(refusal) = guarded(call, id, said)? {
        return Ok(refusal);
    }
    let name = spelled(id);
    let reads = Relink {
        strict: call
            .deps
            .config
            .get("security", "strict_provenance")
            .as_bool(),
        unaccounted: &[],
    };
    let done = call
        .deps
        .store
        .binding
        .with_owner(|store, provider, commits| {
            let mut each = |at| {
                if at == WriteBoundary::Committed {
                    *commits += 1;
                }
            };
            store
                .forget_hooked(
                    provider,
                    std::slice::from_ref(&name),
                    reads,
                    Some(session),
                    Some(&mut each),
                )
                .map(|(done, _)| done)
        })
        .map_err(failure::record_write)?;
    call.record(
        "remove",
        vec![
            ("id", PyValue::Str(id.clone())),
            ("forgotten", PyValue::Bool(true)),
        ],
    )?;
    let mut reply = vec![
        ("removed", PyValue::Str(id.clone())),
        ("forgotten", PyValue::Bool(true)),
        ("note", PyValue::str(FOR_GOOD)),
    ];
    if !done.residue.cleared() {
        reply.push(("pending", PyValue::str(PENDING_CLEAR)));
    }
    with_held(call, &name, reply)
}
