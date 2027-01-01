//! `Store.forget` (`store_forget.py`): a removed memory gone, and not kept
//! as a tombstone.
//!
//! In one transaction the memory's rows are deleted the way any delete is
//! logged, each other record that links to it is put again without that
//! link, every log row that names it gets the payload
//! [`crate::erasure::erased_payload`] leaves it with its MAC untouched, every
//! row that repeats its words and names no memory loses them ([`Told`]), and
//! one signed `erased` row names each of those rows ([`crate::log::erased`]).
//! After the commit the file's freed pages and its write-ahead log are
//! cleared ([`WritableStore::clear_residue`]).
//!
//! What stays in the store: the id, the seq, stamp, session, kind and MAC
//! of each row, and the ids, scores and codes of events that named other
//! memories too. The first forget raises the store's minimum reader and
//! writer revisions to [`ERASE_REVISION`], since a build that does not know
//! the `erased` row reads the replaced payloads as tampering.
//!
//! In a paired store a forget is signed for the other devices, and reaches
//! what a conflict left of the memory's text ([`super::paired`]).
//!
//! A forget is for good: every write of a record the store does not hold
//! asks the `erased` rows for its id ([`refuse_forgotten`]). A forget made
//! elsewhere can reach this store before its memory, or without it, so
//! [`WritableStore::forget_missing_ok`] records an id never held too.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rusqlite::{params, params_from_iter, Connection, ErrorCode, OptionalExtension};

use super::brake::{Loss, Losses};
use super::bulk::{Bulk, Hook};
use super::create::Provider;
use super::digest::{self, DigestError};
use super::open::WritableStore;
use super::paired::{self, Sources};
use super::provenance::{ConnSource, Provenance};
use super::told::Told;
use super::tracked::{broken_rows, list_restored, outside_labels, version_now, Again, Said};
use super::tx::Transaction;
use super::unused::trees_with_text;
use super::versions::raise_minimums;
use super::write::WriteError;
use super::writers::{provenance_failed, py_failed, RecordWriteError, Relink, WriterNotPorted};
use super::{damaged_value, log_row, log_row_any, sql_value, SqlValue, LOG_SELECT};
use crate::erasure::{erased_payload, with_field, without_links};
use crate::json;
use crate::log::erased::{forgotten_ids, payload_sha256, ERASED};
use crate::log::LogRow;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{is_valid_ulid, json_text};
use crate::unicode;

/// `ERASE_REVISION`: the revision that reads and writes a store holding
/// `erased` rows (schema step 7).
pub const ERASE_REVISION: i64 = 7;

/// `RESIDUE_CLEARED_KEY`: meta's word that the pages freed before this
/// store first forgot a memory have been cleared.
pub const RESIDUE_CLEARED_KEY: &str = "freed_pages_cleared";

/// The last `erased` row of the log that the file was rewritten after, by its
/// seq in meta (`RESIDUE_REWRITTEN_KEY`).
pub const RESIDUE_REWRITTEN_KEY: &str = "forgotten_rewritten";

/// The same for the write-ahead log, which was cut after that.
pub const RESIDUE_CUT_KEY: &str = "forgotten_cut";

/// `LOOK_FIRST`: the size of a store's file from which on it is read before
/// it is rewritten. A smaller one is rewritten in about the time that it
/// takes to read it.
#[doc(hidden)]
pub static LOOK_FIRST: AtomicU64 = AtomicU64::new(32 << 20);

/// `_LOOKS`: how often the file is looked at before it is rewritten all the
/// same: once, and again after each part that was written again.
const LOOKS: usize = 4;

const REBUILD: &str = "INSERT INTO memories_fts(memories_fts) VALUES ('rebuild')";

/// `_WRITTEN_AGAIN`: the parts of the store that are made of its memories and
/// hold a word for each row, and how each is written again. Both statements
/// give all pages of the part back, which clears them, before they fill it in
/// order.
const WRITTEN_AGAIN: [(&str, &str); 3] = [
    ("digest_tokens", "REINDEX main.digest_tokens"),
    ("memories_fts_data", REBUILD),
    ("memories_fts_idx", REBUILD),
];

/// `_KEYED`: the tables whose indexes hold ids, times and the names of kinds.
/// A forget leaves those in the log.
const KEYED: [&str; 8] = [
    "digest_records",
    "episodes",
    "homes",
    "log",
    "memories",
    "standing",
    "tombstones",
    "verifications",
];

/// For how long a cut of the write-ahead log may keep other writers out.
const A_CUT: Duration = Duration::from_millis(100);

/// `FORGET_BATCH`: how many memories one pass over the log looks for.
pub const FORGET_BATCH: usize = 100;

const ULID_LENGTH: usize = 26;

/// The error of a forget that would take a copy nobody named.
pub const COPIES_HELD: &str = "CopiesHeldError";

/// The fields a put carries beside its record that say why that put was
/// made (`_PUT_MARKS`).
const PUT_MARKS: [&str; 2] = ["corroboration", "relink"];

/// Whether the file holds nothing of the forgotten memories any more
/// (`Forgotten.cleared`), and what the reference logs where it does not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Residue {
    Cleared,
    /// Inside a transaction, whose commit is still to come.
    Pending,
    /// Another connection kept the write-ahead log from being cut, for longer
    /// than this waits. What is left goes at the next forget, exchange or
    /// writing open.
    Held,
    /// SQLite refused, with its text: the next forget, exchange or writing
    /// open tries again.
    Failed(String),
}

impl Residue {
    /// `Forgotten.cleared`.
    pub fn cleared(&self) -> bool {
        *self == Residue::Cleared
    }
}

/// `Forgotten`: what a forget did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forgotten {
    pub ids: Vec<String>,
    /// How many log rows had their payload replaced.
    pub rows: usize,
    /// The records put again without their links to the forgotten ones.
    pub unlinked: Vec<String>,
    /// The memories of the store it took from.
    pub(super) losses: Losses,
    pub residue: Residue,
}

fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        items
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

fn unique(ids: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    ids.iter().filter(|id| seen.insert(*id)).cloned().collect()
}

fn digest_failed(e: DigestError) -> RecordWriteError {
    match e {
        DigestError::Sqlite(e) => e.into(),
        DigestError::Writer(e) => e.into(),
        _ => RecordWriteError::Write(WriteError::Refused {
            class: "ValueError",
            text: None,
        }),
    }
}

/// Whether an id the store holds nothing of is refused, or recorded as
/// forgotten all the same (`forget`'s `missing_ok`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Missing {
    Refused,
    Recorded,
    /// Recorded, and one already forgotten is forgotten once more
    /// ([`forget_again`]).
    Again,
    /// Memories moved on from it, and what is left of it goes ([`forget_left`]).
    /// Its copies went before.
    Left,
}

