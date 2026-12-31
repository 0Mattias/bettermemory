//! What a record's links object to a search hit or a shown record
//! (`_response.py` 1607-1743, 1897-1992): `ResponseBuilder.attach_link_annotations`,
//! `_admitted_ids` and `contradicting_ids`. The store's two use-event reads
//! are in [`ObjectionStore`] for `attach_recent_negative_outcomes` and
//! `recent_rejections`, a later unit.
//!
//! Every store read is a method of [`ObjectionStore`] and the caller's
//! LINKS admission is [`ObjectionAdmission`]; each answers `Result`, and
//! the functions catch exactly the error classes the reference's `except`
//! clauses catch at that read, letting every other one escape.

use std::collections::{HashMap, HashSet};

use crate::admission::EveryRecord;
use crate::datetime::DateTime;
use crate::models_text::first_summary_line;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::response_links::{candidate_link_rows, LinkRows};
use crate::response_trust::{set, Row};
use crate::unicode::cps;

/// One link row, the store's `(type, other id, note)`.
pub type Edge = (PyStr, PyStr, Option<PyStr>);

/// `links_for_many`'s answer: per id, its outbound and inbound rows, in
/// the dict's order.
pub type LinkMap = Vec<(PyStr, (Vec<Edge>, Vec<Edge>))>;

/// The class of an error a store read raised, as the reference's `except`
/// clauses tell them apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadError {
    MemoryNotFound,
    Tombstoned,
    /// `OSError` and its subclasses.
    Os,
    /// `sqlite3.Error` and its subclasses.
    Sqlite,
    /// Any other `Exception`, by its class name.
    Other(String),
}

/// An error the admission raised (a homes read, for one), by its class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmissionError(pub String);

/// What escapes one of the functions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Read(ReadError),
    Admission(AdmissionError),
}

impl From<AdmissionError> for Fault {
    fn from(e: AdmissionError) -> Fault {
        Fault::Admission(e)
    }
}

/// `admission.Admission`'s two methods a link read calls, each fallible.
pub trait ObjectionAdmission {
    fn prime(&mut self, ids: &[PyStr]) -> Result<(), AdmissionError>;
    fn admits_id(&mut self, id: &[u32]) -> Result<bool, AdmissionError>;
}

impl ObjectionAdmission for EveryRecord {
    fn prime(&mut self, _ids: &[PyStr]) -> Result<(), AdmissionError> {
        Ok(())
    }

    fn admits_id(&mut self, _id: &[u32]) -> Result<bool, AdmissionError> {
        Ok(true)
    }
}

/// `_admitted_ids`'s filter: the ids the admission admits, primed first.
pub type Admit<'a> = &'a mut dyn FnMut(&[PyStr]) -> Result<Vec<PyStr>, AdmissionError>;

/// The store reads of `attach_link_annotations` and `contradicting_ids`,
/// and the two use-event reads `recent_rejections` makes (`negative_uses`,
/// `events_of_kinds`), which the unit porting it calls.
pub trait ObjectionStore {
    /// `Store.links_for_many(ids)`.
    fn links_for_many(&mut self, ids: &[PyStr]) -> Result<LinkMap, ReadError>;
    /// `Store.load_one(id)`.
    fn load_one(&mut self, id: &[u32]) -> Result<Memory, ReadError>;
    /// `Store.records_linking_to(ids, admit=...)`. An error `admit`
    /// answers escapes this read as the store's own.
    fn records_linking_to(
        &mut self,
        ids: &[PyStr],
        admit: Option<Admit<'_>>,
    ) -> Result<Vec<Memory>, ReadError>;
    /// `Store.scopes_for(ids)`: the active ones among `ids` with their
    /// scopes.
    fn scopes_for(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, Vec<PyStr>)>, ReadError>;
    /// `Store.open_conflict_pairs()`: ``(a, b, pair id)`` for each open pair.
    fn open_conflict_pairs(&mut self) -> Result<Vec<(PyStr, PyStr, PyStr)>, ReadError>;
    /// `Store.negative_uses(since)`.
    fn negative_uses(&mut self, since: &DateTime) -> Result<Vec<Row>, ReadError>;
    /// `Store.events_of_kinds(kinds, since=since, naming=naming)`;
    /// `None` stands for the reference's `naming=None`, every record.
    fn events_of_kinds(
        &mut self,
        kinds: &[&str],
        since: &DateTime,
        naming: Option<&[PyStr]>,
    ) -> Result<Vec<Row>, ReadError>;
}

