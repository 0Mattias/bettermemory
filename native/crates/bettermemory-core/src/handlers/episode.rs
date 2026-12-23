//! `handlers/episode.py` and `episode_write.py`: the journal's tool, and
//! its write, over a live call.

use super::episode_handoff;
use super::scope_toggle::checked;
use crate::control_tokens::find_control_tokens;
use crate::credentials::spans::find_credential_markers;
use crate::events::HARNESS_SESSION_FIELD;
use crate::git_read_budget::Scope;
use crate::handler_checks::{validate_content_size, validate_scope, validate_scope_count};
use crate::live::fault::Fault;
use crate::live::{dict, failure, flag, int_setting, spelled, text, text_list, texts, Call};
use crate::mcp_args::{render, Line};
use crate::pyvalue::{repr_str, PyStr, PyValue};
use crate::records::Episode;
use crate::response_write::credential_to_dict;
use crate::store::bulk::Bulk;
use crate::store::journal::DEFAULT_EPISODE_TTL_DAYS;
use crate::store::reads::error_code_name;
use crate::store::tables::EpisodeArgs;
use crate::tool_handlers::forwarders;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, py_strip};
use crate::write_gates::control_token_to_dict;

/// `_CREDENTIAL_HINT`.
const CREDENTIAL_HINT: &str = "Not written: the episode carries a secret-shaped token (API key, \
private-key PEM, JWT, or a `password=\u{2026}`-style assignment), and an episode lands in the \
signed log and the next session's handoff. Episodes take no acknowledgement: remove the value and \
write the episode again, describing the secret without embedding it (e.g. 'the deploy uses an AWS \
key, stored in 1Password'). The value is redacted from this warning and the event log.";
/// `_CONTROL_TOKEN_HINT`.
const CONTROL_TOKEN_HINT: &str = "Not written: the episode carries a chat-template control token, \
named in `markers` by its template family, its bare name and the field it sits in, and an episode \
lands in the signed log and the next session's handoff, where the token can forge a turn boundary. \
Episodes take no acknowledgement: write the token's bare name without its delimiters (`im_start`, \
`INST`) or describe the format in words. A marker of kind `anthropic` is `Human:` or `Assistant:` \
opening the field or a line after a blank line: quote the line (`> Human: ...`) or name the \
speaker another way. Then write the episode again.";

/// `episode(deps, action, ...)`.
pub fn episode(call: Call<'_>, args: &forwarders::EpisodeArgs) -> Result<PyValue, Failure> {
    let action = text(&args.action).cloned().unwrap_or_default();
    match spelled(&action).as_str() {
        "write" => match text(&args.body) {
            Some(body) => episode_write(call, args, body),
            None => Err(Failure::Value(cps("action='write' needs `body`"))),
        },
        "handoff" => episode_handoff::episode_handoff(
            call,
            text(&args.prior_session_id),
            &args.max_episodes,
            flag(&args.include_bodies),
        ),
        _ => {
            let mut message = cps("unknown episode action ");
            message.extend(repr_str(&action));
            message.extend(cps("; expected write or handoff"));
            Err(Failure::Value(message))
        }
    }
}

/// `list(dict.fromkeys(m[key] for m in markers))`.
fn distinct(markers: &[PyValue], key: &str) -> PyValue {
    let key = PyValue::str(key);
    let mut out: Vec<PyValue> = Vec::new();
    for marker in markers {
        let PyValue::Dict(items) = marker else {
            continue;
        };
        let value = items.iter().find(|(k, _)| *k == key).map(|(_, v)| v);
        out.extend(value.filter(|v| !out.contains(v)).cloned());
    }
    PyValue::List(out)
}

/// The refusal over `markers`, None where there are none. Its row names
/// the kinds and the fields and no harness session, so a refused write is
/// not a conversation that journaled.
fn refusal(
    call: Call<'_>,
    status: &str,
    (kinds, fields): (&str, &str),
    hint: &str,
    markers: Vec<PyValue>,
) -> Result<Option<PyValue>, Failure> {
    if markers.is_empty() {
        return Ok(None);
    }
    call.record(
        "episode_write",
        vec![
            ("status", PyValue::str(status)),
            (kinds, distinct(&markers, "kind")),
            (fields, distinct(&markers, "field")),
        ],
    )?;
    Ok(Some(dict(vec![
        ("status", PyValue::str(status)),
        ("markers", PyValue::List(markers)),
        ("hint", PyValue::str(hint)),
    ])))
}

