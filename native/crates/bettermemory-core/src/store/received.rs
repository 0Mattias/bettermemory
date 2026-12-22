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
use super::forget::forget_again;
use super::given::{held, Held};
use super::open::WritableStore;
use super::paired;
use super::tracked::{next, outside_labels, version_rows};
use super::tx::{Committed, Transaction};
use super::write::WriteError;
use super::writers::{Put, PutTombstone, RecordWriteError, Relink};
use crate::conflicts::{pair_id, ConflictCandidate};
use crate::control_tokens::find_control_tokens;
use crate::credentials::spans::find_credential_markers;
use crate::handler_checks::{utf8_len, validate_content_size, validate_scope_count};
use crate::json;
use crate::models_text::snippet_for;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::sync::content::{self, Outside, Record};
use crate::sync::device::DeviceKey;
use crate::sync::devices::Devices;
use crate::sync::merge::{merge, taken, Side, Split, Taken, Whose};
use crate::sync::rows::{apart, Forget, Row, Rows, Salt};
use crate::unicode;

/// `SYNCED`: a memory's label when its text came from another device.
const SYNCED: &str = "synced";

/// How a conflict that sync found is named in the queue.
const METHOD: &str = "sync";

/// What a memory that arrives may be, as `[behavior]` sets it for one that
/// is written here. Zero is no limit.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_content_bytes: i64,
    pub max_scopes: i64,
}

/// What became of a memory another device sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Took {
    /// The store had it.
    Known,
    /// It is new here, or newer than the one that was.
    Stored,
    /// Both had changed it. `copy` is the memory that keeps the text that
    /// does not stand; None when nothing was lost.
    Settled { copy: Option<String> },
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
    /// Is nothing left of them in the store's files? False while another
    /// connection keeps the freed pages; the next forget clears them.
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

