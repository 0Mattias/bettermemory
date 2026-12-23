//! The versions a paired store keeps of its memories.
//!
//! A write does not make a version. An exchange does, before it says what
//! this store holds ([`WritableStore::track_versions`]): each memory whose
//! text is not the one its last version was signed for gets a new one. So
//! edits between two exchanges are one version, a text that was replaced
//! in between never leaves the device, and the writes of a build that
//! knows nothing of versions are tracked like any other.
//!
//! What counts as text is [`content::of`], which leaves out what is about
//! this device alone: a check of a memory against this device's files is no
//! edit.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension};

use super::brake::Losses;
use super::create::Provider;
use super::event_reads::all_of_kinds;
use super::fold::unknown_record_fields;
use super::forget::forget_left;
use super::given::held_with;
use super::keys::load_key_ring;
use super::open::WritableStore;
use super::paired::{self, id_list, raised};
use super::provenance::{ConnSource, Provenance};
use super::record_reads::{load_all, ReadError};
use super::tombstone_reads::{iter_tombstones, tombstone_links};
use super::tx::{Committed, Transaction};
use super::write::WriteError;
use super::writers::{provenance_failed, RecordWriteError};
use super::SqlValue;
use crate::json;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{Memory, MemoryLink, Tombstone};
use crate::sync::content::{self, Outside, Record};
use crate::sync::device::DeviceKey;
use crate::sync::history::{edit_id, History};
use crate::sync::rows::{Row, Rows, Salt};
use crate::sync::words::Words;
use crate::unicode;

const LABEL: &str = "outside_input";
const CONFIRMED: &str = "outside_confirmed";

/// What [`WritableStore::track_versions`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tracked {
    /// The memories that got a version.
    pub versioned: Vec<String>,
    /// Those that cannot be sent, and why. The others are not held up.
    pub kept_here: Vec<(String, String)>,
    /// Was a forgotten text erased that one of them stood at until now?
    pub erased: bool,
    /// The version each memory stands at now, as [`super::given::heads`]
    /// reads it.
    pub heads: BTreeMap<String, String>,
}

/// The signed versions of a memory, and the salts of the texts the store
/// still has.
#[derive(Clone, Debug)]
pub(super) struct Kept {
    pub rows: Rows,
    pub salts: BTreeMap<String, Salt>,
}

impl Kept {
    /// The salt of the text the memory stands at.
    pub fn salt(&self) -> Option<Salt> {
        let history = self.rows.history();
        self.salts.get(history.said_by(history.head())).copied()
    }
}

/// The version rows of the store, by memory: all, or those of `only`.
pub(super) fn version_rows(
    conn: &Connection,
    only: Option<&str>,
) -> rusqlite::Result<BTreeMap<String, Vec<PyValue>>> {
    // Two statements: SQLite reads every version for a condition that may
    // name no memory, even when it names one.
    let named = if only.is_some() {
        "WHERE memory_id = ? "
    } else {
        ""
    };
    let mut statement = conn.prepare_cached(&format!(
        "SELECT memory_id, id, parents_json, split_from_json, device, commitment, salt, \
         signature FROM versions {named}ORDER BY memory_id, id"
    ))?;
    let mut rows = statement.query(rusqlite::params_from_iter(only))?;
    let mut out: BTreeMap<String, Vec<PyValue>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let text = |i: usize| row.get::<_, String>(i);
        let or_none = |i: usize| {
            row.get::<_, Option<String>>(i)
                .map(|v| v.map_or(PyValue::None, |v| PyValue::str(&v)))
        };
        let ids = |i: usize| {
            text(i).map(|t| PyValue::List(id_list(&t).iter().map(|id| PyValue::str(id)).collect()))
        };
        let memory_id = text(0)?;
        let row = paired::dict(vec![
            ("memory_id", PyValue::str(&memory_id)),
            ("id", PyValue::str(&text(1)?)),
            ("parents_json", ids(2)?),
            ("split_from_json", ids(3)?),
            ("device", PyValue::str(&text(4)?)),
            ("commitment", or_none(5)?),
            ("salt", or_none(6)?),
            ("signature", PyValue::str(&text(7)?)),
        ]);
        out.entry(memory_id).or_default().push(row);
    }
    Ok(out)
}

