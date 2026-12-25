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

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use super::beside;
use super::brake::Losses;
use super::create::Provider;
use super::event_reads::all_of_kinds;
use super::fold::unknown_record_fields;
use super::forget::{forget_left, without_marks};
use super::given::{held_with, Held};
use super::keys::load_key_ring;
use super::open::WritableStore;
use super::paired::{self, id_list, raised};
use super::provenance::{ConnSource, Provenance, Source};
use super::received::{self, Ours};
use super::record_reads::{load_all, ReadError};
use super::tombstone_reads::{iter_tombstones, tombstone_links};
use super::tx::{Committed, Transaction};
use super::write::WriteError;
use super::writers::{provenance_failed, RecordWriteError};
use super::SqlValue;
use crate::json;
use crate::log::erased::{erasures_from, row_stands};
use crate::log::{chain_trust, verify_chain_from, KeyRing, LogRow, LogSource};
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

/// Is `content` what the last version of `held` was signed for?
fn says(held: Option<&Kept>, content: &PyValue) -> bool {
    held.is_some_and(|h| h.salt().is_some_and(|salt| h.rows.is_text(salt, content)))
}

/// How often the text that `history` stands at was removed or restored, by
/// the other memories that say it: for a copy the one it was split off, and
/// for any other its copies that say it still.
fn known_elsewhere(conn: &Connection, history: &History) -> rusqlite::Result<u32> {
    let text = history.text_id(history.head());
    if text != history.memory_id() {
        let mut known = 0;
        for id in Words::of(&[history]).all_alike([text]) {
            if let Some(kept) = paired::versions_kept(conn, id)? {
                let copy = kept.rows.history();
                if copy.text_id(copy.head()) == id {
                    known = known.max(copy.changes());
                }
            }
        }
        return Ok(known);
    }
    // The copy has the id of the edit that said its text there, and one
    // memory alone has a version of that id.
    let mut said =
        conn.prepare_cached("SELECT 1 FROM versions WHERE memory_id = ?1 AND id = ?2")?;
    for origin in history.origins().collect::<BTreeSet<_>>() {
        if said.exists([origin, text])? {
            let kept = paired::versions_kept(conn, origin)?;
            return Ok(kept.map_or(0, |kept| {
                let origin = kept.rows.history();
                Words::of(&[origin]).changes_alike(text)
            }));
        }
    }
    Ok(0)
}

