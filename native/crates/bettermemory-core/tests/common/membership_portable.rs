//! The spelling of `membership_portable.jsonl`
//! (`tests/contract/gen_membership_portable.py`): each case run against
//! the native model over the store of `membership_shared_ask`.

#![allow(dead_code)]

use bettermemory_core::membership::portable::{Around, Source};
use bettermemory_core::membership::Error;
use bettermemory_core::membership_records::identity::{ImportedProject, PortableIdentity};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

use super::ask::{model, Model};
use super::common::membership_core::raised;
use super::common::membership_rows::{enc, field, int, list, name};

fn opt(v: &PyValue) -> Option<PyStr> {
    match v {
        PyValue::Str(text) => Some(text.clone()),
        _ => None,
    }
}

fn text(v: &PyValue) -> PyStr {
    opt(v).unwrap_or_else(|| panic!("a text, not {v:?}"))
}

fn texts(v: &PyValue) -> Vec<PyStr> {
    list(v).iter().map(text).collect()
}

/// `_identity(raw)`: as it was built, unchecked.
pub fn identity(raw: &PyValue) -> PortableIdentity {
    let yes = |key| field(raw, key) == &PyValue::Bool(true);
    PortableIdentity {
        name: text(field(raw, "name")),
        file_ids: texts(field(raw, "file_ids")),
        witnesses: texts(field(raw, "witnesses")),
        remotes: texts(field(raw, "remotes")),
        folder: yes("folder"),
        boundary: yes("boundary"),
        parent: None,
    }
}

/// `_said(imported)`.
fn said(i: &ImportedProject) -> PyValue {
    let strs = |v: &[PyStr]| PyValue::List(v.iter().cloned().map(PyValue::Str).collect());
    let codes = i.codes.iter();
    let codes = codes.map(|(q, c)| PyValue::List(vec![PyValue::Str(q.clone()), strs(c)]));
    PyValue::Dict(vec![
        (PyValue::str("project"), PyValue::Str(i.project.clone())),
        (PyValue::str("rule"), PyValue::Str(i.rule.clone())),
        (PyValue::str("codes"), PyValue::List(codes.collect())),
        (PyValue::str("proposals"), strs(&i.proposals)),
    ])
}

fn answer(m: &mut Model, case: &PyValue) -> Result<PyValue, Error<PyStr>> {
    let (source, store) = match case.get("source") {
        Some(source) => (text(source), opt(field(case, "store"))),
        None => Default::default(),
    };
    let from = Source {
        source: &source,
        store: store.as_deref(),
    };
    Ok(match name(field(case, "f")).as_str() {
        "identity" => {
            let at = case.get("at").map(|at| int(at) as usize);
            m.portable_identity(&text(field(case, "p")), at)?.to_json()
        }
        "document" => {
            let ids = match field(case, "ids") {
                PyValue::None => None,
                ids => Some(texts(ids)),
            };
            m.export_document(&cps("S1"), ids.as_deref())?
        }
        "import" => {
            let one = identity(field(case, "i"));
            let parent = opt(field(case, "parent"));
            let wall = case.get("wall").and_then(opt);
            let tags = case.get("tags").map(texts).unwrap_or_default();
            let around = Around {
                tags: &tags,
                parent: parent.as_deref(),
                wall: wall.as_deref(),
                is_split: case.get("split") == Some(&PyValue::Bool(true)),
                skips_gone: false,
                ..Around::default()
            };
            said(&m.import_identity_around(&one, from, around)?)
        }
        "home" => {
            let to = opt(field(case, "to")).map(|project| ImportedProject {
                project,
                rule: cps("import:F"),
                ..ImportedProject::default()
            });
            let (record, kind) = (text(field(case, "record")), text(field(case, "kind")));
            PyValue::Bool(m.import_home(&record, &kind, to.as_ref(), from)?)
        }
        other => panic!("no function {other}"),
    })
}

/// The case's answer and calls, spelled as the file spells them.
pub fn run(case: &PyValue, world: &PyValue) -> (PyValue, PyValue) {
    let mut m = model(case, world);
    let o = match answer(&mut m, case) {
        Ok(v) => enc(&v),
        Err(e) => raised(&e),
    };
    let calls = enc(&PyValue::List(m.store().inner.0.borrow().log.clone()));
    (o, calls)
}
