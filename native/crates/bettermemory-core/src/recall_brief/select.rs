//! `_BriefSelection` (67-77), `_suppressed_reason` (80-89), `_ranked_by`
//! (92-93), `_delivered` (96-110) and `_ranked` (113-167): the pieces
//! `recall._select_brief` builds the brief's two lists from.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::admission_handle::{AdmissionHandle, HandleError};
use crate::commit_legs::NO_HOME;
use crate::datetime::DateTime;
use crate::membership::queries::HomeRow;
use crate::membership_records::records::UNRESOLVED;
use crate::pyvalue::PyStr;
use crate::recall::choose::DELIVERED_PROVENANCE;
use crate::recall_settle::interrupted::Settings;
use crate::records::Memory;
use crate::search::hit::Drift;
use crate::search::outer::{self, Admission, Effects, OuterError, Selection};
use crate::search::snippet::SnippetMemo;
use crate::search::{slice_len, Mode, Options, Provider, SearchError, Seeds};
use crate::store::caller::{Home, Relation};
use crate::store::provenance::{Provenance, ProvenanceError, TrustRow};
use crate::unicode::{self, py_strip};
use crate::verify_anchoring::anchor::AnchorPaths;

/// `_BriefSelection`: the brief's two lists in rank order, or why there
/// is none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BriefSelection {
    pub standing: Vec<Memory>,
    pub work: Vec<Memory>,
    /// "probe" when the owner's words ranked the lists, "recency" when
    /// there were none.
    pub ranked_by: &'static str,
    /// Each withheld record's `{"id": .., "reason": ..}`, in order.
    pub suppressed: Vec<(PyStr, &'static str)>,
    pub candidates: usize,
}

/// `_ranked_by(probe)`: `str.strip` reads whitespace as `str.isspace`.
pub fn ranked_by(probe: &[u32]) -> &'static str {
    if py_strip(probe).is_empty() {
        "recency"
    } else {
        "probe"
    }
}

/// What `_suppressed_reason` asks of the request's admission.
pub trait BriefAdmission {
    type Error;
    /// `admission.home(record_id)`: None for a record with no homes row.
    fn home(&self, id: &str) -> Result<Option<Rc<HomeRow>>, Self::Error>;
    /// `admission.relation(home)`.
    fn relation(&self, home: Option<&Home>) -> Relation;
}

impl BriefAdmission for AdmissionHandle {
    type Error = HandleError;

    fn home(&self, id: &str) -> Result<Option<Rc<HomeRow>>, HandleError> {
        AdmissionHandle::home(self, id)
    }

    fn relation(&self, home: Option<&Home>) -> Relation {
        AdmissionHandle::relation(self, home)
    }
}

/// `_suppressed_reason(admission, memory_id)`: `no_home`, `unresolved`
/// (decision B6), else the home's relation to the caller. The home's
/// read error is passed up unchanged.
pub fn suppressed_reason<A: BriefAdmission + ?Sized>(
    admission: &A,
    id: &str,
) -> Result<&'static str, A::Error> {
    let Some(row) = admission.home(id)? else {
        return Ok(NO_HOME);
    };
    if row.home.unresolved {
        return Ok(UNRESOLVED);
    }
    Ok(admission.relation(Some(&row.home)).name())
}

/// The store's trust read `_delivered` makes: `store.trust_rows(ids)`,
/// in the dict's order (a later row of an id stands, as a dict's
/// assignment does); None when the reader verifies no label.
pub trait TrustRead {
    type Error;
    fn trust_rows(&mut self, ids: &[&str]) -> Result<Option<Vec<(String, TrustRow)>>, Self::Error>;
}

impl TrustRead for Provenance<'_> {
    type Error = ProvenanceError;

    fn trust_rows(
        &mut self,
        ids: &[&str],
    ) -> Result<Option<Vec<(String, TrustRow)>>, ProvenanceError> {
        Provenance::trust_rows(self, ids)
    }
}

/// Why `_delivered` answered nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveredError<E> {
    /// A record's id holds a code point that is not a Unicode scalar (a
    /// lone surrogate): the store's read takes Rust strings, so the port
    /// declines before the read rather than ask for another id.
    NotUnicode,
    /// What the store's read raised, unchanged.
    Store(E),
}

