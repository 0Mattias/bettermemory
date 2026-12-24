//! The world of `tests/contract/gen_admission_handle.py`: the handle over
//! the recording store of `gen_membership_core` (`Fake`, with the
//! declared scopes of `common::membership_queries`), the projects model
//! read from the same table, and each step's answer spelled as the
//! generator spells the reference's.

#![allow(dead_code)]

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::admission::DriftScope;
use bettermemory_core::admission_handle::{AdmissionHandle, HandleError, HomesSource, Sources};
use bettermemory_core::membership::queries::HomeRow;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::search::outer::EffectError;
use bettermemory_core::store::caller::{Home, Membership, Project, Resolution, Surface, Val};
use bettermemory_core::unicode::{self, cps};

use super::membership_core::{model, tables_of, Model};
use super::membership_queries::home_out;
use super::membership_rows::{enc, field, int, list, name};

/// The model's homes read, shared with the test so its log can be read.
pub struct Src(pub Rc<RefCell<Model>>);

impl HomesSource for Src {
    fn homes(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, HomeRow)>, EffectError> {
        HomesSource::homes(&mut *self.0.borrow_mut(), ids)
    }
}

fn val(v: &PyValue) -> Val {
    match v {
        PyValue::None => Val::Null,
        PyValue::Str(t) => Val::Text(t.clone()),
        other => panic!("not a cell: {other:?}"),
    }
}

/// The projects model over the table's rows.
pub fn projects(rows: &[PyValue]) -> Membership {
    Membership::from_projects(
        rows.iter()
            .map(|r| Project {
                id: cps(&name(field(r, "id"))),
                name: cps(&name(field(r, "name"))),
                merged_into: val(field(r, "merged_into")),
                provisional: val(field(r, "provisional")),
                parent: val(field(r, "parent")),
                tenant: val(field(r, "tenant")),
            })
            .collect(),
    )
}

/// The model's options as `_sequence` spells them.
pub fn init() -> PyValue {
    PyValue::Dict(vec![
        (
            PyValue::str("now"),
            PyValue::List(vec![PyValue::str("2026-03-04T05:06:07"), PyValue::int(0)]),
        ),
        (PyValue::str("session"), PyValue::None),
        (PyValue::str("given"), PyValue::Bool(false)),
    ])
}

/// A case's world: handle 0 on `search_unscoped`, and the store's model.
pub fn world(header: &PyValue, case: &PyValue) -> (AdmissionHandle, Rc<RefCell<Model>>) {
    let tables = tables_of(field(header, "tables"));
    let fail = match field(case, "fail") {
        PyValue::List(f) => Some((name(&f[0]), int(&f[1]) as usize)),
        _ => None,
    };
    let rows = tables.get("projects").cloned().unwrap_or_default();
    let m = Rc::new(RefCell::new(model(&init(), tables, fail, false)));
    let sources = match field(case, "model") {
        PyValue::Bool(true) => Some(Sources::new(
            Box::new(move || projects(&rows)),
            Box::new(Src(Rc::clone(&m))),
        )),
        _ => None,
    };
    let caller = match field(case, "caller") {
        PyValue::None => None,
        c => Some(Resolution::from_value(c).expect("a resolution")),
    };
    (
        AdmissionHandle::new(Surface::SearchUnscoped, caller, sources),
        m,
    )
}

/// The homes reads of a store's log from `start`, as the generator keeps
/// them.
pub fn homes_reads(m: &Rc<RefCell<Model>>, start: usize) -> PyValue {
    let model = m.borrow();
    let log = &model.store().0.borrow().log;
    let kept: Vec<PyValue> = log[start..]
        .iter()
        .filter(|e| {
            let e = list(e);
            let first = name(&e[0]);
            first == "scopes" || (first == "rows" && name(&e[1]) == "homes")
        })
        .cloned()
        .collect();
    enc(&PyValue::List(kept))
}

pub fn log_len(m: &Rc<RefCell<Model>>) -> usize {
    m.borrow().store().0.borrow().log.len()
}

fn s(t: &[u32]) -> PyValue {
    PyValue::Str(t.to_vec())
}

fn texts(v: &PyValue) -> Vec<String> {
    list(v).iter().map(name).collect()
}

fn opt_text(v: &PyValue) -> Option<PyStr> {
    match v {
        PyValue::None => None,
        other => Some(cps(&name(other))),
    }
}

fn bits(answers: impl IntoIterator<Item = bool>) -> PyValue {
    PyValue::str(
        &answers
            .into_iter()
            .map(|b| if b { '1' } else { '0' })
            .collect::<String>(),
    )
}

fn sorted(mut v: Vec<PyStr>) -> PyValue {
    v.sort();
    PyValue::List(v.iter().map(|x| s(x)).collect())
}

fn home_spelled(h: &Home) -> PyValue {
    let mut named: Vec<PyStr> = h
        .named
        .iter()
        .map(|n| match n {
            Val::Text(t) => t.clone(),
            other => panic!("not a name: {other:?}"),
        })
        .collect();
    named.sort();
    let text = |v: &Val| match v {
        Val::Null => PyValue::None,
        Val::Text(t) => s(t),
        other => panic!("not text: {other:?}"),
    };
    // The generator's keys in `sort_keys` order, since a list of dicts
    // is compared in order.
    PyValue::Dict(vec![
        (
            PyValue::str("chain"),
            PyValue::List(h.chain.iter().map(|c| s(c)).collect()),
        ),
        (
            PyValue::str("named"),
            PyValue::List(named.iter().map(|c| s(c)).collect()),
        ),
        (PyValue::str("project"), text(&h.project)),
        (PyValue::str("tenant"), text(&h.tenant)),
        (PyValue::str("unresolved"), PyValue::Bool(h.unresolved)),
    ])
}