/// The version `content` is to have after `held`, with its salt, signed
/// here; None when `held` already stands at it. `known` is how often its text
/// was removed or restored by all that is known here, where the caller has
/// found that out; otherwise this does.
pub(super) fn next(
    conn: &Connection,
    key: &DeviceKey,
    memory_id: &str,
    held: Option<&Kept>,
    content: &PyValue,
    known: Option<u32>,
) -> Result<Option<(Row, Salt)>, String> {
    if says(held, content) {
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
    // A removal, a restore or another scope keeps the salt of the text, which
    // shows that it is the same.
    let restated = held.and_then(|h| h.salt().filter(|salt| h.rows.is_restated(*salt, content)));
    let salt = match restated {
        Some(salt) => salt.restated(),
        None => Salt::draw(),
    }
    .map_err(|e| e.to_string())?;
    let commitment = match held.filter(|_| restated.is_some()) {
        Some(held) => {
            // Only who removes or restores it says that this comes after what
            // was done to its copies.
            let was = held.rows.history().changes();
            let is_done = held.rows.changes_to(content, 0) != was;
            let known = match known {
                Some(known) => known,
                None if !is_done => 0,
                None => known_elsewhere(conn, held.rows.history()).map_err(|e| e.to_string())?,
            };
            salt.commit_as(content, held.rows.changes_to(content, known))
        }
        None => salt.commit(content),
    };
    let commitment = commitment.ok_or("its text is not valid Unicode")?;
    let row = Row::signed(key, memory_id, version, Some(commitment)).map_err(|e| e.to_string())?;
    Ok(Some((row, salt)))
}

/// The memory `id` as it stands, and its versions; None while it has none, or
/// where they make no history. `labels` as in [`held_with`].
fn as_it_stands(
    tx: &Transaction<'_>,
    id: &str,
    labels: Option<&Labels>,
) -> Result<Option<(Held, Kept)>, RecordWriteError> {
    let Some(Ok(mut held)) = held_with(tx.connection(), id, labels)? else {
        return Ok(None);
    };
    let kept = held.kept.take();
    Ok(kept.map(|kept| (held, kept)))
}

/// Why a memory that was changed around the store is not sent.
const ALTERED: &str =
    "it was changed in the store's file and not by bettermemory; an edit of it here makes it \
     this device's own again";

/// Why a memory is not sent that is from before the store got a new key.
const UNCHECKED: &str =
    "it is from before this store got a new key, so nothing shows that it was not changed; an \
     edit of it here, or a yes to all of them when a device is added, makes it this device's own \
     again";

/// Why nothing new is sent where the log cannot say what was changed.
const BROKEN: &str = "the store's log was changed and not by bettermemory, so it cannot say who \
     wrote this; `bettermemory log verify` says where";

/// What the log says of the memories last, and the keys to check it with.
pub(super) struct Said {
    last: LastPuts,
    ring: KeyRing,
    /// Whether the whole log holds, once that was asked. A row that was
    /// altered or taken out could have said that another is not the last.
    holds: Rc<OnceCell<bool>>,
    /// The versions that the log says it kept, by their ids.
    versions: OnceCell<BTreeSet<String>>,
}

/// How a memory stands to what the log says of it last.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stands {
    AsLogged,
    /// So too, on the row it points to, and the key of that row is gone
    /// ([`UNCHECKED`]).
    Unchecked,
    /// Not so, and the key of that row is gone.
    Changed,
    Altered,
}

/// What a memory is put again as, once a link goes out of it.
pub(super) enum Again {
    /// As the row it stands on.
    AsItStands,
    /// As the log says instead.
    Said(PyValue),
    /// As the row it stands on, and by no version: the log does not hold, so
    /// it cannot say that this row is the last.
    Unsigned,
    /// The log says so, under a key that is gone, and no version does. Put
    /// again it would be this store's own, and nobody said yes to it.
    Unchecked,
    /// The log does not say that there is such a memory.
    Unsaid,
}

impl Said {
    /// Of every memory, or of `only`.
    pub(super) fn of(
        tx: &mut Transaction<'_>,
        only: Option<&str>,
    ) -> Result<Said, RecordWriteError> {
        let keys_dir = tx.store_mut().keys_dir().to_owned();
        let store_id = tx.store_mut().store_id().to_owned();
        let ring = load_key_ring(&keys_dir, &store_id)
            .map_err(|e| raised("ValueError", &format!("the key ring: {e:?}")))?;
        let last = last_puts(tx.connection(), only)?;
        Ok(Said {
            last,
            ring,
            holds: tx.holds(),
            versions: OnceCell::new(),
        })
    }

    /// Does the log hold? Read whole for it, once.
    fn holds(&self, conn: &Connection) -> Result<bool, RecordWriteError> {
        match self.holds.get() {
            Some(holds) => Ok(*holds),
            None => {
                let holds = holds(conn, &self.ring)?;
                Ok(*self.holds.get_or_init(|| holds))
            }
        }
    }

