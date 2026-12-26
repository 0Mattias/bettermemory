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
//! its copies. Forgetting a copy takes that copy and no other memory. But
//! the copy's text was the memory's own on the device that wrote it, and is
//! on that device's log under the memory's id. So a forget of a copy also
//! takes, from each memory it was split off ([`Sources`]):
//!
//! - every earlier text of it on the log. Which of them the copy grew out
//!   of cannot be told apart from the rest, so the memory's history goes
//!   and the memory as it stands stays;
//! - the free text of the events that name it, the hashes of its lines the
//!   outside-input label keeps, its checks, its conflicts and its standing
//!   answer, which quote or hash those texts;
//! - the salt of every version whose text it no longer stands at, since a
//!   salt is what a guess at an erased text could be tested with.
//!
//! A memory that stands at that very text keeps it, since nobody forgot the
//! memory: one that has not heard yet what the other devices settled on, or
//! one whose owner has the same words twice. The text is erased when the
//! memory moves on from it ([`super::tracked::moved_on`]).

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension};

use super::create::Provider;
use super::forget::{delete_checks, delete_imports, less_links, without_marks};
use super::given::{forgets_kept, held};
use super::keys::load_key_ring;
use super::open::WritableStore;
use super::provenance::{ConnSource, Provenance};
use super::tracked::{
    kept, logged_versions, moved_on, outside_labels, payload_of, read_failed, unlinked_version,
    version_rows, Again, Kept, Said,
};
use super::tx::{Committed, Transaction};
use super::versions::raise_minimums;
use super::writers::{provenance_failed, RecordWriteError};
use super::{log_row, SqlValue, LOG_SELECT};
use crate::datetime::DateTime;
use crate::erasure::{is_kept, with_field, without_text};
use crate::json;
use crate::log::erased::{payload_sha256, ERASED, ERASED_PAYLOAD, PRUNED};
use crate::log::LogRow;
use crate::models_text::snippet_for;
use crate::pyvalue::{PyStr, PyValue};
use crate::sync::content;
use crate::sync::device::{self, DeviceKey, PublicKey};
use crate::sync::devices::Devices;
use crate::sync::rows::{Forget, Row, Salt};
use crate::sync::words::Words;
use crate::unicode;

/// The revision that reads and writes a paired store (schema step 8).
pub const SYNC_REVISION: i64 = 8;

const OWNER_LINES: &str = "owner_lines";
/// What an event of a check says it checked, each a list.
const CHECKED: [&str; 4] = [
    "verified_paths",
    "verified_absent_paths",
    "verified_commits",
    "verified_versions",
];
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
    device_key_of(tx.store_mut())
}

