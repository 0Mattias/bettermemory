//! The spelling of `membership_declare_unresolved.jsonl`
//! (`tests/contract/gen_membership_declare_unresolved.py`): the recording
//! store of `membership_declare_moves` (which holds proposals keyed by
//! id), a case's tables, location, resolution and declaration, and each
//! case run against the native model.

#![allow(dead_code)]

use std::collections::BTreeMap;

use bettermemory_core::capture::location::{to_location, Location};
use bettermemory_core::capture::{Capture, State};
use bettermemory_core::location_resolve::RecordHome;
use bettermemory_core::membership::Error;
use bettermemory_core::membership_records::outcomes::Declaration;
use bettermemory_core::membership_records::records::{Checkout, Proposal};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::cps;

use super::common::membership_core::{checkout_out, raised, tables_of};
use super::common::membership_rows::{dec, enc, field, int, list, name};
use super::moves::{expand, model_over, Model};

pub const FILE: &str = "membership_declare_unresolved.jsonl";

fn text(v: Option<&PyValue>) -> Option<PyStr> {
    match v {
        Some(PyValue::Str(s)) => Some(s.clone()),
        Some(PyValue::None) | None => None,
        Some(other) => panic!("not a str or null: {other:?}"),
    }
}

fn texts(v: Option<&PyValue>) -> Vec<PyStr> {
    v.map(|l| {
        list(l)
            .iter()
            .map(|x| text(Some(x)).expect("a str"))
            .collect()
    })
    .unwrap_or_default()
}

/// The tables of a case: the header's set with the case's `with` rows
/// added after each table's own.
pub fn tables(case: &PyValue, header: &PyValue) -> BTreeMap<String, Vec<PyValue>> {
    let set = field(field(header, "sets"), &name(field(case, "tables")));
    let mut out = tables_of(&expand(set, header));
    if let Some(PyValue::Dict(extra)) = case.get("with") {
        for (t, rows) in extra {
            out.entry(name(t))
                .or_default()
                .extend(list(rows).iter().map(dec));
        }
    }
    out
}

/// `_loc(spec)`: machine M1, cwd /w/r, state indeterminate unless given.
pub fn location(spec: &PyValue) -> Location {
    let state = match spec.get("state").map(name).as_deref() {
        None | Some("indeterminate") => State::Indeterminate,
        Some("repo") => State::Repo,
        Some("outside") => State::Outside,
        Some(other) => panic!("no state {other}"),
    };
    let cwd = text(spec.get("cwd")).unwrap_or_else(|| cps("/w/r"));
    let mut cap = Capture::new(cwd, state);
    cap.root = text(spec.get("root"));
    cap.evicted = matches!(spec.get("evicted"), Some(PyValue::Bool(true)));
    cap.detail = text(spec.get("detail")).unwrap_or_default();
    let machine = text(spec.get("machine")).unwrap_or_else(|| cps("M1"));
    let session = text(spec.get("session"));
    to_location(&cap, &machine, session.as_deref())
}

/// `_res(spec)`: outcome silent, project P1, checkout K1, rule r unless
/// given.
pub fn resolution(spec: &PyValue) -> Resolution {
    let or = |key: &str, default: &str| match spec.get(key) {
        None => Some(cps(default)),
        v => text(v),
    };
    Resolution {
        outcome: or("outcome", "silent").expect("an outcome"),
        project: or("project", "P1"),
        checkout: or("checkout", "K1"),
        rule: or("rule", "r").expect("a rule"),
        proposal: text(spec.get("proposal")),
        candidates: texts(spec.get("candidates")),
        witnesses: Vec::new(),
        chain: texts(spec.get("chain")),
        tenant: text(spec.get("tenant")),
        lines: texts(spec.get("lines")),
        rows: Vec::new(),
        remint_token: false,
    }
}

/// `dataclasses.asdict(res)`, tuples as lists.
pub fn resolution_out(r: &Resolution) -> PyValue {
    let strs = |v: &[PyStr]| PyValue::List(v.iter().cloned().map(PyValue::Str).collect());
    let opt = |v: &Option<PyStr>| v.clone().map_or(PyValue::None, PyValue::Str);
    let witnesses = r
        .witnesses
        .iter()
        .map(|(k, v)| (PyValue::Str(k.clone()), strs(v)))
        .collect();
    PyValue::Dict(vec![
        (PyValue::str("outcome"), PyValue::Str(r.outcome.clone())),
        (PyValue::str("project"), opt(&r.project)),
        (PyValue::str("checkout"), opt(&r.checkout)),
        (PyValue::str("rule"), PyValue::Str(r.rule.clone())),
        (PyValue::str("proposal"), opt(&r.proposal)),
        (PyValue::str("candidates"), strs(&r.candidates)),
        (PyValue::str("witnesses"), PyValue::Dict(witnesses)),
        (PyValue::str("chain"), strs(&r.chain)),
        (PyValue::str("tenant"), opt(&r.tenant)),
        (PyValue::str("lines"), strs(&r.lines)),
        (
            PyValue::str("rows"),
            PyValue::List(r.rows.iter().map(|t| PyValue::Int(t.clone())).collect()),
        ),
        (PyValue::str("remint_token"), PyValue::Bool(r.remint_token)),
    ])
}