/// `forget`'s writes, inside `tx`'s own nested entry: all of `ids`, or
/// none when one cannot be. With [`Missing::Recorded`] an id already
/// forgotten, and not held again, is passed over.
///
/// The memories that `ids` came of lose their earlier texts too, or those
/// of them that are among `only`.
fn forget_in(
    tx: &mut Transaction<'_>,
    ids: &[String],
    only: Option<&BTreeSet<String>>,
    missing: Missing,
    reads: Relink<'_>,
    session: Option<&str>,
) -> Result<Forgotten, RecordWriteError> {
    let mut asked = Vec::new();
    for id in ids {
        if missing != Missing::Recorded
            || is_held(tx.connection(), id)?
            || !is_forgotten(tx.connection(), id)?
        {
            asked.push(id.clone());
        }
    }
    // In a paired store a memory goes with the copies split off it.
    if missing != Missing::Left {
        let named = asked.len();
        asked = paired::copies_of(tx.connection(), &asked)?;
        if missing != Missing::Again {
            refuse_copies(&asked[..named], &asked[named..])?;
        }
    }
    let ids = asked.as_slice();
    if ids.is_empty() {
        return Ok(Forgotten {
            residue: Residue::Pending,
            ..nothing_forgotten()
        });
    }
    let mut rows = 0;
    let mut unlinked: Vec<String> = Vec::new();
    let mut replaced: Vec<(i64, String)> = Vec::new();
    let (mut left, mut moved) = (BTreeSet::new(), BTreeSet::new());
    let mut losses = Losses::default();
    for id in ids {
        if is_held(tx.connection(), id)? {
            losses.add(id, Loss::Whole);
        }
    }
    let mut texts = BTreeMap::new();
    for batch in ids.chunks(FORGET_BATCH) {
        let sources = paired::sources(tx.connection(), batch, ids, only)?;
        // [`unlink`] takes the links out of these, with a version that says so.
        paired::settle(tx, &sources, &BTreeSet::new(), session)?;
        let sources = Sources::of(tx.connection(), sources, &mut texts)?;
        // `ids` are all that go, so what a memory loses is known the first time.
        let first = sources.kept().filter(|id| !losses.has(id)).cloned();
        let first: Vec<String> = first.collect();
        lose_texts(tx.connection(), first.iter(), ids, &mut losses)?;
        let of = Batch {
            ids: batch,
            sources,
            missing,
        };
        let done = forget_batch(tx, of, reads, session, &mut replaced)?;
        rows += done.rows;
        // The text without the link is one more.
        texts.retain(|id, _| !done.unlinked.contains(id));
        unlinked.extend(done.unlinked);
        left.extend(done.left);
        moved.extend(done.moved);
    }
    raise_minimums(tx.connection(), ERASE_REVISION)?;
    merge_index(tx.connection())?;
    tx.payloads_replaced(&replaced);
    left.retain(|id| !ids.contains(id));
    if !left.is_empty() {
        let left: Vec<String> = left.into_iter().collect();
        let more = forget_in(tx, &left, Some(&moved), Missing::Left, reads, session)?;
        rows += more.rows;
        losses.extend(&more.losses);
    }
    Ok(Forgotten {
        ids: ids.to_vec(),
        rows,
        unlinked: unique(&unlinked),
        losses,
        residue: Residue::Pending,
    })
}

/// Of two edits made apart one keeps the memory's id, and which is drawn.
/// Its owner cannot see that forgetting that one takes the other, which may
/// be the one they want. So a forget they ask for names both, or is refused
/// with the ids of the `copies` the store holds.
fn refuse_copies(named: &[String], copies: &[String]) -> Result<(), RecordWriteError> {
    if copies.is_empty() {
        return Ok(());
    }
    Err(RecordWriteError::Raised {
        class: COPIES_HELD,
        message: unicode::cps(&format!(
            "forgetting {} also forgets the other side of a conflict between your devices, {}. \
             To forget both, name both. To keep its text, write it as a new memory first.",
            named.join(", "),
            copies.join(", "),
        )),
    })
}

/// What one pass over the log did.
struct Batched {
    /// How many log rows were replaced.
    rows: usize,
    /// The records put again without a link.
    unlinked: Vec<String>,
    /// [`Sources::left`].
    left: BTreeSet<String>,
    /// The memories that moved on from those. What others that came of them
    /// said since is no part of what was forgotten.
    moved: BTreeSet<String>,
}

/// What one pass over the log forgets.
struct Batch<'a> {
    ids: &'a [String],
    sources: Sources,
    missing: Missing,
}

/// Erase what the store has of `ids`, whose signed forgets it keeps
/// already: another device forgot them, or its versions show now that a
/// text here is one of theirs, or the memory that stood at one moved on.
///
/// Of the memories that `ids` came of it takes the earlier texts, or of
/// those that are among `only`: the others lost theirs before, and what they
/// said since is no part of what was forgotten.
pub(super) fn forget_again(
    tx: &mut Transaction<'_>,
    ids: &[String],
    only: Option<&BTreeSet<String>>,
    session: Option<&str>,
) -> Result<Forgotten, RecordWriteError> {
    tx.scope(|tx| forget_in(tx, ids, only, Missing::Again, Relink::default(), session))
}

/// Erase what is left of the forgotten texts `ids` in the memories `from`,
/// which moved on from them: their earlier texts.
///
/// No memory goes. One can say that it was split off a text of its own, or
/// off one that went as a copy itself, and whoever edits it now was told that
/// it stays.
pub(super) fn forget_left(
    tx: &mut Transaction<'_>,
    ids: &[String],
    from: &BTreeSet<String>,
    session: Option<&str>,
) -> Result<Forgotten, RecordWriteError> {
    let reads = Relink::default();
    tx.scope(|tx| forget_in(tx, ids, Some(from), Missing::Left, reads, session))
}

/// `_forget`: one batch. Each replaced row's seq and payload is added to
/// `replaced`.
fn forget_batch(
    tx: &mut Transaction<'_>,
    of: Batch<'_>,
    reads: Relink<'_>,
    session: Option<&str>,
    replaced: &mut Vec<(i64, String)>,
) -> Result<Batched, RecordWriteError> {
    let Batch {
        ids: batch,
        mut sources,
        missing,
    } = of;
    let ids: BTreeSet<PyStr> = batch.iter().map(|id| unicode::cps(id)).collect();
    let bodies = bodies_held(tx.connection(), batch)?;
    for id in batch {
        if missing == Missing::Refused
            && !is_held(tx.connection(), id)?
            && !leftover_ids(tx.connection())?.iter().any(|left| left == id)
        {
            return Err(RecordWriteError::Raised {
                class: "NotFoundError",
                message: unicode::cps(id),
            });
        }
        delete_rows(tx, id, &ids, session)?;
    }
    let unnamed = sources.clear_tables(tx, session)?;
    let Unlinked {
        put: unlinked,
        unsigned,
        mut waiting,
    } = unlink(tx, &ids, reads, session)?;
    sources.unlinked(tx, &unlinked, &unsigned, session)?;
    waiting.extend(unnamed);
    let searched: Vec<String> = batch.iter().chain(sources.ids()).cloned().collect();
    let mut named = naming_rows(tx.connection(), &searched)?;
    // Others had a link to these in a text before the one they stand at.
    let quoting = links_to(&named, &ids);
    let more = sources.quoted(tx, &quoting, &ids, session)?;
    if !more.is_empty() {
        named = naming_rows(tx.connection(), &[searched, more].concat())?;
    }
    let mut digests = body_digests(&named, &ids);
    if !sources.is_empty() {
        let of = sources.ids().map(|id| unicode::cps(id)).collect();
        let mut earlier = Vec::new();
        for row in &named {
            if !is_live(tx.connection(), row)? {
                earlier.push(row.clone());
            }
        }
        digests.extend(body_digests(&earlier, &of));
        // An earlier put often had the text that stands: a check or a
        // corroboration puts it again. Its hash says nothing forgotten.
        for id in sources.ids() {
            if let Some(body) = paired::body_of(tx.connection(), id)? {
                for hash in hashes_of(&unicode::cps(&body)) {
                    digests.remove(&hash);
                }
            }
        }
    }
    let broken = match paired::devices(tx.connection())?.is_some() {
        true => broken_rows(tx, &named)?,
        false => BTreeSet::new(),
    };
    let (mut entries, mut count, before) = (Vec::new(), 0, replaced.len());
    for row in &named {
        let waits = waiting.contains(&row.mac);
        if !waits && is_live(tx.connection(), row)? {
            continue;
        }
        let mut left = None;
        if batch.iter().any(|id| row.payload.contains(id.as_str())) {
            left = erased_payload(&row.kind, &row.payload, &ids, &digests).map_err(py_failed)?;
        }
        let so_far = left.as_deref().unwrap_or(&row.payload);
        let less = match waits {
            true => sources.unnamed(so_far),
            false => sources.cleared(&row.kind, so_far, &digests),
        };
        if let Some(less) = less.map_err(py_failed)? {
            left = Some(less);
        }
        let Some(left) = left else { continue };
        tx.connection().execute(
            "UPDATE log SET payload = ? WHERE seq = ?",
            params![left, row.seq],
        )?;
        // One that was changed around the store stays one that does not
        // stand: listed, it would, and the log would hold again.
        if !broken.contains(&row.seq) {
            entries.push(PyValue::List(vec![
                PyValue::int(i128::from(row.seq)),
                PyValue::str(&row.mac),
                PyValue::str(&payload_sha256(&left)),
            ]));
        }
        count += 1;
        replaced.push((row.seq, left));
    }
    // The rows that repeat a forgotten memory and name none.
    let done = replaced[before..].iter().map(|(seq, _)| *seq).collect();
    let told = Told::new(tx.connection(), &named, &ids, &bodies)?.rows(&done)?;
    let of: Vec<LogRow> = told.iter().map(|(row, _)| row.clone()).collect();
    let broken = match paired::devices(tx.connection())?.is_some() {
        true => broken_rows(tx, &of)?,
        false => BTreeSet::new(),
    };
    for (row, left) in told {
        tx.connection().execute(
            "UPDATE log SET payload = ? WHERE seq = ?",
            params![left, row.seq],
        )?;
        if !broken.contains(&row.seq) {
            entries.push(PyValue::List(vec![
                PyValue::int(i128::from(row.seq)),
                PyValue::str(&row.mac),
                PyValue::str(&payload_sha256(&left)),
            ]));
        }
        count += 1;
        replaced.push((row.seq, left));
    }
    let payload = dict(vec![
        (
            "ids",
            PyValue::List(batch.iter().map(|id| PyValue::str(id)).collect()),
        ),
        ("rows", PyValue::List(entries)),
    ]);
    let logged = session.map(unicode::cps);
    let erased = tx.append_at(&unicode::cps(ERASED), &payload, logged.as_deref(), None)?;
    paired::sign_forgets(tx, batch, &erased.ts, session)?;
    sources.list_again(tx, session)?;
    // Read again, so the search digest has no word of an earlier text.
    let gone: Vec<String> = batch.iter().chain(sources.ids()).cloned().collect();
    digest::drop_records(tx.connection(), &gone).map_err(digest_failed)?;
    let (left, moved) = sources.left();
    Ok(Batched {
        rows: count,
        unlinked,
        left,
        moved,
    })
}

