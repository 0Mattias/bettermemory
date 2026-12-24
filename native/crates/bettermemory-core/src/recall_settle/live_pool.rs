//! `recall_settle._live_pool` over the worker's reading store: the
//! production pool of a probe less the memories whose lifetime has run out
//! (`lifetimes.lapsed_ids`, [`lapsed`]), for the prompt recall and the
//! Stop's audit.

use std::collections::{BTreeMap, HashSet};

use crate::datetime::DateTime;
use crate::lifetimes::lapsed_ids;
use crate::live::store::LiveStore;
use crate::pyvalue::PyStr;
use crate::recall_prompt::PyException;
use crate::records::Memory;
use crate::store::pool::{Filters, PoolReader, SearchPool, MAX_SEARCH_RESULTS, POOL_SIZE};
use crate::store_bind::StandingReads;
use crate::unicode::cps;

/// `_WIDE_POOL`: the rows of the wider pool, drawn once when lapsed
/// records filled the first.
pub const WIDE_POOL: usize = 800;

fn raised(e: &dyn std::fmt::Debug) -> PyException {
    PyException {
        class: "OperationalError".to_owned(),
        message: cps(&format!("{e:?}")),
    }
}

/// `lifetimes.lapsed_ids(store, memories, now=now)`, the log read through
/// the store's own memo.
pub fn lapsed(
    links: &mut StandingReads<'_>,
    store: &LiveStore,
    memories: &[Memory],
    now: &DateTime,
) -> Result<HashSet<PyStr>, PyException> {
    let mut failed = None;
    let mut renewed_at = |ids: &[PyStr]| {
        let conn = store.reader.connection();
        let found = store.uses.borrow_mut().renewed_at(conn, ids);
        found.unwrap_or_else(|e| {
            failed = Some(raised(&e));
            BTreeMap::new()
        })
    };
    let found = lapsed_ids(links, memories, now, &mut renewed_at).map_err(|e| raised(&e))?;
    if let Some(e) = links.failed() {
        return Err(raised(e));
    }
    failed.map_or(Ok(found), Err)
}

/// `lapsed_ids(store, memories, now=now)` with its store and clock held.
pub type LapsedFn<'f> = dyn FnMut(&[Memory]) -> Result<HashSet<PyStr>, PyException> + 'f;

/// `_live_pool(store, query, excluded_scopes=, admission=, now=)`: the
/// pool drawn, for its statistics, and its live memories. `lapsed` is
/// `lapsed_ids` at the probe's `now`.
pub fn live_pool<'r, 's>(
    pools: &'r PoolReader<'s>,
    query: &str,
    filters: &Filters<'r>,
    lapsed: &mut LapsedFn<'_>,
) -> Result<(Vec<Memory>, SearchPool<'r, 's>), PyException> {
    let mut size = POOL_SIZE;
    loop {
        let pool = pools
            .resolve_search_pool(
                query,
                filters,
                size,
                Some(crate::store::digest::fingerprint()),
            )
            .map_err(|e| raised(&e))?;
        let mut memories = pool.memories().to_vec();
        let gone = lapsed(&memories)?;
        memories.retain(|m| !gone.contains(&m.fields.id));
        // `pool.more`: the pool was filled, its hunches counted.
        let more = pool.rowids.len() >= size;
        let enough = memories.len() as i64 >= MAX_SEARCH_RESULTS;
        if gone.is_empty() || !more || enough || size == WIDE_POOL {
            return Ok((memories, pool));
        }
        size = WIDE_POOL;
    }
}