/// `rows` as the signed versions of `memory_id`, or what is wrong with them.
pub(super) fn kept(memory_id: &str, rows: &[PyValue]) -> Result<Kept, String> {
    let mut salts = BTreeMap::new();
    let mut read = Vec::with_capacity(rows.len());
    for row in rows {
        let (row, salt) = Row::stored(row).ok_or("a version kept of it cannot be read")?;
        if let Some(salt) = salt {
            salts.insert(row.version().id.clone(), salt);
        }
        read.push(row);
    }
    let rows = Rows::of(memory_id, read).map_err(|e| e.to_string())?;
    Ok(Kept { rows, salts })
}

/// By memory.
pub(super) type Labels = BTreeMap<String, Outside>;

/// The outside-input labels that stand (`outside_input.fold`): of `only`,
/// or of every memory that has one.
pub(super) fn outside_labels(
    conn: &Connection,
    only: Option<&str>,
) -> Result<Labels, RecordWriteError> {
    let naming = only.map(unicode::cps);
    let read = all_of_kinds(
        conn,
        &[unicode::cps(LABEL), unicode::cps(CONFIRMED)],
        naming.as_deref(),
    );
    if let Some(e) = read.error {
        return Err(raised(
            "ValueError",
            &format!("the outside-input labels: {}", e.class()),
        ));
    }
    let strings = |value: Option<&PyValue>| -> Vec<PyStr> {
        let Some(PyValue::List(items)) = value else {
            return Vec::new();
        };
        let of = items.iter().filter_map(|item| match item {
            PyValue::Str(s) => Some(s.clone()),
            _ => None,
        });
        of.collect()
    };
    let mut out = BTreeMap::new();
    for event in read.items {
        let Some(PyValue::Str(id)) = event.get("id") else {
            continue;
        };
        let Some(id) = unicode::to_string(id).filter(|id| only.is_none_or(|o| o == id)) else {
            continue;
        };
        if event.get("kind") == Some(&PyValue::str(LABEL)) {
            let label = Outside {
                tools: strings(event.get("tools")),
                owner_lines: strings(event.get("owner_lines")).into_iter().collect(),
            };
            out.insert(id, label);
        } else {
            out.remove(&id);
        }
    }
    Ok(out)
}

/// Is `e` that a newer build wrote the record, with fields this one would
/// drop?
pub(super) fn is_newer(e: &RecordWriteError) -> bool {
    matches!(
        e,
        RecordWriteError::Write(WriteError::Refused {
            class: "UnknownFieldsError",
            ..
        })
    )
}

/// A row that cannot be read as a memory is one memory's fault. That SQLite
/// cannot read it is the store's.
pub(super) fn read_failed(e: &ReadError) -> RecordWriteError {
    let class = match e {
        ReadError::Sqlite(_) | ReadError::Undecodable | ReadError::Bind { .. } => {
            "OperationalError"
        }
        _ => "ValueError",
    };
    raised(class, &format!("a memory to sync: {}", e.class()))
}

/// Every memory of the store, active and removed.
fn records(conn: &Connection) -> Result<Vec<Record>, RecordWriteError> {
    let mut out: Vec<Record> = load_all(conn)
        .map_err(|e| read_failed(&e))?
        .into_iter()
        .map(Record::Active)
        .collect();
    for dead in iter_tombstones(conn).map_err(|e| read_failed(&e))? {
        let id = unicode::to_string(&dead.fields.id).unwrap_or_default();
        let links = tombstone_links(conn, &id).map_err(|e| read_failed(&e))?;
        out.push(Record::Removed(dead, links));
    }
    Ok(out)
}