/// What [`forget_again`] of `ids` would take, by what the store knows now, or
/// [`forget_left`] of them in `from`. It reads no log. The forgotten texts that others had moved on from
/// ([`Sources::left`]) are not in it.
pub(super) fn reached(
    conn: &Connection,
    ids: &[String],
    from: Option<&BTreeSet<String>>,
) -> Result<Losses, RecordWriteError> {
    let ids = match from {
        Some(_) => ids.to_vec(),
        None => paired::copies_of(conn, ids)?,
    };
    let mut out = Losses::default();
    for id in &ids {
        if is_held(conn, id)? {
            out.add(id, Loss::Whole);
        }
    }
    let mut kept = paired::sources_of(conn, &ids)?;
    kept.retain(|id| !ids.contains(id) && from.is_none_or(|from| from.contains(id)));
    lose_texts(conn, kept.iter(), &ids, &mut out)?;
    Ok(out)
}

/// Is one of `ids` a version of the memory `id`? That is none of them itself.
fn names_any(conn: &Connection, id: &str, ids: &HashSet<&str>) -> rusqlite::Result<bool> {
    let mut versions = conn.prepare_cached("SELECT id FROM versions WHERE memory_id = ?")?;
    let mut rows = versions.query([id])?;
    while let Some(row) = rows.next()? {
        if ids.contains(row.get_ref(0)?.as_str()?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Add to `losses` those of the memories `kept` that the store holds: a
/// forget of `ids` takes their earlier texts.
fn lose_texts<'a>(
    conn: &Connection,
    kept: impl Iterator<Item = &'a String>,
    ids: &[String],
    losses: &mut Losses,
) -> Result<(), RecordWriteError> {
    let ids: HashSet<&str> = ids.iter().map(String::as_str).collect();
    for id in kept {
        if is_held(conn, id)? {
            // Few have one of them, and all versions are read to see which
            // text a memory stands at.
            let goes = names_any(conn, id, &ids)?
                && paired::stands_at(conn, id)?
                    .iter()
                    .any(|text| ids.contains(text.as_str()));
            losses.add(id, if goes { Loss::Current } else { Loss::Earlier });
        }
    }
    Ok(())
}

/// The records that a put among `rows` gives a link to one of `ids`, which
/// are none of them.
fn links_to(rows: &[LogRow], ids: &BTreeSet<PyStr>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for row in rows {
        let Some(record) = put_record(row) else {
            continue;
        };
        let links = match row.kind.as_str() {
            "memory_put" => record.get("links").cloned(),
            "tombstone_put" => json::loads(&unicode::cps(&row.payload))
                .ok()
                .and_then(|payload| payload.get("links").cloned()),
            _ => continue,
        };
        if without_links(links.as_ref(), ids).is_none() {
            continue;
        }
        match record.get("id") {
            Some(PyValue::Str(id)) if !ids.contains(id) => out.extend(unicode::to_string(id)),
            _ => {}
        }
    }
    out
}

/// A put row's record (`json.loads(row.payload)["memory"]`), or None where
/// the reference's read of it raises what it catches.
fn put_record(row: &LogRow) -> Option<PyValue> {
    let payload = json::loads(&unicode::cps(&row.payload)).ok()?;
    let holder = row.kind.split('_').next().unwrap_or_default();
    payload.get(holder).cloned()
}

/// `_is_live`: is `row` the put an active or removed record stands on now?
/// Its MAC is what says the record came from this store, so it is never
/// replaced.
fn is_live(conn: &Connection, row: &LogRow) -> rusqlite::Result<bool> {
    let table = match row.kind.as_str() {
        "memory_put" => "memories",
        "tombstone_put" => "tombstones",
        _ => return Ok(false),
    };
    let id = match put_record(row).and_then(|r| r.get("id").cloned()) {
        Some(PyValue::Str(ref id)) => unicode::to_string(id).unwrap_or_default(),
        _ => String::new(),
    };
    conn.prepare_cached(&format!(
        "SELECT 1 FROM {table} WHERE log_mac = ? AND id = ?"
    ))?
    .exists([row.mac.as_str(), id.as_str()])
}

fn holds(conn: &Connection, table: &str, column: &str, value: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(&format!("SELECT 1 FROM {table} WHERE {column} = ?"))?
        .exists([value])
}

/// `_is_held`: is `id` an active or a removed record of this store?
pub(super) fn is_held(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(holds(conn, "memories", "id", id)? || holds(conn, "tombstones", "id", id)?)
}

/// `log._forgets`: the one column a query of the `forgets` table answers;
/// none in a store an earlier build made and no writing open has added it to.
fn forgets(conn: &Connection, sql: &str, params: &[&str]) -> rusqlite::Result<Vec<String>> {
    let found = conn.prepare(sql).and_then(|mut statement| {
        let rows = statement.query_map(rusqlite::params_from_iter(params), |row| row.get(0))?;
        rows.collect()
    });
    match found {
        Err(e) if e.to_string().contains("no such table") => Ok(Vec::new()),
        other => other,
    }
}

/// `log.is_forgotten`: is `id` one the `erased` rows name as forgotten, or
/// one another of the owner's devices forgot? Asked for one id by every
/// write of a record the store does not hold.
pub fn is_forgotten(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(forgotten_at(conn, id)?.is_some())
}

/// `log.forgets_any`: was anything ever forgotten here, or by another of the
/// owner's devices?
pub fn forgets_any(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM log WHERE kind = ? LIMIT 1")?
        .exists([ERASED])?
        || !forgets(conn, "SELECT '1' FROM forgets LIMIT 1", &[])?.is_empty())
}

/// `Store.was_forgotten`: was `id` forgotten, so that a row about it written
/// from an earlier read would put its text back on the log? Asked inside
/// the transaction that writes the row. A record the store holds is
/// answered without a look at the log.
pub fn was_forgotten(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(!is_held(conn, id)? && is_forgotten(conn, id)?)
}

/// `log.forgotten_at`: when `id` was forgotten, as its row is stamped, or
/// None when it was not. SQLite looks it up in `forgets`, then through the
/// `erased` rows for the id as a whole JSON string, which among what such a
/// row holds only its `ids` can be.
pub fn forgotten_at(conn: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    let sql = "SELECT at FROM forgets WHERE memory_id = ?";
    if let Some(at) = forgets(conn, sql, &[id])?.into_iter().next() {
        return Ok(Some(at));
    }
    conn.prepare_cached(
        "SELECT ts FROM log WHERE kind = ? AND seq > 0 AND instr(payload, ?) > 0 \
         ORDER BY seq LIMIT 1",
    )?
    .query_row([ERASED, &format!("\"{id}\"")], |row| row.get(0))
    .optional()
}

/// The words of `_active_or_raise` for an id no table holds: removed for
/// good and when, or never one of the store's.
pub(super) fn absent(conn: &Connection, id: &str) -> rusqlite::Result<String> {
    Ok(match forgotten_at(conn, id)? {
        Some(at) => {
            let at: String = at.chars().take(16).collect();
            format!(
                "memory {id} was removed for good at {} UTC. Save what it said again \
                 only if the user asks for it",
                at.replace('T', " ")
            )
        }
        None => format!("no memory with id {id}"),
    })
}

/// `_refuse_forgotten`: ForgottenError when the store was told to forget
/// `id`. Asked inside the write's own transaction, for an id no table
/// holds.
pub(super) fn refuse_forgotten(conn: &Connection, id: &str) -> Result<(), RecordWriteError> {
    if !is_forgotten(conn, id)? {
        return Ok(());
    }
    Err(RecordWriteError::Raised {
        class: "ForgottenError",
        message: unicode::cps(&format!(
            "memory {id} was forgotten; a forgotten memory is not taken back"
        )),
    })
}

/// `missing_ok`'s check, before any transaction: ValueError for a text that
/// is no record's id. The log is searched for what is asked, and a shorter
/// text would match rows that name no memory.
fn check_ids(ids: &[String]) -> Result<(), RecordWriteError> {
    match ids.iter().find(|id| !is_valid_ulid(&unicode::cps(id))) {
        Some(id) => Err(RecordWriteError::Raised {
            class: "ValueError",
            message: unicode::cps(&format!("not a memory's id: {id}")),
        }),
        None => Ok(()),
    }
}

/// The first column of each row of `sql`, as sqlite3 gives it.
fn column_of(
    conn: &Connection,
    sql: &str,
    params: &[&str],
) -> Result<Vec<SqlValue>, RecordWriteError> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query(params_from_iter(params))?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(sql_value(row.get_ref(0)?)?);
    }
    Ok(out)
}

