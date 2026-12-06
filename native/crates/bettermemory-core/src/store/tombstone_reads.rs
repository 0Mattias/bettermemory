//! The tombstone reads of `store_records.py` and its two listings, each
//! over a `&Connection` (the reference's `self._conn`): `get_tombstone`,
//! `tombstone_links`, `iter_tombstones`, `iter_tombstone_rows`,
//! `count_tombstones`, `load_tombstones`, `load_tombstone`,
//! `list_summaries` and `list_tombstones`. The rule, with the reference's
//! lines, is the README's "The remaining plain reads of the records".

use rusqlite::Connection;

use super::record_reads::{
    col, each_row, first_row, load_all, not_found, py_int_text, py_items, py_text, text_opt,
    ReadError,
};
use crate::datetime::DateTime;
use crate::pyvalue::{repr_str, PyStr, PyValue};
use crate::records::rows::{self, Row};
use crate::records::summaries::{summaries, tombstone_summaries, MemorySummary, TombstonedSummary};
use crate::records::{is_valid_ulid, MemoryLink, Tombstone};
use crate::unicode;

/// `_TOMBSTONE_SELECT` (`store_records.py:105-108`) as the reference
/// spells it.
macro_rules! tombstone_select {
    () => {
        "SELECT tombstones.*, (SELECT payload FROM log WHERE mac = tombstones.log_mac \
         AND kind = 'tombstone_put' LIMIT 1) AS attestation_payload FROM tombstones"
    };
}

const TOMBSTONE_ONE: &str = concat!(tombstone_select!(), " WHERE id = ?");
const TOMBSTONES_REMOVED: &str = concat!(tombstone_select!(), " ORDER BY removed, rowid");
const TOMBSTONES_NEWEST: &str = concat!(tombstone_select!(), " ORDER BY removed DESC, rowid DESC");

/// A tombstone with what its row keeps beside the record
/// (`store_schema.TombstoneRow`, 590-602): what the mirror writes.
#[derive(Clone, Debug, PartialEq)]
pub struct MirrorTombstoneRow {
    pub tombstone: Tombstone,
    pub provenance: String,
    pub filename: Option<String>,
    /// `list(_load_json(links_json, []))`: the stored entries, unvalidated.
    pub links: Vec<PyValue>,
    /// `int(corroborations)`: the Python int's decimal text.
    pub corroborations: String,
    pub last_corroborated: Option<DateTime>,
}

fn to_tombstone(row: &Row) -> Result<Tombstone, ReadError> {
    rows::tombstone(row).map_err(ReadError::Record)
}

/// Each row of `sql` through `each`, in the statement's order; the first
/// error ends the read.
fn each_tombstone_row(
    conn: &Connection,
    sql: &str,
    each: impl FnMut(Row) -> Result<(), ReadError>,
) -> Result<(), ReadError> {
    let mut statement = conn.prepare_cached(sql)?;
    each_row::<ReadError>(&mut statement, &[], each)
}

fn tombstones(conn: &Connection, sql: &str) -> Result<Vec<Tombstone>, ReadError> {
    let mut out = Vec::new();
    each_tombstone_row(conn, sql, |row| {
        out.push(to_tombstone(&row)?);
        Ok(())
    })?;
    Ok(out)
}

/// `get_tombstone` (597-603): NotFoundError (the id's `repr`) for no row.
pub fn get_tombstone(conn: &Connection, memory_id: &str) -> Result<Tombstone, ReadError> {
    match first_row(conn, TOMBSTONE_ONE, memory_id)? {
        Some(row) => to_tombstone(&row),
        None => Err(not_found(memory_id)),
    }
}

