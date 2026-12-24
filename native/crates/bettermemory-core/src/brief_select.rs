//! `recall._select_brief` (`recall.py` 388-526) with `_not_outside`
//! (378-385), and the `recall_suppressed` payload of
//! `_note_brief_suppressed` (1168-1186): the brief's two lists for a
//! caller in a project, over the pieces unit recall_brief-1 built.
//!
//! The decisions are [`select_brief`] over a [`SelectReads`]: the
//! standing ids, the records read by id, the verified labels, the
//! outside rows, the probe's pool and the newest records under the
//! POOL_PREFILTER admission, the SESSION_BRIEF admission's prime and
//! test, `in_force`, the contradicted stamps, the deliverable rows, the
//! suppressed reason and the ranker. The daemon's reads are
//! [`LiveSelect`], over the worker's reading connection.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use rusqlite::Connection;

use crate::admission_handle::AdmissionHandle;
use crate::datetime::DateTime;
use crate::in_force::in_force;
use crate::live::store::LiveStore;
use crate::pyvalue::{PyStr, PyValue};
use crate::recall::choose::{contradiction_open, ChoiceMemory, DELIVERED_PROVENANCE};
use crate::recall_brief::select::{delivered, ranked, suppressed_reason, TrustRead};
use crate::recall_brief::{ranked_by, BriefSelection};
use crate::recall_prompt::PyException;
use crate::recall_settle::interrupted::Settings;
use crate::records::Memory;
use crate::store::caller::{Resolution, Surface};
use crate::store::pool::{self, Filters, PoolReader, POOL_SIZE};
use crate::store::provenance::{Provenance, TrustRow};
use crate::store_bind::StandingReads;
use crate::unicode::{cps, py_strip};

/// `BRIEF_STANDING`: the standing list's length at most.
pub const BRIEF_STANDING: i64 = 8;
/// `BRIEF_WORK`: the work list's length at most.
pub const BRIEF_WORK: i64 = 8;
/// `BRIEF_PROBE_CHARS`: the owner's words the probe holds at most.
pub const BRIEF_PROBE_CHARS: i64 = 12_000;
/// `_SUPPRESSED_NAMED`: the withheld records a `recall_suppressed` row names.
pub const SUPPRESSED_NAMED: usize = 8;

/// What `_select_brief` reads; each raise is the reference's, passed up.
pub trait SelectReads {
    /// `_standing.standing_ids(store, admission)`.
    fn standing_ids(&mut self) -> Result<Vec<PyStr>, PyException>;
    /// `store.light_by_ids(ids, seed_tokens=...)`.
    fn light_by_ids(&mut self, ids: &[PyStr]) -> Result<Vec<Memory>, PyException>;
    /// `_delivered(store, memories)`.
    fn delivered(&mut self, memories: &[Memory]) -> Result<Option<Vec<Memory>>, PyException>;
    /// `store.outside_withheld(ids)`.
    fn outside_withheld(&mut self, ids: &[PyStr]) -> Result<HashSet<PyStr>, PyException>;
    /// `resolve_search_pool(store, query, excluded_scopes=set(),
    /// admission=prefilter, size=size).memories`; the probe's pool (the
    /// first call) is the one whose statistics `ranked` prices with.
    fn pool(&mut self, query: &[u32], size: usize) -> Result<Vec<Memory>, PyException>;
    /// `admission.prime(ids)`.
    fn prime(&mut self, ids: &[PyStr]) -> Result<(), PyException>;
    /// `admission.admits_id(id)`.
    fn admits_id(&mut self, id: &[u32]) -> Result<bool, PyException>;
    /// `in_force(store, ids, admission)`: `(history, held)` by id.
    fn in_force(&mut self, ids: &[PyStr]) -> Result<HashMap<PyStr, (bool, bool)>, PyException>;
    /// `store.contradicted_at(ids)`.
    fn contradicted_at(&mut self, ids: &[PyStr]) -> Result<HashMap<PyStr, DateTime>, PyException>;
    /// `store.brief_rows(admit=lambda _s, _h: True,
    /// provenance=_DELIVERED_PROVENANCE)`.
    fn brief_rows(&mut self) -> Result<Vec<PyStr>, PyException>;
    /// `_suppressed_reason(admission, id)`.
    fn suppressed_reason(&mut self, id: &[u32]) -> Result<&'static str, PyException>;
    /// `_ranked(memories, probe, limit=, admission=, pool=, cfg=, now=)`.
    fn ranked(
        &mut self,
        memories: &[Memory],
        probe: &[u32],
        limit: i64,
    ) -> Result<Vec<Memory>, PyException>;
}