/// `bodies_held`: the body of each of `ids` that a table holds and that can
/// be read.
fn bodies_held(conn: &Connection, ids: &[String]) -> rusqlite::Result<Vec<(PyStr, PyStr)>> {
    let mut statement = conn.prepare(
        "SELECT body FROM memories WHERE id = ?1 UNION ALL \
         SELECT body FROM tombstones WHERE id = ?1",
    )?;
    let mut out = Vec::new();
    for id in ids {
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            if let Ok(body) = row.get_ref(0)?.as_str() {
                out.push((unicode::cps(id), unicode::cps(body)));
            }
        }
    }
    Ok(out)
}

/// `_delete_rows`: every table row that is about `id`, one of the `ids`
/// being forgotten, deleted through the log row that deletes it.
fn delete_rows(
    tx: &mut Transaction<'_>,
    id: &str,
    ids: &BTreeSet<PyStr>,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let named = |field| dict(vec![(field, PyValue::str(id))]);
    if holds(tx.connection(), "memories", "id", id)? {
        tx.mutate("memory_delete", &named("id"), session)?;
    } else if holds(tx.connection(), "tombstones", "id", id)? {
        tx.mutate("tombstone_delete", &named("id"), session)?;
    }
    delete_checks(tx, id, session)?;
    for (table, kind) in [("homes", "home_delete"), ("standing", "standing_delete")] {
        if holds(tx.connection(), table, "record_id", id)? {
            tx.mutate_home_or_standing(kind, &named("record_id"), session)?;
        }
    }
    for conflict in column_of(
        tx.connection(),
        "SELECT id FROM conflicts WHERE a_id = ? OR b_id = ? ORDER BY id",
        &[id, id],
    )? {
        let payload = dict(vec![("id", PyValue::str(&conflict.py_str()))]);
        tx.mutate("conflict_delete", &payload, session)?;
    }
    for version in column_of(
        tx.connection(),
        "SELECT id FROM versions WHERE memory_id = ? ORDER BY id",
        &[id],
    )? {
        let payload = dict(vec![
            ("memory_id", PyValue::str(id)),
            ("id", PyValue::str(&version.py_str())),
        ]);
        tx.mutate_membership("version_delete", &payload, session)?;
    }
    delete_imports(tx, id, ids, session)
}

/// What each machine found when it checked `id` against its files.
pub(super) fn delete_checks(
    tx: &mut Transaction<'_>,
    id: &str,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    for machine in column_of(
        tx.connection(),
        "SELECT machine_id FROM verifications WHERE memory_id = ? \
         ORDER BY COALESCE(machine_id, '')",
        &[id],
    )? {
        let machine = match machine {
            SqlValue::Null => PyValue::None,
            other => PyValue::str(&other.py_str()),
        };
        let payload = dict(vec![
            ("memory_id", PyValue::str(id)),
            ("machine_id", machine),
        ]);
        tx.mutate("verification_delete", &payload, session)?;
    }
    Ok(())
}

/// The payload of each `import_put` row of the log.
fn import_payloads(conn: &Connection) -> Result<Vec<String>, RecordWriteError> {
    let mut statement = conn.prepare("SELECT payload FROM log WHERE kind = 'import_put'")?;
    let mut rows = statement.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(damaged_value(row.get_ref(0)?)?.py_str());
    }
    Ok(out)
}

/// The import rows of `id`, one of `ids`.
pub(super) fn delete_imports(
    tx: &mut Transaction<'_>,
    id: &str,
    ids: &BTreeSet<PyStr>,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    for source in column_of(
        tx.connection(),
        "SELECT source FROM imports WHERE memory_id = ? ORDER BY source",
        &[id],
    )? {
        delete_import(tx, &source.py_str(), ids, session)?;
    }
    Ok(())
}

/// `_delete_import`: the import row of `source`, the path the memory was
/// read from. The delete's own log row would name that path again, so it
/// is written only where the log needs one: when an earlier import of the
/// same path brought in another record, whose row stays and would
/// otherwise be folded back. A damaged row is folded into nothing.
fn delete_import(
    tx: &mut Transaction<'_>,
    source: &str,
    ids: &BTreeSet<PyStr>,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let mut needed = false;
    for payload in import_payloads(tx.connection())? {
        let Ok(fields @ PyValue::Dict(_)) = json::loads(&unicode::cps(&payload)) else {
            continue;
        };
        if fields.get("source") == Some(&PyValue::str(source))
            && !matches!(fields.get("memory_id"), Some(PyValue::Str(id)) if ids.contains(id))
        {
            needed = true;
            break;
        }
    }
    if needed {
        let payload = dict(vec![("source", PyValue::str(source))]);
        tx.mutate("import_delete", &payload, session)?;
    } else {
        tx.connection()
            .execute("DELETE FROM imports WHERE source = ?", [source])?;
    }
    Ok(())
}

/// What [`unlink`] did.
#[derive(Default)]
struct Unlinked {
    /// Those put again, by their ids.
    put: Vec<String>,
    /// Those of them that get no version ([`Again::Unsigned`]).
    unsigned: BTreeSet<String>,
    /// The MACs of the rows that those stand on which are not put again
    /// ([`Again::Unchecked`]). They lose the links there as in the file.
    waiting: BTreeSet<String>,
}

