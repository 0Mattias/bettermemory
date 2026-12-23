//! `handlers/episode_handoff.py`: `episode(action="handoff")`, the prior
//! session's takeaways in this checkout, over a live call.

use std::collections::BTreeSet;

use super::episode::{harness_field, optional};
use crate::control_tokens::refuse_control_tokens;
use crate::datetime::{parse_event_ts, DateTime};
use crate::events::HARNESS_SESSION_FIELD;
use crate::live::caller::{model_failure, Resolved};
use crate::live::fault::Fault;
use crate::live::standing::bound;
use crate::live::{dict, failure, spelled, texts, Call};
use crate::membership_records::outcomes::EpisodeRef;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Episode;
use crate::store::event_reads::events_of_kinds;
use crate::store::journal::{episodes_by_session, iter_episodes, JournalError};
use crate::store::provenance::UNACCOUNTED;
use crate::store_bind::errors;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, py_strip};

const SESSION_ID_WHY: &str = "No session id holds one (the server's are `sess_` and hex, a \
harness's a UUID), so this names no session, and the event log would keep it for good.";
const SESSION_ID_REMEDY: &str = "Pass the id the earlier session was given, or leave \
`prior_session_id` out to hand off from the latest session in this checkout.";
/// The rows that place a conversation in a checkout.
const CHECKOUT_ROW_KINDS: [&str; 2] = ["session_brief", "prompt_recall"];
/// The journal calls whose rows carry the conversation they served.
const JOURNAL_KINDS: [&str; 2] = ["episode_handoff", "episode_write"];

const NOTE_FLOOR_ONLY: &str = "The immediately-preceding session recorded no takeaway before it \
ended: it called episode_handoff (which wrote the session-tag floor that anchored it in this \
checkout) but no episode_write followed \u{2014} either it crashed before the takeaway, or it was \
a clean read-only tick with nothing to record. Any takeaways above (if present) come from an older \
session in this checkout that the handoff rewound to.";
const NOTE_ZERO_EPISODE: &str = "The immediately-preceding session in this checkout recorded \
activity but journaled no takeaway and left no handoff floor: it may have been a tick that never \
called the handoff, or it crashed before journaling. Any takeaways above (if present) come from an \
older session in this checkout that the handoff rewound to.";
const NOTE_ALL_HIDDEN: &str = "The immediately-preceding session in this checkout recorded \
takeaways, but every one of them is in a scope this session has disabled (memory_admin \
disable_scope), so none can be shown. The prior session was not empty and this is not the first \
handoff in this checkout; re-enable the scope with memory_admin(action='enable_scope') to surface \
its takeaways.";

/// Why the session before this one shows nothing of its own.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Note {
    FloorOnly,
    ZeroEpisode,
    AllHidden,
}

/// `_HandoffPick`: the session a handoff surfaces.
#[derive(Default)]
struct Pick {
    session_id: Option<PyStr>,
    note: Option<Note>,
    inherited_from: Option<PyStr>,
    /// The episodes of the adopted session; None is every episode of the
    /// session the caller named.
    chosen: Option<Vec<PyStr>>,
}

fn journal(e: JournalError) -> Failure {
    match e {
        JournalError::Record(_) => Failure::Value(PyStr::new()),
        JournalError::Date(_) => Failure::Other(cps("OverflowError")),
        JournalError::NaiveAware => Failure::Other(cps("TypeError")),
        e => Failure::Other(cps(&format!("{e:?}"))),
    }
}

/// `store.episodes_by_session(session_id)`.
fn by_session(call: Call<'_>, session: &[u32]) -> Result<Vec<Episode>, Failure> {
    let session = spelled(session);
    let binding = &call.deps.store.binding;
    let found = binding.with_connection(|conn| episodes_by_session(conn, &session));
    found.map_err(journal)
}

/// `_write_entry_floor`: the current session's anchor in its checkout,
/// where it has no episode yet, so that one that ends before its takeaway
/// is still found by the next.
fn entry_floor(call: Call<'_>, caller: &mut Resolved, own: &PyStr) -> Result<(), Failure> {
    let origin = call.capture_origin()?.origin.dump(false);
    if !by_session(call, own)?.is_empty() {
        return Ok(());
    }
    let session = PyValue::Str(own.clone());
    let binding = &call.deps.store.binding;
    let written = binding.batch_with::<(), Fault>(&mut || {
        let home = caller.stored_home()?;
        binding.in_transaction::<_, Fault>(
            |tx| Ok(tx.write_floor(&session, &origin, None, Some(&home))?),
            |store, provider| {
                Ok(store.write_floor(&session, &origin, None, Some(&home), provider)?)
            },
        )?;
        Ok(())
    });
    written.map_err(|e| e.0)
}

