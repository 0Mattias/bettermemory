//! What a paired store does with what another of its owner's devices sends.
//!
//! Forgets first ([`WritableStore::take_forgets`]), then memories
//! ([`WritableStore::take_memories`]). Both are given what the other device
//! sent, as [`super::given`] spells it, and believe none of it: each row's
//! signature is checked against the device list, a memory's text against
//! what was signed for it, and the text passes the checks a new memory
//! does. What is refused is named with its reason, and holds up nothing
//! else.
//!
//! A memory is then settled with the one the store has
//! ([`crate::sync::merge`]). An edit of this device that no version says yet
//! gets its version first, so it is never overwritten unseen. Of two edits
//! made apart one stands, the other becomes a memory of its own beside it,
//! and the pair is listed as a conflict.
//!
//! What a memory that comes in does not touch: this store's own log and
//! key, where the memory's project is, and the checks of it against this
//! device's files, which are dropped only when the text they were made for
//! is.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use sha2::{Digest, Sha256};

use super::create::Provider;
use super::forget::{forget_again, is_forgotten, is_held};
use super::given::{held, Held};
use super::open::WritableStore;
use super::paired::{self, forgotten_of};
use super::tracked::{erase, is_newer, moved_on, next, outside_labels, unlinked_version};
use super::tx::{Committed, Transaction};
use super::write::WriteError;
use super::writers::{relink, Put, PutTombstone, RecordWriteError, Relink};
use crate::conflicts::{pair_id, ConflictCandidate};
use crate::control_tokens::find_control_tokens;
use crate::credentials::spans::find_credential_markers;
use crate::datetime::DateTime;
use crate::erasure::{with_field, without_links};
use crate::handler_checks::{utf8_len, validate_content_size, validate_scope_count};
use crate::json;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::sync::content::{self, Outside, Record};
use crate::sync::device::{DeviceKey, PublicKey};
use crate::sync::devices::Devices;
use crate::sync::history::{Fault, History};
use crate::sync::merge::{asked, is_taken, merge, Side, Split, Whose};
use crate::sync::rows::{apart, Forget, Row, Rows, Salt};
use crate::unicode;

/// `SYNCED`: a memory's label when its text came from another device.
const SYNCED: &str = "synced";

/// Why a memory a later build wrote here is not changed by this one.
const NEWER: &str = "a newer bettermemory wrote it on this device; update this device";

/// What one link, scope, claim or line costs beside its text.
const ENTRY_BYTES: usize = 8;

/// The most versions of one memory that are read. A device makes one for all
/// the edits between two exchanges, so this is years of a memory that changes
/// every time. Each is a signature to check, before anything else is.
pub const MOST_VERSIONS: usize = 10_000;

/// How a conflict that sync found is named in the queue.
const METHOD: &str = "sync";

/// What a memory that arrives may be, as `[behavior]` sets it for one that
/// is written here. Zero is no limit.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_content_bytes: i64,
    pub max_scopes: i64,
}

/// How what another device sends is taken.
#[derive(Clone, Copy, Debug)]
pub struct Terms<'a> {
    /// The device it came from, which has to be on the list still when it is
    /// taken: the owner can have removed it since. None where the caller
    /// has none to name.
    pub from: Option<PublicKey>,
    pub limits: Limits,
    /// What the log calls it.
    pub session: Option<&'a str>,
}

impl<'a> Terms<'a> {
    pub fn of(limits: Limits, session: Option<&'a str>) -> Terms<'a> {
        Terms {
            from: None,
            limits,
            session,
        }
    }
}

/// What became of a memory another device sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Took {
    /// The store had it.
    Known,
    /// It is new here, or newer than the one that was.
    Stored,
    /// Both had changed it, or this device had and another settled it.
    /// `copies` are the memories that keep the text that does not stand:
    /// one, or more where devices that typed the same words lost them apart,
    /// and none when nothing was lost.
    Settled { copies: Vec<String> },
    /// It is forgotten, or its text is.
    Forgotten,
    /// It is not taken, and why.
    Refused(String),
}

/// What [`WritableStore::take_forgets`] did.
#[derive(Clone, Debug, Default)]
pub struct Forgotten {
    /// The memories forgotten here now, whether the store had them or not.
    pub ids: Vec<String>,
    /// Why each of the rest was not taken.
    pub refused: Vec<String>,
    /// Is nothing left in the store's files of what was erased? False while
    /// another connection keeps the freed pages; the next forget clears
    /// them. A memory nobody forgot can still stand at a forgotten text:
    /// that is not erased yet, and not counted here.
    pub cleared: bool,
}