/// The same outside of a transaction.
pub(super) fn device_key_of(store: &WritableStore) -> Result<DeviceKey, RecordWriteError> {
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

/// Those of `ids` that another device or this one signed a forget for.
/// Pairing signed every forget made before it, so this is all that are
/// forgotten.
pub(super) fn forgotten_of<'a>(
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

fn time(at: &str) -> Result<DateTime, RecordWriteError> {
    DateTime::from_isoformat(&unicode::cps(at))
        .map_err(|_| raised("ValueError", "a log row's stamp is no time"))
}

/// Sign the forget of each of `ids`, made at `at`, the stamp of the
/// `erased` row that names it, by a prune where `is_pruned`. Nothing in a store
/// that is not paired, and nothing for an id a forget is signed for already.
pub(super) fn sign_forgets(
    tx: &mut Transaction<'_>,
    ids: &[String],
    at: &str,
    is_pruned: bool,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    if devices(tx.connection())?.is_none() {
        return Ok(());
    }
    let key = device_key(tx)?;
    let at = time(at)?;
    for id in ids {
        if !forgotten_of(tx.connection(), [id.as_str()])?.is_empty() {
            continue;
        }
        let forget = Forget::signed_as(&key, id, &at, is_pruned)
            .map_err(|e| raised("ValueError", &format!("a forget to sign: {e}")))?;
        put(tx, "forget", &forget.row(), session)?;
    }
    Ok(())
}

/// Those of `ids` that are copies not forgotten yet, of memories that only a
/// prune forgot. What takes them with those is that prune: a device where such
/// a copy stands is to ask.
pub(super) fn pruned_with(
    conn: &Connection,
    ids: &[String],
) -> Result<BTreeSet<String>, RecordWriteError> {
    let mut out = BTreeSet::new();
    let pruned = super::given::pruned(conn)?;
    if pruned.is_empty() {
        return Ok(out);
    }
    for id in ids {
        let from = origins_of(conn, id)?;
        let gone = forgotten_of(conn, from.iter().map(String::as_str))?;
        let is_new = forgotten_of(conn, [id.as_str()])?.is_empty();
        if is_new && !gone.is_empty() && gone.is_subset(&pruned) {
            out.insert(id.clone());
        }
    }
    Ok(out)
}

/// Those of `ids` that a prune forgot here, signed again as the forgets of an
/// owner who names them: a device where one stands need not ask any more.
pub(super) fn sign_by_name(
    tx: &mut Transaction<'_>,
    ids: &[String],
    session: Option<&str>,
) -> Result<Vec<String>, RecordWriteError> {
    if devices(tx.connection())?.is_none()
        || forgotten_of(tx.connection(), ids.iter().map(String::as_str))?.is_empty()
    {
        return Ok(Vec::new());
    }
    let mut pruned = forgets_kept(tx.connection())?;
    pruned.retain(|forget| forget.is_pruned() && ids.iter().any(|id| id == forget.memory_id()));
    let key = device_key(tx)?;
    let mut out = Vec::new();
    for forget in pruned {
        let forget = Forget::signed(&key, forget.memory_id(), &time(forget.at())?)
            .map_err(|e| raised("ValueError", &format!("a forget to sign: {e}")))?;
        put(tx, "forget", &forget.row(), session)?;
        out.push(forget.memory_id().to_owned());
    }
    Ok(out)
}

/// The rows of `kind` that this store wrote on its log, by a MAC that
/// verifies ([`Provenance::wrote`]).
fn written(tx: &mut Transaction<'_>, kind: &str) -> Result<Vec<LogRow>, RecordWriteError> {
    let rows = told(tx, kind)?.into_iter();
    let ours = rows.filter_map(|(row, is_ours)| (is_ours == Some(true)).then_some(row));
    Ok(ours.collect())
}

/// The rows of `kind` on the log, each with whether this store wrote it. None
/// where the key is gone that it was signed with and nobody can tell.
pub(super) fn told(
    tx: &mut Transaction<'_>,
    kind: &str,
) -> Result<Vec<(LogRow, Option<bool>)>, RecordWriteError> {
    told_where(tx, "kind = ? AND seq > 0 ORDER BY seq", [kind])
}

/// The same for the rows at `seqs`, each in its place.
pub(super) fn told_of(
    tx: &mut Transaction<'_>,
    seqs: &[i64],
) -> Result<Vec<Option<bool>>, RecordWriteError> {
    if seqs.is_empty() {
        return Ok(Vec::new());
    }
    let among: Vec<String> = seqs.iter().map(i64::to_string).collect();
    let rows = told_where(
        tx,
        "seq IN (SELECT value FROM json_each(?))",
        [format!("[{}]", among.join(","))],
    )?;
    let of: BTreeMap<i64, Option<bool>> = rows
        .iter()
        .map(|(row, is_ours)| (row.seq, *is_ours))
        .collect();
    let is_ours = |seq| of.get(seq).copied().unwrap_or(Some(false));
    Ok(seqs.iter().map(is_ours).collect())
}

fn told_where(
    tx: &mut Transaction<'_>,
    condition: &str,
    of: impl rusqlite::Params,
) -> Result<Vec<(LogRow, Option<bool>)>, RecordWriteError> {
    let keys_dir = tx.store_mut().keys_dir().to_owned();
    let store_id = tx.store_mut().store_id().to_owned();
    let ring = load_key_ring(&keys_dir, &store_id)
        .map_err(|e| raised("ValueError", &format!("the key ring: {e:?}")))?;
    let source = ConnSource(tx.connection());
    let reader = Provenance::new(&source, &ring, true, false).map_err(provenance_failed)?;
    let mut statement = tx
        .connection()
        .prepare(&format!("{LOG_SELECT} WHERE {condition}"))?;
    let mut rows = statement.query(of)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let row = log_row(row)?;
        let is_ours = match reader.wrote(&row).map_err(provenance_failed)? {
            false if reader.is_past_telling(&row).map_err(provenance_failed)? => None,
            is_ours => Some(is_ours),
        };
        out.push((row, is_ours));
    }
    Ok(out)
}

/// What devices signed, as the store sends it, by the rows of `kind` on its
/// log ([`written`]). `read` takes one of them from what such a row holds.
fn on_the_log(
    tx: &mut Transaction<'_>,
    kind: &str,
    read: impl Fn(&PyValue) -> Option<PyValue>,
) -> Result<BTreeSet<String>, RecordWriteError> {
    let rows = written(tx, kind)?;
    let sent = rows.iter().filter_map(|row| {
        let payload = json::loads(&unicode::cps(&row.payload)).ok()?;
        json::canonical_payload(&read(&payload)?).ok()
    });
    Ok(sent.collect())
}

fn is_among(on_the_log: &BTreeSet<String>, sent: &PyValue) -> bool {
    json::canonical_payload(sent).is_ok_and(|sent| on_the_log.contains(&sent))
}

/// Is `device` another one, of which `devices` does not know? What it signed
/// the others would refuse.
fn is_stranger(device: PublicKey, key: &DeviceKey, devices: &Devices) -> bool {
    device != key.public() && !devices.knew(device)
}