    /// Does the log have every version that the store keeps of the memory
    /// `id`? One that it lost was said after what it has.
    fn has_versions(&self, conn: &Connection, id: &str) -> Result<bool, RecordWriteError> {
        let logged = match self.versions.get() {
            Some(logged) => logged,
            None => {
                let logged = logged_versions(conn)?;
                self.versions.get_or_init(|| logged)
            }
        };
        let mut read = conn.prepare_cached("SELECT id FROM versions WHERE memory_id = ?")?;
        let mut rows = read.query([id])?;
        while let Some(row) = rows.next()? {
            if !logged.contains(&row.get::<_, String>(0)?) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Can the log say what the memory `id` is last? Not where it does not
    /// hold, or lost a version of it.
    fn vouches(&self, conn: &Connection, id: &str) -> Result<bool, RecordWriteError> {
        Ok(self.holds(conn)? && self.has_versions(conn, id)?)
    }

    /// What the log says of each of `records`. Whether it holds is not asked.
    fn stands(
        &self,
        conn: &Connection,
        records: &[&Record],
    ) -> Result<Vec<(String, Stands)>, RecordWriteError> {
        let source = ConnSource(conn);
        let reader =
            Provenance::new(&source, &self.ring, true, false).map_err(provenance_failed)?;
        let mut out = Vec::with_capacity(records.len());
        for record in records {
            let id = unicode::to_string(&record.fields().id).unwrap_or_default();
            let is_same = |row: &Record| content::of(row, None) == content::of(record, None);
            let stands = match logged(conn, &reader, &id, record.is_removed(), &self.last)? {
                Logged::As(row) if is_same(&row) => Stands::AsLogged,
                Logged::Unchecked(row) => {
                    match row.is_some_and(|row| is_same(&row))
                        && stands_on_its_row(conn, &id, record)?
                    {
                        true => Stands::Unchecked,
                        false => Stands::Changed,
                    }
                }
                _ => Stands::Altered,
            };
            out.push((id, stands));
        }
        Ok(out)
    }

    /// Those of `records` that do not say what the log says of them, each
    /// with why. Whoever can write the file can change one so, also back to
    /// what it said before. A version would sign that as an edit made here,
    /// and every other device would take it.
    fn altered(
        &self,
        conn: &Connection,
        records: &[&Record],
    ) -> Result<BTreeMap<String, &'static str>, RecordWriteError> {
        let mut out = BTreeMap::new();
        for (id, stands) in self.stands(conn, records)? {
            let why = match stands {
                Stands::Altered | Stands::Changed => ALTERED,
                _ if !self.vouches(conn, &id)? => BROKEN,
                Stands::Unchecked => UNCHECKED,
                Stands::AsLogged => continue,
            };
            out.insert(id, why);
        }
        Ok(out)
    }

    /// Why `record` is not what the log says, if it is not.
    pub(super) fn is_altered(
        &self,
        conn: &Connection,
        record: &Record,
    ) -> Result<Option<&'static str>, RecordWriteError> {
        Ok(self.altered(conn, &[record])?.into_values().next())
    }

    /// The provenance label of the memory `id`, which stands or `is_removed`,
    /// as this store's log says it. None where nothing vouches for it.
    pub(super) fn label(
        &self,
        conn: &Connection,
        id: &str,
        is_removed: bool,
    ) -> Result<Option<String>, RecordWriteError> {
        let Some((kind, mac)) = self.last[usize::from(is_removed)].get(id) else {
            return Ok(None);
        };
        let source = ConnSource(conn);
        let reader =
            Provenance::new(&source, &self.ring, true, false).map_err(provenance_failed)?;
        let is_ours = reader.pointer_verified(id, kind, &SqlValue::Text(mac.clone()));
        if is_ours.map_err(provenance_failed)? != Some(true) {
            return Ok(None);
        }
        let payload = payload_of(conn, mac, kind)?;
        let label = payload.as_ref().and_then(|put| put.get("provenance"));
        Ok(match label {
            Some(PyValue::Str(label)) => unicode::to_string(label),
            _ => None,
        })
    }

    /// `record`, or what the log says instead. None where it says nothing
    /// that can be checked.
    fn or_logged(
        &self,
        conn: &Connection,
        record: Record,
    ) -> Result<Option<Record>, RecordWriteError> {
        if self.is_altered(conn, &record)?.is_none() {
            return Ok(Some(record));
        }
        let id = unicode::to_string(&record.fields().id).unwrap_or_default();
        if !self.vouches(conn, &id)? {
            return Ok(None);
        }
        let source = ConnSource(conn);
        let reader =
            Provenance::new(&source, &self.ring, true, false).map_err(provenance_failed)?;
        Ok(
            match logged(conn, &reader, &id, record.is_removed(), &self.last)? {
                Logged::As(record) => Some(*record),
                _ => None,
            },
        )
    }