fn is_load_skip(e: &ReadError) -> bool {
    !matches!(e, ReadError::Other(_))
}

fn same(text: &[u32], word: &str) -> bool {
    text.iter().copied().eq(word.chars().map(u32::from))
}

/// `dict.fromkeys(items)`: each item once, at its first place.
fn first_order<'a>(items: impl IntoIterator<Item = &'a PyStr>) -> Vec<PyStr> {
    let mut seen: HashSet<&PyStr> = HashSet::new();
    items
        .into_iter()
        .filter(|i| seen.insert(i))
        .cloned()
        .collect()
}

/// `candidate_link_rows`' answer as the store's link rows.
fn as_map(rows: LinkRows) -> LinkMap {
    let edge = |(k, o, n): crate::response_links::Edge| (cps(k), o, n);
    rows.into_iter()
        .map(|(id, (o, i))| {
            (
                id,
                (
                    o.into_iter().map(edge).collect(),
                    i.into_iter().map(edge).collect(),
                ),
            )
        })
        .collect()
}

/// The index of each id's last entry: a dict built from the pairs looks
/// an id up to the last rows given for it.
fn index_of(map: &LinkMap) -> HashMap<&PyStr, usize> {
    let mut at = HashMap::new();
    for (i, (id, _)) in map.iter().enumerate() {
        at.insert(id, i);
    }
    at
}

/// The store's answer read as the dict the reference holds: one entry per
/// id, at the id's first place, with the last rows given for it.
fn as_dict(map: LinkMap) -> LinkMap {
    let mut at: HashMap<PyStr, usize> = HashMap::new();
    let mut out: LinkMap = Vec::new();
    for (id, rows) in map {
        match at.get(&id) {
            Some(&i) => out[i].1 = rows,
            None => {
                at.insert(id.clone(), out.len());
                out.push((id, rows));
            }
        }
    }
    out
}

/// `_admitted_ids(admission)` run over `ids`: prime, then keep the ids
/// admitted.
pub fn admitted_ids(
    admission: &mut dyn ObjectionAdmission,
    ids: &[PyStr],
) -> Result<Vec<PyStr>, AdmissionError> {
    admission.prime(ids)?;
    let mut kept = Vec::new();
    for id in ids {
        if admission.admits_id(id)? {
            kept.push(id.clone());
        }
    }
    Ok(kept)
}

/// `store.records_linking_to(ids, admit=_admitted_ids(admission))`.
fn linking_to(
    store: &mut dyn ObjectionStore,
    ids: &[PyStr],
    admission: &mut Option<&mut dyn ObjectionAdmission>,
) -> Result<Vec<Memory>, ReadError> {
    match admission {
        Some(gate) => {
            let mut admit = |ids: &[PyStr]| admitted_ids(&mut **gate, ids);
            store.records_linking_to(ids, Some(&mut admit))
        }
        None => store.records_linking_to(ids, None),
    }
}

/// The `max_per_hit` and `max_total` of `attach_link_annotations` (3, 10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkBounds {
    pub max_per_hit: i64,
    pub max_total: i64,
}

impl Default for LinkBounds {
    fn default() -> Self {
        LinkBounds {
            max_per_hit: 3,
            max_total: 10,
        }
    }
}

/// The records by id, in the dict's order: the first place of an id, the
/// last value given for it.
struct ById {
    order: Vec<Memory>,
    at: HashMap<PyStr, usize>,
}

impl ById {
    fn set(&mut self, id: &PyStr, m: Memory, keep_held: bool) {
        match self.at.get(id) {
            Some(&i) if !keep_held => self.order[i] = m,
            Some(_) => {}
            None => {
                self.at.insert(id.clone(), self.order.len());
                self.order.push(m);
            }
        }
    }
}