/// An answer that raised, as the generator's outcome row spells it. The
/// fake's only failure is its store's (`StubError` in the reference), which
/// the homes source passes on as the store error's debug text.
pub fn raised(e: &HandleError) -> PyValue {
    let class = match e {
        HandleError::Homes(EffectError(text)) => {
            assert_eq!(*text, format!("{:?}", cps("injected")), "a store error");
            "StubError".to_owned()
        }
        HandleError::Model(m) => m.name().to_owned(),
    };
    PyValue::Dict(vec![(
        PyValue::str("raised"),
        PyValue::List(vec![PyValue::str(&class), PyValue::None]),
    )])
}

/// One step's answer (`_answer`).
pub fn answer(
    handles: &mut Vec<AdmissionHandle>,
    h: usize,
    op: &str,
    a: &PyValue,
) -> Result<PyValue, HandleError> {
    let x = handles[h].clone();
    let b = PyValue::Bool;
    Ok(match op {
        "alias" => {
            handles.push(x);
            PyValue::int((handles.len() - 1) as i128)
        }
        "on" => {
            let surface = Surface::parse(&name(a)).expect("a surface");
            handles.push(x.on(surface));
            PyValue::int((handles.len() - 1) as i128)
        }
        "nothing" => x.nothing().map_or(PyValue::None, |t| s(&t)),
        "in_project" => b(x.in_project()),
        "prime" => {
            x.try_prime(&texts(a))?;
            PyValue::None
        }
        "home" => x.home(&name(a))?.map_or(PyValue::None, |h| home_out(&h)),
        "admits" => {
            let h = x.home(&name(a))?;
            b(x.admits(h.as_ref().map(|h| &h.home)))
        }
        "relation" => {
            let h = x.home(&name(a))?;
            PyValue::str(x.relation(h.as_ref().map(|h| &h.home)).name())
        }
        "relations" => {
            let mut out = Vec::new();
            for id in texts(a) {
                let h = x.home(&id)?;
                out.push(PyValue::str(x.relation(h.as_ref().map(|h| &h.home)).name()));
            }
            PyValue::List(out)
        }
        "admitted_ids" => PyValue::List(
            x.admitted_ids(&texts(a))?
                .iter()
                .map(|i| PyValue::str(i))
                .collect(),
        ),
        "counted" => {
            let mut ids: Vec<String> = x.counted(&texts(a))?.ids.into_iter().collect();
            ids.sort();
            PyValue::List(ids.iter().map(|i| PyValue::str(i)).collect())
        }
        "ids" => {
            let ids = texts(a);
            let mut admits = Vec::new();
            for id in &ids {
                admits.push(x.try_admits_id(id)?);
            }
            let mut same = Vec::new();
            for id in &ids {
                same.push(x.same_project(id)?);
            }
            let mut drift = Vec::new();
            for id in &ids {
                drift.push(x.try_drift_counts(id)?);
            }
            PyValue::Dict(vec![
                (PyValue::str("admits_id"), bits(admits)),
                (PyValue::str("same_project"), bits(same)),
                (PyValue::str("drift_counts"), bits(drift)),
            ])
        }
        "admits_project" => {
            let mut out = Vec::new();
            for r in list(a) {
                out.push(b(x.admits_project(opt_text(r).as_deref())?));
            }
            PyValue::List(out)
        }
        "admits_row" => {
            let mut out = Vec::new();
            for pair in list(a) {
                let pair = list(pair);
                let scopes: Vec<PyStr> = list(&pair[0]).iter().map(|v| cps(&name(v))).collect();
                out.push(b(x.admits_row(&scopes, opt_text(&pair[1]).as_deref())?));
            }
            PyValue::List(out)
        }
        "row_relation" => {
            let mut out = Vec::new();
            for pair in list(a) {
                let pair = list(pair);
                let scopes: Vec<PyStr> = list(&pair[0]).iter().map(|v| cps(&name(v))).collect();
                out.push(PyValue::str(
                    x.row_relation(&scopes, &cps(&name(&pair[1])))?.name(),
                ));
            }
            PyValue::List(out)
        }
        "project_home" => {
            let mut out = Vec::new();
            for r in list(a) {
                out.push(home_spelled(&x.project_home(&cps(&name(r)))?));
            }
            PyValue::List(out)
        }
        "admitted_projects" => x.admitted_projects()?.map_or(PyValue::None, sorted),
        "admits_global" => b(x.admits_global()?),
        other => panic!("unknown op {other}"),
    })
}

/// The handle's `drift_counts` through the crate's `DriftScope`.
pub fn drift_scope(h: &mut AdmissionHandle, id: &str) -> bool {
    DriftScope::drift_counts(h, id)
}

/// Text of a code-point string.
pub fn text(t: &[u32]) -> String {
    unicode::to_string(t).expect("text")
}