    /// What the memory `id`, which stands or `is_removed`, is put again as.
    pub(super) fn again(
        &self,
        conn: &Connection,
        id: &str,
        is_removed: bool,
    ) -> Result<Again, RecordWriteError> {
        let held = match held_with(conn, id, None)? {
            Some(Ok(held)) if held.record.is_removed() == is_removed => held,
            _ => return Ok(Again::AsItStands),
        };
        let stands = self.stands(conn, &[&held.record])?;
        let stands = stands.first().map(|(_, stands)| *stands);
        match stands {
            Some(Stands::Unchecked) => {
                let content = content::of(&held.record, held.outside.as_ref());
                return Ok(match says(held.kept.as_ref(), &content) {
                    true => Again::AsItStands,
                    false => Again::Unchecked,
                });
            }
            Some(Stands::Changed) => return Ok(Again::Unchecked),
            _ => {}
        }
        let is_as_logged =
            stands == Some(Stands::AsLogged) && stands_on_its_row(conn, id, &held.record)?;
        match (self.vouches(conn, id)?, is_as_logged) {
            (true, true) => return Ok(Again::AsItStands),
            (false, true) => return Ok(Again::Unsigned),
            (false, false) => return Ok(Again::Unsaid),
            (true, false) => {}
        }
        let source = ConnSource(conn);
        let reader =
            Provenance::new(&source, &self.ring, true, false).map_err(provenance_failed)?;
        let last = self.last[usize::from(is_removed)].get(id);
        Ok(
            match (logged(conn, &reader, id, is_removed, &self.last)?, last) {
                (Logged::As(_), Some((kind, mac))) => {
                    payload_of(conn, mac, kind)?.map_or(Again::Unsaid, Again::Said)
                }
                _ => Again::Unsaid,
            },
        )
    }
}

/// The versions that a row of the log puts, by their ids.
pub(super) fn logged_versions(conn: &Connection) -> rusqlite::Result<BTreeSet<String>> {
    let mut read = conn.prepare_cached(
        "SELECT CASE WHEN json_valid(payload) THEN json_extract(payload, '$.version.id') END \
         FROM log WHERE kind = 'version_put'",
    )?;
    let ids = read.query_map([], |row| row.get::<_, Option<String>>(0))?;
    ids.filter_map(Result::transpose).collect()
}

/// Those of `rows` that do not stand under a key the store has: their text is
/// not what was logged. Whoever erases in one must not sign for the rest.
pub(super) fn broken_rows(
    tx: &mut Transaction<'_>,
    rows: &[LogRow],
) -> Result<BTreeSet<i64>, RecordWriteError> {
    let keys_dir = tx.store_mut().keys_dir().to_owned();
    let store_id = tx.store_mut().store_id().to_owned();
    let ring = load_key_ring(&keys_dir, &store_id)
        .map_err(|e| raised("ValueError", &format!("the key ring: {e:?}")))?;
    let source = ConnSource(tx.connection());
    let trust = chain_trust(&source, &ring, &key_of(&source)?).map_err(log_failed)?;
    let key = |row: &LogRow| {
        let of = trust.segments.iter().rev();
        let mut of = of.filter(|segment| segment.first_seq <= row.seq);
        of.next().and_then(|segment| segment.key.clone())
    };
    let erasures = erasures_from(&source.erased().map_err(log_failed)?, key);
    let broken = rows
        .iter()
        .filter(|row| key(row).is_some_and(|key| !row_stands(key.bytes(), row, &erasures)));
    Ok(broken.map(|row| row.seq).collect())
}

fn log_failed(e: impl std::fmt::Debug) -> RecordWriteError {
    raised("ValueError", &format!("the store's log: {e:?}"))
}

