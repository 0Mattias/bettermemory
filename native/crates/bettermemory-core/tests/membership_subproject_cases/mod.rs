//! The spelling of `membership_subproject.jsonl`
//! (`tests/contract/gen_membership_subproject.py`): each case run against
//! the native model over the recording store of `membership_sight_cases`
//! (the `proposal` kind included), with the fixed clock and the session
//! `S1`, and the builders the kills and robustness tests use.

#![allow(dead_code)]

use std::rc::Rc;

use bettermemory_core::capture::location::{Location, ProjectFileRef};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::membership::{LivenessSeam, Membership, Options};
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::membership_subproject::nested_files;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

use super::common::membership_core::{raised, tables_of, Fake};
use super::common::membership_rows::{enc, field, int, list, name};
use super::ladder;
use super::membership_sight_cases::{l, log_rows, text, Model, SightStore};

fn st(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn opt(v: Option<&[u32]>) -> PyValue {
    v.map_or(PyValue::None, st)
}

/// The model `_run` builds: the case's tables and failure, the fixed
/// clock, the session `S1`.
pub fn model(case: &PyValue) -> Model {
    let tables = tables_of(case.get("tables").unwrap_or(&PyValue::Dict(Vec::new())));
    let fail = match case.get("fail") {
        Some(PyValue::List(f)) => Some((name(&f[0]), int(&f[1]) as usize)),
        _ => None,
    };
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    Membership::new(
        SightStore {
            inner: Rc::new(Fake::new(tables, fail, false)),
            log: log_rows(case),
        },
        cps("M1"),
        Options {
            // The location's own, as the reference's model here has: the
            // files a sighting names are read.
            liveness: LivenessSeam::Default {
                one: Box::new(|_: &Checkout, _: &View| cps("gone")),
                many: Box::new(|todo| todo.iter().map(|_| Some(cps("gone"))).collect()),
            },
            token_writer: None,
            now: Box::new(move || dt),
            session: Some(cps("S1")),
        },
    )
}

/// The case's location.
pub fn location(case: &PyValue) -> Location {
    let spec = case
        .get("loc")
        .cloned()
        .unwrap_or(PyValue::Dict(Vec::new()));
    ladder::location(&spec)
}

/// The checkout `K1` read from the case's tables.
pub fn checkout(case: &PyValue) -> Checkout {
    let tables = tables_of(field(case, "tables"));
    ladder::from_tables(&tables, &PyValue::str("K1"), &PyValue::None)
}

/// `_file_id_in` as the case's `filed` answers it: the id by folder.
pub fn filed(case: &PyValue) -> impl Fn(&[u32]) -> Result<Option<PyStr>, std::io::Error> {
    let known = case.get("filed").cloned();
    move |folder| {
        let id = known.as_ref().and_then(|d| match d {
            PyValue::Dict(pairs) => pairs.iter().find(|(k, _)| text(k) == folder),
            _ => None,
        });
        Ok(id.map(|(_, id)| text(id)))
    }
}

/// The case's answer on `m`, spelled as the file spells it.
pub fn answer_on(m: &mut Model, case: &PyValue) -> PyValue {
    let loc = location(case);
    match name(field(case, "f")).as_str() {
        "sub" => {
            let k = checkout(case);
            match m.subproject(&loc, &k, &text(field(case, "pid")), &filed(case)) {
                Ok((parent, lines)) => l(vec![
                    opt(parent.as_deref()),
                    l(lines.iter().map(|x| st(x)).collect()),
                ]),
                Err(e) => raised(&e),
            }
        }
        "answer" => match m.nested_answer(&cps("K1"), &text(field(case, "dir"))) {
            Ok(a) => opt(a.as_deref()),
            Err(e) => raised(&e),
        },
        "line" => {
            let f: &ProjectFileRef = &loc.files[int(field(case, "file")) as usize];
            let ids: Vec<PyStr> = list(field(case, "ids")).iter().map(text).collect();
            match m.subproject_line(f, &ids[0], &ids[1], &ids[2], &text(field(case, "q"))) {
                Ok(line) => st(&line),
                Err(e) => raised(&e),
            }
        }
        "nested" => l(nested_files(&loc).iter().map(|f| st(&f.id)).collect()),
        f => panic!("an unknown case kind {f}"),
    }
}

/// The case's answer and calls, spelled as the file spells them.
pub fn run(case: &PyValue) -> (PyValue, PyValue) {
    let mut m = model(case);
    let o = answer_on(&mut m, case);
    let calls = enc(&PyValue::List(m.store().inner.0.borrow().log.clone()));
    (o, calls)
}

/// The calls a model made, decoded.
pub fn calls(m: &Model) -> Vec<PyValue> {
    m.store().inner.0.borrow().log.clone()
}

// -- builders for hand-made cases ---------------------------------------------------------

pub fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

pub fn d(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(items.into_iter().map(|(k, v)| (s(k), v)).collect())
}

/// A project row.
pub fn project(id: &str, parent: Option<&str>, tenant: Option<&str>) -> PyValue {
    let o = |v: Option<&str>| v.map_or(PyValue::None, s);
    d(vec![
        ("id", s(id)),
        ("name", s(&id.to_lowercase())),
        ("merged_into", PyValue::None),
        ("provisional", PyValue::None),
        ("parent", o(parent)),
        ("tenant", o(tenant)),
        ("folder", PyValue::Int("0".into())),
        ("boundary", PyValue::Int("0".into())),
        ("minted", s("2026-01-01T00:00:00")),
    ])
}

/// A subproject question of K1 about `dir`, in `state` with `answer`.
pub fn question(id: &str, dir: PyValue, state: &str, answer: Option<&str>) -> PyValue {
    d(vec![
        ("id", s(id)),
        ("checkout", s("K1")),
        ("kind", s("subproject_contradiction")),
        ("candidates_json", l(vec![s("P3")])),
        ("evidence_json", d(vec![("file", s("FA")), ("dir", dir)])),
        ("reason", s("subproject_contradiction")),
        ("line", s("a line")),
        ("state", s(state)),
        ("answer", answer.map_or(PyValue::None, s)),
        ("answered_by", PyValue::None),
        ("signature_json", PyValue::None),
        ("opened", s("2026-01-01T00:00:00")),
    ])
}

pub fn binding(file: &str, pid: &str) -> PyValue {
    d(vec![
        ("file_id", s(file)),
        ("project", s(pid)),
        ("evidence", s("x")),
    ])
}

/// A `sub` case at /w/r over `files` (each `[id, name, dir, boundary]`,
/// nearest first) with the tables given and the checkout K1 of the
/// golden file's first row.
pub fn sub_case(
    golden_checkout: &PyValue,
    files: &[(&str, &str, &str, bool)],
    tables: Vec<(&str, Vec<PyValue>)>,
) -> PyValue {
    let mut fs: Vec<PyValue> = files
        .iter()
        .map(|(i, n, dir, b)| l(vec![s(i), s(n), s(dir), PyValue::Bool(*b), PyValue::None]))
        .collect();
    fs.push(l(vec![
        s("F0"),
        s("r"),
        s("/w/r"),
        PyValue::Bool(false),
        PyValue::None,
    ]));
    let mut spelled = vec![(s("checkouts"), l(vec![golden_checkout.clone()]))];
    for (t, rows) in tables {
        spelled.push((s(t), enc(&l(rows))));
    }
    d(vec![
        ("f", s("sub")),
        ("pid", s("P1")),
        ("tables", PyValue::Dict(spelled)),
        ("loc", d(vec![("files", l(fs))])),
    ])
}
