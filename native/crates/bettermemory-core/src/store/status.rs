//! `Store.status` (`store.py` 2014-2041, unit storetail): what doctor's
//! report and `bettermemory stats` say of one store. README, "The store's
//! read tail".

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use super::journal::{count_episodes, JournalError};
use super::key_state::StateError;
use super::open::WritableStore;
use super::record_reads::{count_memories, ReadError};
use super::tombstone_reads::count_tombstones;
use super::{beside, sql_value, StoreError};
use crate::log::ring::KeyFiles;
use crate::pyvalue::{PyError, PyValue};
use crate::unicode;

/// `Store.status()`'s dict, its keys as fields.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub path: PathBuf,
    pub store_id: String,
    /// `int(meta.get("schema_version", "0"))`.
    pub schema_version: PyValue,
    pub engine_version: Option<String>,
    pub memories: i64,
    pub tombstones: i64,
    pub episodes: i64,
    pub log_rows: i64,
    /// The sizes of the file and of its `-wal`, each where it can be
    /// stat'ed.
    pub size_bytes: u64,
    pub key_fingerprint: Option<String>,
    pub key_present: bool,
    pub keys_dir: PathBuf,
    /// The head checkpoint's seq as the head file holds it.
    pub head_seq: Option<PyValue>,
}

/// What `Store.status` raised.
#[derive(Debug)]
pub enum StatusError {
    /// The head checkpoint's read (`KeyRing.read_head`).
    Head(StateError),
    /// SQLite, or a meta cell that is not UTF-8.
    Store(StoreError),
    Read(ReadError),
    Journal(JournalError),
    /// ValueError: `int()` of meta's `schema_version`, or a store id the
    /// key ring refuses (`KeyRing`).
    Value(PyError),
}

impl From<rusqlite::Error> for StatusError {
    fn from(e: rusqlite::Error) -> Self {
        StatusError::Store(StoreError::Sqlite(e))
    }
}

/// `Store.meta()`: `{str(key): str(value)}` read in key order, so where
/// two rows' keys have one `str()` the later row's value is kept, as the
/// dict comprehension keeps it. Status reads it by key only, so the map
/// does not keep the order; one pass, however many rows meta holds.
fn meta(conn: &Connection) -> Result<HashMap<String, String>, StoreError> {
    let mut statement = conn.prepare("SELECT key, value FROM meta ORDER BY key")?;
    let mut rows = statement.query([])?;
    let mut out = HashMap::new();
    while let Some(row) = rows.next()? {
        let key = sql_value(row.get_ref(0)?)?.py_str();
        let value = sql_value(row.get_ref(1)?)?.py_str();
        out.insert(key, value);
    }
    Ok(out)
}

/// `Store.status()` of the store file `path` on `conn`, whose key ring is
/// `ring` (`key_present`: the store holds its key), in the reference's
/// order: the sizes, the head, meta, then the counts. The `-wal` is the
/// file's name with `-wal` after it, for every name (stated difference
/// D1: the reference spells it `with_suffix(suffix + "-wal")`, which
/// raises ValueError for a name without a suffix).
pub fn status(
    conn: &Connection,
    path: &Path,
    store_id: &str,
    ring: &KeyFiles,
    key_present: bool,
) -> Result<Status, StatusError> {
    let size_bytes = [path.to_path_buf(), beside(path, "-wal")]
        .iter()
        .filter_map(|sibling| fs::metadata(sibling).ok())
        .map(|m| m.len())
        .sum();
    let head = super::key_read::read_head(ring).map_err(StatusError::Head)?;
    let meta = meta(conn).map_err(StatusError::Store)?;
    let get = |key: &str| meta.get(key).cloned();
    let schema_version = unicode::cps(&get("schema_version").unwrap_or_else(|| "0".to_owned()));
    let schema_version =
        crate::pyvalue::int_from_str(&schema_version).map_err(StatusError::Value)?;
    Ok(Status {
        path: path.to_path_buf(),
        store_id: store_id.to_owned(),
        schema_version,
        engine_version: get("engine_version"),
        memories: count_memories(conn).map_err(StatusError::Read)?,
        tombstones: count_tombstones(conn).map_err(StatusError::Read)?,
        episodes: count_episodes(conn).map_err(StatusError::Journal)?,
        log_rows: conn.query_row("SELECT COUNT(*) FROM log", [], |r| r.get(0))?,
        size_bytes,
        key_fingerprint: get("key_fingerprint"),
        key_present,
        keys_dir: ring.keys_dir().to_path_buf(),
        head_seq: head.map(|h| h.seq),
    })
}

impl WritableStore {
    /// [`status`] of this store, which holds its key.
    pub fn status(&self) -> Result<Status, StatusError> {
        let ring = KeyFiles::new(self.keys_dir(), &PyValue::str(self.store_id()))
            .map_err(|_| StatusError::Value(PyError::ValueError))?;
        status(self.connection(), self.path(), self.store_id(), &ring, true)
    }
}