/// Sign again for each forget of a device `devices` does not know. The
/// others would refuse it, and what was forgotten would come back.
fn sign_forgets_again(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let key = device_key(tx)?;
    let mut signed = forgets_kept(tx.connection())?;
    signed.retain(|forget| is_stranger(forget.device(), &key, devices));
    if signed.is_empty() {
        return Ok(());
    }
    let read = |payload: &PyValue| Some(Forget::stored(payload.get("forget")?)?.sent());
    let on_the_log = on_the_log(tx, "forget_put", read)?;
    for forget in signed {
        if !is_among(&on_the_log, &forget.sent()) {
            continue;
        }
        let (at, is_pruned) = (time(forget.at())?, forget.is_pruned());
        let forget = Forget::signed_as(&key, forget.memory_id(), &at, is_pruned)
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
    let mut signed: Vec<_> = rows.values().flatten().filter_map(Row::stored).collect();
    signed.retain(|(version, _)| is_stranger(version.device(), &key, devices));
    if signed.is_empty() {
        return Ok(());
    }
    let read = |payload: &PyValue| Some(Row::stored(payload.get("version")?)?.0.sent());
    let on_the_log = on_the_log(tx, "version_put", read)?;
    for (version, salt) in signed {
        if !is_among(&on_the_log, &version.sent()) {
            continue;
        }
        let again = version
            .signed_again(&key)
            .map_err(|e| raised("ValueError", &format!("a version to sign: {e}")))?;
        put(tx, "version", &again.row(salt), session)?;
    }
    Ok(())
}

/// The memories that `ids` were split off, by their own versions, and by
/// those of the memories they are versions of: a device the split has not
/// reached knows a copy as a version of the memory. Those with them.
pub(super) fn sources_of(conn: &Connection, ids: &[String]) -> rusqlite::Result<BTreeSet<String>> {
    let mut of: BTreeSet<String> = ids.iter().cloned().collect();
    if ids.len() > FEW {
        let mut all = conn.prepare_cached("SELECT memory_id, id FROM versions")?;
        let mut rows = all.query([])?;
        let mut more = Vec::new();
        while let Some(row) = rows.next()? {
            if of.contains(row.get_ref(1)?.as_str()?) {
                more.push(row.get(0)?);
            }
        }
        of.extend(more);
    } else {
        let mut version = conn.prepare_cached("SELECT memory_id FROM versions WHERE id = ?")?;
        for id in ids {
            for memory in version.query_map([id], |r| r.get(0))? {
                of.insert(memory?);
            }
        }
    }
    let mut found = BTreeSet::new();
    for memory in &of {
        found.extend(origins_of(conn, memory)?);
    }
    // One of `ids` that is no version is none of its own sources.
    let ids: BTreeSet<&String> = ids.iter().collect();
    found.extend(of.iter().filter(|id| !ids.contains(id)).cloned());
    Ok(found)
}

/// For each of `ids` the memories that a forget of it has read whole, the
/// [`sources_of`] it and its [`copies_of`]. All of them in two passes over the
/// versions, however many they are.
pub(super) fn read_for<'a>(
    conn: &Connection,
    ids: &[&'a str],
) -> rusqlite::Result<BTreeMap<&'a str, BTreeSet<String>>> {
    let copies = copies(conn)?;
    let mut origins: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
    for (origin, copies) in &copies {
        for copy in copies {
            origins.entry(copy).or_default().push(origin);
        }
    }
    // Whose text each name is, and the memories that have it as a version.
    let mut whose: BTreeMap<&str, Vec<&'a str>> = BTreeMap::new();
    for id in ids {
        whose.entry(id).or_default().push(id);
        for copy in copies.get(*id).into_iter().flatten() {
            whose.entry(copy).or_default().push(id);
        }
    }
    let mut of: BTreeMap<&'a str, BTreeSet<String>> = BTreeMap::new();
    let mut all = conn.prepare_cached("SELECT memory_id, id FROM versions")?;
    let mut rows = all.query([])?;
    while let Some(row) = rows.next()? {
        for id in whose.get(row.get_ref(1)?.as_str()?).into_iter().flatten() {
            of.entry(id).or_default().insert(row.get(0)?);
        }
    }
    let mut out = BTreeMap::new();
    for id in ids {
        let of = of.remove(id).unwrap_or_default();
        let copies = copies.get(*id).map_or(&[][..], Vec::as_slice);
        let names = of.iter().chain(copies).map(String::as_str).chain([*id]);
        let mut found: BTreeSet<String> = names
            .filter_map(|name| origins.get(name))
            .flatten()
            .map(|origin| (*origin).clone())
            .collect();
        found.extend(
            of.into_iter()
                .filter(|one| one != id && copies.binary_search(one).is_err()),
        );
        out.insert(*id, found);
    }
    Ok(out)
}

/// Every memory that a version of `copy` says it was split off.
pub(super) fn origins_of(conn: &Connection, copy: &str) -> rusqlite::Result<BTreeSet<String>> {
    let mut from = conn.prepare_cached(
        "SELECT split_from_json FROM versions \
         WHERE memory_id = ? AND split_from_json != '[]'",
    )?;
    let mut out = BTreeSet::new();
    for from in from.query_map([copy], |r| r.get::<_, String>(0))? {
        out.extend(id_list(&from?));
    }
    Ok(out)
}