/// `ResponseBuilder.attach_link_annotations`: sets `superseded_by` and
/// `contradicts` on the rows of `out` paired with `hits` (the hits' ids)
/// and answers the link rows read, which `contradicting_ids` reuses.
pub fn attach_link_annotations(
    out: &mut [Row],
    hits: &[PyStr],
    memories: &[Memory],
    store: &mut dyn ObjectionStore,
    mut admission: Option<&mut dyn ObjectionAdmission>,
    excluded_scopes: &[PyStr],
    bounds: LinkBounds,
) -> Result<LinkMap, Fault> {
    let mut by_id = ById {
        order: Vec::new(),
        at: HashMap::new(),
    };
    for m in memories {
        by_id.set(&m.fields.id, m.clone(), false);
    }
    let excluded: HashSet<&PyStr> = excluded_scopes.iter().collect();

    let links_map = match store.links_for_many(hits) {
        Ok(map) => as_dict(map),
        Err(_) => {
            if let Ok(sources) = linking_to(store, hits, &mut admission) {
                for source in sources {
                    let id = source.fields.id.clone();
                    by_id.set(&id, source, true);
                }
            }
            as_map(candidate_link_rows(by_id.order.iter(), hits.iter()))
        }
    };
    if let Some(gate) = admission.as_mut() {
        let others: Vec<PyStr> = links_map
            .iter()
            .flat_map(|(_, (o, i))| o.iter().chain(i))
            .map(|(_, oid, _)| oid.clone())
            .collect();
        gate.prime(&others)?;
    }

    let at = index_of(&links_map);
    let mut total: i64 = 0;
    for (row, hit) in out.iter_mut().zip(hits) {
        if total >= bounds.max_total {
            break;
        }
        let Some(&i) = at.get(hit) else { continue };
        let (outbound, inbound) = &links_map[i].1;
        if outbound.is_empty() && inbound.is_empty() {
            continue;
        }
        let superseded_by: Vec<(&PyStr, &Option<PyStr>)> = inbound
            .iter()
            .filter(|(t, _, _)| same(t, "supersedes"))
            .map(|(_, oid, note)| (oid, note))
            .collect();
        let mut seen_c: HashSet<&PyStr> = HashSet::new();
        let contradicts: Vec<(&PyStr, &Option<PyStr>)> = outbound
            .iter()
            .chain(inbound)
            .filter(|(t, oid, _)| same(t, "contradicts") && oid != hit && seen_c.insert(oid))
            .map(|(_, oid, note)| (oid, note))
            .collect();

        let mut emitted: i64 = 0;
        for (key, pairs) in [
            ("superseded_by", superseded_by),
            ("contradicts", contradicts),
        ] {
            let mut resolved = Vec::new();
            for (oid, note) in pairs {
                if emitted >= bounds.max_per_hit || total >= bounds.max_total {
                    break;
                }
                let entry = resolve(oid, note, &mut by_id, store, &mut admission, &excluded)?;
                if let Some(entry) = entry {
                    resolved.push(entry);
                    emitted += 1;
                    total += 1;
                }
            }
            if !resolved.is_empty() {
                set(row, key, PyValue::List(resolved));
            }
        }
    }
    Ok(links_map)
}

/// `_resolve`: the entry of one linked record, or None when it is not
/// admitted, cannot be loaded, or is in an excluded scope. Admission is
/// read before any load.
fn resolve(
    oid: &PyStr,
    note: &Option<PyStr>,
    by_id: &mut ById,
    store: &mut dyn ObjectionStore,
    admission: &mut Option<&mut dyn ObjectionAdmission>,
    excluded: &HashSet<&PyStr>,
) -> Result<Option<PyValue>, Fault> {
    if let Some(gate) = admission.as_mut() {
        if !gate.admits_id(oid)? {
            return Ok(None);
        }
    }
    let i = match by_id.at.get(oid) {
        Some(&i) => i,
        None => match store.load_one(oid) {
            Ok(target) => {
                by_id.set(oid, target, false);
                by_id.at[oid]
            }
            Err(e) if is_load_skip(&e) => return Ok(None),
            Err(e) => return Err(Fault::Read(e)),
        },
    };
    let target = &by_id.order[i];
    if !excluded.is_empty() && target.fields.scopes.iter().any(|s| excluded.contains(s)) {
        return Ok(None);
    }
    let text = |t: &PyStr| PyValue::Str(t.clone());
    Ok(Some(PyValue::Dict(vec![
        (PyValue::str("id"), text(&target.fields.id)),
        (
            PyValue::str("scopes"),
            PyValue::List(target.fields.scopes.iter().map(text).collect()),
        ),
        (
            PyValue::str("summary"),
            PyValue::Str(first_summary_line(&target.fields.body, 80)),
        ),
        (
            PyValue::str("link_note"),
            note.as_ref().map_or(PyValue::None, text),
        ),
    ])))
}