/// What [`WritableStore::take_memories`] did.
#[derive(Clone, Debug, Default)]
pub struct Received {
    /// What became of each memory, in the order they were sent.
    pub memories: Vec<Took>,
    /// As [`Forgotten::cleared`], of what was erased with them.
    pub cleared: bool,
}

/// Why one memory was not taken, or why nothing more can be.
enum Stop {
    Refused(String),
    Failed(RecordWriteError),
}

impl From<WriteError> for Stop {
    fn from(e: WriteError) -> Self {
        Stop::Failed(e.into())
    }
}

impl From<rusqlite::Error> for Stop {
    fn from(e: rusqlite::Error) -> Self {
        Stop::Failed(e.into())
    }
}

impl From<Fault> for Stop {
    fn from(e: Fault) -> Self {
        refused(e)
    }
}

impl From<RecordWriteError> for Stop {
    /// A record this store's writers refuse is refused. The disk and the
    /// store failing are not about the record.
    fn from(e: RecordWriteError) -> Self {
        match e {
            e if is_newer(&e) => refused(NEWER),
            RecordWriteError::Raised { class, message } if class != "RuntimeError" => {
                Stop::Refused(unicode::to_string(&message).unwrap_or_else(|| class.to_owned()))
            }
            other => Stop::Failed(other),
        }
    }
}

fn refused(why: impl ToString) -> Stop {
    Stop::Refused(why.to_string())
}

fn text(value: Option<&PyValue>) -> Option<String> {
    match value {
        Some(PyValue::Str(s)) => unicode::to_string(s),
        _ => None,
    }
}

fn paired_with(tx: &Transaction<'_>, from: Option<PublicKey>) -> Result<Devices, RecordWriteError> {
    let failed = |why| paired::raised("RuntimeError", why);
    let devices = paired::devices(tx.connection())?
        .ok_or_else(|| failed("this store is not paired with another device"))?;
    if from.is_some_and(|from| devices.named(from).is_none()) {
        return Err(failed("that device is not on the device list any more"));
    }
    Ok(devices)
}

/// A memory another device sent, read and checked against what was signed.
struct Theirs {
    record: Record,
    outside: Option<Outside>,
    rows: Rows,
    salt: Salt,
    content: PyValue,
}

/// The checks a memory written here passes: its size, and no secret or
/// control token in any text of it.
///
/// What is this store's `own` is not asked again ([`stands_here`]).
fn check_arrival(
    record: &Record,
    outside: Option<&Outside>,
    limits: Limits,
    own: Own,
) -> Result<(), Stop> {
    if own == Own::All {
        return Ok(());
    }
    let fields = record.fields();
    let body = &fields.body;
    let of = |e: crate::handler_checks::CheckError| {
        refused(unicode::to_string(e.message()).unwrap_or_else(|| "its text is not valid".into()))
    };
    let mut others: Vec<&PyStr> = Vec::new();
    if own == Own::Nothing {
        if body
            .iter()
            .all(|c| char::from_u32(*c).is_some_and(char::is_whitespace))
        {
            return Err(refused("it says nothing"));
        }
        validate_scope_count(fields.scopes.len(), limits.max_scopes).map_err(of)?;
        let what = unicode::cps("content");
        validate_content_size(body, limits.max_content_bytes, &what).map_err(of)?;
        utf8_len(body).map_err(of)?;
        let links = match record {
            Record::Active(memory) => &memory.links,
            Record::Removed(_, links) => links,
        };
        others.extend(links.iter().filter_map(|l| l.note.as_ref()));
        others.extend(fields.scopes.iter().chain(&fields.claims));
        if let Some(actor) = &fields.actor {
            others.extend(actor.client.iter().chain(&actor.model));
        }
    }
    if let Some(outside) = outside {
        others.extend(outside.tools.iter().chain(&outside.owner_lines));
    }
    if let Record::Removed(dead, _) = record {
        others.push(&dead.removed_reason);
    }
    // Each is counted as an entry too, or empty ones would be free.
    let mut size = 0;
    for other in &others {
        size += utf8_len(other).map_err(of)? + ENTRY_BYTES;
    }
    if limits.max_content_bytes > 0 && size as u64 > limits.max_content_bytes as u64 {
        return Err(refused(format!(
            "its links, scopes and claims are too long: {size} bytes"
        )));
    }
    others.extend((own == Own::Nothing).then_some(body));
    for part in others {
        if let Some(hit) = find_credential_markers(part).first() {
            return Err(refused(format!(
                "it looks like it holds a secret ({})",
                hit.kind
            )));
        }
        if let Some(hit) = find_control_tokens(part).first() {
            return Err(refused(format!("it holds a control token ({})", hit.kind)));
        }
    }
    Ok(())
}