impl From<RecordWriteError> for Stop {
    /// A record this store's writers refuse is refused. The disk and the
    /// store failing are not about the record.
    fn from(e: RecordWriteError) -> Self {
        match e {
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

/// Those of `ids` the store has a signed forget for. Pairing signed every
/// forget made before it, so this is all of them.
fn forgotten_of<'a>(
    conn: &Connection,
    ids: impl IntoIterator<Item = &'a str>,
) -> rusqlite::Result<BTreeSet<String>> {
    let mut statement = conn.prepare_cached("SELECT 1 FROM forgets WHERE memory_id = ?")?;
    let mut out = BTreeSet::new();
    for id in ids {
        if statement.exists([id])? {
            out.insert(id.to_owned());
        }
    }
    Ok(out)
}

fn paired_with(tx: &Transaction<'_>) -> Result<Devices, RecordWriteError> {
    paired::devices(tx.connection())?.ok_or_else(|| {
        paired::raised(
            "RuntimeError",
            "this store is not paired with another device",
        )
    })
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
fn check_arrival(record: &Record, limits: Limits) -> Result<(), Stop> {
    let fields = record.fields();
    let body = &fields.body;
    let of = |e: crate::handler_checks::CheckError| {
        refused(unicode::to_string(e.message()).unwrap_or_else(|| "its text is not valid".into()))
    };
    validate_scope_count(fields.scopes.len(), limits.max_scopes).map_err(of)?;
    validate_content_size(body, limits.max_content_bytes, &unicode::cps("content")).map_err(of)?;
    let links = match record {
        Record::Active(memory) => &memory.links,
        Record::Removed(_, links) => links,
    };
    let mut others: Vec<&PyStr> = links.iter().filter_map(|l| l.note.as_ref()).collect();
    others.extend(fields.scopes.iter().chain(&fields.claims));
    if let Record::Removed(dead, _) = record {
        others.push(&dead.removed_reason);
    }
    if let Some(actor) = &fields.actor {
        others.extend(actor.client.iter().chain(&actor.model));
    }
    let mut size = 0;
    for other in &others {
        size += utf8_len(other).map_err(of)?;
    }
    if limits.max_content_bytes > 0 && size as u64 > limits.max_content_bytes as u64 {
        return Err(refused(format!(
            "its links, scopes and claims are too long: {size} bytes"
        )));
    }
    for part in others.into_iter().chain([body]) {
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

/// Read `sent`, down to what a forget leaves of it: None when that is
/// nothing.
fn read(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    id: &str,
    sent: &PyValue,
    limits: Limits,
    session: Option<&str>,
) -> Result<Option<Theirs>, Stop> {
    let Some(PyValue::List(versions)) = sent.get("versions") else {
        return Err(refused("it came without its versions"));
    };
    let rows = versions
        .iter()
        .map(|row| Row::read(devices, row))
        .collect::<Result<Vec<_>, _>>()
        .map_err(refused)?;
    let rows = Rows::of(id, rows).map_err(refused)?;
    let history = rows.history();
    let asked = history
        .texts()
        .chain(history.split_from().iter().map(String::as_str))
        .chain([id]);
    let forgotten = forgotten_of(tx.connection(), asked)?;
    match taken(history, &forgotten) {
        Taken::Nothing => {}
        Taken::Memory => {
            // A copy this store had not heard of goes with its memory, and
            // the other devices hear of it from here.
            if !forgotten.contains(id) {
                tx.forget_missing_ok(&[id.to_owned()], Relink::default(), session)?;
            }
            return Ok(None);
        }
        Taken::Text => return Ok(None),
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
    check_arrival(&record, limits)?;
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

/// What two sides compare: the text apart from its state.
fn digest(content: &PyValue) -> Result<[u8; 32], Stop> {
    let (text, _) = apart(content);
    let text = json::canonical_payload(&text).map_err(|_| refused("its text is not JSON"))?;
    Ok(Sha256::digest(text.as_bytes()).into())
}

/// `new` with what this device alone knows of the memory it replaces. The
/// checks against this device's files stay only with the text and the
/// claims they were made for.
fn with_local(mut new: Record, old: &Record) -> Record {
    let was = old.fields();
    let fields = match &mut new {
        Record::Active(memory) => {
            if let Record::Active(old) = old {
                memory.corroborations.clone_from(&old.corroborations);
                memory.last_corroborated = old.last_corroborated;
            }
            &mut memory.fields
        }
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
/// quote it. That is an edit, which gets its version at the next exchange.
fn write(
    tx: &mut Transaction<'_>,
    id: &str,
    mut record: Record,
    outside: Option<&Outside>,
    old: Option<&Record>,
    label: &str,
    session: Option<&str>,
) -> Result<(), Stop> {
    let links = match &mut record {
        Record::Active(memory) => &mut memory.links,
        Record::Removed(_, links) => links,
    };
    let targets: Vec<String> = links
        .iter()
        .filter_map(|l| unicode::to_string(&l.target_id))
        .collect();
    let gone = forgotten_of(tx.connection(), targets.iter().map(String::as_str))?;
    links.retain(|l| unicode::to_string(&l.target_id).is_some_and(|t| !gone.contains(&t)));

    let label = PyValue::str(label);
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
        }
        Record::Removed(dead, links) => {
            let links = PyValue::List(links.iter().map(|l| l.dump(false)).collect());
            let args = PutTombstone {
                provenance: Some(&label),
                links: Some(&links),
                session,
                ..PutTombstone::default()
            };
            tx.put_tombstone(dead, args)?;
        }
    }

    let stands = outside_labels(tx.connection(), Some(id))?.remove(id);
    if stands.as_ref() == outside {
        return Ok(());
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
    Ok(())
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

fn is_active(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT 1 FROM memories WHERE id = ?")?
        .exists([id])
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
        let row = crate::erasure::with_field(&row, "record_id", PyValue::str(copy));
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
    if !is_active(tx.connection(), memory)? || !is_active(tx.connection(), copy)? {
        return Ok(());
    }
    let (a, b) = (unicode::cps(memory), unicode::cps(copy));
    let pair = pair_id(&a, &b).map_err(|e| refused(e.name()))?;
    let listed = tx
        .connection()
        .prepare_cached("SELECT 1 FROM conflicts WHERE id = ?")?
        .exists([&pair])?;
    if listed {
        return Ok(());
    }
    let summary = |tx: &Transaction<'_>, id: &str| -> Result<PyStr, Stop> {
        let memory = super::record_reads::get_memory(tx.connection(), id)
            .map_err(|e| Stop::Failed(super::tracked::read_failed(&e)))?;
        Ok(snippet_for(
            &memory.fields.body,
            crate::conflicts::SUMMARY_CHARS,
        ))
    };
    let conflict = ConflictCandidate {
        id: unicode::cps(&pair),
        summary_a: summary(tx, memory)?,
        summary_b: summary(tx, copy)?,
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

/// Keep the text that does not stand as a memory of its own, unless the
/// store has that memory from another device already.
fn split_off(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    split: &Split,
    ours: &Ours,
    theirs: &Theirs,
    session: Option<&str>,
) -> Result<String, Stop> {
    let id = split.history.memory_id();
    if held(tx.connection(), id)?.is_some() {
        return Ok(id.to_owned());
    }
    let mine = split.text == Whose::Ours;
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
    let copy = renamed(record.clone(), id);
    write(tx, id, copy, outside.as_ref(), None, &label, session)?;
    let rows = rows.split_off(&split.history, key).map_err(refused)?;
    let salts = salt
        .map(|salt| (split.history.head().to_owned(), salt))
        .into_iter()
        .collect();
    keep_rows(tx, &rows, &salts, None, session)?;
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

fn take(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    key: &DeviceKey,
    sent: &PyValue,
    limits: Limits,
    session: Option<&str>,
) -> Result<Took, Stop> {
    let id = text(sent.get("memory_id")).ok_or_else(|| refused("it came without its id"))?;
    let Some(theirs) = read(tx, devices, &id, sent, limits, session)? else {
        return Ok(Took::Forgotten);
    };
    let history = theirs.rows.history();
    let their_said = history.said_by(history.head()).to_owned();
    let Some(ours) = ours(tx, key, &id, session)? else {
        let (record, outside) = (theirs.record, theirs.outside);
        write(tx, &id, record, outside.as_ref(), None, SYNCED, session)?;
        let salts = [(their_said, theirs.salt)].into();
        keep_rows(tx, &theirs.rows, &salts, None, session)?;
        list_pairs(tx, &theirs.rows, session)?;
        return Ok(Took::Stored);
    };

    let sides = [
        (&ours.rows, &ours.content, ours.held.record.is_removed()),
        (&theirs.rows, &theirs.content, theirs.record.is_removed()),
    ];
    let mut read = Vec::with_capacity(2);
    for (rows, content, removed) in sides {
        read.push(Side {
            history: rows.history(),
            text: digest(content)?,
            removed,
        });
    }
    let merged = merge(&read[0], &read[1]).map_err(refused)?;
    let same = json::canonical_payload(&ours.content).ok()
        == json::canonical_payload(&theirs.content).ok();
    let same_head = ours.rows.history() == &merged.history;
    let rows = ours
        .rows
        .settled(&theirs.rows, &merged.history, key)
        .map_err(refused)?;

    // The copy is written from what stands now, so before it is replaced.
    let copy = match &merged.split {
        Some(split) => Some(split_off(tx, key, split, &ours, &theirs, session)?),
        None => None,
    };
    if merged.text == Whose::Theirs && !same {
        let old = &ours.held.record;
        let new = with_local(theirs.record.clone(), old);
        write(
            tx,
            &id,
            new,
            theirs.outside.as_ref(),
            Some(old),
            SYNCED,
            session,
        )?;
    }
    let mut salts = ours.salts.clone();
    salts.entry(their_said).or_insert(theirs.salt);
    keep_rows(tx, &rows, &salts, Some((&ours.rows, &ours.salts)), session)?;
    if let Some(copy) = &copy {
        home_with(tx, copy, &id, session)?;
        list_pair(tx, &id, copy, session)?;
    }
    let settled = merged.history.head() != ours.rows.history().head()
        && merged.history.head() != theirs.rows.history().head();
    Ok(if settled {
        Took::Settled { copy }
    } else if same_head || merged.text == Whose::Ours {
        Took::Known
    } else {
        Took::Stored
    })
}

/// Erase what `touched` shows of texts that are forgotten. A text this
/// device had as the memory, and that a new one has replaced, can be the
/// text of a copy that was forgotten elsewhere: only the versions that came
/// with the new one say so. So can a copy that came with them, which then
/// is forgotten in its own name. True when there was any.
fn scrub(
    tx: &mut Transaction<'_>,
    touched: &BTreeSet<String>,
    session: Option<&str>,
) -> Result<bool, RecordWriteError> {
    let mut gone = BTreeSet::new();
    for id in touched {
        let mut related = paired::split_from(tx.connection(), id)?;
        related.push(id.clone());
        for one in paired::copies_of(tx.connection(), &related)? {
            for row in version_rows(tx.connection(), Some(&one))?
                .values()
                .flatten()
            {
                let version = text(row.get("id")).unwrap_or_default();
                gone.extend(forgotten_of(tx.connection(), [version.as_str()])?);
            }
        }
    }
    let gone: Vec<String> = gone.into_iter().collect();
    if gone.is_empty() {
        return Ok(false);
    }
    forget_again(tx, &gone, session)?;
    Ok(true)
}

impl WritableStore {
    /// Forget what another device forgot, each `sent` as
    /// [`super::given::forgets`] gives it. The store erases what it has of
    /// each, records one it never had, and keeps the row as it was signed.
    pub fn take_forgets(
        &mut self,
        provider: &mut dyn Provider,
        sent: &[PyValue],
        session: Option<&str>,
    ) -> Result<(Forgotten, Committed), RecordWriteError> {
        let mut done = Forgotten::default();
        let mut tx = self.begin(provider)?;
        let devices = paired_with(&tx)?;
        let mut read = BTreeMap::new();
        for row in sent {
            match Forget::read(&devices, row) {
                Ok(forget) => {
                    read.entry(forget.memory_id().to_owned()).or_insert(forget);
                }
                Err(why) => done.refused.push(why.to_string()),
            }
        }
        let ids: Vec<String> = read.keys().cloned().collect();
        done.ids = tx.forget_missing_ok(&ids, Relink::default(), session)?.ids;
        for forget in done.ids.iter().filter_map(|id| read.get(id)) {
            paired::put(&mut tx, "forget", &forget.row(), session)?;
        }
        let committed = tx.commit()?;
        done.cleared = done.ids.is_empty() || self.clear_residue().cleared();
        Ok((done, committed))
    }

    /// Take the memories another device sent, each as
    /// [`super::given::memory`] gives it, in one transaction. One that is
    /// refused leaves nothing behind.
    pub fn take_memories(
        &mut self,
        provider: &mut dyn Provider,
        sent: &[PyValue],
        limits: Limits,
        session: Option<&str>,
    ) -> Result<(Received, Committed), RecordWriteError> {
        let mut tx = self.begin(provider)?;
        let devices = paired_with(&tx)?;
        let key = paired::device_key(&mut tx)?;
        let mut memories = Vec::with_capacity(sent.len());
        let mut touched = BTreeSet::new();
        let mut erased = false;
        for one in sent {
            let done = tx.scope(|tx| take(tx, &devices, &key, one, limits, session));
            let done = match done {
                Ok(done) => done,
                Err(Stop::Refused(why)) => Took::Refused(why),
                Err(Stop::Failed(e)) => return Err(e),
            };
            match &done {
                Took::Stored | Took::Settled { .. } => touched.extend(text(one.get("memory_id"))),
                Took::Forgotten => erased = true,
                Took::Known | Took::Refused(_) => {}
            }
            memories.push(done);
        }
        erased |= scrub(&mut tx, &touched, session)?;
        let committed = tx.commit()?;
        let cleared = !erased || self.clear_residue().cleared();
        Ok((Received { memories, cleared }, committed))
    }
}