fn hidden(episode: &Episode, off: &BTreeSet<PyStr>) -> bool {
    episode.scopes.iter().any(|s| off.contains(s))
}

fn later(a: &DateTime, b: &DateTime) -> bool {
    a.instant_us() > b.instant_us()
}

/// `_auto_pick(deps, caller, excluded_scopes)`.
fn auto_pick(
    call: Call<'_>,
    caller: &Resolved,
    own: &PyStr,
    off: &BTreeSet<PyStr>,
) -> Result<Pick, Failure> {
    let binding = &call.deps.store.binding;
    let all = binding.with_connection(|conn| iter_episodes(conn, None));
    let mut candidates = all.map_err(journal)?;
    candidates.retain(|e| e.session_id != *own);
    let refs = |keep: &dyn Fn(&Episode) -> bool| -> Vec<EpisodeRef> {
        let kept = candidates.iter().filter(|e| keep(e));
        kept.map(|e| EpisodeRef {
            id: e.id.clone(),
            session_id: e.session_id.clone(),
            created: e.created,
        })
        .collect()
    };
    let find = |id: &PyStr| candidates.iter().find(|e| e.id == *id);
    let res = caller.resolution().clone();
    let mut model = caller.caller.model.model.borrow_mut();
    let newest = model
        .handoff(&res, &refs(&|_| true))
        .map_err(model_failure)?;
    // The newest prior session that stood in this checkout and journaled
    // nothing.
    let mut quiet = None;
    if let Some(checkout) = &res.checkout {
        let ids: Vec<PyStr> = candidates.iter().map(|e| e.id.clone()).collect();
        let homes = model.homes(&ids).map_err(model_failure)?;
        let at = PyValue::Str(checkout.clone());
        let here: Vec<DateTime> = homes
            .iter()
            .filter(|(_, home)| home.checkout == at)
            .filter_map(|(id, _)| find(id).map(|e| e.created))
            .collect();
        let mut own = vec![own.clone()];
        let harness = call.published.current_harness_session();
        own.extend(harness.map(<[u32]>::to_vec));
        let journaled: BTreeSet<&PyStr> = candidates.iter().map(|e| &e.session_id).collect();
        quiet = quiet_session(call, checkout, &own, &journaled, &here)?;
    }
    drop(model);
    let prior: Vec<&Episode> = newest.episodes.iter().filter_map(find).collect();
    let newest_at = prior.iter().map(|e| e.created.instant_us()).max();
    let quiet_first = quiet
        .as_ref()
        .filter(|(_, last)| newest_at.is_none_or(|at| last.instant_us() > at));
    let floors = prior.iter().all(|e| e.is_floor);
    let own_checkout = cps("own_checkout");
    let zero = |session: &PyStr| Pick {
        session_id: Some(session.clone()),
        note: Some(Note::ZeroEpisode),
        inherited_from: None,
        chosen: Some(Vec::new()),
    };
    if newest.rule == own_checkout && newest.session_id.is_some() {
        let mut model = caller.caller.model.model.borrow_mut();
        let adopted = model
            .handoff(&res, &refs(&|e| !e.is_floor && !hidden(e, off)))
            .map_err(model_failure)?;
        if adopted.rule == own_checkout && adopted.session_id.is_some() {
            // Rewound past newer sessions with nothing visible, or the
            // session just before this one.
            let note = if quiet_first.is_some() {
                Some(Note::ZeroEpisode)
            } else {
                let rewound = adopted.session_id != newest.session_id;
                (rewound && floors).then_some(Note::FloorOnly)
            };
            return Ok(Pick {
                session_id: adopted.session_id,
                note,
                inherited_from: None,
                chosen: Some(adopted.episodes),
            });
        }
        if let Some((session, _)) = quiet_first {
            return Ok(zero(session));
        }
        let note = if floors {
            Note::FloorOnly
        } else {
            Note::AllHidden
        };
        return Ok(Pick {
            session_id: newest.session_id,
            note: Some(note),
            inherited_from: None,
            chosen: Some(newest.episodes),
        });
    }
    if newest.session_id.is_some() {
        // A primary checkout with no episode of its own.
        return Ok(Pick {
            session_id: newest.session_id,
            note: None,
            inherited_from: newest.label,
            chosen: Some(newest.episodes),
        });
    }
    Ok(quiet.map_or_else(Pick::default, |(session, _)| zero(&session)))
}

