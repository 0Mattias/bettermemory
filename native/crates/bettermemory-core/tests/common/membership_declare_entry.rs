//! The spelling of `membership_declare_entry.jsonl`
//! (`tests/contract/gen_membership_declare_entry.py`): the store of
//! `membership_declare_answers` holding the header's world with the
//! case's proposals (`qs`, picked from the world's pool in that order), a
//! token writer that writes none where the case says `nw`, a view stub
//! that records each path and answers the case's `vp` or the path, and
//! each case run through the native `declare`.

#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::membership::{Error, LivenessSeam, Membership, Options};
use bettermemory_core::membership_records::outcomes::{Declaration, Declared};
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

use super::answers::{self, Answers};
use super::common::membership_core::Fake;
use super::common::membership_rows::{enc, field, list, name};
use super::moves::{Moves, Writes};

pub const FILE: &str = "membership_declare_entry.jsonl";

pub type Model = Membership<Answers>;

/// The tables of one case: the world with only the case's proposals, in
/// the case's order.
pub fn tables_for(
    world: &BTreeMap<String, Vec<PyValue>>,
    qs: &[String],
) -> BTreeMap<String, Vec<PyValue>> {
    let mut out = world.clone();
    let pool = out.remove("proposals").unwrap_or_default();
    let picked = qs
        .iter()
        .map(|id| {
            pool.iter()
                .find(|row| row.get("id").map(name).as_deref() == Some(id.as_str()))
                .unwrap_or_else(|| panic!("no proposal {id} in the pool"))
                .clone()
        })
        .collect();
    out.insert("proposals".into(), picked);
    out
}

/// The model over `tables`, as `_run` builds it: the token writer answers
/// a token written, or none with `none_written`.
pub fn model_over(tables: BTreeMap<String, Vec<PyValue>>, none_written: bool) -> (Model, Writes) {
    let writes: Writes = Rc::new(RefCell::new(Vec::new()));
    let seen = writes.clone();
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    let m = Membership::new(
        Answers(Moves {
            inner: Fake::new(tables, None, false),
            log: Vec::new(),
            lazy_fail_at: Cell::new(None),
        }),
        cps("M1"),
        Options {
            liveness: LivenessSeam::Default {
                one: Box::new(|_: &Checkout, _: &View| cps("live")),
                many: Box::new(|views: &[(&Checkout, &View)]| vec![None; views.len()]),
            },
            token_writer: Some(Box::new(move |k: &Checkout| {
                seen.borrow_mut().push(PyValue::List(vec![
                    PyValue::Str(k.id.clone()),
                    PyValue::Str(k.project.clone()),
                    PyValue::Str(k.token_status.clone()),
                ]));
                if none_written {
                    return Ok(None);
                }
                Ok(Some((Some(cps("TOKNEW")), cps("written"))))
            })),
            now: Box::new(move || dt),
            session: Some(cps("S1")),
        },
    );
    (m, writes)
}

fn text(v: Option<&PyValue>) -> Option<PyStr> {
    match v {
        Some(PyValue::Str(s)) => Some(s.clone()),
        Some(PyValue::None) | None => None,
        Some(other) => panic!("not a str or null: {other:?}"),
    }
}

/// `Declaration(action, "user", **decl)`.
pub fn declaration(spec: &PyValue) -> Declaration {
    let mut d = answers::declaration(Some(spec));
    d.checkout = text(spec.get("checkout"));
    d.proposal = text(spec.get("proposal"));
    d.record = text(spec.get("record"));
    d
}

/// `_declared(d)` of the generator.
pub fn declared(d: &Declared) -> PyValue {
    let opt = |v: &Option<PyStr>| v.clone().map_or(PyValue::None, PyValue::Str);
    PyValue::Dict(vec![
        (PyValue::str("action"), PyValue::Str(d.action.clone())),
        (PyValue::str("proposal"), opt(&d.proposal)),
        (PyValue::str("project"), opt(&d.project)),
        (
            PyValue::str("rows"),
            PyValue::List(
                d.rows
                    .iter()
                    .map(|&n| PyValue::int(i128::from(n)))
                    .collect(),
            ),
        ),
        (PyValue::str("remint"), opt(&d.remint_checkout)),
    ])
}

/// What one case gave, spelled as the file spells it before the
/// compaction.
pub struct Gave {
    pub o: PyValue,
    pub calls: PyValue,
    pub rows: PyValue,
    pub w: PyValue,
    pub v: PyValue,
}

/// The case's `qs`.
pub fn qs_of(case: &PyValue) -> Vec<String> {
    list(field(case, "qs")).iter().map(name).collect()
}

/// One case (expanded) run against the native model over the world.
pub fn run_over(case: &PyValue, world: &BTreeMap<String, Vec<PyValue>>) -> Gave {
    let none_written = matches!(case.get("nw"), Some(PyValue::Bool(true)));
    let (mut m, writes) = model_over(tables_for(world, &qs_of(case)), none_written);
    let decl = declaration(field(case, "decl"));
    let vp = text(case.get("vp"));
    let viewed: Rc<RefCell<Vec<PyValue>>> = Rc::new(RefCell::new(Vec::new()));
    let seen = viewed.clone();
    let mut view = move |path: &[u32]| -> Result<PyStr, Error<PyStr>> {
        seen.borrow_mut().push(PyValue::Str(path.to_vec()));
        Ok(vp.clone().unwrap_or_else(|| path.to_vec()))
    };
    let o = match m.declare(&decl, &mut view) {
        Ok(d) => enc(&declared(&d)),
        Err(e) => answers::raised(&e),
    };
    let calls = enc(&PyValue::List(m.store().0.inner.0.borrow().log.clone()));
    let rows = PyValue::List(
        m.rows()
            .iter()
            .map(|&n| PyValue::int(i128::from(n)))
            .collect(),
    );
    let w = PyValue::List(writes.borrow().clone());
    let v = PyValue::List(viewed.borrow().clone());
    Gave {
        o,
        calls,
        rows,
        w,
        v,
    }
}
