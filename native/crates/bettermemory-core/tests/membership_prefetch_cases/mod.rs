//! The spelling of `membership_prefetch.jsonl`
//! (`tests/contract/gen_membership_prefetch.py`): each case run against
//! the native model over the recording store of `membership_sight_cases`,
//! the batch of reads a recorder that notes each folder and answers the
//! case's scripted values (a value that is not a string gives no
//! spelling) or fails, and `beside` a stub that notes `["beside"]` and
//! may raise. `_DIR_PATHS` is POSIX for every case.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use bettermemory_core::capture::location::Location;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::membership_folder::{Beside, DeclaredBatch};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::OrderedMap;

use super::common::membership_rows::{enc, field, list, name};
use super::membership_folder_cases::location;
use super::membership_sight_cases::{l, model, s, text, Model};

/// What the stub `beside` raises, as the file spells a raise.
pub fn beside_raised() -> PyValue {
    PyValue::Dict(vec![(
        s("raised"),
        l(vec![s("_BesideRaised"), PyValue::None]),
    )])
}

fn st(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn truthy(v: Option<&PyValue>) -> bool {
    matches!(v, Some(PyValue::Bool(true)))
}

/// The case's locations, each spelled as `gen_membership_ladder` spells one.
pub fn locations(case: &PyValue) -> Vec<Location> {
    list(field(case, "locs"))
        .iter()
        .map(|spec| location(&PyValue::Dict(vec![(s("loc"), spec.clone())])))
        .collect()
}

/// Pairs `[folder, value]` as an ordered map, a non-string value None.
pub fn pairs(v: &PyValue) -> OrderedMap<PyStr, Option<PyStr>> {
    let mut out = OrderedMap::default();
    for p in list(v) {
        let p = list(p);
        let value = match &p[1] {
            PyValue::Str(x) => Some(x.clone()),
            _ => None,
        };
        out.insert(text(&p[0]), value);
    }
    out
}

fn kept_pairs(k: &OrderedMap<PyStr, Option<PyStr>>) -> PyValue {
    l(k.iter()
        .map(|(d, v)| l(vec![st(d), v.as_deref().map_or(PyValue::None, st)]))
        .collect())
}

/// The span's spellings, sorted, as the file spells them.
pub fn spellings(m: &Model) -> PyValue {
    let mut got: Vec<(PyStr, PyStr)> = m.declared_spellings().into_iter().collect();
    got.sort();
    l(got
        .into_iter()
        .map(|(d, v)| l(vec![st(&d), st(&v)]))
        .collect())
}

/// The case's scripted reads: None where the batch fails.
pub fn scripted(case: &PyValue) -> Option<Vec<Option<PyStr>>> {
    match field(case, "reads") {
        PyValue::List(vs) => Some(
            vs.iter()
                .map(|v| match v {
                    PyValue::Str(x) => Some(x.clone()),
                    _ => None,
                })
                .collect(),
        ),
        _ => None,
    }
}

/// A batch that notes each folder it is given in `jobs` and answers
/// `answer`.
pub fn recorder(
    jobs: Arc<Mutex<Vec<PyStr>>>,
    answer: Option<Vec<Option<PyStr>>>,
) -> DeclaredBatch<'static> {
    Box::new(move |todo: &[PyStr]| {
        jobs.lock().unwrap().extend(todo.iter().cloned());
        let answer = answer?;
        assert_eq!(answer.len(), todo.len(), "a value per job");
        Some(answer)
    })
}

/// A batch no call may run.
pub fn never() -> DeclaredBatch<'static> {
    Box::new(|todo: &[PyStr]| panic!("nothing is read here: {todo:?}"))
}

/// `prefetch_declared(m, [], kept=seed)`: the seed's spellings put in
/// the open span.
pub fn seed(m: &mut Model, seed: &PyValue) {
    if matches!(seed, PyValue::List(v) if !v.is_empty()) {
        let mut kept = pairs(seed);
        let r: Result<(), PyValue> =
            m.prefetch_declared_in(Flavour::Posix, &[], None, Some(&mut kept), never());
        r.expect("a seeding raises nothing");
    }
}

