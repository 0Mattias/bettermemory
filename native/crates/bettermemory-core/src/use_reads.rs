//! The store's reads of its `use` rows and of the pending conflict pairs
//! (`store_index.py`): `pending_conflict_pairs`, `open_conflict_pairs` and
//! `contradicted_at` with `_contradictions`, each over a `&Connection` (the
//! reference's `self._conn`). The memo the reference keeps on the store
//! object (`_contradicted_held`) is [`UseReads`], a value
//! the store's owner holds beside its connection. The rule, with the
//! reference's lines, is the README's "The use reads".

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension};

use crate::conflicts::body_hash;
use crate::datetime::{parse_record_dt, DateTime};
use crate::json::{self, LoadError};
use crate::pyvalue::{int_from_str, py_int, PyError, PyStr, PyValue};
use crate::store::event_reads::EventReadError;
use crate::store::{sql_value, SqlValue};
use crate::unicode;

const HEAD: &str = "SELECT seq, mac FROM log ORDER BY seq DESC LIMIT 1";
const MAC_AT: &str = "SELECT mac FROM log WHERE seq = ?";
const CONTRADICTED: &str = "SELECT ts, payload FROM log WHERE kind = 'use' AND seq > ? \
     AND seq <= ? AND json_valid(payload) \
     AND json_extract(payload, '$.outcome') = 'contradicted' ORDER BY seq";

/// `pending_conflict_pairs`: `(a_id, b_id, pair id)`, each `str()` of the
/// column, for every conflict row whose status is `pending`, by id.
pub fn pending_conflict_pairs(
    conn: &Connection,
) -> Result<Vec<(String, String, String)>, EventReadError> {
    let mut stmt = conn.prepare_cached(
        "SELECT a_id, b_id, id FROM conflicts WHERE status = 'pending' ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push((
            column(row, 0)?.py_str(),
            column(row, 1)?.py_str(),
            column(row, 2)?.py_str(),
        ));
    }
    Ok(out)
}

/// `open_conflict_pairs`: the pairs that still ask something, by id: both
/// memories are active and neither replaces the other, and the pair is
/// pending, or was ruled a contradiction whose link stands while both say
/// what was judged.
pub fn open_conflict_pairs(
    conn: &Connection,
) -> Result<Vec<(String, String, String)>, EventReadError> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, a_id, b_id, status, verdict_hash_a, verdict_hash_b, \
         (SELECT body FROM memories WHERE id = c.a_id), \
         (SELECT body FROM memories WHERE id = c.b_id) \
         FROM conflicts AS c WHERE (status = 'pending' OR status = 'confirmed' \
         AND EXISTS (SELECT 1 FROM memory_links WHERE type = 'contradicts' \
         AND ((source_id = c.a_id AND target_id = c.b_id) \
         OR (source_id = c.b_id AND target_id = c.a_id)))) \
         AND EXISTS (SELECT 1 FROM memories WHERE id = c.a_id) \
         AND EXISTS (SELECT 1 FROM memories WHERE id = c.b_id) \
         AND NOT EXISTS (SELECT 1 FROM memory_links WHERE type = 'supersedes' \
         AND ((source_id = c.a_id AND target_id = c.b_id) \
         OR (source_id = c.b_id AND target_id = c.a_id))) ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let judged = column(row, 3)?.py_str() == "confirmed";
        if judged && (changed(row, 4, 6)? || changed(row, 5, 7)?) {
            continue;
        }
        out.push((
            column(row, 1)?.py_str(),
            column(row, 2)?.py_str(),
            column(row, 0)?.py_str(),
        ));
    }
    Ok(out)
}

/// Whether the body in column `body` is another one than the one judged,
/// whose hash is in column `judged`; never without a hash.
fn changed(row: &rusqlite::Row<'_>, judged: usize, body: usize) -> Result<bool, EventReadError> {
    let judged = match column(row, judged)? {
        SqlValue::Null => return Ok(false),
        hash => hash.py_str(),
    };
    let says = body_hash(&unicode::cps(&column(row, body)?.py_str())).ok();
    Ok(says != Some(judged))
}