fn ids_of(memories: &[Memory]) -> Vec<PyStr> {
    memories.iter().map(|m| m.fields.id.clone()).collect()
}

/// `_not_outside(store, memories)`.
fn not_outside<R: SelectReads + ?Sized>(
    reads: &mut R,
    memories: Vec<Memory>,
) -> Result<Vec<Memory>, PyException> {
    if memories.is_empty() {
        return Ok(memories);
    }
    let outside = reads.outside_withheld(&ids_of(&memories))?;
    Ok(memories
        .into_iter()
        .filter(|m| !outside.contains(&m.fields.id))
        .collect())
}

fn choice(memory: &Memory) -> ChoiceMemory {
    let f = &memory.fields;
    ChoiceMemory {
        id: f.id.clone(),
        body: Vec::new(),
        updated: Some(f.updated),
        last_verified_at: f.last_verified_at,
        source: f.source,
    }
}

/// `_select_brief(store, admission=, probe=, cfg=, now=)`.
pub fn select_brief<R: SelectReads + ?Sized>(
    reads: &mut R,
    probe: &[u32],
) -> Result<BriefSelection, PyException> {
    let by = ranked_by(probe);
    let nothing = || BriefSelection {
        ranked_by: by,
        ..BriefSelection::default()
    };
    let standing_ids = reads.standing_ids()?;
    let light = if standing_ids.is_empty() {
        Vec::new()
    } else {
        reads.light_by_ids(&standing_ids)?
    };
    let Some(standing) = reads.delivered(&light)? else {
        return Ok(nothing());
    };
    let standing = not_outside(reads, standing)?;
    let excluded: HashSet<PyStr> = standing_ids.into_iter().collect();
    let probing = !py_strip(probe).is_empty();
    let pool = reads.pool(probe, POOL_SIZE)?;
    let mut size = POOL_SIZE;
    let mut work;
    loop {
        let newest = if probing || size != POOL_SIZE {
            reads.pool(&[], size)?
        } else {
            pool.clone()
        };
        let ranked: HashSet<&PyStr> = if probing {
            pool.iter().map(|m| &m.fields.id).collect()
        } else {
            HashSet::new()
        };
        let rows: Vec<&Memory> = pool
            .iter()
            .filter(|_| probing)
            .chain(newest.iter().filter(|m| !ranked.contains(&m.fields.id)))
            .collect();
        reads.prime(&rows.iter().map(|m| m.fields.id.clone()).collect::<Vec<_>>())?;
        let mut admitted = Vec::new();
        for memory in rows {
            if !excluded.contains(&memory.fields.id) && reads.admits_id(&memory.fields.id)? {
                admitted.push(memory.clone());
            }
        }
        let Some(found) = reads.delivered(&admitted)? else {
            return Ok(nothing());
        };
        work = not_outside(reads, found)?;
        let mut forced = HashMap::new();
        if !standing.is_empty() || !work.is_empty() {
            let both: Vec<PyStr> = standing
                .iter()
                .chain(&work)
                .map(|m| m.fields.id.clone())
                .collect();
            forced = reads.in_force(&both)?;
        }
        if !work.is_empty() {
            work.retain(|m| {
                let (history, held) = forced.get(&m.fields.id).copied().unwrap_or_default();
                !history && !held
            });
            let contradicted = reads.contradicted_at(&ids_of(&work))?;
            work.retain(|m| !contradiction_open(&choice(m), &contradicted));
        }
        let fresh: HashSet<&PyStr> = newest.iter().map(|m| &m.fields.id).collect();
        let fresh_work = work.iter().filter(|m| fresh.contains(&m.fields.id)).count();
        if newest.len() < size || fresh_work as i64 >= BRIEF_WORK {
            break;
        }
        size = size.saturating_mul(4);
    }
    if standing.is_empty() && work.is_empty() {
        let candidates = reads.brief_rows()?;
        reads.prime(&candidates)?;
        let mut withheld = Vec::new();
        for rid in candidates {
            if !reads.admits_id(&rid)? {
                withheld.push(rid);
            }
        }
        let mut suppressed = Vec::new();
        for rid in withheld.iter().take(SUPPRESSED_NAMED) {
            suppressed.push((rid.clone(), reads.suppressed_reason(rid)?));
        }
        return Ok(BriefSelection {
            suppressed,
            candidates: withheld.len(),
            ..nothing()
        });
    }
    let standing = reads.ranked(&standing, probe, BRIEF_STANDING)?;
    let work = reads.ranked(&work, probe, BRIEF_WORK)?;
    Ok(BriefSelection {
        standing,
        work,
        ..nothing()
    })
}