/// Whose words are in a copy that arrives.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Own {
    /// All are this store's.
    All,
    /// The text is. That it was removed, or written after outside input, is
    /// the other device's to say.
    Text,
    Nothing,
}

/// Does one of the memories `from`, which a copy with `content` was split
/// off, stand at that text here? Then it is this store's own, whatever the
/// limits are now: refused, it would be gone when the memory moves on.
fn stands_here(conn: &Connection, from: &[String], content: &PyValue) -> Result<Own, Stop> {
    let mut found = Own::Nothing;
    for origin in from {
        let Some(Ok(held)) = held(conn, origin)? else {
            continue;
        };
        let own = content::of(&held.record, held.outside.as_ref());
        if digest(conn, &own)? != digest(conn, content)? {
            continue;
        }
        let state = |of| json::canonical_payload(&apart(of).1).ok();
        if state(&own) == state(content) {
            return Ok(Own::All);
        }
        found = Own::Text;
    }
    Ok(found)
}

/// Read `sent`, down to what a forget leaves of it: None when that is
/// nothing.
fn read(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    id: &str,
    sent: &PyValue,
    terms: Terms<'_>,
) -> Result<Option<Theirs>, Stop> {
    let Some(PyValue::List(versions)) = sent.get("versions") else {
        return Err(refused("it came without its versions"));
    };
    if versions.len() > MOST_VERSIONS {
        return Err(refused(format!("it has {} versions", versions.len())));
    }
    let rows = versions
        .iter()
        .map(|row| Row::read(devices, row))
        .collect::<Result<Vec<_>, _>>()
        .map_err(refused)?;
    let rows = Rows::of(id, rows).map_err(refused)?;
    let history = rows.history();
    let from = history.split_from().iter().map(String::as_str);
    let forgotten = forgotten_of(tx.connection(), from.chain([id]))?;
    if is_taken(history, &forgotten) {
        // A copy this store had not heard of goes with its memory, and the
        // other devices hear of it from here.
        if !forgotten.contains(id) {
            forget_again(tx, &[id.to_owned()], terms.session)?;
        }
        return Ok(None);
    }
    let (Some(salt), Some(content)) = (
        text(sent.get("salt")).and_then(|hex| Salt::from_hex(&hex)),
        sent.get("content"),
    ) else {
        return Err(refused("it came without its text"));
    };
    if !rows.is_text(salt, content) {
        return Err(refused("its text is not the one that was signed"));
    }
    let (record, outside) = content::read(id, content).map_err(refused)?;
    let own = stands_here(tx.connection(), history.split_from(), content)?;
    check_arrival(&record, outside.as_ref(), terms.limits, own)?;
    Ok(Some(Theirs {
        record,
        outside,
        rows,
        salt,
        content: content.clone(),
    }))
}

/// This store's side: the memory as it stands, its versions with one for
/// any edit that had none, and the salts of the texts it has.
struct Ours {
    held: Held,
    rows: Rows,
    salts: BTreeMap<String, Salt>,
    content: PyValue,
}

fn ours(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    id: &str,
    session: Option<&str>,
) -> Result<Option<Ours>, Stop> {
    let Some(held) = held(tx.connection(), id)? else {
        return Ok(None);
    };
    let held = held.map_err(|why| refused(format!("this device's own versions of it: {why}")))?;
    let unknown = super::fold::unknown_record_fields(tx.connection(), &PyValue::str(id))?;
    if !unknown.is_empty() {
        return Err(refused(NEWER));
    }
    let content = content::of(&held.record, held.outside.as_ref());
    let (mut rows, mut salts) = match &held.kept {
        Some(kept) => (Some(kept.rows.clone()), kept.salts.clone()),
        None => (None, BTreeMap::new()),
    };
    if let Some((row, salt)) = next(key, id, held.kept.as_ref(), &content).map_err(refused)? {
        paired::put(tx, "version", &row.row(Some(salt)), session)?;
        salts.insert(row.version().id.clone(), salt);
        let earlier: Vec<Row> = rows.iter().flat_map(Rows::rows).cloned().collect();
        rows = Some(Rows::of(id, earlier.into_iter().chain([row])).map_err(refused)?);
    }
    let rows = rows.ok_or_else(|| refused("no version of it was made"))?;
    Ok(Some(Ours {
        held,
        rows,
        salts,
        content,
    }))
}