/// A fetched column: `sqlite3` decodes every selected column as it
/// fetches the row, so a text that is not UTF-8 raises OperationalError.
fn column(row: &rusqlite::Row<'_>, i: usize) -> Result<SqlValue, EventReadError> {
    sql_value(row.get_ref(i)?).map_err(EventReadError::Store)
}

/// The log's head: `(int(seq), str(mac))`, None for an empty log. The
/// seq is None when `int()` reads a whole number past SQLite's integer,
/// which raises OverflowError only where it is bound ([`bound`]).
fn head(conn: &Connection) -> Result<Option<(Option<i64>, String)>, EventReadError> {
    let mut stmt = conn.prepare_cached(HEAD)?;
    let mut rows = stmt.query([])?;
    match rows.next()? {
        None => Ok(None),
        Some(row) => {
            let seq = py_int_of(&column(row, 0)?)?;
            Ok(Some((seq, column(row, 1)?.py_str())))
        }
    }
}

/// Python's `int()` of a fetched column. The store's `seq` is a rowid
/// alias, so it is always an integer there; a `log` table whose `seq` is
/// not one may hold any value, and the reference's `int(head[0])` reads a
/// real by truncation and a text or a blob as decimal digits (a blob's
/// bytes as ASCII). None stands for a whole number past SQLite's integer.
fn py_int_of(value: &SqlValue) -> Result<Option<i64>, EventReadError> {
    let int = match value {
        SqlValue::Integer(i) => return Ok(Some(*i)),
        SqlValue::Null => Err(PyError::TypeError),
        SqlValue::Real(f) => py_int(&PyValue::Float(*f)),
        SqlValue::Text(t) => int_from_str(&unicode::cps(t)),
        SqlValue::Blob(b) if b.is_ascii() => {
            int_from_str(&b.iter().map(|&c| u32::from(c)).collect::<Vec<u32>>())
        }
        SqlValue::Blob(_) | SqlValue::NotText(_) => Err(PyError::ValueError),
    };
    match int {
        Ok(PyValue::Int(ref digits)) => Ok(digits.parse().ok()),
        Ok(_) => Err(EventReadError::Raised("TypeError")),
        Err(PyError::OverflowError) => Err(EventReadError::Raised("OverflowError")),
        Err(PyError::ValueError) => Err(EventReadError::Raised("ValueError")),
        Err(_) => Err(EventReadError::Raised("TypeError")),
    }
}

/// The head's seq where `sqlite3` binds it: past SQLite's integer it
/// raises OverflowError.
fn bound(seq: Option<i64>) -> Result<i64, EventReadError> {
    seq.ok_or(EventReadError::Raised("OverflowError"))
}

/// Whether the row at `seq` still carries `mac` (`str()` of the column).
fn mac_holds(conn: &Connection, seq: i64, mac: &str) -> Result<bool, EventReadError> {
    let mut stmt = conn.prepare_cached(MAC_AT)?;
    let found = stmt
        .query_row([seq], |r| Ok(sql_value(r.get_ref(0)?)))
        .optional()?;
    match found {
        None => Ok(false),
        Some(value) => Ok(value.map_err(EventReadError::Store)?.py_str() == mac),
    }
}

/// `json.loads` of a payload column: None for a ValueError (the reference
/// skips the row), TypeError for a number, RecursionError raised.
fn load_payload(payload: &SqlValue) -> Result<Option<PyValue>, EventReadError> {
    let loaded = match payload {
        SqlValue::Text(t) => json::loads_detailed(&unicode::cps(t)),
        SqlValue::Blob(b) => json::loads_bytes(b),
        _ => return Err(EventReadError::Raised("TypeError")),
    };
    match loaded {
        Ok(v) => Ok(Some(v)),
        Err(LoadError::Recursion) => Err(EventReadError::Raised("RecursionError")),
        Err(LoadError::Decode | LoadError::IntDigits) => Ok(None),
    }
}

/// `dict.get` by a `str` key: the last entry of a repeated key, as the
/// decoded `dict` keeps it.
fn get<'a>(fields: &'a [(PyValue, PyValue)], name: &str) -> Option<&'a PyValue> {
    let name = unicode::cps(name);
    fields.iter().rev().find_map(|(k, v)| match k {
        PyValue::Str(s) if *s == name => Some(v),
        _ => None,
    })
}