pub fn home_out(h: &RecordHome) -> PyValue {
    PyValue::List(vec![
        PyValue::Str(h.project.clone()),
        h.checkout.clone().map_or(PyValue::None, PyValue::Str),
        PyValue::Str(h.rule.clone()),
    ])
}

/// `Declaration("answer", "user", **decl)`.
pub fn declaration(spec: Option<&PyValue>) -> Declaration {
    let mut d = Declaration::new(cps("answer"), cps("user"));
    if let Some(spec) = spec {
        d.target = text(spec.get("target"));
        d.name = text(spec.get("name"));
        d.said = text(spec.get("said"));
    }
    d
}

fn arg(a: &[PyValue], i: usize) -> Option<PyStr> {
    text(Some(&a[i]))
}

/// `_call(m, case, pr, k)`, the answer spelled.
pub fn answer(
    m: &mut Model,
    case: &PyValue,
    pr: Option<&Proposal>,
    k: Option<&Checkout>,
) -> Result<PyValue, Error<PyStr>> {
    let f = name(field(case, "f"));
    let a = case.get("a").map(|a| list(a).to_vec()).unwrap_or_default();
    let empty = PyValue::Dict(Vec::new());
    let loc = location(case.get("loc").unwrap_or(&empty));
    let req = |i: usize| arg(&a, i).expect("a str argument");
    Ok(match f.as_str() {
        "home" => home_out(&m.unresolved_home(&loc, arg(&a, 0).as_deref())?),
        "register" => {
            let state = bettermemory_core::unicode::to_string(&req(1)).expect("a state");
            checkout_out(&m.register_unresolved(&loc, &req(0), &state, arg(&a, 2).as_deref())?)
        }
        "at" => m
            .unresolved_at(&req(0), &req(1))?
            .as_ref()
            .map_or(PyValue::None, checkout_out),
        "of" => PyValue::List(
            m.unresolved_of(&req(0), &req(1))?
                .iter()
                .map(checkout_out)
                .collect(),
        ),
        "session" => m
            .session_resolution(&loc, &resolution(field(case, "res")), &req(0))?
            .as_ref()
            .map_or(PyValue::None, resolution_out),
        "settle" => resolution_out(&m.settle_unresolved(&loc, &resolution(field(case, "res")))?),
        "answer_unresolved" | "answer_import" => {
            let decl = declaration(case.get("decl"));
            let join = matches!(a[1], PyValue::Bool(true));
            let (pr, k) = (pr.expect("pr"), k.expect("k"));
            let got = if f == "answer_unresolved" {
                m.answer_unresolved(pr, k, &decl, &req(0), join)?
            } else {
                m.answer_import(pr, k, &decl, &req(0), join)?
            };
            PyValue::Str(got)
        }
        other => panic!("no function {other}"),
    })
}

/// What one case gave: `o`, `calls` and `rows`, spelled as the file
/// spells them before the `$k`/`$p` compaction.
pub struct Gave {
    pub o: PyValue,
    pub calls: PyValue,
    pub rows: PyValue,
}

/// The model over a case's tables, the clock fixed, session S1.
pub fn model(case: &PyValue, header: &PyValue) -> Model {
    model_over(tables(case, header), Vec::new()).0
}

/// A case's `fail`: the store call made to fail, `[method, n]`.
pub fn fail_of(case: &PyValue) -> Option<(String, usize)> {
    match case.get("fail") {
        Some(PyValue::List(f)) => Some((name(&f[0]), usize::try_from(int(&f[1])).expect("n"))),
        _ => None,
    }
}

/// One case (expanded) run against the native model.
pub fn run(case: &PyValue, header: &PyValue) -> Gave {
    let mut m = model(case, header);
    let pr = case
        .get("pr")
        .map(|q| m.proposal(&cps(&name(q))).expect("the case's proposal"));
    let k = case
        .get("k")
        .map(|k| m.checkout(&cps(&name(k))).expect("the case's checkout"));
    {
        let mut st = m.store().inner.0.borrow_mut();
        st.log.clear();
        st.calls.clear();
        st.fail = fail_of(case);
    }
    let o = match answer(&mut m, case, pr.as_ref(), k.as_ref()) {
        Ok(v) => enc(&v),
        Err(e) => raised(&e),
    };
    let calls = enc(&PyValue::List(m.store().inner.0.borrow().log.clone()));
    let rows = PyValue::List(
        m.rows()
            .iter()
            .map(|&n| PyValue::int(i128::from(n)))
            .collect(),
    );
    Gave { o, calls, rows }
}