/// What two sides compare: the text apart from its state, from the time it
/// was written, which two devices give one edit apart, and from its links to
/// forgotten memories, which one side may have taken out already.
fn digest(conn: &Connection, content: &PyValue) -> Result<[u8; 32], Stop> {
    let (text, _) = apart(content);
    let mut text = with_field(&text, "updated", PyValue::None);
    let links = text.get("links");
    let targets: Vec<String> = match links {
        Some(PyValue::List(links)) => links
            .iter()
            .filter_map(|link| self::text(link.get("target_id")))
            .collect(),
        _ => Vec::new(),
    };
    let gone = forgotten_of(conn, targets.iter().map(String::as_str))?;
    let gone = gone.iter().map(|id| unicode::cps(id)).collect();
    if let Some(left) = without_links(links, &gone) {
        text = with_field(&text, "links", left);
    }
    let text = json::canonical_payload(&text).map_err(|_| refused("its text is not JSON"))?;
    Ok(Sha256::digest(text.as_bytes()).into())
}

/// `new` with what this device alone knows of the memory it replaces. The
/// checks against this device's files stay only with the text and the
/// claims they were made for.
fn with_local(mut new: Record, old: &Record) -> Record {
    let was = old.fields();
    let fields = match &mut new {
        Record::Active(memory) => &mut memory.fields,
        Record::Removed(dead, _) => &mut dead.fields,
    };
    fields.origin.clone_from(&was.origin);
    let writer = |a: &Option<crate::records::Actor>| {
        a.as_ref()
            .map(|a| (a.client.clone(), a.model.clone()))
            .unwrap_or_default()
    };
    if writer(&fields.actor) == writer(&was.actor) {
        fields.actor.clone_from(&was.actor);
    }
    if fields.body == was.body && fields.claims == was.claims {
        fields.last_verified_at = was.last_verified_at;
        fields.verified_paths.clone_from(&was.verified_paths);
        fields.verified_commits.clone_from(&was.verified_commits);
        fields.verified_versions.clone_from(&was.verified_versions);
        fields
            .verified_absent_paths
            .clone_from(&was.verified_absent_paths);
        fields
            .verified_path_targets
            .clone_from(&was.verified_path_targets);
        fields
            .verified_absent_path_targets
            .clone_from(&was.verified_absent_path_targets);
        fields.verified_head.clone_from(&was.verified_head);
    }
    new
}