/// `_quiet_session(store, ...)`: the newest prior session that stood in
/// `checkout` and journaled nothing, with the stamp of its last row there.
fn quiet_session(
    call: Call<'_>,
    checkout: &PyStr,
    exclude: &[PyStr],
    journaled: &BTreeSet<&PyStr>,
    here: &[DateTime],
) -> Result<Option<(PyStr, DateTime)>, Failure> {
    let rows = |kinds: &[&str]| -> Result<Vec<PyValue>, Failure> {
        let kinds: Vec<PyStr> = kinds.iter().map(|k| cps(k)).collect();
        let epoch = parse_event_ts(&cps("1970-01-01T00:00:00Z")).expect("the epoch");
        let binding = &call.deps.store.binding;
        let read =
            binding.with_connection(|conn| events_of_kinds(conn, &kinds, &epoch, None, &|_| None));
        match read.error {
            Some(e) => Err(failure::raised(&e.class(), &[])),
            None => Ok(read.items),
        }
    };
    let field = |row: &PyValue, key: &str| -> Option<PyStr> {
        let PyValue::Dict(items) = row else {
            return None;
        };
        let key = PyValue::str(key);
        match items.iter().find(|(k, _)| *k == key) {
            Some((_, PyValue::Str(value))) => Some(value.clone()),
            _ => None,
        }
    };
    let mut spans: Vec<(PyStr, DateTime, DateTime)> = Vec::new();
    for row in rows(&CHECKOUT_ROW_KINDS)? {
        if field(&row, "checkout").as_ref() != Some(checkout) {
            continue;
        }
        let session = field(&row, "session").filter(|s| !s.is_empty());
        let session = session.or_else(|| field(&row, "session_id").filter(|s| !s.is_empty()));
        let stamp = field(&row, "ts").and_then(|ts| parse_event_ts(&ts));
        let (Some(session), Some(stamp)) = (session, stamp) else {
            continue;
        };
        if exclude.contains(&session) {
            continue;
        }
        match spans.iter_mut().find(|(s, _, _)| *s == session) {
            Some((_, first, last)) => {
                if later(first, &stamp) {
                    *first = stamp;
                }
                if later(&stamp, last) {
                    *last = stamp;
                }
            }
            None => spans.push((session, stamp, stamp)),
        }
    }
    if spans.is_empty() {
        return Ok(None);
    }
    let journal_rows = rows(&JOURNAL_KINDS)?;
    let stamped: BTreeSet<PyStr> = journal_rows
        .iter()
        .filter_map(|row| field(row, HARNESS_SESSION_FIELD))
        .collect();
    let mut quiet: Option<(PyStr, DateTime)> = None;
    for (session, first, last) in spans {
        let wrote = |at: &DateTime| !later(&first, at) && !later(at, &last);
        if journaled.contains(&session) || stamped.contains(&session) || here.iter().any(wrote) {
            continue;
        }
        let newer = |(held, at): &(PyStr, DateTime)| {
            (last.instant_us(), &session) > (at.instant_us(), held)
        };
        if quiet.as_ref().is_none_or(newer) {
            quiet = Some((session, last));
        }
    }
    Ok(quiet)
}