/// The version `content` is to have after `held`, with its salt, signed
/// here; None when `held` already stands at it.
pub(super) fn next(
    key: &DeviceKey,
    memory_id: &str,
    held: Option<&Kept>,
    content: &PyValue,
) -> Result<Option<(Row, Salt)>, String> {
    if held.is_some_and(|h| h.salt().is_some_and(|salt| h.rows.is_text(salt, content))) {
        return Ok(None);
    }
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let id = edit_id(random);
    let history = match held {
        Some(held) => held.rows.history().edited(&id),
        None => History::started(memory_id, &id),
    }
    .map_err(|e| e.to_string())?;
    let version = history
        .versions()
        .find(|v| v.id == id)
        .cloned()
        .ok_or("no version was made")?;
    // A removal or a restore keeps the salt, which shows that the text is
    // the same.
    let restated = held.and_then(|h| h.salt().filter(|salt| h.rows.is_restated(*salt, content)));
    let salt = match restated {
        Some(salt) => salt,
        None => Salt::draw().map_err(|e| e.to_string())?,
    };
    let commitment = salt
        .commit(content)
        .ok_or("its text is not valid Unicode")?;
    let row = Row::signed(key, memory_id, version, Some(commitment)).map_err(|e| e.to_string())?;
    Ok(Some((row, salt)))
}

/// The memory `id` as it stands, its content, and its versions; None while
/// it has none, or where they make no history. `labels` as in [`held_with`].
fn as_it_stands(
    tx: &Transaction<'_>,
    id: &str,
    labels: Option<&Labels>,
) -> Result<Option<(Record, PyValue, Kept)>, RecordWriteError> {
    let Some(Ok(held)) = held_with(tx.connection(), id, labels)? else {
        return Ok(None);
    };
    let content = content::of(&held.record, held.outside.as_ref());
    let record = held.record;
    Ok(held.kept.map(|kept| (record, content, kept)))
}

/// Why a memory that was changed around the store is not sent.
pub(super) const ALTERED: &str =
    "it was changed in the store's file and not by bettermemory; an edit of it here makes it \
     this device's own again";

/// Those of `records` that do not say what the log row says that they stand
/// on, or that stand on none. Whoever can write the file can change one so.
/// A version would sign that as an edit made here, and every other device
/// would take it.
fn altered(
    tx: &mut Transaction<'_>,
    records: &[&Record],
) -> Result<BTreeSet<String>, RecordWriteError> {
    let mut out = BTreeSet::new();
    if records.is_empty() {
        return Ok(out);
    }
    let keys_dir = tx.store_mut().keys_dir().to_owned();
    let store_id = tx.store_mut().store_id().to_owned();
    let ring = load_key_ring(&keys_dir, &store_id)
        .map_err(|e| raised("ValueError", &format!("the key ring: {e:?}")))?;
    let conn = tx.connection();
    let source = ConnSource(conn);
    let reader = Provenance::new(&source, &ring, true, true).map_err(provenance_failed)?;
    for record in records {
        let id = unicode::to_string(&record.fields().id).unwrap_or_default();
        if logged(conn, &reader, &id, record)?.as_ref() != Some(&content::of(record, None)) {
            out.insert(id);
        }
    }
    Ok(out)
}

/// The content the log has for the memory `id`, in the row that `record`
/// stands on.
fn logged(
    conn: &Connection,
    reader: &Provenance<'_>,
    id: &str,
    record: &Record,
) -> Result<Option<PyValue>, RecordWriteError> {
    let (table, kind) = match record {
        Record::Active(_) => ("memories", "memory_put"),
        Record::Removed(..) => ("tombstones", "tombstone_put"),
    };
    let mac: Option<String> = conn
        .prepare_cached(&format!("SELECT log_mac FROM {table} WHERE id = ?"))?
        .query_row([id], |row| row.get(0))
        .optional()?
        .flatten();
    let Some(mac) = mac else { return Ok(None) };
    let is_ours = reader.pointer_verified(id, kind, &SqlValue::Text(mac.clone()));
    if is_ours.map_err(provenance_failed)? != Some(true) {
        return Ok(None);
    }
    let payload: Option<String> = conn
        .prepare_cached("SELECT payload FROM log WHERE mac = ? AND kind = ?")?
        .query_row([mac.as_str(), kind], |row| row.get(0))
        .optional()?;
    let payload = payload.and_then(|text| json::loads(&unicode::cps(&text)).ok());
    let Some(payload) = payload else {
        return Ok(None);
    };
    let record = match record {
        Record::Active(_) => payload
            .get("memory")
            .and_then(|memory| Memory::from_payload(memory).ok())
            .map(Record::Active),
        Record::Removed(..) => {
            let links = match payload.get("links") {
                Some(PyValue::List(links)) => links.as_slice(),
                _ => &[],
            };
            let links: Option<Vec<MemoryLink>> = links
                .iter()
                .map(|link| MemoryLink::from_value(link).ok())
                .collect();
            payload
                .get("tombstone")
                .and_then(|dead| Tombstone::from_payload(dead).ok())
                .zip(links)
                .map(|(dead, links)| Record::Removed(dead, links))
        }
    };
    Ok(record.map(|record| content::of(&record, None)))
}