/// `tombstone_links` (606-616): every entry of the row's `links_json`
/// validated as a `MemoryLink`; NotFoundError for no row.
pub fn tombstone_links(conn: &Connection, memory_id: &str) -> Result<Vec<MemoryLink>, ReadError> {
    let Some(row) = first_row(
        conn,
        "SELECT links_json FROM tombstones WHERE id = ?",
        memory_id,
    )?
    else {
        return Err(not_found(memory_id));
    };
    let entries = rows::load_json(col(&row, "links_json"), PyValue::List(Vec::new()))
        .map_err(ReadError::Record)?;
    py_items(entries)?
        .iter()
        .map(|entry| MemoryLink::from_value(entry).map_err(ReadError::Record))
        .collect()
}

/// `list(iter_tombstones())` (619-621): every tombstone, by `removed`
/// as text, then rowid.
pub fn iter_tombstones(conn: &Connection) -> Result<Vec<Tombstone>, ReadError> {
    tombstones(conn, TOMBSTONES_REMOVED)
}

/// `list(iter_tombstone_rows())` (624-635), in removal order: each
/// field read in the order the reference's keyword arguments are.
pub fn iter_tombstone_rows(conn: &Connection) -> Result<Vec<MirrorTombstoneRow>, ReadError> {
    let mut out = Vec::new();
    each_tombstone_row(conn, TOMBSTONES_REMOVED, |row| {
        let tombstone = to_tombstone(&row)?;
        let provenance = py_text(col(&row, "provenance"))?;
        let filename = text_opt(col(&row, "filename"))?;
        let links = rows::load_json(col(&row, "links_json"), PyValue::List(Vec::new()))
            .map_err(ReadError::Record)?;
        let links = py_items(links)?;
        let corroborations = py_int_text(col(&row, "corroborations"))?;
        let last_corroborated =
            rows::dt_opt(col(&row, "last_corroborated")).map_err(ReadError::Record)?;
        out.push(MirrorTombstoneRow {
            tombstone,
            provenance,
            filename,
            links,
            corroborations,
            last_corroborated,
        });
        Ok(())
    })?;
    Ok(out)
}

/// `count_tombstones` (638-639).
pub fn count_tombstones(conn: &Connection) -> Result<i64, ReadError> {
    Ok(conn.query_row("SELECT COUNT(*) FROM tombstones", [], |r| r.get(0))?)
}

/// `load_tombstones` (1077-1084): most recently removed first, the later
/// row first among equal stamps.
pub fn load_tombstones(conn: &Connection) -> Result<Vec<Tombstone>, ReadError> {
    tombstones(conn, TOMBSTONES_NEWEST)
}

/// `list_summaries(scopes)` (1053-1074): `load_all` body-stripped, kept
/// when it carries one of `scopes` (None or empty keeps every record).
pub fn list_summaries(
    conn: &Connection,
    scopes: Option<&[PyStr]>,
) -> Result<Vec<MemorySummary>, ReadError> {
    Ok(summaries(&load_all(conn)?, scopes))
}

/// `list_tombstones(scopes)` (1087-1110): `load_tombstones`
/// body-stripped, filtered as `list_summaries` filters.
pub fn list_tombstones(
    conn: &Connection,
    scopes: Option<&[PyStr]>,
) -> Result<Vec<TombstonedSummary>, ReadError> {
    Ok(tombstone_summaries(&load_tombstones(conn)?, scopes))
}

/// `load_tombstone` (1113-1121): MemoryNotFoundError "invalid id: '...'"
/// for an id `is_valid_ulid` refuses, "no tombstone with id X" for no row.
pub fn load_tombstone(conn: &Connection, memory_id: &[u32]) -> Result<Tombstone, ReadError> {
    if !is_valid_ulid(memory_id) {
        let mut message = unicode::cps("invalid id: ");
        message.extend(repr_str(memory_id));
        return Err(ReadError::Raised {
            class: "MemoryNotFoundError",
            message,
        });
    }
    // A ULID is ASCII.
    let id: String = memory_id
        .iter()
        .filter_map(|&c| char::from_u32(c))
        .collect();
    match first_row(conn, TOMBSTONE_ONE, &id)? {
        Some(row) => to_tombstone(&row),
        None => Err(ReadError::raised(
            "MemoryNotFoundError",
            &format!("no tombstone with id {id}"),
        )),
    }
}