/// Write `record` under its id in place of `old`, and its outside-input
/// label with it. A link to a forgotten memory is left out: its note could
/// quote it. Whether the text is written as it was signed: when it is not,
/// the memory gets a version that says so ([`unlinked_version`]).
fn write(
    tx: &mut Transaction<'_>,
    id: &str,
    mut record: Record,
    outside: Option<&Outside>,
    old: Option<&Record>,
    label: &str,
    session: Option<&str>,
) -> Result<bool, Stop> {
    let links = match &mut record {
        Record::Active(memory) => &mut memory.links,
        Record::Removed(_, links) => links,
    };
    let targets: Vec<String> = links
        .iter()
        .filter_map(|l| unicode::to_string(&l.target_id))
        .collect();
    let gone = forgotten_of(tx.connection(), targets.iter().map(String::as_str))?;
    let sent = links.len();
    links.retain(|l| unicode::to_string(&l.target_id).is_some_and(|t| !gone.contains(&t)));
    let as_signed = links.len() == sent;

    let label = PyValue::str(label);
    let (corroborations, last_corroborated) = match old {
        Some(old) => corroborated(tx.connection(), id, old.is_removed())?,
        None => ("0".to_owned(), None),
    };
    if let (Record::Active(memory), Some(_)) = (&mut record, old) {
        memory.corroborations.clone_from(&corroborations);
        memory.last_corroborated = last_corroborated;
    }
    match (&record, old.map(Record::is_removed)) {
        (Record::Active(_), Some(true)) => tx.delete_tombstone(id, session)?,
        (Record::Removed(..), Some(false)) => {
            let gone = paired::dict(vec![("id", PyValue::str(id))]);
            tx.mutate("memory_delete", &gone, session)?;
        }
        _ => {}
    }
    match &record {
        Record::Active(memory) => {
            let put = Put {
                provenance: Some(&label),
                session,
                ..Put::default()
            };
            tx.put_memory(memory, put)?;
            // As a restore here does.
            if old.is_some_and(Record::is_removed) {
                let ring = tx.store_mut().ring();
                relink(tx, &ring, Relink::default(), id, session)?;
                tx.name_returned(id, id, session);
            }
        }
        Record::Removed(dead, links) => {
            let links = PyValue::List(links.iter().map(|l| l.dump(false)).collect());
            let args = PutTombstone {
                provenance: Some(&label),
                links: Some(&links),
                corroborations: Some(&PyValue::Int(corroborations)),
                last_corroborated,
                session,
                ..PutTombstone::default()
            };
            tx.put_tombstone(dead, args)?;
        }
    }

    let stands = outside_labels(tx.connection(), Some(id))?.remove(id);
    if stands.as_ref() == outside {
        return Ok(as_signed);
    }
    let strings = |of: Vec<PyStr>| PyValue::List(of.into_iter().map(PyValue::Str).collect());
    let (kind, event) = match outside {
        Some(outside) => (
            "outside_input",
            vec![
                ("door", PyValue::str("sync")),
                ("id", PyValue::str(id)),
                (
                    "owner_lines",
                    strings(outside.owner_lines.iter().cloned().collect()),
                ),
                ("tools", strings(outside.tools.clone())),
            ],
        ),
        None => ("outside_confirmed", vec![("id", PyValue::str(id))]),
    };
    let logged = session.map(unicode::cps);
    tx.append_at(
        &unicode::cps(kind),
        &paired::dict(event),
        logged.as_deref(),
        None,
    )?;
    Ok(as_signed)
}