/// Is `record` one of those that are [`altered`]?
pub(super) fn is_altered(
    tx: &mut Transaction<'_>,
    record: &Record,
) -> Result<bool, RecordWriteError> {
    Ok(!altered(tx, &[record])?.is_empty())
}

/// Give the memory `id` a version if it changed since its last one. Not where
/// it was changed around the store: whoever takes a link out of it puts it
/// again as the log has it.
pub(super) fn version_now(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    id: &str,
    labels: Option<&Labels>,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let Some((record, content, kept)) = as_it_stands(tx, id, labels)? else {
        return Ok(());
    };
    let made = next(key, id, Some(&kept), &content).map_err(|e| raised("ValueError", &e))?;
    if let Some((row, salt)) = made {
        if is_altered(tx, &record)? {
            return Ok(());
        }
        paired::put(tx, "version", &row.row(Some(salt)), session)?;
    }
    Ok(())
}

/// Give the memory `id`, whose links to a forgotten memory were just taken
/// out, the version that says so ([`Row::unlinked`]).
pub(super) fn unlinked_version(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    id: &str,
    labels: Option<&Labels>,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let Some((_, content, kept)) = as_it_stands(tx, id, labels)? else {
        return Ok(());
    };
    let failed = |e: String| raised("ValueError", &e);
    let salt = Salt::draw().map_err(|e| failed(e.to_string()))?;
    let row = kept
        .rows
        .unlinked(key, salt, &content)
        .map_err(|e| failed(e.to_string()))?;
    paired::put(tx, "version", &row.row(Some(salt)), session)
}

/// The forgotten texts to erase under the memory `id`, which it was at and
/// has moved on from: those whose salt the store still keeps, and those
/// among the versions that are `new` here. A device can have had such a
/// text under a version of its own, which only the ones that came say, and
/// one can have been forgotten under the id of another edit that said the
/// same words ([`Words::all_alike`]).
pub(super) fn moved_on(
    conn: &Connection,
    id: &str,
    new: &BTreeSet<String>,
) -> rusqlite::Result<Vec<String>> {
    let Some(kept) = paired::versions_kept(conn, id)? else {
        return Ok(Vec::new());
    };
    let history = kept.rows.history();
    let words = Words::of(&[history]);
    let stands = words.all_alike([history.head()]);
    let moved = words.all_alike(kept.salts.keys().chain(new).map(String::as_str));
    let gone = paired::forgotten_of(conn, moved.difference(&stands).copied())?;
    Ok(gone.into_iter().collect())
}

