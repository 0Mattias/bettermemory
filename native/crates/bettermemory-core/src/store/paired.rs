//! What a store keeps of sync, and what a forget does in a store that has
//! been paired. Native only: the reference folds the tables and writes none.
//!
//! A store is paired once it holds a device list
//! ([`WritableStore::keep_devices`]). That raises its minimum reader and
//! writer revisions to [`SYNC_REVISION`], since an earlier build would take
//! back what another device forgot, and signs every forget the store had
//! made. From then on each forget is signed as it is made, in its own
//! transaction, so none is on this device alone.
//!
//! A conflict between two devices leaves a copy of the text that lost, as a
//! memory of its own ([`crate::sync::merge`]). Forgetting the memory takes
//! its copies. Forgetting a copy leaves the memory, but the copy's text was
//! the memory's own on the device that wrote it, and is on that device's
//! log under the memory's id. So a forget of a copy also takes, from each
//! memory it was split off ([`Sources`]):
//!
//! - every earlier text of it on the log. Which of them the copy grew out
//!   of cannot be told apart from the rest, so the memory's history goes
//!   and the memory as it stands stays;
//! - the free text of the events that name it, the hashes of its lines the
//!   outside-input label keeps, its conflicts and its standing answer,
//!   which quote or hash those texts;
//! - the salt of every version whose text it no longer stands at, since a
//!   salt is what a guess at an erased text could be tested with;
//! - the memory itself where it still stands at that text
//!   ([`Taken::Text`]). It is not named as forgotten, and comes back with
//!   the text the other devices settled on.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension};

use super::create::Provider;
use super::open::WritableStore;
use super::tracked::{kept, version_rows};
use super::tx::{Committed, Transaction};
use super::versions::raise_minimums;
use super::writers::RecordWriteError;
use super::{log_row, LOG_SELECT};
use crate::datetime::DateTime;
use crate::erasure::{erased_payload, is_kept, with_field, without_text};
use crate::json;
use crate::log::erased::{ERASED, ERASED_PAYLOAD};
use crate::log::LogRow;
use crate::pyvalue::{PyStr, PyValue};
use crate::sync::device::{self, DeviceKey, PublicKey};
use crate::sync::devices::Devices;
use crate::sync::history::History;
use crate::sync::merge::{taken, taken_versions, Taken};
use crate::sync::rows::{Forget, Row};
use crate::unicode;

/// The revision that reads and writes a paired store (schema step 8).
pub const SYNC_REVISION: i64 = 8;

const OWNER_LINES: &str = "owner_lines";
const NO_LINES: PyValue = PyValue::List(Vec::new());

pub(super) fn raised(class: &'static str, message: &str) -> RecordWriteError {
    RecordWriteError::Raised {
        class,
        message: unicode::cps(message),
    }
}

pub(super) fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        items
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

pub(super) fn put(
    tx: &mut Transaction<'_>,
    kind: &str,
    row: &PyValue,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let PyValue::Dict(row) = row else {
        return Err(raised("TypeError", "a row is a dict"));
    };
    tx.put_membership(&unicode::cps(kind), row, session)?;
    Ok(())
}