/// `contradicting_ids`: per id of `ids` (first order, each once), the
/// active, admitted records outside `excluded_scopes` it is in a
/// `contradicts` link with, either direction; ids with none are left out.
pub fn contradicting_ids(
    store: &mut dyn ObjectionStore,
    ids: &[PyStr],
    admission: Option<&mut dyn ObjectionAdmission>,
    excluded_scopes: &[PyStr],
    links_map: Option<&LinkMap>,
) -> Result<Vec<(PyStr, Vec<PyStr>)>, Fault> {
    let pick = Pick::Contradicts;
    linked_ids(store, ids, pick, admission, excluded_scopes, links_map)
}

/// `superseding_ids`: per id of `ids`, the active, admitted records outside
/// `excluded_scopes` that supersede it (inbound `supersedes` links); ids
/// with none are left out.
pub fn superseding_ids(
    store: &mut dyn ObjectionStore,
    ids: &[PyStr],
    admission: Option<&mut dyn ObjectionAdmission>,
    excluded_scopes: &[PyStr],
    links_map: Option<&LinkMap>,
) -> Result<Vec<(PyStr, Vec<PyStr>)>, Fault> {
    let pick = Pick::SupersededBy;
    linked_ids(store, ids, pick, admission, excluded_scopes, links_map)
}

/// The link rows `linked_ids` reads: `contradicts` in either direction, or
/// `supersedes` inbound.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Contradicts,
    SupersededBy,
}

/// `_linked_ids`.
fn linked_ids(
    store: &mut dyn ObjectionStore,
    ids: &[PyStr],
    pick: Pick,
    mut admission: Option<&mut dyn ObjectionAdmission>,
    excluded_scopes: &[PyStr],
    links_map: Option<&LinkMap>,
) -> Result<Vec<(PyStr, Vec<PyStr>)>, Fault> {
    let wanted = first_order(ids);
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let primed = links_map.is_some();
    let read;
    let edges: &LinkMap = match links_map {
        Some(map) => map,
        None => {
            read = match store.links_for_many(&wanted) {
                Ok(map) => as_dict(map),
                Err(_) => {
                    let mut records = Vec::new();
                    for id in &wanted {
                        match store.load_one(id) {
                            Ok(m) => records.push(m),
                            Err(e) if is_load_skip(&e) => {}
                            Err(e) => return Err(Fault::Read(e)),
                        }
                    }
                    if let Ok(more) = linking_to(store, &wanted, &mut admission) {
                        records.extend(more);
                    }
                    as_map(candidate_link_rows(records.iter(), wanted.iter()))
                }
            };
            &read
        }
    };
    let at = index_of(edges);
    let empty = (Vec::new(), Vec::new());
    let others: Vec<(PyStr, Vec<PyStr>)> = wanted
        .iter()
        .map(|rid| {
            let (outbound, inbound) = at.get(rid).map_or(&empty, |&i| &edges[i].1);
            let (own, wanted) = match pick {
                Pick::Contradicts => (outbound.as_slice(), "contradicts"),
                Pick::SupersededBy => (&[][..], "supersedes"),
            };
            // One that replaced the other settled which of the two holds.
            let replaced: HashSet<&PyStr> = match pick {
                Pick::Contradicts => outbound
                    .iter()
                    .chain(inbound)
                    .filter(|(kind, _, _)| same(kind, "supersedes"))
                    .map(|(_, other, _)| other)
                    .collect(),
                Pick::SupersededBy => HashSet::new(),
            };
            let found = first_order(
                own.iter()
                    .chain(inbound)
                    .filter(|(kind, other, _)| {
                        same(kind, wanted) && other != rid && !replaced.contains(other)
                    })
                    .map(|(_, other, _)| other),
            );
            (rid.clone(), found)
        })
        .collect();
    let mut candidates = first_order(others.iter().flat_map(|(_, found)| found));
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(gate) = admission.as_mut() {
        if !primed {
            gate.prime(&candidates)?;
        }
        let mut kept = Vec::new();
        for oid in candidates {
            if gate.admits_id(&oid)? {
                kept.push(oid);
            }
        }
        candidates = kept;
    }
    let scopes = if candidates.is_empty() {
        Vec::new()
    } else {
        match store.scopes_for(&candidates) {
            Ok(s) => s,
            Err(ReadError::Os | ReadError::Sqlite) => Vec::new(),
            Err(e) => return Err(Fault::Read(e)),
        }
    };
    let excluded: HashSet<&PyStr> = excluded_scopes.iter().collect();
    // The reference holds the answer as a dict: a later pair for an id
    // replaces the earlier one.
    let last: HashMap<&PyStr, &Vec<PyStr>> = scopes.iter().map(|(oid, tags)| (oid, tags)).collect();
    let readable: HashSet<&PyStr> = last
        .into_iter()
        .filter(|(_, tags)| !tags.iter().any(|t| excluded.contains(t)))
        .map(|(oid, _)| oid)
        .collect();
    Ok(others
        .into_iter()
        .filter_map(|(rid, found)| {
            let kept: Vec<PyStr> = found.into_iter().filter(|o| readable.contains(o)).collect();
            (!kept.is_empty()).then_some((rid, kept))
        })
        .collect())
}