/// Give each memory that changed since its last version a new one.
pub(super) fn track(
    tx: &mut Transaction<'_>,
    session: Option<&str>,
) -> Result<Tracked, RecordWriteError> {
    let mut done = Tracked::default();
    if paired::devices(tx.connection())?.is_none() {
        return Ok(done);
    }
    let key = paired::device_key(tx)?;
    let labels = outside_labels(tx.connection(), None)?;
    let held = version_rows(tx.connection(), None)?;
    let records = records(tx.connection())?;
    let mut new = Vec::new();
    for record in &records {
        let id = unicode::to_string(&record.fields().id).unwrap_or_default();
        let content = content::of(record, labels.get(&id));
        let held = held.get(&id).map(|rows| kept(&id, rows)).transpose();
        if let Ok(Some(held)) = &held {
            let head = held.rows.history().head().to_owned();
            done.heads.insert(id.clone(), head);
        }
        let made = held.and_then(|held| next(&key, &id, held.as_ref(), &content));
        let (row, salt) = match made {
            Ok(None) => continue,
            Ok(Some(made)) => made,
            Err(why) => {
                done.kept_here.push((id, why));
                continue;
            }
        };
        let unknown = unknown_record_fields(tx.connection(), &PyValue::str(&id))?;
        if !unknown.is_empty() {
            let why = "a newer bettermemory wrote it; update this device";
            done.kept_here.push((id, why.to_owned()));
            continue;
        }
        new.push((id, record, row, salt));
    }
    let changed: Vec<&Record> = new.iter().map(|(_, record, _, _)| *record).collect();
    let altered = altered(tx, &changed)?;
    for (id, _, row, salt) in new {
        if altered.contains(&id) {
            done.kept_here.push((id, ALTERED.to_owned()));
            continue;
        }
        paired::put(tx, "version", &row.row(Some(salt)), session)?;
        done.heads.insert(id.clone(), row.version().id.clone());
        done.versioned.push(id);
    }
    let none = BTreeSet::new();
    let (mut gone, mut from) = (Vec::new(), BTreeSet::new());
    for id in &done.versioned {
        let texts = moved_on(tx.connection(), id, &none)?;
        if !texts.is_empty() {
            from.insert(id.clone());
            gone.extend(texts);
        }
    }
    done.erased = !erase(tx, &gone, &from, session)?.0.is_empty();
    Ok(done)
}

/// Erase what is left of the forgotten `ids` in the memories `from`, which
/// moved on from them ([`moved_on`]), or of all but those that are a build's
/// which this one may not change. Those done, and what the store lost with
/// them.
///
/// Another memory that one of `from` was split off lost its earlier texts
/// when that came to stand at the forgotten one.
pub(super) fn erase(
    tx: &mut Transaction<'_>,
    ids: &[String],
    from: &BTreeSet<String>,
    session: Option<&str>,
) -> Result<(Vec<String>, Losses), RecordWriteError> {
    if ids.is_empty() {
        return Ok(Default::default());
    }
    match forget_left(tx, ids, from, session) {
        Ok(forgotten) => Ok((ids.to_vec(), forgotten.losses)),
        Err(e) if !is_newer(&e) => Err(e),
        // It is still marked, and is asked for again.
        Err(_) if ids.len() == 1 => Ok(Default::default()),
        Err(_) => {
            let (some, others) = ids.split_at(ids.len() / 2);
            let (mut done, mut losses) = erase(tx, some, from, session)?;
            let (more, theirs) = erase(tx, others, from, session)?;
            done.extend(more);
            losses.extend(&theirs);
            Ok((done, losses))
        }
    }
}

/// The forgotten texts that the memory `id` stands at.
pub(super) fn forgotten_at(conn: &Connection, id: &str) -> rusqlite::Result<Vec<String>> {
    let any = conn
        .prepare_cached(
            "SELECT 1 FROM versions JOIN forgets \
             ON forgets.memory_id IN (versions.id, versions.memory_id) \
             WHERE versions.memory_id = ? LIMIT 1",
        )?
        .exists([id])?;
    if !any {
        return Ok(Vec::new());
    }
    let texts = paired::stands_at(conn, id)?;
    let gone = paired::forgotten_of(conn, texts.iter().map(String::as_str))?;
    Ok(gone.into_iter().collect())
}

impl WritableStore {
    /// Give each memory that changed since its last version a new one (the
    /// module docs). Nothing in a store that is not paired.
    pub fn track_versions(
        &mut self,
        provider: &mut dyn Provider,
        session: Option<&str>,
    ) -> Result<(Tracked, Committed), RecordWriteError> {
        let mut tx = self.begin(provider)?;
        let tracked = track(&mut tx, session)?;
        let committed = tx.commit()?;
        if tracked.erased {
            self.clear_residue();
        }
        Ok((tracked, committed))
    }
}