/// The `recall_suppressed` payload `_note_brief_suppressed` records: None
/// when the selection withheld nothing or the caller has no resolution.
pub fn suppressed_payload(
    resolution: Option<&Resolution>,
    selection: &BriefSelection,
) -> Option<PyValue> {
    let resolution = resolution.filter(|_| !selection.suppressed.is_empty())?;
    let s = PyValue::str;
    let entries = selection
        .suppressed
        .iter()
        .map(|(id, reason)| {
            PyValue::Dict(vec![
                (s("id"), PyValue::Str(id.clone())),
                (s("reason"), s(reason)),
            ])
        })
        .collect();
    Some(PyValue::Dict(vec![
        (s("surface"), s(Surface::SessionBrief.name())),
        (
            s("checkout"),
            resolution
                .checkout
                .clone()
                .map_or(PyValue::None, PyValue::Str),
        ),
        (s("caller_rule"), PyValue::Str(resolution.rule.clone())),
        (s("suppressed"), PyValue::List(entries)),
        (s("candidates"), PyValue::int(selection.candidates as i128)),
    ]))
}

// -- the daemon's reads ---------------------------------------------------------

fn raised(class: &str, e: &dyn std::fmt::Debug) -> PyException {
    PyException {
        class: class.to_owned(),
        message: cps(&format!("{e:?}")),
    }
}

fn strings(ids: &[PyStr]) -> Vec<String> {
    ids.iter().map(|i| crate::json::utf8_text(i)).collect()
}

/// The verified labels, or None for a reader that verifies none.
pub struct Trust<'a>(pub Option<Provenance<'a>>);

impl TrustRead for Trust<'_> {
    type Error = PyException;
    fn trust_rows(&mut self, ids: &[&str]) -> Result<Option<Vec<(String, TrustRow)>>, PyException> {
        match &self.0 {
            None => Ok(None),
            Some(p) => p
                .trust_rows(ids)
                .map_err(|e| raised("OperationalError", &e)),
        }
    }
}

/// `_select_brief`'s reads over the worker's reading connection.
pub struct LiveSelect<'a> {
    pub conn: &'a Connection,
    pub store: &'a LiveStore,
    pub trust: Trust<'a>,
    pub links: StandingReads<'a>,
    /// The SESSION_BRIEF admission.
    pub admission: AdmissionHandle,
    pub pools: &'a PoolReader<'a>,
    /// `admission.on(POOL_PREFILTER)`'s pool filter table.
    pub prefilter: &'a pool::Admission,
    pub settings: &'a Settings,
    pub now: DateTime,
    /// The probe's pool, whose statistics the ranker prices with.
    pub stats: Option<pool::SearchPool<'a, 'a>>,
    /// The index text of every record read with `seed_tokens`: the
    /// standing records' and every pool's, the first read of each kept.
    pub seeds: crate::search::Seeds,
}

impl LiveSelect<'_> {
    fn links_failed(&self) -> Result<(), PyException> {
        match self.links.failed() {
            Some(e) => Err(raised("OperationalError", e)),
            None => Ok(()),
        }
    }
}