/// `_unlink`: each other record whose stored links name one of `ids` put
/// again without those links, everything else in it unchanged; the ids
/// put, active records first. A record the log does not account for is
/// left as it is, and so is one a later build wrote with fields this one
/// does not know.
///
/// In a paired store one from before its new key ([`Again::Unchecked`]) is
/// not put again. It loses the links where it is, and in the row of the log
/// that it stands on.
fn unlink(
    tx: &mut Transaction<'_>,
    ids: &BTreeSet<PyStr>,
    reads: Relink<'_>,
    session: Option<&str>,
) -> Result<Unlinked, RecordWriteError> {
    let mut out = Unlinked::default();
    let mut key = None;
    // One from before a new key loses its links as well there, and is signed
    // for by nobody.
    let reads = Relink {
        strict: reads.strict && paired::devices(tx.connection())?.is_none(),
        ..reads
    };
    let kinds = [("memories", "memory_put"), ("tombstones", "tombstone_put")];
    let mut restored = Vec::new();
    for (table, kind) in kinds {
        for (id, mut payload) in linking(tx, table, kind, ids, reads)? {
            if key.is_none() && paired::devices(tx.connection())?.is_some() {
                let mut one = (
                    paired::device_key(tx)?,
                    outside_labels(tx.connection(), None)?,
                    Said::of(tx, None)?,
                );
                // What was removed gets its version first, as in `track`.
                let (dead, kind) = kinds[1];
                let removed = linking(tx, dead, kind, ids, reads)?;
                for (id, _) in &removed {
                    let is_logged = !matches!(
                        one.2.again(tx.connection(), id, true)?,
                        Again::Unchecked | Again::Unsaid
                    );
                    if is_logged {
                        version_now(tx, &one.0, id, (&one.1, &one.2), session)?;
                    }
                }
                if !removed.is_empty() {
                    // The log says more by now.
                    one.2 = Said::of(tx, None)?;
                }
                key = Some(one);
            }
            // What its owner changed is a version. That the link goes is
            // another, and no edit ([`Sources::unlinked`]).
            if let Some((key, labels, said)) = &key {
                match said.again(tx.connection(), &id, kind == "tombstone_put")? {
                    Again::AsItStands => {}
                    Again::Said(said) => {
                        payload = less_links(&said, ids).unwrap_or_else(|| without_marks(said))
                    }
                    Again::Unsigned => {
                        out.unsigned.insert(id.clone());
                    }
                    Again::Unchecked => {
                        out.waiting.extend(clear_links(tx, table, &id, ids)?);
                        continue;
                    }
                    // It is not in the log, and does not come into it so.
                    Again::Unsaid => {
                        clear_links(tx, table, &id, ids)?;
                        paired::unpoint(tx, table, &id)?;
                        continue;
                    }
                }
                if version_now(tx, key, &id, (labels, said), session)? {
                    restored.push(id.clone());
                }
            }
            tx.mutate(kind, &payload, session)?;
            out.put.push(id);
        }
    }
    list_restored(tx, &restored, session)?;
    Ok(out)
}

/// The payload of a put, to put its record again: less [`PUT_MARKS`].
pub(super) fn without_marks(mut payload: PyValue) -> PyValue {
    if let PyValue::Dict(items) = &mut payload {
        items.retain(|(k, _)| !PUT_MARKS.iter().any(|mark| *k == PyValue::str(mark)));
    }
    payload
}

/// The records of `table` [`unlink`] puts again, each with the payload it
/// is put with.
fn linking(
    tx: &mut Transaction<'_>,
    table: &str,
    kind: &str,
    ids: &BTreeSet<PyStr>,
    reads: Relink<'_>,
) -> Result<Vec<(String, PyValue)>, RecordWriteError> {
    let keys_dir = tx.store_mut().keys_dir().to_owned();
    let store_id = tx.store_mut().store_id().to_owned();
    let conn = tx.connection();
    let mut statement = conn.prepare(&format!(
        "SELECT id, log_mac FROM {table} WHERE links_json != '[]' AND ({}) ORDER BY id",
        vec!["instr(links_json, ?) > 0"; ids.len()].join(" OR ")
    ))?;
    let mut rows = statement.query(params_from_iter(ids.iter().map(|id| json::utf8_text(id))))?;
    let mut sources = Vec::new();
    while let Some(row) = rows.next()? {
        sources.push((
            sql_value(row.get_ref(0)?)?.py_str(),
            sql_value(row.get_ref(1)?)?.py_str(),
        ));
    }
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    let ring = super::keys::load_key_ring(&keys_dir, &store_id).map_err(|e| {
        RecordWriteError::NotPorted(WriterNotPorted::Provenance(format!("the key ring: {e:?}")))
    })?;
    let source = ConnSource(conn);
    let reader = Provenance::new(&source, &ring, true, reads.strict).map_err(provenance_failed)?;
    let mut out = Vec::new();
    for (id, log_mac) in sources {
        if !super::fold::unknown_record_fields(conn, &PyValue::str(&id))?.is_empty() {
            continue;
        }
        let pointer = SqlValue::Text(log_mac);
        if reader
            .pointer_verified(&id, kind, &pointer)
            .map_err(provenance_failed)?
            == Some(false)
        {
            continue;
        }
        let signed = conn
            .query_row(
                "SELECT payload FROM log WHERE mac = ? AND kind = ?",
                [pointer.py_str().as_str(), kind],
                |r| Ok(sql_value(r.get_ref(0)?)),
            )
            .optional()?;
        let Some(signed) = signed else { continue };
        let payload = json::loads(&unicode::cps(&signed?.py_str())).map_err(py_failed)?;
        if let Some(payload) = less_links(&payload, ids) {
            out.push((id, payload));
        }
    }
    Ok(out)
}

/// The payload of a put without the links to `ids`, to put its record again;
/// None where it has none.
pub(super) fn less_links(payload: &PyValue, ids: &BTreeSet<PyStr>) -> Option<PyValue> {
    let memory = payload.get("memory");
    let kept = without_links(memory.unwrap_or(payload).get("links"), ids)?;
    Some(without_marks(match memory {
        Some(record) => with_field(payload, "memory", with_field(record, "links", kept)),
        None => with_field(payload, "links", kept),
    }))
}

/// Take the links to `ids` out of the memory `id` in the file alone. The MAC
/// of the row of the log that it stands on.
fn clear_links(
    tx: &Transaction<'_>,
    table: &str,
    id: &str,
    ids: &BTreeSet<PyStr>,
) -> Result<Option<String>, RecordWriteError> {
    let conn = tx.connection();
    let (links, mac): (String, Option<String>) = conn
        .prepare_cached(&format!(
            "SELECT links_json, log_mac FROM {table} WHERE id = ?"
        ))?
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let links = json::loads(&unicode::cps(&links)).ok();
    let kept = without_links(links.as_ref(), ids).or(links);
    // Spelled as a put spells it.
    let kept = json_text(&kept.unwrap_or(PyValue::List(Vec::new()))).map_err(py_failed)?;
    let kept = json::utf8_text(&kept);
    conn.prepare_cached(&format!("UPDATE {table} SET links_json = ? WHERE id = ?"))?
        .execute([kept.as_str(), id])?;
    if table == "memories" {
        conn.prepare_cached("DELETE FROM memory_links WHERE source_id = ?")?
            .execute([id])?;
        conn.prepare_cached(
            "INSERT OR IGNORE INTO memory_links (source_id, type, target_id, note) \
             SELECT ?, json_extract(value, '$.type'), json_extract(value, '$.target_id'), \
             json_extract(value, '$.note') FROM json_each(?)",
        )?
        .execute([id, kept.as_str()])?;
    }
    Ok(mac)
}