/// The fingerprint of the key that the store says its log ends under.
fn key_of(source: &ConnSource<'_>) -> Result<String, RecordWriteError> {
    let meta = source.meta().map_err(log_failed)?;
    let fingerprint = meta.into_iter().find(|(key, _)| key == "key_fingerprint");
    let (_, fingerprint) = fingerprint.ok_or_else(|| log_failed("it names no key"))?;
    Ok(fingerprint)
}

/// Does the log hold under the store's key, as far back as it has one, and
/// as far as the head kept beside the key says that it went?
fn holds(conn: &Connection, ring: &KeyRing) -> Result<bool, RecordWriteError> {
    let source = ConnSource(conn);
    let fingerprint = key_of(&source)?;
    let report = verify_chain_from(&source, ring, &fingerprint).map_err(log_failed)?;
    Ok(report.problems.is_empty() && report.status != "tampered")
}

/// The kind and the MAC of the row that says what a memory is, by its id, for
/// those that stand and those that were removed.
type LastPuts = [BTreeMap<String, LastPut>; 2];

type LastPut = (String, String);

/// The last such rows of the log: of every memory, or of `only`.
///
/// A restore puts the memory before it deletes what stands in the bin, and a
/// removal the other way round, so the delete of the one table says nothing
/// of the other.
fn last_puts(conn: &Connection, only: Option<&str>) -> Result<LastPuts, RecordWriteError> {
    let mut out = LastPuts::default();
    let sides = [
        ["memory_put", "tombstone_put", "memory_delete"],
        ["memory_put", "tombstone_put", "tombstone_delete"],
    ];
    let mut read = conn.prepare_cached(
        "SELECT kind, mac, CASE WHEN json_valid(payload) THEN coalesce( \
         json_extract(payload, '$.memory.id'), json_extract(payload, '$.tombstone.id'), \
         json_extract(payload, '$.id')) END FROM log WHERE seq > 0 AND kind IN \
         ('memory_put', 'tombstone_put', 'memory_delete', 'tombstone_delete') \
         AND (?1 IS NULL OR instr(payload, ?1) > 0) ORDER BY seq",
    )?;
    let mut rows = read.query([only])?;
    while let Some(row) = rows.next()? {
        let Some(id) = row.get_ref(2)?.as_str_or_null().ok().flatten() else {
            continue;
        };
        if only.is_some_and(|only| only != id) {
            continue;
        }
        let kind: String = row.get(0)?;
        for (side, out) in sides.iter().zip(&mut out) {
            if side.contains(&kind.as_str()) {
                out.insert(id.to_owned(), (kind.clone(), row.get(1)?));
            }
        }
    }
    Ok(out)
}

/// What the log says a memory is.
enum Logged {
    As(Box<Record>),
    /// The row is from before the key this store has, and the key it was
    /// signed with is gone. None where it holds no record.
    Unchecked(Option<Box<Record>>),
    /// It has none that says so and is this store's.
    Nothing,
}

/// What the log says last that the memory `id` is, which `is_removed` or not.
fn logged(
    conn: &Connection,
    reader: &Provenance<'_>,
    id: &str,
    is_removed: bool,
    last: &LastPuts,
) -> Result<Logged, RecordWriteError> {
    let kind = if is_removed {
        "tombstone_put"
    } else {
        "memory_put"
    };
    let Some((_, mac)) = last[usize::from(is_removed)]
        .get(id)
        .filter(|(last, _)| last == kind)
    else {
        return Ok(Logged::Nothing);
    };
    let is_ours = reader.pointer_verified(id, kind, &SqlValue::Text(mac.clone()));
    let is_ours = is_ours.map_err(provenance_failed)?;
    if is_ours == Some(false) {
        return Ok(Logged::Nothing);
    }
    let record = payload_of(conn, mac, kind)?
        .and_then(|payload| record_in(&payload, is_removed))
        .map(Box::new);
    Ok(match is_ours {
        None => Logged::Unchecked(record),
        _ => record.map_or(Logged::Nothing, Logged::As),
    })
}