/// `_credential_refusal`, then `_control_token_refusal`: each field read
/// on its own.
fn refused(
    call: Call<'_>,
    body: &[u32],
    takeaway: Option<&PyStr>,
) -> Result<Option<PyValue>, Failure> {
    let fields = [("body", Some(body)), ("takeaway", takeaway.map(|t| &t[..]))];
    let mut markers = Vec::new();
    for (field, text) in fields {
        for hit in text.map(find_credential_markers).unwrap_or_default() {
            markers.push(placed(
                credential_to_dict(&cps(hit.kind), &hit.snippet),
                field,
            ));
        }
    }
    let secret = refusal(
        call,
        "credential_warning",
        ("credential_kinds", "credential_fields"),
        CREDENTIAL_HINT,
        markers,
    )?;
    if secret.is_some() {
        return Ok(secret);
    }
    let mut markers = Vec::new();
    for (field, text) in fields {
        for hit in text.map(find_control_tokens).unwrap_or_default() {
            markers.push(placed(control_token_to_dict(&hit), field));
        }
    }
    refusal(
        call,
        "control_token_warning",
        ("control_token_kinds", "control_token_fields"),
        CONTROL_TOKEN_HINT,
        markers,
    )
}

/// A marker with the field it was found in.
fn placed(marker: PyValue, field: &str) -> PyValue {
    let mut items = match &marker {
        PyValue::Dict(items) => items.clone(),
        _ => Vec::new(),
    };
    items.push((PyValue::str("field"), PyValue::str(field)));
    PyValue::Dict(items)
}

/// What `Episode` says of the scopes and the swarm id a caller may get
/// wrong, None where both are sound.
fn invalid(given: &EpisodeArgs) -> Option<PyStr> {
    let line = |loc: &str, message: PyStr, input| Line {
        loc: loc.to_owned(),
        kind: "value_error",
        message: format!("Value error, {}", spelled(&message)),
        input,
    };
    let mut lines = Vec::new();
    let scopes = text_list(&given.scopes).unwrap_or_default();
    if let Some(e) = scopes.iter().find_map(|s| validate_scope(s).err()) {
        lines.push(line("scopes", e.message().to_vec(), &given.scopes));
    }
    if let PyValue::Str(id) = &given.swarm_id {
        let token = |c: &u32| {
            char::from_u32(*c).is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        };
        if id.is_empty() || id.len() > 128 || !id.iter().all(token) {
            let mut message = cps("invalid swarm_id ");
            message.extend(repr_str(id));
            message.extend(cps(": must be 1-128 characters of [A-Za-z0-9_-]"));
            lines.push(line("swarm_id", message, &given.swarm_id));
        }
    }
    (!lines.is_empty()).then(|| render(Episode::TITLE, &lines))
}