/// `_naming_rows`: every log row whose payload contains one of `ids`, in
/// order: one walk over the log, however many ids are asked.
fn naming_rows(conn: &Connection, ids: &[String]) -> Result<Vec<LogRow>, RecordWriteError> {
    if ids.len() > FEW_IDS && ids.iter().all(|id| is_valid_ulid(&unicode::cps(id))) {
        return naming_any(conn, ids);
    }
    let mut statement = conn.prepare(&format!(
        "{LOG_SELECT} WHERE seq > 0 AND ({}) ORDER BY seq",
        vec!["instr(payload, ?) > 0"; ids.len()].join(" OR ")
    ))?;
    let mut rows = statement.query(params_from_iter(ids))?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(log_row_any(row)?);
    }
    Ok(out)
}

/// Up to how many ids SQLite looks for in each payload, one after another.
const FEW_IDS: usize = 8;

/// [`naming_rows`] for many ids: each payload is read once, and each run of
/// 26 characters an id can have is looked up.
fn naming_any(conn: &Connection, ids: &[String]) -> Result<Vec<LogRow>, RecordWriteError> {
    let ids: HashSet<&[u8]> = ids.iter().map(String::as_bytes).collect();
    let names_one = |payload: &[u8]| {
        payload
            .split(|b| !(b.is_ascii_digit() || b.is_ascii_uppercase()))
            .flat_map(|run| run.windows(ULID_LENGTH))
            .any(|id| ids.contains(id))
    };
    let mut found = Vec::new();
    let mut statement = conn.prepare("SELECT seq, payload FROM log WHERE seq > 0 ORDER BY seq")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let payload = row.get_ref(1)?;
        if payload
            .as_bytes_or_null()
            .ok()
            .flatten()
            .is_some_and(names_one)
        {
            found.push(row.get::<_, i64>(0)?);
        }
    }
    let mut statement = conn.prepare(&format!("{LOG_SELECT} WHERE seq = ?"))?;
    found
        .into_iter()
        .map(|seq| Ok(statement.query_row([seq], |row| Ok(log_row_any(row)))??))
        .collect()
}

/// The hashes of `body` as rows spell them: its own SHA-256, and the
/// normalized one a capture undo keeps.
fn hashes_of(body: &PyStr) -> impl Iterator<Item = PyStr> {
    let own = unicode::to_string(body).map(|b| unicode::cps(&payload_sha256(&b)));
    let normalized = crate::capture_batch::body_hash(body).ok();
    own.into_iter()
        .chain(normalized.map(|hash| unicode::cps(&hash)))
}

/// `_body_digests`: the hashes of every body the forgotten records had on
/// the log, as other rows spell them: the body's own SHA-256 and the
/// normalized one a capture undo keeps.
fn body_digests(rows: &[LogRow], ids: &BTreeSet<PyStr>) -> BTreeSet<PyStr> {
    let mut out = BTreeSet::new();
    for row in rows {
        if row.kind != "memory_put" && row.kind != "tombstone_put" {
            continue;
        }
        let Some(record) = put_record(row) else {
            continue;
        };
        let (Some(PyValue::Str(id)), Some(PyValue::Str(body))) =
            (record.get("id"), record.get("body"))
        else {
            continue;
        };
        if ids.contains(id) {
            out.extend(hashes_of(body));
        }
    }
    out
}

/// `leftover_ids`: the records whose tombstone was pruned before pruning
/// erased anything: gone from the tables, never forgotten, and still on
/// the log in full. In the order they were pruned.
pub fn leftover_ids(conn: &Connection) -> Result<Vec<String>, RecordWriteError> {
    let mut named = Vec::new();
    for id in column_of(
        conn,
        "SELECT json_extract(payload, '$.id') FROM log \
         WHERE kind = 'tombstone_delete' AND json_valid(payload) ORDER BY seq",
        &[],
    )? {
        if let SqlValue::Text(id) = id {
            named.push(id);
        }
    }
    if named.is_empty() {
        return Ok(named);
    }
    let mut held: BTreeSet<String> = BTreeSet::new();
    for table in ["memories", "tombstones"] {
        let ids = column_of(conn, &format!("SELECT id FROM {table}"), &[])?;
        held.extend(ids.iter().map(SqlValue::py_str));
    }
    let mut statement = conn.prepare(&format!(
        "{LOG_SELECT} WHERE kind = ? AND seq > 0 ORDER BY seq"
    ))?;
    let mut rows = statement.query([ERASED])?;
    let mut erased = Vec::new();
    while let Some(row) = rows.next()? {
        erased.push(log_row(row)?);
    }
    held.extend(forgotten_ids(&erased).iter().map(|id| json::utf8_text(id)));
    held.extend(forgets(conn, "SELECT memory_id FROM forgets", &[])?);
    let mut left = unique(&named);
    left.retain(|id| !held.contains(id));
    Ok(left)
}

impl Transaction<'_> {
    /// `Store.forget` joining this transaction: [`Residue::Pending`], and
    /// the caller clears the store's freed space once it has committed
    /// ([`WritableStore::clear_residue`]).
    pub fn forget(
        &mut self,
        ids: &[String],
        reads: Relink<'_>,
        session: Option<&str>,
    ) -> Result<Forgotten, RecordWriteError> {
        let ids = unique(ids);
        if ids.is_empty() {
            return Ok(nothing_forgotten());
        }
        self.scope(|tx| forget_in(tx, &ids, None, Missing::Refused, reads, session))
    }

    /// [`WritableStore::forget_missing_ok`] joining this transaction, as
    /// [`Transaction::forget`] joins it.
    pub fn forget_missing_ok(
        &mut self,
        ids: &[String],
        reads: Relink<'_>,
        session: Option<&str>,
    ) -> Result<Forgotten, RecordWriteError> {
        let ids = unique(ids);
        if ids.is_empty() {
            return Ok(nothing_forgotten());
        }
        check_ids(&ids)?;
        self.scope(|tx| forget_in(tx, &ids, None, Missing::Recorded, reads, session))
    }
}

fn nothing_forgotten() -> Forgotten {
    Forgotten {
        ids: Vec::new(),
        rows: 0,
        unlinked: Vec::new(),
        losses: Losses::default(),
        residue: Residue::Cleared,
    }
}

impl WritableStore {
    /// `Store.forget(memory_ids, session=)`: each of `ids`, active or
    /// removed, all of them or none when one cannot be. NotFoundError for
    /// an id the store holds nothing of; an id whose tombstone an earlier
    /// build pruned is still on the log, and is forgotten there. None for
    /// the commit when `ids` is empty: no transaction is begun.
    pub fn forget(
        &mut self,
        provider: &mut dyn Provider,
        ids: &[String],
        reads: Relink<'_>,
        session: Option<&str>,
    ) -> Result<(Forgotten, Option<super::tx::Committed>), RecordWriteError> {
        self.forget_hooked(provider, ids, reads, session, None)
    }

    /// [`WritableStore::forget`] with `hook` shown each boundary.
    #[doc(hidden)]
    pub fn forget_hooked(
        &mut self,
        provider: &mut dyn Provider,
        ids: &[String],
        reads: Relink<'_>,
        session: Option<&str>,
        hook: Hook<'_>,
    ) -> Result<(Forgotten, Option<super::tx::Committed>), RecordWriteError> {
        self.forget_as(provider, ids, Missing::Refused, reads, session, hook)
    }

    /// `Store.forget(memory_ids, session=, missing_ok=True)`: as
    /// [`WritableStore::forget`], and an id the store never held is recorded
    /// as forgotten too, so the memory is refused when it arrives. One
    /// already forgotten is passed over: the ids returned are those this
    /// call forgot. ValueError for a text that is no record's id, with
    /// nothing written.
    pub fn forget_missing_ok(
        &mut self,
        provider: &mut dyn Provider,
        ids: &[String],
        reads: Relink<'_>,
        session: Option<&str>,
    ) -> Result<(Forgotten, Option<super::tx::Committed>), RecordWriteError> {
        self.forget_missing_ok_hooked(provider, ids, reads, session, None)
    }

    /// [`WritableStore::forget_missing_ok`] with `hook` shown each boundary.
    #[doc(hidden)]
    pub fn forget_missing_ok_hooked(
        &mut self,
        provider: &mut dyn Provider,
        ids: &[String],
        reads: Relink<'_>,
        session: Option<&str>,
        hook: Hook<'_>,
    ) -> Result<(Forgotten, Option<super::tx::Committed>), RecordWriteError> {
        check_ids(ids)?;
        self.forget_as(provider, ids, Missing::Recorded, reads, session, hook)
    }