/// The record that `payload` of a put holds.
fn record_in(payload: &PyValue, is_removed: bool) -> Option<Record> {
    if is_removed {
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
    } else {
        payload
            .get("memory")
            .and_then(|memory| Memory::from_payload(memory).ok())
            .map(Record::Active)
    }
}

/// What `ours` of the memory `id` and `theirs` both came from, where one
/// version is the last that both have and the log still says it. The two say
/// `contents` now, and one that did nothing since but take out links to
/// forgotten memories says what they came from itself. `labels` are those
/// that may have stood of it as outside input.
pub(super) fn came_from(
    conn: &Connection,
    id: &str,
    (ours, theirs, contents): (&Ours, &Rows, [&PyValue; 2]),
    labels: &[Option<&Outside>],
) -> rusqlite::Result<Option<PyValue>> {
    let (rows, salts, theirs_rows) = (&ours.rows, &ours.salts, theirs);
    let (ours, theirs) = (rows.history(), theirs_rows.history());
    for (rows, other, content) in [
        (rows, theirs, contents[0]),
        (theirs_rows, ours, contents[1]),
    ] {
        if rows.is_only_unlinked_since(other) {
            return Ok(Some(content.clone()));
        }
    }
    let shared = || ours.versions().filter(|version| theirs.holds(&version.id));
    let before: BTreeSet<&String> = shared().flat_map(|version| &version.parents).collect();
    let mut last = shared().filter(|version| !before.contains(&version.id));
    let (Some(last), None) = (last.next(), last.next()) else {
        return Ok(None);
    };
    let said = ours.said_by(&last.id);
    let Some(salt) = salts.get(said) else {
        return Ok(None);
    };
    let mut read = conn.prepare_cached(
        "SELECT payload, kind FROM log WHERE kind IN ('memory_put', 'tombstone_put') \
         AND instr(payload, ?1) > 0 ORDER BY seq DESC",
    )?;
    let mut puts = read.query([id])?;
    while let Some(put) = puts.next()? {
        let is_removed = put.get_ref(1)?.as_str_or_null().ok().flatten() == Some("tombstone_put");
        let payload = text_or_none(put)?.and_then(|text| json::loads(&unicode::cps(&text)).ok());
        let record = payload.and_then(|payload| record_in(&payload, is_removed));
        let Some(record) = record else { continue };
        let mut contents = labels.iter().map(|label| content::of(&record, *label));
        if let Some(was) = contents.find(|was| rows.says(said, *salt, was)) {
            return Ok(Some(was));
        }
    }
    Ok(None)
}

/// Does the row of the log that the memory `id` points to say `record`?
fn stands_on_its_row(
    conn: &Connection,
    id: &str,
    record: &Record,
) -> Result<bool, RecordWriteError> {
    let (table, kind) = match record.is_removed() {
        true => ("tombstones", "tombstone_put"),
        false => ("memories", "memory_put"),
    };
    let mac = conn
        .prepare_cached(&format!("SELECT log_mac FROM {table} WHERE id = ?"))?
        .query_row([id], text_or_none)?;
    let Some(mac) = mac else { return Ok(false) };
    let row = payload_of(conn, &mac, kind)?;
    let row = row.and_then(|row| record_in(&row, record.is_removed()));
    Ok(row.is_some_and(|row| content::of(&row, None) == content::of(record, None)))
}

/// What the log's row with `mac` says.
pub(super) fn payload_of(
    conn: &Connection,
    mac: &str,
    kind: &str,
) -> rusqlite::Result<Option<PyValue>> {
    let payload = conn
        .prepare_cached("SELECT payload FROM log WHERE mac = ? AND kind = ?")?
        .query_row([mac, kind], text_or_none)
        .optional()?
        .flatten();
    Ok(payload.and_then(|text| json::loads(&unicode::cps(&text)).ok()))
}

