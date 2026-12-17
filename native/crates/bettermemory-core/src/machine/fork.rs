//! `machine.check_import_fork` (`machine.py` 389-403): the fork rule of
//! design 8.7 (E26 e), run for each record an import or a sync brings.
//!
//! A record that carries this store's own store id and that this store
//! never wrote shows the store was copied whole and both copies wrote.
//! The store then takes a new store id with a `store_forked` row. The
//! reference's steps, in its order:
//!
//! 1. a record that carries no store id is no fork, and the store is not
//!    read;
//! 2. `store.membership_store_id` is read (RuntimeError where meta holds
//!    none) and compared with the carried id as Python compares two `str`
//!    values, code point by code point;
//! 3. `store.wrote_record(record_id)`: a record this store wrote is its
//!    own export brought back;
//! 4. `store.reissue_membership_store_id(record_id=, source=)`, with no
//!    session.
//!
//! The carried id is given as code points, so one holding a lone
//! surrogate (which no stored id equals) is compared, not refused. The
//! record id and the source are `&str`, as the store's writers take them.

use std::io;
use std::path::Path;

use crate::store::create::Provider;
use crate::store::membership::{membership_store_id, wrote_record};
use crate::store::open::WritableStore;
use crate::store::tx::{Committed, Transaction};
use crate::store::write::WriteError;

/// The store ids of a fork: `(old, new)` as the reference returns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forked {
    /// The id the store carried, which the copy still carries.
    pub old: String,
    /// The id the store takes.
    pub new: String,
}

impl From<(String, String)> for Forked {
    fn from((old, new): (String, String)) -> Self {
        Forked { old, new }
    }
}

/// Whether steps 1 to 3 find a fork: the carried id is this store's and
/// the store never wrote the record.
fn forked(
    conn: &rusqlite::Connection,
    path: &Path,
    record_store_id: Option<&[u32]>,
    record_id: &str,
) -> Result<bool, WriteError> {
    let Some(carried) = record_store_id else {
        return Ok(false);
    };
    let own = membership_store_id(conn, path)?;
    if !own.chars().map(u32::from).eq(carried.iter().copied()) {
        return Ok(false);
    }
    Ok(!wrote_record(conn, record_id)?)
}

/// `check_import_fork(store, record_store_id=, record_id=, source=)` on a
/// store with no transaction open: the fork's ids with what the reissue
/// committed, or None when it is no fork. The new id is drawn
/// (`Provider::membership_store_id`) only for a fork.
pub fn check_import_fork(
    store: &mut WritableStore,
    provider: &mut dyn Provider,
    record_store_id: Option<&[u32]>,
    record_id: &str,
    source: &str,
) -> Result<Option<(Forked, Committed)>, WriteError> {
    let path = store.path().to_owned();
    if !forked(store.connection(), &path, record_store_id, record_id)? {
        return Ok(None);
    }
    let (ids, committed) = store.reissue_membership_store_id(provider, record_id, source, None)?;
    Ok(Some((ids.into(), committed)))
}

/// `check_import_fork` inside an open transaction (the reference inside a
/// `Store.batch()`): the reads see the transaction's own writes, and the
/// new id is drawn by `draw` only for a fork, before the reissue's nested
/// transaction, as the reference draws it. `path` is the store's, for the
/// RuntimeError of a meta without the id.
pub fn check_import_fork_in(
    tx: &mut Transaction<'_>,
    path: &Path,
    draw: &mut dyn FnMut() -> io::Result<String>,
    record_store_id: Option<&[u32]>,
    record_id: &str,
    source: &str,
) -> Result<Option<Forked>, WriteError> {
    if !forked(tx.connection(), path, record_store_id, record_id)? {
        return Ok(None);
    }
    let new = draw().map_err(WriteError::Clock)?;
    let ids = tx.reissue_membership_store_id(path, &new, record_id, source, None)?;
    Ok(Some(ids.into()))
}