    fn forget_as(
        &mut self,
        provider: &mut dyn Provider,
        ids: &[String],
        missing: Missing,
        reads: Relink<'_>,
        session: Option<&str>,
        hook: Hook<'_>,
    ) -> Result<(Forgotten, Option<super::tx::Committed>), RecordWriteError> {
        let ids = unique(ids);
        if ids.is_empty() {
            return Ok((nothing_forgotten(), None));
        }
        let (mut forgotten, committed) =
            self.commit_forget(provider, &ids, missing, reads, session, hook)?;
        forgotten.residue = self.clear_residue();
        Ok((forgotten, Some(committed)))
    }

    /// A forget in a transaction of its own, the files still to be cleared
    /// ([`WritableStore::clear_residue`]).
    fn commit_forget(
        &mut self,
        provider: &mut dyn Provider,
        ids: &[String],
        missing: Missing,
        reads: Relink<'_>,
        session: Option<&str>,
        hook: Hook<'_>,
    ) -> Result<(Forgotten, super::tx::Committed), RecordWriteError> {
        let mut tx = super::writers::start(self, provider, hook)?;
        let forgotten = forget_in(&mut tx, ids, None, missing, reads, session)?;
        Ok((forgotten, tx.commit()?))
    }

    /// `Store.forget_pruned(session=)`: what [`leftover_ids`] finds
    /// forgotten, a batch to a transaction, and the ids. Nothing in a
    /// paired store, as [`WritableStore::prune_tombstones`] prunes nothing
    /// there.
    pub fn forget_pruned(
        &mut self,
        provider: &mut dyn Provider,
        reads: Relink<'_>,
        session: Option<&str>,
    ) -> Result<Bulk<Vec<String>>, RecordWriteError> {
        self.forget_pruned_hooked(provider, reads, session, None)
    }