/// `episode_write(deps, body, ...)`.
fn episode_write(
    call: Call<'_>,
    args: &forwarders::EpisodeArgs,
    body: &PyStr,
) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    if py_strip(body).is_empty() {
        return Err(Failure::Value(cps(
            "episode body must be a non-empty string",
        )));
    }
    let cap = |key| int_setting(&call.deps.config, "behavior", key);
    validate_content_size(body, cap("max_content_bytes"), &cps("content")).map_err(checked)?;
    let takeaway = text(&args.takeaway);
    if let Some(takeaway) = takeaway {
        validate_content_size(takeaway, cap("max_takeaway_bytes"), &cps("takeaway"))
            .map_err(checked)?;
    }
    let scopes = text_list(&args.scopes);
    if let Some(scopes) = &scopes {
        validate_scope_count(scopes.len(), cap("max_scopes_per_write")).map_err(checked)?;
    }
    if let Some(refusal) = refused(call, body, takeaway)? {
        return Ok(refusal);
    }

    let mut origin = call.capture_origin()?;
    let session = call.deps.recorder.with_log(|log| log.session_for_request());
    let mut caller = call.resolve_caller(&origin)?;
    // Captured through a `.git` file no record named this folder for: the
    // resolution just made the record, which may name another folder.
    let host = &call.tools.host;
    if host.follow_unsettled(&Scope::default(), &origin)? {
        origin = call.capture_origin()?;
    }
    let given = EpisodeArgs {
        session_id: PyValue::Str(session.clone()),
        body: PyValue::Str(body.clone()),
        scopes: texts(&scopes.unwrap_or_default()),
        takeaway: args.takeaway.clone(),
        swarm_id: args.swarm_id.clone(),
        origin: origin.origin.dump(false),
    };
    let binding = &call.deps.store.binding;
    let episode = binding
        .batch_with::<Episode, Fault>(&mut || {
            let home = caller.stored_home()?;
            let (episode, _) = binding.in_transaction::<_, Fault>(
                |tx| Ok(tx.write_episode(&given, None, Some(&home))?),
                |store, provider| Ok(store.write_episode(&given, None, Some(&home), provider)?),
            )?;
            caller.caller.add_head_witness(&cps("episode"))?;
            Ok(episode)
        })
        .map_err(|e| match e.0 {
            // The store's writer keeps the first line of a model's error.
            Failure::Value(text) => Failure::Value(invalid(&given).unwrap_or(text)),
            e => e,
        })?;
    let pruned = pruned(call, &episode, &session)?;

    let mut row = vec![
        ("id", PyValue::Str(episode.id.clone())),
        ("session", PyValue::Str(session.clone())),
        ("scopes", texts(&episode.scopes)),
        ("has_takeaway", PyValue::Bool(episode.takeaway.is_some())),
        ("swarm_id", optional(&episode.swarm_id)),
        ("pruned_sessions", pruned.clone()),
    ];
    row.extend(harness_field(call));
    call.record("episode_write", row)?;
    Ok(dict(vec![
        ("status", PyValue::str("committed")),
        ("id", PyValue::Str(episode.id.clone())),
        ("session_id", PyValue::Str(session)),
        ("created", PyValue::str(&episode.created.isoformat_utc())),
        ("scopes", texts(&episode.scopes)),
        ("takeaway", optional(&episode.takeaway)),
        ("swarm_id", optional(&episode.swarm_id)),
        ("pruned_sessions", pruned),
    ]))
}

pub(super) fn optional(value: &Option<PyStr>) -> PyValue {
    value.clone().map_or(PyValue::None, PyValue::Str)
}

/// The conversation this server session serves, when the request named it:
/// the handoff reads it to know that conversation journaled.
pub(super) fn harness_field(call: Call<'_>) -> Option<(&'static str, PyValue)> {
    let harness = call.published.current_harness_session()?;
    Some((HARNESS_SESSION_FIELD, PyValue::Str(harness.to_vec())))
}

/// The sessions past the journal's age, pruned after the write, the
/// writing one kept. The episode is committed: a store that is busy or
/// failing here leaves them to the next write.
fn pruned(call: Call<'_>, episode: &Episode, session: &[u32]) -> Result<PyValue, Failure> {
    let keep = spelled(session);
    let done: Result<Bulk<Vec<String>>, _> =
        call.deps
            .store
            .binding
            .with_owner(|store, provider, commits| {
                let days = DEFAULT_EPISODE_TTL_DAYS;
                let done = store.prune_episode_sessions(provider, days, Some(&keep), None, None)?;
                *commits += done.chunks.len() as u64;
                Ok(done)
            });
    let why = match done.map_err(failure::record_write) {
        Ok(done) => {
            let ids = done.value.iter().map(|id| PyValue::str(id));
            return Ok(PyValue::List(ids.collect()));
        }
        Err(Failure::Sqlite(e)) => (error_code_name("OperationalError", e.code), e.text),
        Err(Failure::Other(class)) if class == cps("DatabaseError") => {
            ("DatabaseError".to_owned(), PyStr::new())
        }
        Err(e) => return Err(e),
    };
    let mut line = cps("episode ");
    line.extend_from_slice(&episode.id);
    line.extend(cps(&format!(
        ": the prune after it did not run ({}: ",
        why.0
    )));
    line.extend(why.1);
    line.extend(cps(")"));
    call.log_line("bettermemory.handlers.episode_write", &line);
    Ok(PyValue::List(Vec::new()))
}
