//! What a paired store gives another device: its forgets, the version each
//! memory stands at, and one memory with all that was signed of it.
//!
//! Asked after [`super::tracked`] has given each change its version, on the
//! same connection. Nothing here is written.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension};

use super::beside;
use super::paired;
use super::record_reads::{get_memory, ReadError};
use super::tombstone_reads::{get_tombstone, tombstone_links};
use super::tracked::{kept, outside_labels, read_failed, version_rows, Kept, Labels};
use super::writers::RecordWriteError;
use crate::pyvalue::PyValue;
use crate::sync::content::{self, Outside, Record};
use crate::sync::rows::Forget;

/// Every forget the store has a signature for, by memory, as it is sent.
pub fn forgets(conn: &Connection) -> rusqlite::Result<BTreeMap<String, PyValue>> {
    let kept = forgets_kept(conn)?.into_iter();
    let sent = kept.map(|forget| (forget.memory_id().to_owned(), forget.sent()));
    Ok(sent.collect())
}

/// The memories that a prune forgot, and no owner by their ids.
pub(super) fn pruned(conn: &Connection) -> rusqlite::Result<BTreeSet<String>> {
    let kept = forgets_kept(conn)?.into_iter();
    let pruned = kept.filter(Forget::is_pruned);
    Ok(pruned.map(|one| one.memory_id().to_owned()).collect())
}

/// The forgets as the store keeps them.
pub(super) fn forgets_kept(conn: &Connection) -> rusqlite::Result<Vec<Forget>> {
    let mut statement =
        conn.prepare("SELECT memory_id, at, device, signature FROM forgets ORDER BY memory_id")?;
    let mut rows = statement.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let text = |i: usize| row.get::<_, String>(i).map(|v| PyValue::str(&v));
        let kept = paired::dict(vec![
            ("memory_id", text(0)?),
            ("at", text(1)?),
            ("device", text(2)?),
            ("signature", text(3)?),
        ]);
        out.extend(Forget::stored(&kept));
    }
    Ok(out)
}

/// The version each memory stands at. One whose versions make no history is
/// left out, as [`super::tracked::Tracked::kept_here`] names it.
pub fn heads(conn: &Connection) -> rusqlite::Result<BTreeMap<String, String>> {
    let rows = version_rows(conn, None)?;
    let of = |(id, rows): (String, Vec<PyValue>)| {
        let kept = kept(&id, &rows).ok()?;
        let head = kept.rows.history().head().to_owned();
        Some((id, head))
    };
    Ok(rows.into_iter().filter_map(of).collect())
}

/// Does the store know `version` of the memory `id`: is it the one that
/// stands, or one that was made knowing it?
pub fn knows(conn: &Connection, id: &str, version: &str) -> Result<bool, RecordWriteError> {
    let rows = version_rows(conn, Some(id))?;
    let kept = rows.get(id).and_then(|rows| kept(id, rows).ok());
    Ok(kept.is_some_and(|kept| kept.rows.history().holds(version)))
}

/// A memory of the store as it stands.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub record: Record,
    pub outside: Option<Outside>,
    /// None while no version of it was made.
    pub kept: Option<Kept>,
}

/// `Ok(Err(why))` where its versions make no history.
pub(super) fn held(
    conn: &Connection,
    id: &str,
) -> Result<Option<Result<Held, String>>, RecordWriteError> {
    held_with(conn, id, None)
}

/// The same, with the `labels` of all memories where they were read before:
/// each time that is a pass over all there are.
pub(super) fn held_with(
    conn: &Connection,
    id: &str,
    labels: Option<&Labels>,
) -> Result<Option<Result<Held, String>>, RecordWriteError> {
    let is_in = |table: &str| {
        conn.prepare_cached(&format!("SELECT 1 FROM {table} WHERE id = ?"))?
            .query_row([id], |_| Ok(()))
            .optional()
            .map(|found| found.is_some())
    };
    let read = |e: ReadError| read_failed(&e);
    let record = if is_in("memories")? {
        Record::Active(get_memory(conn, id).map_err(read)?)
    } else if is_in("tombstones")? {
        let links = tombstone_links(conn, id).map_err(read)?;
        Record::Removed(get_tombstone(conn, id).map_err(read)?, links)
    } else {
        return Ok(None);
    };
    let outside = match labels {
        Some(labels) => labels.get(id).cloned(),
        None => outside_labels(conn, Some(id))?.remove(id),
    };
    let outside = outside.map(|label| label.of_body(&record.fields().body));
    let kept = match version_rows(conn, Some(id))?.get(id) {
        Some(rows) => match kept(id, rows) {
            Ok(kept) => Some(kept),
            Err(why) => return Ok(Some(Err(why))),
        },
        None => None,
    };
    Ok(Some(Ok(Held {
        record,
        outside,
        kept,
    })))
}

/// The memory `id` as it is sent: its signed versions, what it stands at,
/// the salt that shows the two belong together, and what stands beside it
/// ([`super::beside`]), which nobody signs. None for one that is
/// gone, has no version yet, or changed since it got one.
pub fn memory(conn: &Connection, id: &str) -> Result<Option<PyValue>, RecordWriteError> {
    let Some(Ok(held)) = held(conn, id)? else {
        return Ok(None);
    };
    let content = content::of(&held.record, held.outside.as_ref());
    let Some(kept) = held.kept else {
        return Ok(None);
    };
    let Some(salt) = kept
        .salt()
        .filter(|salt| kept.rows.is_text(*salt, &content))
    else {
        return Ok(None);
    };
    let versions = kept.rows.rows().map(|row| row.sent()).collect();
    let mut sent = vec![
        ("content", content),
        ("memory_id", PyValue::str(id)),
        ("salt", PyValue::str(&salt.to_hex())),
        ("versions", PyValue::List(versions)),
    ];
    sent.extend(beside::sent(conn, id)?);
    Ok(Some(paired::dict(sent)))
}