/// Per id, the open pairs it is in: each the other id and the pair's.
pub type Disputes = Vec<(PyStr, Vec<(PyStr, PyStr)>)>;

/// `_response_objections.disputing`: the [`Disputes`] of `ids`; ids in none
/// are left out. A read
/// that raises `OSError` or `sqlite3.Error` answers none.
pub fn disputing(
    store: &mut dyn ObjectionStore,
    ids: &[PyStr],
    admission: Option<&mut dyn ObjectionAdmission>,
    excluded_scopes: &[PyStr],
) -> Result<Disputes, Fault> {
    let pairs = match store.open_conflict_pairs() {
        Ok(pairs) => pairs,
        Err(ReadError::Os | ReadError::Sqlite) => return Ok(Vec::new()),
        Err(e) => return Err(Fault::Read(e)),
    };
    let mut found = Disputes::new();
    for (a, b, pair) in pairs {
        for (one, other) in [(&a, &b), (&b, &a)] {
            if !ids.contains(one) {
                continue;
            }
            let row = (other.clone(), pair.clone());
            match found.iter_mut().find(|(id, _)| id == one) {
                Some((_, rows)) => rows.push(row),
                None => found.push((one.clone(), vec![row])),
            }
        }
    }
    let mut others = first_order(found.iter().flat_map(|(_, rows)| rows).map(|(o, _)| o));
    if others.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(gate) = admission {
        others = admitted_ids(gate, &others)?;
    }
    let scopes = if others.is_empty() {
        Vec::new()
    } else {
        match store.scopes_for(&others) {
            Ok(scopes) => scopes,
            Err(ReadError::Os | ReadError::Sqlite) => return Ok(Vec::new()),
            Err(e) => return Err(Fault::Read(e)),
        }
    };
    let readable: HashSet<&PyStr> = scopes
        .iter()
        .filter(|(_, tags)| !tags.iter().any(|t| excluded_scopes.contains(t)))
        .map(|(id, _)| id)
        .collect();
    Ok(found
        .into_iter()
        .filter_map(|(id, rows)| {
            let kept: Vec<_> = rows
                .into_iter()
                .filter(|(other, _)| readable.contains(other))
                .collect();
            (!kept.is_empty()).then_some((id, kept))
        })
        .collect())
}