/// Python's `bool()` of a decoded JSON value.
fn truthy(value: &PyValue) -> bool {
    crate::events::truthy(value)
}

/// What one read of the `use` rows covered: the seq it read after and the
/// rows it fetched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadSpan {
    pub after: i64,
    pub rows: usize,
}

#[derive(Clone, Debug)]
struct HeldContradictions {
    seq: i64,
    mac: String,
    newest: BTreeMap<PyStr, DateTime>,
}

/// The per-store memo of `contradicted_at`: the
/// answer held with the seq and MAC of the last row it covers.
#[derive(Clone, Debug, Default)]
pub struct UseReads {
    contradicted: Option<HeldContradictions>,
    last_read: Option<ReadSpan>,
}

impl UseReads {
    pub fn new() -> UseReads {
        UseReads::default()
    }

    /// Where the last call read the `use` rows from, None when it read
    /// none (the memo answered, or nothing was asked).
    pub fn last_read(&self) -> Option<ReadSpan> {
        self.last_read
    }

    /// `contradicted_at`: the newest `use` stamp with outcome
    /// `contradicted` naming each of `ids` (a set: repeats collapse); ids
    /// never contradicted are absent.
    pub fn contradicted_at(
        &mut self,
        conn: &Connection,
        ids: &[PyStr],
    ) -> Result<BTreeMap<PyStr, DateTime>, EventReadError> {
        self.last_read = None;
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let newest = self.contradictions(conn)?;
        Ok(ids
            .iter()
            .filter_map(|id| newest.get(id).map(|at| (id.clone(), *at)))
            .collect())
    }

    /// `_contradictions`: every contradicted id with its newest stamp,
    /// read past the held row while that row keeps its MAC.
    fn contradictions(
        &mut self,
        conn: &Connection,
    ) -> Result<BTreeMap<PyStr, DateTime>, EventReadError> {
        let Some((head_seq, head_mac)) = head(conn)? else {
            return Ok(BTreeMap::new());
        };
        let mut after = 0;
        let mut newest = BTreeMap::new();
        if let Some(held) = &self.contradicted {
            if mac_holds(conn, held.seq, &held.mac)? {
                if Some(held.seq) == head_seq {
                    return Ok(held.newest.clone());
                }
                after = held.seq;
                newest = held.newest.clone();
            }
        }
        let head_seq = bound(head_seq)?;
        let mut stmt = conn.prepare_cached(CONTRADICTED)?;
        let mut rows = stmt.query([after, head_seq])?;
        let mut span = ReadSpan { after, rows: 0 };
        self.last_read = Some(span);
        while let Some(row) = rows.next()? {
            let ts = column(row, 0)?;
            let payload = column(row, 1)?;
            span.rows += 1;
            self.last_read = Some(span);
            let loaded = load_payload(&payload)?;
            let Some(PyValue::Dict(fields)) = &loaded else {
                continue;
            };
            let contradicted = PyValue::str("contradicted");
            if get(fields, "outcome") != Some(&contradicted) {
                continue;
            }
            let ids = match get(fields, "ids") {
                Some(v) if truthy(v) => Some(v),
                _ => get(fields, "memory_ids"),
            };
            let Some(PyValue::List(ids)) = ids else {
                continue;
            };
            let Ok(stamp) = parse_record_dt(&unicode::cps(&ts.py_str())) else {
                continue;
            };
            for id in ids {
                if let PyValue::Str(id) = id {
                    let newer = newest
                        .get(id)
                        .is_none_or(|previous: &DateTime| later(&stamp, previous));
                    if newer {
                        newest.insert(id.clone(), stamp);
                    }
                }
            }
        }
        self.contradicted = Some(HeldContradictions {
            seq: head_seq,
            mac: head_mac,
            newest: newest.clone(),
        });
        Ok(newest)
    }
}

/// `stamp > previous` of two aware datetimes: by the instant.
fn later(stamp: &DateTime, previous: &DateTime) -> bool {
    stamp.instant_us() > previous.instant_us()
}