/// A `prefetch` case: `o`, `jobs`, `spellings`, `kept_after`, `calls`.
pub fn run_prefetch(case: &PyValue) -> Vec<(&'static str, PyValue)> {
    let mut m = model(case);
    m.store().inner.0.borrow_mut().outer = truthy(case.get("batch"));
    let locs = locations(case);
    let jobs = Arc::new(Mutex::new(Vec::new()));
    let batch = recorder(Arc::clone(&jobs), scripted(case));
    let mut kept = match field(case, "kept") {
        PyValue::None => None,
        v => Some(pairs(v)),
    };
    let beside_kind = field(case, "beside").clone();
    let raises = beside_kind == s("raise");
    let mut stub = move |m: &mut Model| -> Result<(), PyValue> {
        m.store().note(l(vec![s("beside")]));
        if raises {
            return Err(beside_raised());
        }
        Ok(())
    };
    let seed_v = field(case, "seed").clone();
    let call = |m: &mut Model| -> Result<(), PyValue> {
        seed(m, &seed_v);
        let beside: Option<Beside<'_, _, PyValue>> = match beside_kind {
            PyValue::None => None,
            _ => Some(&mut stub),
        };
        m.prefetch_declared_in(Flavour::Posix, &locs, beside, kept.as_mut(), batch)
    };
    let (o, spelled) = if truthy(case.get("span")) {
        m.liveness_held(|m| {
            let o = call(m);
            (o, spellings(m))
        })
    } else {
        (call(&mut m), PyValue::None)
    };
    let jobs = jobs.lock().unwrap().clone();
    let calls = enc(&PyValue::List(m.store().inner.0.borrow().log.clone()));
    vec![
        ("o", o.err().unwrap_or(PyValue::None)),
        (
            "jobs",
            l(jobs
                .iter()
                .map(|d| l(vec![st(d), s("declared_dir")]))
                .collect()),
        ),
        ("spellings", spelled),
        (
            "kept_after",
            kept.as_ref().map_or(PyValue::None, kept_pairs),
        ),
        ("calls", calls),
    ]
}

/// A `todo` case: `o` (the folders `_declared_todo` answers, sorted) and
/// `calls`.
pub fn run_todo(case: &PyValue) -> Vec<(&'static str, PyValue)> {
    let mut m = model(case);
    let loc = locations(case).remove(0);
    let seed_v = case.get("seed").cloned().unwrap_or(PyValue::None);
    let o = m.liveness_held(|m| {
        seed(m, &seed_v);
        m.declared_todo_in(Flavour::Posix, &loc)
    });
    let calls = enc(&PyValue::List(m.store().inner.0.borrow().log.clone()));
    vec![
        ("o", l(o.iter().map(|d| st(d)).collect())),
        ("calls", calls),
    ]
}

/// The case's answers, by the key the file records each under.
pub fn run(case: &PyValue) -> Vec<(&'static str, PyValue)> {
    match name(field(case, "f")).as_str() {
        "prefetch" => run_prefetch(case),
        "todo" => run_todo(case),
        f => panic!("an unknown case kind {f}"),
    }
}

/// A string as a JSON text, every code point outside printable ASCII
/// escaped (an astral one as its surrogate pair, a lone surrogate alone).
pub fn json_text(v: &[u32]) -> String {
    let mut out = String::from("\"");
    for &c in v {
        match c {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x20..=0x7e => out.push(char::from_u32(c).expect("ASCII")),
            0x10000.. => {
                let c = c - 0x10000;
                out.push_str(&format!(
                    "\\u{:04x}\\u{:04x}",
                    0xd800 + (c >> 10),
                    0xdc00 + (c & 0x3ff)
                ));
            }
            _ => out.push_str(&format!("\\u{c:04x}")),
        }
    }
    out.push('"');
    out
}

/// A `project_file_bound` row a declaration of `file` in `dir` wrote.
pub fn decl(file: &str, dir: &[u32]) -> PyValue {
    let payload = format!(
        r#"{{"file_id":"{file}","evidence":"declaration:","dir":{}}}"#,
        json_text(dir)
    );
    l(vec![s("project_file_bound"), s(&payload)])
}

/// `case` with `key` set to `value`.
pub fn with(case: &PyValue, key: &str, value: PyValue) -> PyValue {
    let PyValue::Dict(items) = case else {
        panic!("a case is a dict")
    };
    let mut items: Vec<(PyValue, PyValue)> = items
        .iter()
        .filter(|(k, _)| *k != s(key))
        .cloned()
        .collect();
    items.push((s(key), value));
    PyValue::Dict(items)
}

/// The file's first `prefetch` case in an open span, out of the store's
/// transaction, with no `kept` and no seed (the folder `/w/f`, its file
/// F1 bound to P1, which has no checkout), its log replaced by
/// declarations of F1 in `dirs`.
pub fn template(dirs: &[PyStr]) -> PyValue {
    let all = super::common::membership_rows::lines("membership_prefetch.jsonl");
    let bases = field(&all[0], "base");
    let case = all
        .iter()
        .skip(1)
        .map(|raw| super::heal::expand(raw, bases))
        .find(|c| {
            name(field(c, "f")) == "prefetch"
                && truthy(c.get("span"))
                && !truthy(c.get("batch"))
                && *field(c, "kept") == PyValue::None
                && *field(c, "seed") == PyValue::None
                && c.get("fail").is_none()
                && list(field(c, "locs")).len() == 1
                && list(field(c, "jobs")).len() == 3
        })
        .expect("a template case");
    with(
        &case,
        "log",
        l(dirs.iter().map(|d| decl("F1", d)).collect()),
    )
}