impl SelectReads for LiveSelect<'_> {
    fn standing_ids(&mut self) -> Result<Vec<PyStr>, PyException> {
        let mut admission = self.admission.clone();
        let found = crate::standing::standing_ids(&mut self.links, &mut admission, None, false)
            .map_err(|e| raised("OperationalError", &e))?;
        self.links_failed()?;
        Ok(found.iter().map(|i| cps(i)).collect())
    }

    fn light_by_ids(&mut self, ids: &[PyStr]) -> Result<Vec<Memory>, PyException> {
        // `seed_tokens=store.index_spelled_here()`, asked before the read.
        let spelled =
            pool::index_spelled_here(self.conn).map_err(|e| raised("OperationalError", &e))?;
        let seeds = if spelled { Some(&mut self.seeds) } else { None };
        crate::store::record_reads::light_by_ids_seeded(self.conn, &strings(ids), seeds)
            .map_err(|e| raised("OperationalError", &e))
    }

    fn delivered(&mut self, memories: &[Memory]) -> Result<Option<Vec<Memory>>, PyException> {
        delivered(&mut self.trust, memories).map_err(|e| match e {
            crate::recall_brief::DeliveredError::Store(e) => e,
            other => raised("UnicodeEncodeError", &other),
        })
    }

    fn outside_withheld(&mut self, ids: &[PyStr]) -> Result<HashSet<PyStr>, PyException> {
        match crate::recall_hook::prompt::outside_withheld(self.conn, ids) {
            (_, Some(e)) => Err(raised("OperationalError", &e)),
            (found, None) => Ok(found),
        }
    }

    fn pool(&mut self, query: &[u32], size: usize) -> Result<Vec<Memory>, PyException> {
        let filters = Filters {
            scopes: None,
            excluded: &[],
            admission: Some(self.prefilter),
            client: None,
            model: None,
        };
        let found = self
            .pools
            .resolve_search_pool(
                &crate::json::utf8_text(query),
                &filters,
                size,
                Some(crate::store::digest::fingerprint()),
            )
            .map_err(|e| raised("OperationalError", &e))?;
        let memories = found.memories().to_vec();
        for (id, text) in found.seeds() {
            self.seeds.entry(id.clone()).or_insert_with(|| text.clone());
        }
        if self.stats.is_none() {
            self.stats = Some(found);
        }
        Ok(memories)
    }

    fn prime(&mut self, ids: &[PyStr]) -> Result<(), PyException> {
        self.admission
            .try_prime(&strings(ids))
            .map_err(|e| raised("OperationalError", &e))
    }

    fn admits_id(&mut self, id: &[u32]) -> Result<bool, PyException> {
        self.admission
            .try_admits_id(&crate::json::utf8_text(id))
            .map_err(|e| raised("OperationalError", &e))
    }

    fn in_force(&mut self, ids: &[PyStr]) -> Result<HashMap<PyStr, (bool, bool)>, PyException> {
        let found = in_force(&mut self.links, &strings(ids), &mut self.admission);
        self.links_failed()?;
        if let Some(e) = self.admission.error() {
            return Err(raised("OperationalError", &e));
        }
        Ok(found
            .into_iter()
            .map(|f| (cps(&f.asked), (f.history(), f.held)))
            .collect())
    }

    fn contradicted_at(&mut self, ids: &[PyStr]) -> Result<HashMap<PyStr, DateTime>, PyException> {
        self.store
            .uses
            .borrow_mut()
            .contradicted_at(self.conn, ids)
            .map(|m| m.into_iter().collect())
            .map_err(|e| raised("OperationalError", &e))
    }

    fn brief_rows(&mut self) -> Result<Vec<PyStr>, PyException> {
        let labels: Vec<String> = DELIVERED_PROVENANCE
            .iter()
            .map(|l| (*l).to_owned())
            .collect();
        crate::store::reads::brief_rows(self.conn, &labels, None, &mut |_, _| true)
            .map(|ids| ids.iter().map(|i| cps(i)).collect())
            .map_err(|e| raised("OperationalError", &e))
    }

    fn suppressed_reason(&mut self, id: &[u32]) -> Result<&'static str, PyException> {
        suppressed_reason(&self.admission, &crate::json::utf8_text(id))
            .map_err(|e| raised("OperationalError", &e))
    }

    fn ranked(
        &mut self,
        memories: &[Memory],
        probe: &[u32],
        limit: i64,
    ) -> Result<Vec<Memory>, PyException> {
        let failed: RefCell<Option<pool::PoolError>> = RefCell::new(None);
        let stats = self.stats.as_ref();
        let price = |terms: &[String]| match stats.map(|s| s.statistics(terms)) {
            Some(Ok(found)) => found,
            Some(Err(e)) => {
                failed.borrow_mut().get_or_insert(e);
                None
            }
            None => None,
        };
        let provider: Option<crate::search::Provider<'_>> =
            stats.filter(|s| s.priced()).map(|_| &price as _);
        let mut admission = self.admission.clone();
        let mut drift = crate::recall_hook::prompt::Unread;
        let got = ranked(
            memories,
            probe,
            limit,
            &mut admission,
            provider,
            Some(&self.seeds),
            self.settings,
            &self.now,
            &crate::recall_hook::prompt::Unread,
            &mut drift,
        );
        if let Some(e) = failed.into_inner() {
            return Err(raised("OperationalError", &e));
        }
        got.map_err(|e| raised("ValueError", &e))
    }
}