/// Each memory with the copies split off it, in the order of their ids.
pub(super) fn copies(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Vec<String>>> {
    let mut all = conn.prepare_cached(
        "SELECT memory_id, split_from_json FROM versions \
         WHERE split_from_json != '[]' ORDER BY memory_id",
    )?;
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut rows = all.query([])?;
    while let Some(row) = rows.next()? {
        let copy: String = row.get(0)?;
        for origin in id_list(&row.get::<_, String>(1)?) {
            let copies = out.entry(origin).or_default();
            if copies.last() != Some(&copy) {
                copies.push(copy.clone());
            }
        }
    }
    Ok(out)
}

/// `ids`, and after them every copy of theirs: a memory whose text was
/// split off one of them.
pub(super) fn copies_of(conn: &Connection, ids: &[String]) -> rusqlite::Result<Vec<String>> {
    let mut found = Vec::new();
    if ids.len() > FEW {
        let copies = copies(conn)?;
        found.extend(
            ids.iter()
                .filter_map(|id| copies.get(id))
                .flatten()
                .cloned(),
        );
    } else {
        let mut copies = conn.prepare_cached(
            "SELECT memory_id FROM versions WHERE split_from_json != '[]' \
             AND instr(split_from_json, ?) > 0 ORDER BY memory_id",
        )?;
        for id in ids {
            for copy in copies.query_map([format!("\"{id}\"")], |r| r.get(0))? {
                found.push(copy?);
            }
        }
    }
    let mut seen: BTreeSet<String> = ids.iter().cloned().collect();
    found.retain(|copy| seen.insert(copy.clone()));
    Ok(ids.iter().cloned().chain(found).collect())
}

/// Up to how many ids the store looks for one after another.
const FEW: usize = 8;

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
/// forgotten themselves. They stay, and so does the text each stands at.
#[derive(Debug, Default)]
pub(super) struct Sources {
    /// They lose their earlier texts.
    kept: BTreeSet<String>,
    /// Their links to a forgotten memory were taken out.
    unlinked: BTreeSet<String>,
    /// The forgotten texts these had moved on from and that were not erased
    /// yet. The salts that mark them go now, so they are erased with this.
    left: BTreeSet<String>,
    /// Those that did.
    moved: BTreeSet<String>,
    /// The versions whose text the store has no more, or is to lose, each
    /// with its memory: two memories can have one version id.
    earlier: BTreeSet<(String, String)>,
    /// Those whose text stands and that said another state of it, with a link
    /// to a forgotten memory perhaps. Their salts keep the text's half.
    states: BTreeSet<(String, String)>,
    /// The open conflicts of the kept ones. Each quotes both sides, so it
    /// is written again from the texts that stand.
    conflicts: Vec<PyValue>,
    /// The hash of the body each kept one stands at.
    stands: BTreeMap<String, String>,
    /// The hashes of the lines of those bodies ([`content::line_hashes`]).
    lines: BTreeMap<String, BTreeSet<PyStr>>,
}

/// `event` less each field that is one of `digests`; None when none is.
fn without_strings(event: &PyValue, digests: &BTreeSet<PyStr>) -> Option<PyValue> {
    let PyValue::Dict(items) = event else {
        return None;
    };
    let mut left = items.clone();
    left.retain(|(_, value)| !matches!(value, PyValue::Str(s) if digests.contains(s)));
    (left.len() != items.len()).then_some(PyValue::Dict(left))
}

fn text(value: Option<&PyValue>) -> Option<String> {
    match value {
        Some(PyValue::Str(s)) => unicode::to_string(s),
        _ => None,
    }
}

/// The body `id` stands at, active or removed.
pub(super) fn body_of(conn: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    conn.prepare_cached(
        "SELECT body FROM memories WHERE id = ?1 UNION ALL \
         SELECT body FROM tombstones WHERE id = ?1",
    )?
    .query_row([id], |r| r.get(0))
    .optional()
}

/// The versions of `id` that say another text than the one it stands at. An
/// edit no version says yet stands: then every text said is an earlier one.
/// A removal, a restore or a label of which none says so yet is no edit.
fn earlier_texts(conn: &Connection, id: &str) -> Result<BTreeSet<String>, RecordWriteError> {
    let Some(kept) = versions_kept(conn, id)? else {
        return Ok(BTreeSet::new());
    };
    let as_said = match held(conn, id)? {
        Some(Ok(held)) => kept.salt().is_some_and(|salt| {
            let content = content::of(&held.record, held.outside.as_ref());
            kept.rows.is_restated(salt, &content)
        }),
        _ => false,
    };
    let history = kept.rows.history();
    let stands = as_said.then(|| history.text_of(history.head()));
    Ok(history
        .texts()
        .into_iter()
        .filter(|(_, text)| Some(*text) != stands)
        .map(|(version, _)| version.to_owned())
        .collect())
}

/// The versions of `id` that say another state than the one it stands at.
fn earlier_states(conn: &Connection, id: &str) -> Result<BTreeSet<String>, RecordWriteError> {
    let Some(kept) = versions_kept(conn, id)? else {
        return Ok(BTreeSet::new());
    };
    let history = kept.rows.history();
    let head = history.said_by(history.head());
    let as_said = match held(conn, id)? {
        Some(Ok(held)) => kept.salt().is_some_and(|salt| {
            let content = content::of(&held.record, held.outside.as_ref());
            kept.rows.is_text(salt, &content)
        }),
        _ => false,
    };
    let mut out: BTreeSet<String> = kept.salts.into_keys().collect();
    if as_said {
        out.remove(head);
    }
    Ok(out)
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

/// What names the text the memory `id` stands at, by its versions: each that
/// says it, and for the text it was split off with, the memory.
pub(super) fn stands_at(conn: &Connection, id: &str) -> rusqlite::Result<BTreeSet<String>> {
    let Some(kept) = versions_kept(conn, id)? else {
        return Ok(BTreeSet::new());
    };
    let history = kept.rows.history();
    let head = history.head();
    let words = Words::of(&[history]);
    let names = words.all_alike([head]);
    let names = names.into_iter().chain([history.text_id(head)]);
    Ok(names.map(str::to_owned).collect())
}

/// The versions of a memory the store keeps. None as well where they make
/// no history: a forget is not held up by it.
pub(super) fn versions_kept(conn: &Connection, id: &str) -> rusqlite::Result<Option<Kept>> {
    let rows = version_rows(conn, Some(id))?;
    Ok(rows.get(id).and_then(|rows| kept(id, rows).ok()))
}

/// The memories that one of `batch` came of, in a forget that takes `all`,
/// and that are among `only` where there is one. Asked before a row of either
/// is deleted.
pub(super) fn sources(
    conn: &Connection,
    batch: &[String],
    all: &[String],
    only: Option<&BTreeSet<String>>,
) -> Result<BTreeSet<String>, RecordWriteError> {
    let mut out = sources_of(conn, batch)?;
    out.retain(|id| !all.contains(id) && only.is_none_or(|only| only.contains(id)));
    Ok(out)
}

/// Put each of `ids` that was changed around the store back to what the log
/// says it is, before the log loses what it says of their earlier texts: an
/// earlier one could be what is left then. One that the log has not stands on
/// no row from then on. A link to one of `gone` is not put back.
pub(super) fn settle(
    tx: &mut Transaction<'_>,
    ids: &BTreeSet<String>,
    gone: &BTreeSet<PyStr>,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    if ids.is_empty() {
        return Ok(());
    }
    let said = Said::of(tx, None)?;
    for id in ids {
        for (table, kind) in [("memories", "memory_put"), ("tombstones", "tombstone_put")] {
            match said.again(tx.connection(), id, kind == "tombstone_put")? {
                Again::Said(payload) => {
                    let payload = match less_links(&payload, gone) {
                        Some(less) => less,
                        None => without_marks(payload),
                    };
                    tx.mutate(kind, &payload, session)?;
                }
                Again::Unsaid => unpoint(tx, table, id)?,
                Again::AsItStands | Again::Unsigned | Again::Unchecked => {}
            }
        }
    }
    Ok(())
}

/// Have the memory `id` stand on no row of the log.
pub(super) fn unpoint(tx: &Transaction<'_>, table: &str, id: &str) -> rusqlite::Result<()> {
    let unpoint = format!("UPDATE {table} SET log_mac = NULL WHERE id = ?");
    tx.connection().execute(&unpoint, [id]).map(drop)
}

impl Sources {
    /// Of the memories `kept` ([`sources`]). `texts` are the earlier texts
    /// that were asked for already: a memory can be a source of every batch,
    /// and all its versions are read for them.
    pub(super) fn of(
        conn: &Connection,
        kept: BTreeSet<String>,
        texts: &mut BTreeMap<String, BTreeSet<String>>,
    ) -> Result<Sources, RecordWriteError> {
        let mut out = Sources {
            kept,
            ..Sources::default()
        };
        for id in &out.kept {
            if !texts.contains_key(id) {
                texts.insert(id.clone(), earlier_texts(conn, id)?);
            }
            let earlier = texts[id].iter();
            out.earlier
                .extend(earlier.map(|version| (id.clone(), version.clone())));
            let states = earlier_states(conn, id)?.into_iter();
            out.states
                .extend(states.map(|version| (id.clone(), version)));
        }
        Ok(out)
    }

    /// `ids` had a link to a forgotten memory in an earlier text, and the
    /// log loses it now. As in [`Sources::unlinked`], the salts of the
    /// earlier texts go. Those of `ids` this was not known of.
    pub(super) fn quoted(
        &mut self,
        tx: &mut Transaction<'_>,
        ids: &BTreeSet<String>,
        gone: &BTreeSet<PyStr>,
        session: Option<&str>,
    ) -> Result<Vec<String>, RecordWriteError> {
        let mut new = Vec::new();
        let mut ids = ids.clone();
        ids.retain(|id| !self.kept.contains(id) && !self.unlinked.contains(id));
        if devices(tx.connection())?.is_some() {
            settle(tx, &ids, gone, session)?;
        }
        let logged = match ids.is_empty() {
            true => BTreeSet::new(),
            false => logged_versions(tx.connection())?,
        };
        for id in &ids {
            let earlier = earlier_texts(tx.connection(), id)?;
            let states = earlier_states(tx.connection(), id)?;
            if earlier.is_empty() && states.is_empty() {
                continue;
            }
            if let Some(kept) = versions_kept(tx.connection(), id)? {
                let marked = earlier.iter().filter(|v| kept.salts.contains_key(*v));
                let words = Words::of(&[kept.rows.history()]);
                let texts = words.all_alike(marked.map(String::as_str));
                let left = forgotten_of(tx.connection(), texts)?;
                self.has_left(id, left.into_iter().collect());
            }
            self.earlier
                .extend(earlier.into_iter().map(|version| (id.clone(), version)));
            self.states
                .extend(states.into_iter().map(|version| (id.clone(), version)));
            self.unlinked.insert(id.clone());
            let of = versions_of(tx.connection(), id)?;
            self.unsalt(tx, &of, &logged, session)?;
            new.push(id.clone());
        }
        Ok(new)
    }

    /// `ids` were put again without a link: no salt of theirs may be left
    /// to test a guess at its note with, and the text without it is a
    /// version of its own, but for those that are `unsigned`.
    pub(super) fn unlinked(
        &mut self,
        tx: &mut Transaction<'_>,
        ids: &[String],
        unsigned: &BTreeSet<String>,
        session: Option<&str>,
    ) -> Result<(), RecordWriteError> {
        if ids.is_empty() || devices(tx.connection())?.is_none() {
            return Ok(());
        }
        let key = device_key(tx)?;
        let labels = outside_labels(tx.connection(), None)?;
        let logged = logged_versions(tx.connection())?;
        for id in ids {
            let of = versions_of(tx.connection(), id)?;
            if of.is_empty() {
                continue;
            }
            let named = of.iter().filter_map(|row| match row.get("id") {
                Some(PyValue::Str(version)) => unicode::to_string(version),
                _ => None,
            });
            self.earlier
                .extend(named.map(|version| (id.clone(), version)));
            let left = moved_on(tx.connection(), id, &BTreeSet::new())?;
            self.has_left(id, left);
            self.unlinked.insert(id.clone());
            self.unsalt(tx, &of, &logged, session)?;
            if !unsigned.contains(id) {
                unlinked_version(tx, &key, id, Some(&labels), session)?;
            }
        }
        Ok(())
    }

    /// Take the salts of the earlier texts out of `versions`. One that is not
    /// among the `logged` loses it in the file alone: put again it would be in
    /// the log, which then could not tell that it had lost it.
    fn unsalt(
        &self,
        tx: &mut Transaction<'_>,
        versions: &[PyValue],
        logged: &BTreeSet<String>,
        session: Option<&str>,
    ) -> Result<(), RecordWriteError> {
        for row in versions {
            let Some(left) = self.salt_left(row) else {
                continue;
            };
            let id = text(row.get("id")).unwrap_or_default();
            if logged.contains(&id) {
                put(tx, "version", &with_field(row, "salt", left), session)?;
            } else {
                let unsalt = "UPDATE versions SET salt = ? WHERE id = ?";
                let left = text(Some(&left));
                tx.connection()
                    .prepare_cached(unsalt)?
                    .execute(rusqlite::params![left, id])?;
            }
        }
        Ok(())
    }

    /// The memory `id` moved on from the forgotten texts `left`.
    fn has_left(&mut self, id: &str, left: Vec<String>) {
        if !left.is_empty() {
            self.moved.insert(id.to_owned());
            self.left.extend(left);
        }
    }

    /// The forgotten texts still to erase, once these are, and the memories
    /// that moved on from them.
    pub(super) fn left(&mut self) -> (BTreeSet<String>, BTreeSet<String>) {
        let moved = std::mem::take(&mut self.moved);
        (std::mem::take(&mut self.left), moved)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    /// Those that lose their earlier texts.
    pub(super) fn kept(&self) -> impl Iterator<Item = &String> {
        self.kept.iter()
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = &String> {
        self.kept.iter().chain(&self.unlinked)
    }

    /// Delete what each kept source has in the tables that quotes or hashes
    /// an earlier text, and the salts of those texts. The MACs of the rows
    /// that lose the name of a file, though a memory stands on them.
    pub(super) fn clear_tables(
        &mut self,
        tx: &mut Transaction<'_>,
        session: Option<&str>,
    ) -> Result<BTreeSet<String>, RecordWriteError> {
        let mut waiting = BTreeSet::new();
        if self.kept.is_empty() {
            return Ok(waiting);
        }
        let logged = logged_versions(tx.connection())?;
        for id in &self.kept {
            for conflict in conflicts_of(tx.connection(), id)? {
                let named = conflict.get("id").cloned().unwrap_or(PyValue::None);
                tx.mutate("conflict_delete", &dict(vec![("id", named)]), session)?;
                if conflict.get("status") == Some(&PyValue::str("pending")) {
                    self.conflicts.push(conflict);
                }
            }
            delete_checks(tx, id, session)?;
            delete_imports(tx, id, &points(&self.kept), session)?;
            waiting.extend(forget_filename(tx, id, session)?);
            // One about the text that stands is none about an earlier one.
            if let Some(body) = body_of(tx.connection(), id)? {
                self.stands.insert(id.clone(), payload_sha256(&body));
                self.lines
                    .insert(id.clone(), content::line_hashes(&unicode::cps(&body)));
            }
            let answered: Option<String> = tx
                .connection()
                .prepare_cached("SELECT body_sha256 FROM standing WHERE record_id = ?")?
                .query_row([id], |r| r.get(0))
                .optional()?;
            if answered.is_some_and(|about| self.stands.get(id) != Some(&about)) {
                let payload = dict(vec![("record_id", PyValue::str(id))]);
                tx.mutate_home_or_standing("standing_delete", &payload, session)?;
            }
            let versions = versions_of(tx.connection(), id)?;
            self.unsalt(tx, &versions, &logged, session)?;
        }
        Ok(waiting)
    }

    /// Once the log is cleared: list the conflicts that were open again,
    /// each with the texts that stand.
    pub(super) fn list_again(
        &mut self,
        tx: &mut Transaction<'_>,
        session: Option<&str>,
    ) -> Result<(), RecordWriteError> {
        for conflict in std::mem::take(&mut self.conflicts) {
            let mut again = conflict;
            let mut both = true;
            for (side, summary) in [("a_id", "summary_a"), ("b_id", "summary_b")] {
                let id = match again.get(side) {
                    Some(PyValue::Str(id)) => unicode::to_string(id).unwrap_or_default(),
                    _ => String::new(),
                };
                match summary_of(tx.connection(), &id)? {
                    Some(text) => again = with_field(&again, summary, PyValue::Str(text)),
                    None => both = false,
                }
            }
            if both {
                tx.put_conflict(&again, session)?;
            }
        }
        Ok(())
    }

    /// The owner's lines a label row keeps: those of the body its memory
    /// stands at.
    fn lines_left(&self, label: &PyValue) -> PyValue {
        let none = BTreeSet::new();
        let has = text(label.get("id"));
        let has = has.and_then(|id| self.lines.get(&id)).unwrap_or(&none);
        let Some(PyValue::List(lines)) = label.get(OWNER_LINES) else {
            return NO_LINES;
        };
        let stay = |line: &&PyValue| matches!(line, PyValue::Str(line) if has.contains(line));
        PyValue::List(lines.iter().filter(stay).cloned().collect())
    }

    /// The salt that `version`, a row, is to have left; None where it keeps
    /// the one it has.
    fn salt_left(&self, version: &PyValue) -> Option<PyValue> {
        let of = |name| text(version.get(name));
        let has = of("salt")?;
        let version = of("memory_id").zip(of("id"))?;
        if self.earlier.contains(&version) {
            return Some(PyValue::None);
        }
        if !self.states.contains(&version) {
            return None;
        }
        let left = Salt::from_hex(&has).map(|salt| salt.of_text().to_hex());
        (left.as_ref() != Some(&has))
            .then(|| left.map_or(PyValue::None, |left| PyValue::str(&left)))
    }

    /// What the row of a memory that is not put again holds without the name
    /// of its file, or None when it stays as it is.
    pub(super) fn unnamed(&self, payload: &str) -> Result<Option<String>, crate::pyvalue::PyError> {
        let fields = json::loads(&unicode::cps(payload))?;
        let is_kept = self.kept.iter().any(|id| payload.contains(id.as_str()));
        match fields.get("filename") {
            Some(PyValue::Str(_)) if is_kept => {
                let unnamed = with_field(&fields, "filename", PyValue::None);
                json::canonical_payload(&unnamed).map(Some)
            }
            _ => Ok(None),
        }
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
        if !names(&self.kept) && !names(&self.unlinked) {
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
            "verification_put" | "import_put" if matches!(fields.get("memory_id"), Some(PyValue::Str(id)) if kept.contains(id)) => {
                Ok(Some(ERASED_PAYLOAD.to_owned()))
            }
            "standing_put" if about("standing", "record_id") => {
                let said = |name| fields.get("standing").and_then(|r| text(r.get(name)));
                let stands = said("record_id").and_then(|id| self.stands.get(&id).cloned());
                if stands.is_some() && stands == said("body_sha256") {
                    return Ok(None);
                }
                Ok(Some(ERASED_PAYLOAD.to_owned()))
            }
            "conflict_put" if about("conflict", "a_id") || about("conflict", "b_id") => {
                Ok(Some(ERASED_PAYLOAD.to_owned()))
            }
            "version_put" => {
                let Some(version) = fields.get("version") else {
                    return Ok(None);
                };
                let Some(left) = self.salt_left(version) else {
                    return Ok(None);
                };
                let unsalted = with_field(version, "salt", left);
                json::canonical_payload(&with_field(&fields, "version", unsalted)).map(Some)
            }
            kind if super::rows::is_mutation(kind) || is_kept(kind) => Ok(None),
            _ if !names(&self.kept) => Ok(None),
            _ => {
                let (mut left, mut went) = without_text(&fields, digests);
                if let Some(less) = without_strings(&left, digests) {
                    left = less;
                    went = true;
                }
                // What a check of an earlier text found.
                let of_kept =
                    matches!(fields.get("id"), Some(PyValue::Str(id)) if kept.contains(id));
                if kind == "verify" && of_kept {
                    for found in CHECKED {
                        if left.get(found).is_some_and(|list| *list != NO_LINES) {
                            left = with_field(&left, found, NO_LINES);
                            went = true;
                        }
                    }
                }
                // Hashes of the rule lines a body had. Those of the text
                // that stands stay, or its lines would wait for its owner.
                if kind == "outside_input" {
                    let lines = self.lines_left(&fields);
                    if left.get(OWNER_LINES) != Some(&lines) {
                        left = with_field(&left, OWNER_LINES, lines);
                        went = true;
                    }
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

/// The version rows the store keeps of the memory `id`.
fn versions_of(conn: &Connection, id: &str) -> Result<Vec<PyValue>, RecordWriteError> {
    let mut rows = version_rows(conn, Some(id))?;
    Ok(rows.remove(id).unwrap_or_default())
}

const CONFLICT_COLUMNS: [&str; 14] = [
    "id",
    "a_id",
    "b_id",
    "summary_a",
    "summary_b",
    "similarity",
    "method",
    "detector",
    "created",
    "status",
    "verdict_ts",
    "note",
    "verdict_hash_a",
    "verdict_hash_b",
];

/// Every conflict `id` is a side of, as `put_conflict` takes one.
fn conflicts_of(conn: &Connection, id: &str) -> Result<Vec<PyValue>, RecordWriteError> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {} FROM conflicts WHERE a_id = ?1 OR b_id = ?1 ORDER BY id",
        CONFLICT_COLUMNS.join(", ")
    ))?;
    let mut rows = statement.query([id])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut conflict = Vec::with_capacity(CONFLICT_COLUMNS.len());
        for (i, name) in CONFLICT_COLUMNS.into_iter().enumerate() {
            let value = match super::sql_value(row.get_ref(i)?)? {
                SqlValue::Null => PyValue::None,
                SqlValue::Real(number) => PyValue::Float(number),
                other => PyValue::str(&other.py_str()),
            };
            conflict.push((name, value));
        }
        out.push(dict(conflict));
    }
    Ok(out)
}

/// Is the memory `id` held, and not removed?
pub(super) fn is_active(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT 1 FROM memories WHERE id = ?")?
        .exists([id])
}

/// What a conflict quotes of the memory `id`; None unless it is in force.
pub(super) fn summary_of(conn: &Connection, id: &str) -> Result<Option<PyStr>, RecordWriteError> {
    if !is_active(conn, id)? {
        return Ok(None);
    }
    let memory = super::record_reads::get_memory(conn, id).map_err(|e| read_failed(&e))?;
    Ok(Some(snippet_for(
        &memory.fields.body,
        crate::conflicts::SUMMARY_CHARS,
    )))
}

/// Put `id` again without the name of the 8.x file it was read from, which
/// spells its first words. As it is where a later build wrote it. One from
/// before a new key loses it where it is, and the row it stands on is to lose
/// it: the MAC of that one.
fn forget_filename(
    tx: &mut Transaction<'_>,
    id: &str,
    session: Option<&str>,
) -> Result<Option<String>, RecordWriteError> {
    let mut waiting = None;
    for (table, kind) in [("memories", "memory_put"), ("tombstones", "tombstone_put")] {
        let mac: Option<Option<String>> = tx
            .connection()
            .prepare_cached(&format!(
                "SELECT log_mac FROM {table} WHERE id = ? AND filename IS NOT NULL"
            ))?
            .query_row([id], |r| r.get(0))
            .optional()?;
        let Some(mac) = mac else { continue };
        let said = Said::of(tx, Some(id))?;
        let again = said.again(tx.connection(), id, kind == "tombstone_put")?;
        let (Some(mac), false) = (&mac, matches!(again, Again::Unchecked)) else {
            let clear = format!("UPDATE {table} SET filename = NULL WHERE id = ?");
            tx.connection().execute(&clear, [id])?;
            waiting = mac;
            continue;
        };
        let Some(payload) = payload_of(tx.connection(), mac, kind)? else {
            continue;
        };
        let unknown = super::fold::unknown_record_fields(tx.connection(), &PyValue::str(id))?;
        if unknown.is_empty() {
            let unnamed = with_field(&without_marks(payload), "filename", PyValue::None);
            tx.mutate(kind, &unnamed, session)?;
        }
    }
    Ok(waiting)
}

/// [`WritableStore::keep_devices`] inside `tx`.
pub(super) fn keep(
    tx: &mut Transaction<'_>,
    devices: &Devices,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    // A list that was read before another process kept a later one does
    // not take its place: what one of them removed stays removed. One
    // that cannot be read does not stand.
    let devices = match self::devices(tx.connection()) {
        Ok(Some(mut kept)) if kept.admin() == devices.admin() => {
            if let Some(sent) = devices.sent() {
                kept.receive(&sent)
                    .map_err(|e| raised("ValueError", &format!("a device list: {e}")))?;
            }
            kept
        }
        _ => devices.clone(),
    };
    let admin = devices.admin().to_hex();
    let before = drop_lists(tx, Some(&admin), session)?;
    put(tx, "device_list", &devices.row(), session)?;
    let own = device_key(tx)?.public();
    super::met::is_own(tx.connection(), own)?;
    if before == 0 {
        raise_minimums(tx.connection(), SYNC_REVISION)?;
        for (ids, at, is_pruned) in forgotten_before(tx)? {
            sign_forgets(tx, &ids, &at, is_pruned, session)?;
        }
    }
    // A device can also be off a list that never said it was removed:
    // its admin was put back to a backup from before it was added.
    sign_forgets_again(tx, &devices, session)?;
    sign_versions(tx, &devices, session)
}

/// Delete the device lists of the store, but that of `admin`. How many it
/// had.
pub(super) fn drop_lists(
    tx: &mut Transaction<'_>,
    admin: Option<&str>,
    session: Option<&str>,
) -> Result<usize, RecordWriteError> {
    let before: Vec<String> = tx
        .connection()
        .prepare("SELECT admin FROM device_list")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for old in before.iter().filter(|old| Some(old.as_str()) != admin) {
        let key = [(PyValue::str("admin"), PyValue::str(old))];
        tx.delete_membership(&unicode::cps("device_list"), &key, session)?;
    }
    Ok(before.len())
}

impl WritableStore {
    /// Keep `devices` as the list this store syncs by. The first list pairs
    /// the store (the module docs). A list started by another device takes
    /// the place of the one before; of one admin's lists, what
    /// [`Devices::receive`] makes of the two stands. This device then signs
    /// again for each forget and version of a device the list does not know.
    /// The others would refuse them, and a forgotten memory would come back.
    pub fn keep_devices(
        &mut self,
        provider: &mut dyn Provider,
        devices: &Devices,
        session: Option<&str>,
    ) -> Result<Committed, RecordWriteError> {
        let mut tx = self.begin(provider)?;
        keep(&mut tx, devices, session)?;
        Ok(tx.commit()?)
    }
}

/// What each `erased` row of the log forgot, when, and whether a prune did.
fn forgotten_before(
    tx: &mut Transaction<'_>,
) -> Result<Vec<(Vec<String>, String, bool)>, RecordWriteError> {
    let rows = written(tx, ERASED)?;
    let forgotten = rows.into_iter().map(|row| {
        let said = json::loads(&unicode::cps(&row.payload)).unwrap_or(PyValue::None);
        let ids = said
            .get("ids")
            .and_then(|ids| json::canonical_payload(ids).ok())
            .map(|ids| id_list(&ids))
            .unwrap_or_default();
        (ids, row.ts, said.get(PRUNED).is_some())
    });
    Ok(forgotten.collect())
}