/// The first column of `row`. What is no text there was changed around the
/// store, and says nothing: a forget does not fail on it.
fn text_or_none(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<String>> {
    let text = row.get_ref(0)?.as_str_or_null().ok().flatten();
    Ok(text.map(str::to_owned))
}

/// Give the memory `id` a version if it changed since its last one: as the
/// log has it, where the file was changed around the store. Whoever takes a
/// link out of it puts it again as it is there. Was it restored since, so that
/// it is to be listed ([`list_restored`])?
pub(super) fn version_now(
    tx: &mut Transaction<'_>,
    key: &DeviceKey,
    id: &str,
    (labels, said): (&Labels, &Said),
    session: Option<&str>,
) -> Result<bool, RecordWriteError> {
    let Some((held, kept)) = as_it_stands(tx, id, Some(labels))? else {
        return Ok(false);
    };
    let Some(record) = said.or_logged(tx.connection(), held.record)? else {
        return Ok(false);
    };
    let content = content::of(&record, held.outside.as_ref());
    let made = next(tx.connection(), key, id, Some(&kept), &content, None)
        .map_err(|e| raised("ValueError", &e))?;
    if let Some((row, salt)) = made {
        paired::put(tx, "version", &row.row(Some(salt)), session)?;
        let was = kept.rows.history().changes();
        return Ok(was % 2 == 1 && !record.is_removed());
    }
    Ok(false)
}

/// List those of the `restored` that are copies, or have some, with their
/// memory. The other devices do so when they hear that one is in force again.
pub(super) fn list_restored(
    tx: &mut Transaction<'_>,
    restored: &[String],
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    if restored.is_empty() {
        return Ok(());
    }
    for id in paired::copies_of(tx.connection(), restored)? {
        received::list_with_source(tx, &id, session)?;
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
    let Some((held, kept)) = as_it_stands(tx, id, labels)? else {
        return Ok(());
    };
    let content = content::of(&held.record, held.outside.as_ref());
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

/// Memories from before the store got a new key ([`UNCHECKED`]), as they
/// stood when their owner was told of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unchecked(BTreeMap<String, [u8; 32]>);

impl Unchecked {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}

/// Every such memory, with the row of the log that said it last.
///
/// Those that do not say what that row does are left out: whoever changed
/// them did it around the store, whatever key it had. An error where the log
/// does not hold under the key the store has now, or lost a version of one of
/// them. A row that was taken out of it could have said that one of these is
/// another.
fn unchecked(
    tx: &mut Transaction<'_>,
) -> Result<(Unchecked, BTreeMap<String, LastPut>), RecordWriteError> {
    let labels = outside_labels(tx.connection(), None)?;
    let held = version_rows(tx.connection(), None)?;
    let mut said_here = BTreeMap::new();
    let mut unsaid = Vec::new();
    for record in records(tx.connection())? {
        let id = unicode::to_string(&record.fields().id).unwrap_or_default();
        let content = content::of(&record, labels.get(&id));
        let held = held.get(&id).map(|rows| kept(&id, rows)).transpose();
        let is_unsaid = held.is_ok_and(|held| !says(held.as_ref(), &content));
        if is_unsaid && unknown_record_fields(tx.connection(), &PyValue::str(&id))?.is_empty() {
            said_here.insert(id, (content, record.is_removed()));
            unsaid.push(record);
        }
    }
    let said = Said::of(tx, None)?;
    let unsaid: Vec<&Record> = unsaid.iter().collect();
    let stands = said.stands(tx.connection(), &unsaid)?;
    let (mut out, mut rows) = (Unchecked::default(), BTreeMap::new());
    for (id, _) in stands
        .into_iter()
        .filter(|(_, how)| *how == Stands::Unchecked)
    {
        let (content, is_removed) = &said_here[&id];
        let content = json::canonical_payload(content).unwrap_or_default();
        if let Some(row) = said.last[usize::from(*is_removed)].get(&id) {
            rows.insert(id.clone(), row.clone());
            out.0.insert(id, Sha256::digest(content.as_bytes()).into());
        }
    }
    for id in out.ids() {
        if !said.vouches(tx.connection(), id)? {
            return Err(raised(
                "ValueError",
                "the store's log was changed around bettermemory, so what is from before its \
                 new key cannot be taken all at once; `bettermemory log verify` says where",
            ));
        }
    }
    Ok((out, rows))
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
    beside::put_back(tx, session)?;
    let key = paired::device_key(tx)?;
    let labels = outside_labels(tx.connection(), None)?;
    let held = version_rows(tx.connection(), None)?;
    let records = records(tx.connection())?;
    let mut changed = Vec::new();
    for record in &records {
        let id = unicode::to_string(&record.fields().id).unwrap_or_default();
        let content = content::of(record, labels.get(&id));
        let held = match held.get(&id).map(|rows| kept(&id, rows)).transpose() {
            Ok(held) => held,
            Err(why) => {
                done.kept_here.push((id, why));
                continue;
            }
        };
        if let Some(held) = &held {
            let head = held.rows.history().head().to_owned();
            done.heads.insert(id.clone(), head);
        }
        if says(held.as_ref(), &content) {
            continue;
        }
        let unknown = unknown_record_fields(tx.connection(), &PyValue::str(&id))?;
        if !unknown.is_empty() {
            let why = "a newer bettermemory wrote it; update this device";
            done.kept_here.push((id, why.to_owned()));
            continue;
        }
        changed.push((id, record, held, content));
    }
    let altered = match changed.is_empty() {
        true => BTreeMap::new(),
        false => {
            let records: Vec<&Record> = changed.iter().map(|(_, record, ..)| *record).collect();
            Said::of(tx, None)?.altered(tx.connection(), &records)?
        }
    };
    // Those that are removed first, each with its version before the next is
    // made: where one text was removed in one memory and restored in another,
    // it is in force, and the one that is has to count on from the other.
    changed.sort_by_key(|(_, record, ..)| !record.is_removed());
    let mut restored = Vec::new();
    for (id, record, held, content) in changed {
        if let Some(why) = altered.get(&id) {
            done.kept_here.push((id, (*why).to_owned()));
            continue;
        }
        let made = next(tx.connection(), &key, &id, held.as_ref(), &content, None);
        let (row, salt) = match made {
            Ok(Some(made)) => made,
            Ok(None) => continue,
            Err(why) => {
                done.kept_here.push((id, why));
                continue;
            }
        };
        paired::put(tx, "version", &row.row(Some(salt)), session)?;
        done.heads.insert(id.clone(), row.version().id.clone());
        let was = held.map_or(0, |held| held.rows.history().changes());
        if was % 2 == 1 && !record.is_removed() {
            restored.push(id.clone());
        }
        done.versioned.push(id);
    }
    list_restored(tx, &restored, session)?;
    done.versioned.sort_unstable();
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

    /// The memories that are not sent because they are from before this
    /// store got a new key. Its owner can say of all at once that they are
    /// as they left them ([`WritableStore::own_again`]). Those that were
    /// changed in the file are not among them.
    pub fn unchecked(
        &mut self,
        provider: &mut dyn Provider,
    ) -> Result<Unchecked, RecordWriteError> {
        let mut tx = self.begin(provider)?;
        Ok(unchecked(&mut tx)?.0)
    }

    /// The owner said yes to `shown`: each of these that still stands as it
    /// did then is written again as the log has it, now under the key the
    /// store has. Those written.
    pub fn own_again(
        &mut self,
        provider: &mut dyn Provider,
        shown: &Unchecked,
        session: Option<&str>,
    ) -> Result<(Vec<String>, Committed), RecordWriteError> {
        let mut tx = self.begin(provider)?;
        let (now, rows) = unchecked(&mut tx)?;
        let mut done = Vec::new();
        for (id, (kind, mac)) in rows {
            if shown.0.get(&id) != now.0.get(&id) {
                continue;
            }
            if let Some(payload) = payload_of(tx.connection(), &mac, &kind)? {
                tx.mutate(&kind, &without_marks(payload), session)?;
                done.push(id);
            }
        }
        Ok((done, tx.commit()?))
    }
}