    /// [`WritableStore::forget_pruned`] with `hook` shown each boundary.
    #[doc(hidden)]
    pub fn forget_pruned_hooked(
        &mut self,
        provider: &mut dyn Provider,
        reads: Relink<'_>,
        session: Option<&str>,
        mut hook: Hook<'_>,
    ) -> Result<Bulk<Vec<String>>, RecordWriteError> {
        let mut relay = |b| {
            if let Some(h) = hook.as_mut() {
                h(b);
            }
        };
        let mut value = Vec::new();
        let mut chunks = Vec::new();
        let left = match paired::devices(self.connection())? {
            Some(_) => Vec::new(),
            None => leftover_ids(self.connection())?,
        };
        let mut failed = None;
        for batch in left.chunks(FORGET_BATCH) {
            let hook = Some(&mut relay as &mut dyn FnMut(_));
            match self.commit_forget(
                &mut *provider,
                batch,
                Missing::Refused,
                reads,
                session,
                hook,
            ) {
                Ok((forgotten, committed)) => {
                    value.extend(forgotten.ids);
                    chunks.push(committed);
                }
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        if !value.is_empty() {
            self.clear_residue();
        }
        match failed {
            Some(e) => Err(e),
            None => Ok(Bulk { value, chunks }),
        }
    }

    /// `clear_residue`: clear what SQLite still holds of deleted rows in
    /// the store's files. Every connection of this build overwrites what it
    /// frees (`PRAGMA secure_delete`), but not the copies SQLite leaves in
    /// the unused part of a page when it moves rows between pages, and one
    /// of those can be older than the forget. So after each forget a small
    /// file is rewritten from the rows it holds (`VACUUM`), and a larger one
    /// is read first ([`super::unused`]): where there is such a copy, it is
    /// mostly in the search index or the digest, and only that is written
    /// again. Then the write-ahead log is copied into the file and cut to
    /// nothing.
    ///
    /// Another connection can keep either from finishing. The memory is
    /// already forgotten, and the next forget, exchange or writing open
    /// tries again ([`RESIDUE_REWRITTEN_KEY`], [`RESIDUE_CUT_KEY`]).
    pub fn clear_residue(&mut self) -> Residue {
        match self.try_clear_residue() {
            Ok(true) => Residue::Cleared,
            Ok(false) => Residue::Held,
            Err(rusqlite::Error::SqliteFailure(_, Some(message))) => Residue::Failed(message),
            Err(e) => Residue::Failed(e.to_string()),
        }
    }

    /// Was something forgotten that the files were not cleared of since?
    pub(super) fn has_residue(&self) -> rusqlite::Result<bool> {
        let conn = self.connection();
        Ok(last_erased(conn)? > seq_of(conn, RESIDUE_CUT_KEY)?)
    }

    /// Clear the files where a stop, a busy store or a full disk kept a
    /// forget from it (`clear_left_residue`). It waits for no other
    /// connection: the next open tries again.
    pub(super) fn clear_left_residue(&mut self) {
        let is_left = self.has_residue().unwrap_or(false);
        if !is_left || self.connection().busy_timeout(Duration::ZERO).is_err() {
            return;
        }
        // Nothing is said of it, and the next open tries again.
        let _ = self.try_clear_residue();
        let wait = Duration::from_secs_f64(self.busy_timeout_seconds);
        let _ = self.connection().busy_timeout(wait);
    }

    /// `_clear`.
    fn try_clear_residue(&mut self) -> rusqlite::Result<bool> {
        // Read before the rewrite: what another connection forgets during it
        // is left for the next.
        let last = last_erased(self.connection())?;
        let is_first = !self
            .connection()
            .prepare("SELECT 1 FROM meta WHERE key = ?")?
            .exists([RESIDUE_CLEARED_KEY])?;
        if is_first || last > seq_of(self.connection(), RESIDUE_REWRITTEN_KEY)? {
            // A rewrite goes through the write-ahead log, all of the file.
            // Where the disk has no room for that, this leaves the log what
            // it needs to be copied and cut. Where a reader of older pages
            // keeps the log for longer than this waits, each rewrite would
            // stay in it.
            if !self.cut_log()? {
                return Ok(false);
            }
            // A forget does this itself. An earlier build of the reference
            // did not.
            if !is_merged(self.connection())? {
                merge_index(self.connection())?;
            }
            let rewritten = match self.is_clean(is_first) {
                Ok(true) => Ok(()),
                Ok(false) => self.rewrite(),
                Err(e) => Err(e),
            };
            match rewritten.and_then(|()| self.say_rewritten(last)) {
                // The write-ahead log waits for the same connection.
                Err(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => {
                    return Err(e);
                }
                Err(e) => {
                    self.cut_log()?;
                    return Err(e);
                }
                Ok(()) => {}
            }
        }
        let is_cut = self.cut_log()?;
        if is_cut && last > seq_of(self.connection(), RESIDUE_CUT_KEY)? {
            put_seq(self.connection(), RESIDUE_CUT_KEY, last)?;
        }
        Ok(is_cut)
    }

    /// `_is_clean`: is there no text in the file outside its rows, or none
    /// left once the search index or the digest was written again? False for a
    /// small file, which isn't looked at, and where this can't tell: it is
    /// rewritten then. `thorough` looks for what an earlier build left too.
    fn is_clean(&self, thorough: bool) -> rusqlite::Result<bool> {
        let size = std::fs::metadata(self.path()).map_or(0, |found| found.len());
        if size < LOOK_FIRST.load(Ordering::Relaxed) {
            return Ok(false);
        }
        for _ in 0..LOOKS {
            let Some(found) = self.look(thorough)? else {
                return Ok(false);
            };
            if found.is_empty() {
                return Ok(true);
            }
            let mut again = BTreeSet::new();
            for name in &found {
                match WRITTEN_AGAIN.iter().find(|(part, _)| part == name) {
                    Some((_, how)) => again.insert(*how),
                    None => return Ok(false),
                };
            }
            for how in again {
                self.connection().execute_batch(how)?;
            }
            if !self.cut_log()? {
                return Ok(false);
            }
        }
        Ok(false)
    }

    /// `_look`: [`trees_with_text`] of the file as it stands now, less what
    /// can't be a memory's words: the indexes of ids, times and kinds, and
    /// the text of the schema.
    ///
    /// A read transaction holds the file still: while one that began with an
    /// empty write-ahead log is open, SQLite copies nothing into the file, and
    /// others write to the log alone. None where a write came in between, for
    /// as long as this connection waits for another, and where the file could
    /// not be read.
    fn look(&self, thorough: bool) -> rusqlite::Result<Option<BTreeSet<String>>> {
        let conn = self.connection();
        let mut wal = self.path().as_os_str().to_owned();
        wal.push("-wal");
        let wait = Duration::from_secs_f64(self.busy_timeout_seconds);
        let started = Instant::now();
        loop {
            conn.execute_batch("BEGIN")?;
            let looked = trees(conn).map(|trees| {
                let logged = std::fs::metadata(&wal).map_or(0, |found| found.len());
                (logged == 0).then(|| {
                    let roots: Vec<(String, u32)> = trees
                        .iter()
                        .map(|(name, _, root)| (name.clone(), *root))
                        .collect();
                    let mut found = trees_with_text(self.path(), &roots, thorough).ok()??;
                    found.remove("sqlite_schema");
                    if !thorough {
                        for (name, of, _) in &trees {
                            if name != of && KEYED.contains(&of.as_str()) {
                                found.remove(name);
                            }
                        }
                    }
                    Some(found)
                })
            });
            conn.execute_batch("COMMIT")?;
            if let Some(found) = looked? {
                return Ok(found);
            }
            if started.elapsed() >= wait || !self.cut_log()? {
                return Ok(None);
            }
        }
    }

    /// Rewrite the file from the rows it holds.
    fn rewrite(&self) -> rusqlite::Result<()> {
        let conn = self.connection();
        let named = tombstone_rows(conn)?;
        // In memory: the rows would stand in a temporary file otherwise.
        conn.execute_batch("PRAGMA temp_store = MEMORY")?;
        let vacuumed = conn.execute_batch("VACUUM");
        conn.execute_batch("PRAGMA temp_store = DEFAULT")?;
        vacuumed?;
        // The digest names tombstones by a row number that SQLite says a
        // VACUUM may change. This one does not, and to build the digest
        // again takes far longer than all of this, so it is looked for.
        if tombstone_rows(conn)? != named {
            conn.execute_batch("DROP TABLE IF EXISTS digest_state")?;
            // What it raises past what it catches needs a `digest_state`
            // the drop above took away.
            let _ = self.digest_mark(true);
        }
        Ok(())
    }

    /// `_say_rewritten`: say in meta that the file holds nothing of what was
    /// forgotten up to the row `last` of the log.
    fn say_rewritten(&self, last: i64) -> rusqlite::Result<()> {
        self.connection().execute(
            "INSERT OR IGNORE INTO meta(key, value) VALUES (?, '1')",
            [RESIDUE_CLEARED_KEY],
        )?;
        put_seq(self.connection(), RESIDUE_REWRITTEN_KEY, last)
    }

    /// Copy the write-ahead log into the file and cut it to nothing: false
    /// where another connection keeps it for longer than this one waits.
    fn cut_log(&self) -> rusqlite::Result<bool> {
        let conn = self.connection();
        let checkpoint = |how: &str| -> rusqlite::Result<(i64, i64, i64)> {
            conn.query_row(&format!("PRAGMA wal_checkpoint({how})"), [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
        };
        // The cut keeps every writer out for as long as SQLite waits for a
        // reader in it. So that waits for a moment only, and this in between,
        // when others can write.
        let wait: u32 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
        let wait = Duration::from_millis(wait.into());
        let started = Instant::now();
        loop {
            // It is busy where another connection is at its own.
            let (busy, frames, copied) = checkpoint("PASSIVE")?;
            if busy == 0 && copied == frames {
                conn.busy_timeout(wait.min(A_CUT))?;
                let cut = checkpoint("TRUNCATE");
                conn.busy_timeout(wait)?;
                if cut?.0 == 0 {
                    return Ok(true);
                }
            }
            if started.elapsed() >= wait {
                return Ok(false);
            }
            std::thread::sleep(A_CUT / 4);
        }
    }
}

/// Each table and index of the store with the table it is of and its root
/// page.
fn trees(conn: &Connection) -> rusqlite::Result<Vec<(String, String, u32)>> {
    let mut trees = conn
        .prepare("SELECT name, tbl_name, rootpage FROM sqlite_schema WHERE rootpage > 0")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    trees.push(("sqlite_schema".to_owned(), "sqlite_schema".to_owned(), 1));
    Ok(trees)
}

/// Merge the search index, so that no word of a deleted row is left in it.
///
/// FTS5 deletes a row by adding marks: its words again, each to say that the
/// row is gone. A merge of all of the index is to drop them, but does only
/// where it writes the highest level there is. Where the old part is no larger
/// than what is new, FTS5 merges below that, and the marks stay in what is one
/// part from then on, which it merges no more. So then the index, a small one,
/// is built again.
fn merge_index(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("INSERT INTO memories_fts(memories_fts) VALUES ('optimize')")?;
    if !is_merged(conn)? {
        conn.execute_batch(REBUILD)?;
    }
    Ok(())
}

/// Is the search index one part at its highest level, or empty? This reads the
/// record in which FTS5 keeps the index's structure
/// (`fts5StructureDecode` in its fts5_index.c). False where it is another, as
/// that of a table with `contentless_delete` is.
fn is_merged(conn: &Connection) -> rusqlite::Result<bool> {
    let record: Vec<u8> = conn
        .prepare("SELECT block FROM memories_fts_data WHERE id = 10")?
        .query_row([], |r| r.get(0))?;
    let rest = record.get(4..).unwrap_or_default();
    if rest.starts_with(&[0xff, 0, 0, 1]) {
        return Ok(false);
    }
    let mut rest = rest.iter();
    // SQLite's numbers, of which these take a few bytes at most.
    let mut number = || {
        let mut out = 0_u64;
        for byte in rest.by_ref().take(8) {
            out = out << 7 | u64::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                return Some(out);
            }
        }
        None
    };
    let mut one_at_the_top = || {
        let (levels, parts, _) = (number()?, number()?, number()?);
        if parts == 0 {
            return Some(true);
        }
        for _ in 1..levels {
            let (_, here) = (number()?, number()?);
            if here > 0 {
                return Some(false);
            }
        }
        Some(parts == 1)
    };
    Ok(one_at_the_top().unwrap_or(false))
}

/// The seq of the last row that says something was forgotten, 0 for none.
fn last_erased(conn: &Connection) -> rusqlite::Result<i64> {
    conn.prepare("SELECT coalesce(max(seq), 0) FROM log WHERE kind = ?")?
        .query_row([ERASED], |r| r.get(0))
}

/// What meta says under `key`, 0 where that is no number.
fn seq_of(conn: &Connection, key: &str) -> rusqlite::Result<i64> {
    conn.prepare("SELECT coalesce(max(CAST(value AS INTEGER)), 0) FROM meta WHERE key = ?")?
        .query_row([key], |r| r.get(0))
}

/// Say `seq` under `key`, unless another connection said more.
fn put_seq(conn: &Connection, key: &str, seq: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?, CAST(? AS TEXT)) ON CONFLICT(key) DO UPDATE \
         SET value = excluded.value WHERE CAST(excluded.value AS INTEGER) > CAST(value AS INTEGER)",
        params![key, seq],
    )
    .map(drop)
}

/// The row numbers of the tombstones, by which the digest names them.
fn tombstone_rows(conn: &Connection) -> rusqlite::Result<Vec<i64>> {
    conn.prepare("SELECT rowid FROM tombstones ORDER BY rowid")?
        .query_map([], |r| r.get(0))?
        .collect()
}