/// `_emit_episodes`: the rows the handoff shows, and whether the session
/// before this one left only its floor.
fn emit(
    call: Call<'_>,
    pick: &Pick,
    named: bool,
    off: &BTreeSet<PyStr>,
    most: usize,
    include_bodies: bool,
) -> Result<(Vec<PyValue>, bool), Failure> {
    let mut floor_only = pick.note == Some(Note::FloorOnly);
    let Some(session) = &pick.session_id else {
        return Ok((Vec::new(), floor_only));
    };
    // A row that does not read as an episode shows none, on the call a
    // loop's every turn begins with.
    let mut episodes = match by_session(call, session) {
        Err(Failure::Value(_)) => Vec::new(),
        found => found?,
    };
    if named && !episodes.is_empty() && episodes.iter().all(|e| e.is_floor) {
        floor_only = true;
    }
    if let Some(chosen) = &pick.chosen {
        episodes.retain(|e| chosen.contains(&e.id));
    }
    episodes.retain(|e| !e.is_floor && !hidden(e, off));
    let recent = &episodes[episodes.len().saturating_sub(most)..];
    let ids: Vec<String> = recent.iter().map(|e| spelled(&e.id)).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let ring = call.key_ring()?;
    let labels = call
        .provenance(&ring)?
        .episode_provenance(&ids)
        .map_err(|e| bound(&errors::provenance(e)))?;
    let rows = recent.iter().zip(&ids).map(|(e, id)| {
        let label = labels.iter().find(|(i, _)| i == id);
        let label = label.map_or(UNACCOUNTED, |(_, label)| label.as_str());
        let mut row = vec![
            ("id", PyValue::Str(e.id.clone())),
            ("created", PyValue::str(&e.created.isoformat_utc())),
            ("takeaway", optional(&e.takeaway)),
        ];
        // Never a body the log does not account for, whatever was asked.
        if include_bodies && label != UNACCOUNTED {
            row.push(("body", PyValue::Str(py_strip(&e.body).to_vec())));
        }
        row.push(("scopes", texts(&e.scopes)));
        row.push(("provenance", PyValue::str(label)));
        dict(row)
    });
    Ok((rows.collect(), floor_only))
}

/// `max(1, min(int(max_episodes), 50))`, 5 where it is not given.
fn capped(given: &PyValue) -> usize {
    let PyValue::Int(digits) = given else {
        return 5;
    };
    match digits.parse::<i64>() {
        Ok(n) => usize::try_from(n.clamp(1, 50)).unwrap_or(1),
        Err(_) if digits.starts_with('-') => 1,
        Err(_) => 50,
    }
}

/// `episode_handoff(deps, ...)`.
pub fn episode_handoff(
    call: Call<'_>,
    prior: Option<&PyStr>,
    max_episodes: &PyValue,
    include_bodies: bool,
) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    refuse_control_tokens(
        &cps("prior_session_id"),
        prior.map(Vec::as_slice),
        &cps(SESSION_ID_REMEDY),
        &cps(SESSION_ID_WHY),
    )
    .map_err(|e| Failure::Value(e.message))?;
    let most = capped(max_episodes);
    let own = call.deps.recorder.with_log(|log| log.session_for_request());
    let mut caller = call.resolve_caller(&call.capture_origin()?)?;
    entry_floor(call, &mut caller, &own)?;
    let off = state.lock().disabled_scopes.clone();
    let pick = match prior {
        Some(named) => Pick {
            session_id: Some(named.clone()),
            ..Pick::default()
        },
        None => auto_pick(call, &caller, &own, &off)?,
    };
    let (episodes, floor_only) = emit(call, &pick, prior.is_some(), &off, most, include_bodies)?;
    let mut row = vec![
        ("prior_session_id", optional(&pick.session_id)),
        ("max_episodes", PyValue::int(most as i128)),
        ("include_bodies", PyValue::Bool(include_bodies)),
        ("returned", PyValue::int(episodes.len() as i128)),
        ("prior_crashed_pre_takeaway", PyValue::Bool(floor_only)),
    ];
    row.extend(harness_field(call));
    call.record("episode_handoff", row)?;
    let mut result = vec![
        ("prior_session_id", optional(&pick.session_id)),
        ("episodes", PyValue::List(episodes)),
    ];
    if pick.inherited_from.is_some() {
        result.push(("inherited_from", optional(&pick.inherited_from)));
    }
    let note = match pick.note {
        _ if floor_only => Some(NOTE_FLOOR_ONLY),
        Some(Note::ZeroEpisode) => Some(NOTE_ZERO_EPISODE),
        Some(Note::AllHidden) => Some(NOTE_ALL_HIDDEN),
        _ => None,
    };
    result.extend(note.map(|n| ("note", PyValue::str(n))));
    Ok(dict(result))
}