/// How often `id` was corroborated on this device, and when last.
fn corroborated(
    conn: &Connection,
    id: &str,
    removed: bool,
) -> Result<(String, Option<DateTime>), Stop> {
    let table = if removed { "tombstones" } else { "memories" };
    let sql =
        format!("SELECT CAST(corroborations AS TEXT), last_corroborated FROM {table} WHERE id = ?");
    let (count, last): (String, Option<String>) =
        conn.query_row(&sql, [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let last = last.and_then(|at| DateTime::from_isoformat(&unicode::cps(&at)).ok());
    Ok((count, last))
}

/// Keep `rows`, each with its salt where the store has one.
fn keep_rows(
    tx: &mut Transaction<'_>,
    rows: &Rows,
    salts: &BTreeMap<String, Salt>,
    known: Option<(&Rows, &BTreeMap<String, Salt>)>,
    session: Option<&str>,
) -> Result<(), Stop> {
    for row in rows.rows() {
        let id = &row.version().id;
        let salt = salts.get(id).copied();
        let as_kept = known.is_some_and(|(rows, salts)| {
            rows.history().holds(id) && salts.contains_key(id) == salt.is_some()
        });
        if !as_kept {
            paired::put(tx, "version", &row.row(salt), session)?;
        }
    }
    Ok(())
}

/// `copy` is in the project its memory is in.
fn home_with(
    tx: &mut Transaction<'_>,
    copy: &str,
    memory: &str,
    session: Option<&str>,
) -> Result<(), Stop> {
    let home = |tx: &Transaction<'_>, id: &str| {
        let of = [(unicode::cps("record_id"), PyValue::str(id))];
        super::membership::membership_rows(tx.connection(), "homes", Some(&of), None, &[])
    };
    if !home(tx, copy)?.is_empty() {
        return Ok(());
    }
    for row in home(tx, memory)? {
        let row = with_field(&row, "record_id", PyValue::str(copy));
        paired::put(tx, "home", &row, session)?;
    }
    Ok(())
}

/// List `copy` and the memory it was split off as a conflict, once, while
/// both are in force.
fn list_pair(
    tx: &mut Transaction<'_>,
    memory: &str,
    copy: &str,
    session: Option<&str>,
) -> Result<(), Stop> {
    let (a, b) = (unicode::cps(memory), unicode::cps(copy));
    let pair = pair_id(&a, &b).map_err(|e| refused(e.name()))?;
    let listed = tx
        .connection()
        .prepare_cached("SELECT 1 FROM conflicts WHERE id = ?")?
        .exists([&pair])?;
    if listed {
        return Ok(());
    }
    let summary = |id: &str| paired::summary_of(tx.connection(), id);
    let (Some(summary_a), Some(summary_b)) = (summary(memory)?, summary(copy)?) else {
        return Ok(());
    };
    let conflict = ConflictCandidate {
        id: unicode::cps(&pair),
        summary_a,
        summary_b,
        a_id: a,
        b_id: b,
        similarity: 0.0,
        method: unicode::cps(METHOD),
        detector: unicode::cps(METHOD),
        created: unicode::cps(&tx.wall_now()?.isoformat()),
        status: unicode::cps("pending"),
        verdict_ts: None,
        note: None,
        verdict_hash_a: None,
        verdict_hash_b: None,
    };
    tx.put_conflict(&conflict.to_dict(), session)?;
    Ok(())
}

/// List `id`, new to the store, with the memory it was split off and with
/// the copies split off it. Either may have come first.
fn list_pairs(tx: &mut Transaction<'_>, rows: &Rows, session: Option<&str>) -> Result<(), Stop> {
    let id = rows.history().memory_id().to_owned();
    if let Some(memory) = rows.history().split_from().last() {
        home_with(tx, &id, memory, session)?;
        list_pair(tx, memory, &id, session)?;
    }
    for copy in paired::copies_of(tx.connection(), std::slice::from_ref(&id))? {
        if copy != id && paired::split_from(tx.connection(), &copy)?.last() == Some(&id) {
            home_with(tx, &copy, &id, session)?;
            list_pair(tx, &id, &copy, session)?;
        }
    }
    Ok(())
}

/// `record` under another id.
fn renamed(mut record: Record, id: &str) -> Record {
    match &mut record {
        Record::Active(Memory { fields, .. }) => fields.id = unicode::cps(id),
        Record::Removed(dead, _) => dead.fields.id = unicode::cps(id),
    }
    record
}

/// The memory that had the text of `split`, which lost only now.
fn kept_now(conn: &Connection, split: &Split) -> rusqlite::Result<Option<String>> {
    for lost in split.lost.iter().filter(|lost| !lost.before) {
        for id in &lost.kept_in {
            if is_held(conn, id)? {
                return Ok(Some(id.clone()));
            }
        }
    }
    Ok(None)
}

/// Keep the text that does not stand as a memory of its own.
fn split_off(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    (text, copy): (Whose, &History),
    ours: &Ours,
    theirs: &Theirs,
    session: Option<&str>,
) -> Result<String, Stop> {
    let id = copy.memory_id();
    let mine = text == Whose::Ours;
    let (record, outside, rows, salt) = if mine {
        let said = ours.rows.history().said_by(ours.rows.history().head());
        let salt = ours.salts.get(said).copied();
        (&ours.held.record, &ours.held.outside, &ours.rows, salt)
    } else {
        (
            &theirs.record,
            &theirs.outside,
            &theirs.rows,
            Some(theirs.salt),
        )
    };
    let label = if mine {
        label_of(tx, ours)?
    } else {
        SYNCED.to_owned()
    };
    let record = renamed(record.clone(), id);
    let as_signed = write(tx, id, record, outside.as_ref(), None, &label, session)?;
    let rows = rows.split_off(copy, key).map_err(refused)?;
    let salts = salt
        .filter(|_| as_signed)
        .map(|salt| (copy.head().to_owned(), salt))
        .into_iter()
        .collect();
    keep_rows(tx, &rows, &salts, None, session)?;
    if !as_signed {
        unlinked_version(tx, key, id, session)?;
    }
    Ok(id.to_owned())
}

/// The provenance label the store has for its own side.
fn label_of(tx: &Transaction<'_>, ours: &Ours) -> Result<String, Stop> {
    let table = if ours.held.record.is_removed() {
        "tombstones"
    } else {
        "memories"
    };
    let id = ours.rows.history().memory_id();
    let sql = format!("SELECT provenance FROM {table} WHERE id = ?");
    Ok(tx.connection().query_row(&sql, [id], |r| r.get(0))?)
}

/// What became of `sent`, and the versions that are new here with it. The
/// salt of a text is kept only with the text as it was signed.
fn take(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    key: &DeviceKey,
    sent: &PyValue,
    terms: Terms<'_>,
) -> Result<(Took, BTreeSet<String>), Stop> {
    let session = terms.session;
    let id = text(sent.get("memory_id")).ok_or_else(|| refused("it came without its id"))?;
    let Some(theirs) = read(tx, devices, &id, sent, terms)? else {
        return Ok((Took::Forgotten, BTreeSet::new()));
    };
    let history = theirs.rows.history();
    let mut new: BTreeSet<String> = history.versions().map(|v| v.id.clone()).collect();
    let their_said = history.said_by(history.head()).to_owned();
    let Some(ours) = ours(tx, key, &id, session)? else {
        let (record, outside) = (theirs.record, theirs.outside);
        let as_signed = write(tx, &id, record, outside.as_ref(), None, SYNCED, session)?;
        let salt = as_signed.then_some((their_said, theirs.salt));
        keep_rows(tx, &theirs.rows, &salt.into_iter().collect(), None, session)?;
        if !as_signed {
            unlinked_version(tx, key, &id, session)?;
        }
        list_pairs(tx, &theirs.rows, session)?;
        return Ok((Took::Stored, new));
    };
    new.retain(|version| !ours.rows.history().holds(version));
    // An edit made here got its version just now, so the memory moved on.
    let was = ours.held.kept.as_ref().map(|kept| kept.rows.history());
    let head = ours.rows.history().head();
    if was.is_none_or(|was| was.head() != head) {
        new.insert(head.to_owned());
    }

    let sides = [
        (
            &ours.rows,
            &ours.content,
            &ours.held.record,
            &ours.held.outside,
        ),
        (
            &theirs.rows,
            &theirs.content,
            &theirs.record,
            &theirs.outside,
        ),
    ];
    let mut read = Vec::with_capacity(2);
    for (rows, content, record, outside) in sides {
        read.push(Side {
            history: rows.history(),
            text: digest(tx.connection(), content)?,
            removed: record.is_removed(),
            outside: outside.is_some(),
        });
    }
    let asked = asked(ours.rows.history(), theirs.rows.history());
    let forgotten = forgotten_of(tx.connection(), asked.iter().map(String::as_str))?;
    let merged = merge(&read[0], &read[1], &forgotten).map_err(refused)?;
    let same = json::canonical_payload(&ours.content).ok()
        == json::canonical_payload(&theirs.content).ok();
    let same_head = ours.rows.history() == &merged.history;
    let rows = ours
        .rows
        .settled(&theirs.rows, &merged.history, key)
        .map_err(refused)?;

    // The copy is written from what stands now, so before it is replaced.
    let mut copies = Vec::new();
    if let Some(split) = &merged.split {
        let conn = tx.connection();
        let kept = |id: &str| Ok::<_, Stop>(is_held(conn, id)? || is_forgotten(conn, id)?);
        for copy in split.copies(kept)? {
            let of = (split.text, &copy);
            copies.push(split_off(tx, key, of, &ours, &theirs, session)?);
        }
        if copies.is_empty() {
            copies.extend(kept_now(tx.connection(), split)?);
        }
    }
    let mut as_signed = true;
    if merged.text == Whose::Theirs && !same {
        let old = &ours.held.record;
        let taken = with_local(theirs.record.clone(), old);
        as_signed = write(
            tx,
            &id,
            taken,
            theirs.outside.as_ref(),
            Some(old),
            SYNCED,
            session,
        )?;
    }
    // Their salt is of no use where their text does not stand, and this
    // store may have erased it with a text it was to forget.
    let mut salts = ours.salts.clone();
    if !as_signed {
        salts.remove(&their_said);
    } else if merged.text == Whose::Theirs {
        salts.entry(their_said).or_insert(theirs.salt);
    }
    keep_rows(tx, &rows, &salts, Some((&ours.rows, &ours.salts)), session)?;
    if !as_signed {
        unlinked_version(tx, key, &id, session)?;
    }
    for copy in &copies {
        home_with(tx, copy, &id, session)?;
        list_pair(tx, &id, copy, session)?;
    }
    let settled = merged.history.head() != ours.rows.history().head()
        && merged.history.head() != theirs.rows.history().head();
    let took = if settled || !copies.is_empty() {
        Took::Settled { copies }
    } else if same_head || merged.text == Whose::Ours {
        Took::Known
    } else {
        Took::Stored
    };
    Ok((took, new))
}

/// Forget `new`, each with its row as it was signed: all in one pass over
/// the log, or one by one when one of them cannot be. A memory with a field
/// of a newer build is named in `refused` and left as it was, its forget
/// not kept either, so it is asked for again. It holds up no other.
fn forget_each(
    tx: &mut Transaction<'_>,
    new: &[Forget],
    refused: &mut Vec<String>,
    session: Option<&str>,
) -> Result<Vec<String>, RecordWriteError> {
    if new.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = new.iter().map(|f| f.memory_id().to_owned()).collect();
    let done = tx.scope(|tx| {
        for forget in new {
            paired::put(tx, "forget", &forget.row(), session)?;
        }
        forget_again(tx, &ids, session)
    });
    match done {
        Ok(done) => Ok(done.ids),
        Err(e) if !is_newer(&e) => Err(e),
        Err(_) if new.len() == 1 => {
            refused.push(format!("{}: {NEWER}", ids[0]));
            Ok(Vec::new())
        }
        Err(_) => {
            let mut done = Vec::new();
            for one in new {
                done.extend(forget_each(
                    tx,
                    std::slice::from_ref(one),
                    refused,
                    session,
                )?);
            }
            Ok(done)
        }
    }
}

impl WritableStore {
    /// Is nothing left in the store's files of what it forgot? Asked after
    /// every exchange, and not only after one that forgot something: the
    /// last could have been stopped before it got here, or by a reader of
    /// the old pages.
    pub(super) fn clear_forgotten(&mut self) -> Result<bool, RecordWriteError> {
        let any = self
            .connection()
            .prepare_cached("SELECT 1 FROM forgets LIMIT 1")?
            .exists([])?;
        Ok(!any || self.clear_residue().cleared())
    }

    /// Forget what another device forgot, each `sent` as
    /// [`super::given::forgets`] gives it. The store erases what it has of
    /// each, records one it never had, and keeps the row as it was signed.
    pub fn take_forgets(
        &mut self,
        provider: &mut dyn Provider,
        sent: &[PyValue],
        terms: Terms<'_>,
    ) -> Result<(Forgotten, Committed), RecordWriteError> {
        let mut done = Forgotten::default();
        let mut tx = self.begin(provider)?;
        let devices = paired_with(&tx, terms.from)?;
        let mut new: BTreeMap<String, Forget> = BTreeMap::new();
        for row in sent {
            match Forget::read(&devices, row) {
                Ok(forget) => {
                    let id = forget.memory_id();
                    if !is_forgotten(tx.connection(), id)? {
                        new.entry(id.to_owned()).or_insert(forget);
                    }
                }
                Err(why) => done.refused.push(why.to_string()),
            }
        }
        let new: Vec<Forget> = new.into_values().collect();
        done.ids = forget_each(&mut tx, &new, &mut done.refused, terms.session)?;
        let committed = tx.commit()?;
        done.cleared = self.clear_forgotten()?;
        Ok((done, committed))
    }

    /// Take the memories another device sent, each as
    /// [`super::given::memory`] gives it, in one transaction. One that is
    /// refused leaves nothing behind.
    pub fn take_memories(
        &mut self,
        provider: &mut dyn Provider,
        sent: &[PyValue],
        terms: Terms<'_>,
    ) -> Result<(Received, Committed), RecordWriteError> {
        let mut tx = self.begin(provider)?;
        let devices = paired_with(&tx, terms.from)?;
        let key = paired::device_key(&mut tx)?;
        let mut memories = Vec::with_capacity(sent.len());
        let mut gone = Vec::new();
        for one in sent {
            let done = tx.scope(|tx| take(tx, &devices, &key, one, terms));
            let (done, versions) = match done {
                Ok(done) => done,
                Err(Stop::Refused(why)) => (Took::Refused(why), BTreeSet::new()),
                Err(Stop::Failed(e)) => return Err(e),
            };
            if !versions.is_empty() || matches!(done, Took::Stored | Took::Settled { .. }) {
                let id = text(one.get("memory_id")).unwrap_or_default();
                gone.extend(moved_on(tx.connection(), &id, &versions)?);
            }
            memories.push(done);
        }
        gone.sort();
        gone.dedup();
        erase(&mut tx, &gone, terms.session)?;
        let committed = tx.commit()?;
        let cleared = self.clear_forgotten()?;
        Ok((Received { memories, cleared }, committed))
    }
}