/// The devices this store is paired with, or None. A list its admin did not
/// sign, or one that cannot be read, is an error: nothing is synced by it.
pub fn devices(conn: &Connection) -> Result<Option<Devices>, RecordWriteError> {
    let row = conn
        .query_row(
            "SELECT admin, list_json, removed_json FROM device_list",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((admin, list, removed)) = row else {
        return Ok(None);
    };
    Devices::stored(&admin, list.as_deref(), &removed)
        .map(Some)
        .map_err(|e| raised("ValueError", &format!("the store's device list: {e}")))
}

/// This store's device key, which a paired store cannot do without.
pub(super) fn device_key(tx: &mut Transaction<'_>) -> Result<DeviceKey, RecordWriteError> {
    let store = tx.store_mut();
    let found = device::load(store.keys_dir(), store.store_id());
    match found {
        Ok(Some(key)) => Ok(key),
        Ok(None) => Err(raised(
            "RuntimeError",
            "this store is paired with your other devices and its device key is gone, so it \
             cannot tell them; run `bettermemory device reset` and pair it again",
        )),
        Err(e) => Err(raised(
            "RuntimeError",
            &format!("the store's device key cannot be read: {e}"),
        )),
    }
}

/// Sign the forget of each of `ids`, made at `at`, the stamp of the
/// `erased` row that names it. Nothing in a store that is not paired, and
/// nothing for an id signed for by this device, or by one the list knows.
pub(super) fn sign_forgets(
    tx: &mut Transaction<'_>,
    ids: &[String],
    at: &str,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let Some(devices) = devices(tx.connection())? else {
        return Ok(());
    };
    let key = device_key(tx)?;
    let at = DateTime::from_isoformat(&unicode::cps(at))
        .map_err(|_| raised("ValueError", "a log row's stamp is no time"))?;
    for id in ids {
        let signer = tx
            .connection()
            .prepare_cached("SELECT device FROM forgets WHERE memory_id = ?")?
            .query_row([id], |r| r.get::<_, String>(0))
            .optional()?
            .and_then(|device| PublicKey::from_hex(&device));
        if signer.is_some_and(|device| device == key.public() || devices.knew(device)) {
            continue;
        }
        let forget = Forget::signed(&key, id, &at)
            .map_err(|e| raised("ValueError", &format!("a forget to sign: {e}")))?;
        put(tx, "forget", &forget.row(), session)?;
    }
    Ok(())
}

/// Sign again for each version of a device `devices` does not know, which
/// the others would refuse with all the memory's history.
fn sign_versions(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let key = device_key(tx)?;
    let rows = version_rows(tx.connection(), None)?;
    for row in rows.values().flatten() {
        let Some((version, salt)) = Row::stored(row) else {
            continue;
        };
        if version.device() == key.public() || devices.knew(version.device()) {
            continue;
        }
        let again = version
            .signed_again(&key)
            .map_err(|e| raised("ValueError", &format!("a version to sign: {e}")))?;
        put(tx, "version", &again.row(salt), session)?;
    }
    Ok(())
}

/// `ids`, and after them every memory that goes with one of them: its
/// copies, and the copies whose text was made from its own
/// ([`taken_versions`]).
pub(super) fn with_copies(
    conn: &Connection,
    ids: &[String],
) -> Result<Vec<String>, RecordWriteError> {
    let mut out = copies_of(conn, ids)?;
    let mut at = 0;
    while let Some(id) = out.get(at).cloned() {
        at += 1;
        for memory in sources_of(conn, &id)? {
            let Some(history) = history(conn, &memory)? else {
                continue;
            };
            let gone = out.iter().cloned().collect();
            for version in taken_versions(&history, &gone) {
                let kept = conn
                    .prepare_cached("SELECT 1 FROM versions WHERE memory_id = ?")?
                    .exists([version])?;
                if kept {
                    for id in copies_of(conn, &[version.to_owned()])? {
                        if !out.contains(&id) {
                            out.push(id);
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

/// The memories `id` was split off, by its own versions, and by theirs: a
/// device the split has not reached knows it as a version of the memory.
fn sources_of(conn: &Connection, id: &str) -> rusqlite::Result<BTreeSet<String>> {
    let mut found: BTreeSet<String> = split_from(conn, id)?.into_iter().collect();
    let mut version = conn.prepare_cached("SELECT memory_id FROM versions WHERE id = ?")?;
    for memory in version.query_map([id], |r| r.get::<_, String>(0))? {
        let memory = memory?;
        found.extend(split_from(conn, &memory)?);
        found.insert(memory);
    }
    Ok(found)
}

/// `ids`, and after them every copy of theirs: a memory whose text was
/// split off one of them.
pub(super) fn copies_of(
    conn: &Connection,
    ids: &[String],
) -> Result<Vec<String>, RecordWriteError> {
    let mut out = ids.to_vec();
    let mut copies = conn.prepare_cached(
        "SELECT memory_id FROM versions WHERE split_from_json != '[]' \
         AND instr(split_from_json, ?) > 0 ORDER BY memory_id",
    )?;
    for id in ids {
        for copy in copies.query_map([format!("\"{id}\"")], |r| r.get::<_, String>(0))? {
            let copy = copy?;
            if !out.contains(&copy) {
                out.push(copy);
            }
        }
    }
    Ok(out)
}

/// The memories `copy` was split off, the last one last; none for a memory
/// that is no copy.
pub(super) fn split_from(conn: &Connection, copy: &str) -> rusqlite::Result<Vec<String>> {
    let from = conn
        .prepare_cached(
            "SELECT split_from_json FROM versions \
             WHERE memory_id = ? AND split_from_json != '[]'",
        )?
        .query_row([copy], |r| r.get::<_, String>(0))
        .optional()?;
    Ok(from.map(|from| id_list(&from)).unwrap_or_default())
}

/// The memories the forgotten ones were split off, less those that are
/// forgotten themselves.
#[derive(Debug, Default)]
pub(super) struct Sources {
    /// They stay, and lose their earlier texts.
    kept: BTreeSet<String>,
    /// They stand at a forgotten text, and go.
    dropped: BTreeSet<String>,
    /// The versions of the kept ones that are not of the text they stand at.
    earlier: BTreeSet<String>,
}

fn points(ids: &BTreeSet<String>) -> BTreeSet<PyStr> {
    ids.iter().map(|id| unicode::cps(id)).collect()
}

pub(super) fn id_list(text: &str) -> Vec<String> {
    match json::loads(&unicode::cps(text)) {
        Ok(PyValue::List(ref items)) => items
            .iter()
            .filter_map(|item| match item {
                PyValue::Str(id) => unicode::to_string(id),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The history of a memory the store has versions of. None as well where
/// they make none: a forget is not held up by it.
fn history(conn: &Connection, memory_id: &str) -> rusqlite::Result<Option<History>> {
    let rows = version_rows(conn, Some(memory_id))?;
    let kept = rows.get(memory_id).map(|rows| kept(memory_id, rows));
    Ok(kept
        .and_then(Result::ok)
        .map(|kept| kept.rows.history().clone()))
}

impl Sources {
    /// Those of `batch`, of a forget that takes `all`. Asked before a row
    /// of either is deleted.
    pub(super) fn of(
        conn: &Connection,
        batch: &[String],
        all: &[String],
    ) -> Result<Sources, RecordWriteError> {
        let mut found = BTreeSet::new();
        for id in batch {
            found.extend(sources_of(conn, id)?);
        }
        found.retain(|id| !all.contains(id));
        let forgotten: BTreeSet<String> = all.iter().cloned().collect();
        let mut out = Sources::default();
        for id in found {
            if let Some(history) = history(conn, &id)? {
                if taken(&history, &forgotten) == Taken::Text {
                    out.dropped.insert(id);
                    continue;
                }
                let stands = history.text_of(history.head());
                let earlier = history
                    .versions()
                    .filter(|v| history.text_of(&v.id) != stands)
                    .map(|v| v.id.clone());
                out.earlier.extend(earlier);
            }
            out.kept.insert(id);
        }
        Ok(out)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.kept.is_empty() && self.dropped.is_empty()
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = &String> {
        self.kept.iter().chain(&self.dropped)
    }

    pub(super) fn dropped(&self) -> &BTreeSet<String> {
        &self.dropped
    }

    /// Delete what each kept source has in the tables that quotes or hashes
    /// an earlier text, and the salts of those texts.
    pub(super) fn clear_tables(
        &self,
        tx: &mut Transaction<'_>,
        session: Option<&str>,
    ) -> Result<(), RecordWriteError> {
        for id in &self.kept {
            let conflicts: Vec<String> = tx
                .connection()
                .prepare_cached(
                    "SELECT id FROM conflicts WHERE a_id = ?1 OR b_id = ?1 ORDER BY id",
                )?
                .query_map([id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for conflict in conflicts {
                let payload = dict(vec![("id", PyValue::str(&conflict))]);
                tx.mutate("conflict_delete", &payload, session)?;
            }
            let answered = tx
                .connection()
                .prepare_cached("SELECT 1 FROM standing WHERE record_id = ?")?
                .exists([id])?;
            if answered {
                let payload = dict(vec![("record_id", PyValue::str(id))]);
                tx.mutate_home_or_standing("standing_delete", &payload, session)?;
            }
            let of = [(unicode::cps("memory_id"), PyValue::str(id))];
            let versions = super::membership::membership_rows(
                tx.connection(),
                "versions",
                Some(&of),
                None,
                &[],
            )?;
            for row in versions {
                if self.is_earlier(&row) {
                    let unsalted = with_field(&row, "salt", PyValue::None);
                    put(tx, "version", &unsalted, session)?;
                }
            }
        }
        Ok(())
    }

    /// Is `version` a row with a salt it is to lose?
    fn is_earlier(&self, version: &PyValue) -> bool {
        version.get("salt") != Some(&PyValue::None)
            && matches!(version.get("id"), Some(PyValue::Str(id))
                if unicode::to_string(id).is_some_and(|id| self.earlier.contains(&id)))
    }

    /// What a log row of `payload` holds once these are cleared, or None
    /// when it stays as it is. Asked about no row a record stands on.
    pub(super) fn cleared(
        &self,
        kind: &str,
        payload: &str,
        digests: &BTreeSet<PyStr>,
    ) -> Result<Option<String>, crate::pyvalue::PyError> {
        let names = |ids: &BTreeSet<String>| ids.iter().any(|id| payload.contains(id.as_str()));
        if names(&self.dropped) {
            if let Some(left) = erased_payload(kind, payload, &points(&self.dropped), digests)? {
                return Ok(Some(left));
            }
        }
        if !names(&self.kept) {
            return Ok(None);
        }
        let Ok(fields @ PyValue::Dict(_)) = json::loads(&unicode::cps(payload)) else {
            return Ok(None);
        };
        let kept = points(&self.kept);
        let about = |holder: &str, name: &str| {
            let of = fields.get(holder).and_then(|r| r.get(name));
            matches!(of, Some(PyValue::Str(id)) if kept.contains(id))
        };
        match kind {
            "memory_put" if about("memory", "id") => Ok(Some(ERASED_PAYLOAD.to_owned())),
            "tombstone_put" if about("tombstone", "id") => Ok(Some(ERASED_PAYLOAD.to_owned())),
            "standing_put" if about("standing", "record_id") => Ok(Some(ERASED_PAYLOAD.to_owned())),
            "conflict_put" if about("conflict", "a_id") || about("conflict", "b_id") => {
                Ok(Some(ERASED_PAYLOAD.to_owned()))
            }
            "version_put" => {
                let Some(version) = fields.get("version") else {
                    return Ok(None);
                };
                if !self.is_earlier(version) {
                    return Ok(None);
                }
                let unsalted = with_field(version, "salt", PyValue::None);
                json::canonical_payload(&with_field(&fields, "version", unsalted)).map(Some)
            }
            kind if super::rows::is_mutation(kind) || is_kept(kind) => Ok(None),
            _ => {
                let (mut left, mut went) = without_text(&fields, digests);
                // Hashes of the rule lines a body had. Without them every
                // line of the memory waits for its owner.
                if kind == "outside_input" && fields.get(OWNER_LINES) != Some(&NO_LINES) {
                    left = with_field(&left, OWNER_LINES, NO_LINES);
                    went = true;
                }
                if went {
                    json::canonical_payload(&left).map(Some)
                } else {
                    Ok(None)
                }
            }
        }
    }
}

impl WritableStore {
    /// Keep `devices` as the list this store syncs by. The first list pairs
    /// the store (the module docs). A list started by another device takes
    /// the place of the one before, and this device signs again for each
    /// forget and version of a device the new one does not know. The others
    /// would refuse them, and a forgotten memory would come back.
    pub fn keep_devices(
        &mut self,
        provider: &mut dyn Provider,
        devices: &Devices,
        session: Option<&str>,
    ) -> Result<Committed, RecordWriteError> {
        let mut tx = self.begin(provider)?;
        let row = devices.row();
        let before: Vec<String> = tx
            .connection()
            .prepare("SELECT admin FROM device_list")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let admin = devices.admin().to_hex();
        for old in before.iter().filter(|old| **old != admin) {
            let key = [(PyValue::str("admin"), PyValue::str(old))];
            tx.delete_membership(&unicode::cps("device_list"), &key, session)?;
        }
        put(&mut tx, "device_list", &row, session)?;
        if !before.contains(&admin) {
            raise_minimums(tx.connection(), SYNC_REVISION)?;
            for (ids, at) in forgotten_before(tx.connection())? {
                sign_forgets(&mut tx, &ids, &at, session)?;
            }
            sign_versions(&mut tx, devices, session)?;
        }
        Ok(tx.commit()?)
    }
}

/// What each `erased` row of the log forgot, and when.
fn forgotten_before(conn: &Connection) -> Result<Vec<(Vec<String>, String)>, RecordWriteError> {
    let mut statement = conn.prepare(&format!(
        "{LOG_SELECT} WHERE kind = ? AND seq > 0 ORDER BY seq"
    ))?;
    let mut rows = statement.query([ERASED])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let row: LogRow = log_row(row)?;
        let ids = json::loads(&unicode::cps(&row.payload))
            .ok()
            .and_then(|p| json::canonical_payload(p.get("ids")?).ok())
            .map(|ids| id_list(&ids))
            .unwrap_or_default();
        out.push((ids, row.ts));
    }
    Ok(out)
}
