//! The spelling of `membership_folder.jsonl`
//! (`tests/contract/gen_membership_folder.py`): each case run against the
//! native model over the recording store and stub rungs of
//! `membership_sight_cases`, with rung two a stub that logs
//! `["by_object"]` and answers the case's checkout read from its tables,
//! and the declared spellings the case's `live` table. `_DIR_PATHS` is
//! POSIX for every case, so the rows compare on Windows too.

#![allow(dead_code)]

use std::collections::HashMap;

use bettermemory_core::capture::location::Location;
use bettermemory_core::capture::Manifest;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::membership::sight::{Sight, SightRungs};
use bettermemory_core::membership_folder::FolderReads;
use bettermemory_core::membership_records::records::Checkout;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::cps;

use super::common::membership_core::{raised, tables_of};
use super::common::membership_rows::{enc, field, int, list, name};
use super::ladder;
use super::membership_sight_cases::{l, model, s, text, Model, SightStore, Stubs};

fn st(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn opt(v: Option<&[u32]>) -> PyValue {
    v.map_or(PyValue::None, st)
}

fn strs(v: &[PyStr]) -> PyValue {
    l(v.iter().map(|x| st(x)).collect())
}

fn texts(v: Option<&PyValue>) -> Vec<PyStr> {
    v.map_or_else(Vec::new, |v| list(v).iter().map(text).collect())
}

/// `_resolution(res)`: the whole resolution.
pub fn resolution(r: &Resolution) -> PyValue {
    enc(&l(vec![
        st(&r.outcome),
        opt(r.project.as_deref()),
        opt(r.checkout.as_deref()),
        st(&r.rule),
        opt(r.proposal.as_deref()),
        strs(&r.candidates),
        l(r.witnesses
            .iter()
            .map(|(p, c)| l(vec![st(p), strs(c)]))
            .collect()),
        strs(&r.chain),
        opt(r.tenant.as_deref()),
        strs(&r.lines),
        l(r.rows.iter().map(|x| s(x)).collect()),
        PyValue::Bool(r.remint_token),
    ]))
}

/// `_location(spec)`: the ladder's location with the manifest's entries.
pub fn location(case: &PyValue) -> Location {
    let spec = case
        .get("loc")
        .cloned()
        .unwrap_or(PyValue::Dict(Vec::new()));
    let mut loc = ladder::location(&spec);
    if let Some(entries) = spec.get("mfe") {
        loc.manifest = Some(Manifest {
            name: text(field(&spec, "mf")),
            entries: list(entries)
                .iter()
                .map(|e| {
                    let e = list(e);
                    (text(&e[0]), int(&e[1]).to_string())
                })
                .collect(),
        });
    }
    loc
}

/// The checkout rung two answers, read from the case's tables.
pub fn by_checkout(case: &PyValue) -> Option<Checkout> {
    let by = case.get("by").filter(|b| **b != PyValue::None)?;
    let tables = tables_of(case.get("tables").unwrap_or(&PyValue::Dict(Vec::new())));
    Some(ladder::from_tables(&tables, by, &PyValue::None))
}

/// The spellings the case keeps for its declared folders.
pub fn kept(case: &PyValue) -> Option<HashMap<PyStr, PyStr>> {
    match case.get("live") {
        Some(PyValue::Dict(items)) => Some(items.iter().map(|(k, v)| (text(k), text(v))).collect()),
        _ => None,
    }
}

/// The case's answer on `m` with the rungs `rungs`, spelled as the file
/// spells it.
pub fn answer_with(
    m: &mut Model,
    rungs: &mut dyn SightRungs<SightStore>,
    case: &PyValue,
) -> PyValue {
    let loc = location(case);
    let by = by_checkout(case);
    let kept = kept(case);
    let declared = |folder: &[u32]| kept.as_ref().and_then(|k| k.get(folder).cloned());
    let file = || text(field(case, "file"));
    let flavour = Flavour::Posix;
    match name(field(case, "f")).as_str() {
        "resolve" => {
            let enclosing = texts(case.get("enclosing"));
            let tenant = match case.get("tenant") {
                Some(PyValue::Str(t)) => Some(t.clone()),
                _ => None,
            };
            let mut by_object = |m: &mut Model, _: &Location| {
                m.store().note(l(vec![s("by_object")]));
                Ok(by.clone())
            };
            let reads = FolderReads {
                by_object: &mut by_object,
                declared: &declared,
            };
            match m.resolve_folder_in(flavour, rungs, &loc, &enclosing, tenant.as_deref(), reads) {
                Ok(r) => resolution(&r),
                Err(Sight::Model(e)) => raised(&e),
                Err(Sight::Need(n)) => panic!("no folder needs git's reading: {n:?}"),
            }
        }
        "asked" => match m.asked_folder(&loc) {
            Ok(k) => k.map_or(PyValue::None, |k| st(&k.id)),
            Err(e) => raised(&e),
        },
        "declared" => {
            let pid = text(field(case, "pid"));
            match m.declared_folder_in(flavour, &file(), &pid, &loc, &declared) {
                Ok(b) => PyValue::Bool(b),
                Err(e) => raised(&e),
            }
        }
        "dirs" => match m.declared_dirs(&file()) {
            Ok(dirs) => strs(&dirs),
            Err(e) => raised(&e),
        },
        f => panic!("an unknown case kind {f}"),
    }
}

/// The case's answer and calls, spelled as the file spells them.
pub fn run(case: &PyValue) -> (PyValue, PyValue) {
    let mut m = model(case);
    let mut rungs = Stubs {
        content: Vec::new(),
    };
    let o = answer_with(&mut m, &mut rungs, case);
    let calls = enc(&PyValue::List(m.store().inner.0.borrow().log.clone()));
    (o, calls)
}

/// `cps` for the tests' literals.
pub fn c(text: &str) -> PyStr {
    cps(text)
}