/// `_delivered(store, memories)`: the records whose verified label is
/// `local` or `imported`, in order; None when the store verifies no
/// label. An empty input answers an empty list without a read.
pub fn delivered<S: TrustRead + ?Sized>(
    store: &mut S,
    memories: &[Memory],
) -> Result<Option<Vec<Memory>>, DeliveredError<S::Error>> {
    if memories.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let ids = memories
        .iter()
        .map(|m| unicode::to_string(&m.fields.id))
        .collect::<Option<Vec<String>>>()
        .ok_or(DeliveredError::NotUnicode)?;
    let asked: Vec<&str> = ids.iter().map(String::as_str).collect();
    let Some(rows) = store.trust_rows(&asked).map_err(DeliveredError::Store)? else {
        return Ok(None);
    };
    let trust: HashMap<String, TrustRow> = rows.into_iter().collect();
    Ok(Some(
        memories
            .iter()
            .zip(&ids)
            .filter(|(_, id)| {
                trust
                    .get(id.as_str())
                    .is_some_and(|row| DELIVERED_PROVENANCE.contains(&row.label.as_str()))
            })
            .map(|(m, _)| m.clone())
            .collect(),
    ))
}

/// `cfg.behavior.search_mode or "hybrid"`, checked as `search.search`
/// checks it: a text that is not a mode, or not a sequence of Unicode
/// scalars, is the ranker's ValueError.
fn mode(settings: &Settings) -> Result<Mode, SearchError> {
    let text = unicode::to_string(&settings.probe_mode()).ok_or(SearchError::ValueError)?;
    Mode::parse(&text)
}

/// `_ranked(memories, probe, limit=, admission=, pool=, cfg=, now=)`: the
/// top `limit` of `memories` by `probe` under production's ranker (the
/// configured mode and half-life, the pool's corpus statistics on the
/// probe's search only), the browse order (newest `updated` first)
/// filling the places the ranker leaves; every place when the probe is
/// blank. `seeds` is the index text `seed_memory_tokens` was given for
/// the records read with `seed_tokens`. No hit is anchored and no path claim is read (`anchoring`
/// None, `path_drift` false), so `paths` and `drift` are never called.
#[allow(clippy::too_many_arguments)]
pub fn ranked(
    memories: &[Memory],
    probe: &[u32],
    limit: i64,
    admission: &mut dyn Admission,
    provider: Option<Provider<'_>>,
    seeds: Option<&Seeds>,
    settings: &Settings,
    now: &DateTime,
    paths: &dyn AnchorPaths,
    drift: &mut dyn Drift,
) -> Result<Vec<Memory>, OuterError> {
    if memories.is_empty() {
        return Ok(Vec::new());
    }
    let by_id: HashMap<&[u32], &Memory> = memories
        .iter()
        .map(|m| (m.fields.id.as_slice(), m))
        .collect();
    let memo = SnippetMemo::default();
    let mut search = |query: &[u32], opts: Options<'_>| {
        let mut sel = Selection {
            admission: Some(&mut *admission),
            ..Selection::default()
        };
        let mut fx = Effects {
            anchoring: None,
            paths,
            drift: &mut *drift,
            memo: &memo,
            hydrate: None,
            path_drift: false,
        };
        outer::search(memories, query, now, &opts, &mut sel, &mut fx, None)
    };
    let base = |mode| Options {
        mode,
        half_life_days: settings.half_life_days,
        conversational: settings.conversational,
        seeds,
        ..Options::default()
    };
    let mut picked: Vec<PyStr> = Vec::new();
    if !py_strip(probe).is_empty() {
        let opts = Options {
            max_results: limit,
            corpus_stats_provider: provider,
            ..base(mode(settings)?)
        };
        picked = search(probe, opts)?.into_iter().map(|h| h.id).collect();
    }
    if (picked.len() as i64) < limit {
        let opts = Options {
            max_results: memories.len() as i64,
            allow_empty_query: true,
            ..base(mode(settings)?)
        };
        let mut seen: HashSet<PyStr> = picked.iter().cloned().collect();
        for hit in search(&[], opts)? {
            if seen.insert(hit.id.clone()) {
                picked.push(hit.id);
            }
        }
    }
    let n = slice_len(picked.len(), limit);
    Ok(picked[..n]
        .iter()
        .map(|id| by_id[id.as_slice()].clone())
        .collect())
}
