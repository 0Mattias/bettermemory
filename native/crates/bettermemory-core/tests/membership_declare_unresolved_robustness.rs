//! Hostile input for the B6 writes: a hooked chain of tens of thousands
//! of projects with repeats, a working directory of a megabyte, an
//! imported project nested past any depth a `str()` reaches, a checkout
//! with tens of thousands of sessions, and many unresolved checkouts at
//! one path. No input panics, in debug or release, and the chain's
//! deduplication grows linearly, as `dict.fromkeys` does.

mod common;
#[path = "common/membership_declare_moves.rs"]
mod moves;
mod timing;
#[path = "common/membership_declare_unresolved.rs"]
mod unresolved;

use std::collections::BTreeMap;

use bettermemory_core::membership::Error;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::membership_rows::{lines, name};

fn c(text: &str) -> PyStr {
    cps(text)
}

fn spec(pairs: &[(&str, PyValue)]) -> PyValue {
    PyValue::Dict(
        pairs
            .iter()
            .map(|(k, v)| (PyValue::str(k), v.clone()))
            .collect(),
    )
}

fn tables(set: &str) -> BTreeMap<String, Vec<PyValue>> {
    let header = lines(unresolved::FILE).remove(0);
    unresolved::tables(&spec(&[("tables", PyValue::str(set))]), &header)
}

/// `{**row, key: value}`.
fn with(row: &PyValue, key: &str, value: PyValue) -> PyValue {
    let PyValue::Dict(items) = row else {
        panic!("a row")
    };
    let mut items = items.clone();
    let k = PyValue::str(key);
    match items.iter_mut().find(|(x, _)| *x == k) {
        Some(item) => item.1 = value,
        None => items.push((k, value)),
    }
    PyValue::Dict(items)
}

fn row_of<'a>(rows: &'a [PyValue], id: &str) -> &'a PyValue {
    rows.iter()
        .find(|r| r.get("id").map(name).as_deref() == Some(id))
        .unwrap_or_else(|| panic!("no row {id}"))
}

#[test]
fn a_long_hooked_chain_with_repeats_is_deduplicated_in_linear_time() {
    let run = |n: usize| {
        let mut m = moves::model_over(tables("world"), Vec::new()).0;
        let chain: Vec<PyValue> = (0..n)
            .map(|i| PyValue::Str(cps(&format!("X{}", i % (n / 2)))))
            .collect();
        let loc = unresolved::location(&spec(&[
            ("cwd", PyValue::str("/w/r/sub")),
            ("session", PyValue::str("S1")),
        ]));
        let mut prior = unresolved::resolution(&spec(&[("project", PyValue::str("P2"))]));
        prior.chain = chain
            .iter()
            .map(|v| match v {
                PyValue::Str(t) => t.clone(),
                _ => unreachable!(),
            })
            .collect();
        prior.tenant = Some(c("T0"));
        // No project X... exists: the tenant scan raises KeyError at the
        // first one, after P2 (no boundary).
        match m.session_resolution(&loc, &prior, &c("/w/r/sub")) {
            Err(Error::Raised(r)) => assert_eq!(r.class, "KeyError"),
            other => panic!("{other:?}"),
        }
    };
    timing::grows_within(
        "session_resolution: chains of 2,000 and 20,000",
        timing::TENFOLD,
        &mut || timing::once(|| run(2_000)),
        &mut || timing::once(|| run(20_000)),
    );
}

#[test]
fn a_megabyte_working_directory_mints_its_home() {
    let mut m = moves::model_over(tables("empty"), Vec::new()).0;
    let cwd = format!("/{}", "a".repeat(1 << 20));
    let loc = unresolved::location(&spec(&[("cwd", PyValue::str(&cwd))]));
    let home = m.unresolved_home(&loc, Some(&c("S1"))).expect("home");
    assert_eq!(home.checkout, Some(c("K001")));
    let p = m.project(&home.project).expect("minted");
    assert_eq!(p.name.len(), 1 << 20);
    // And found again there.
    let again = m.unresolved_home(&loc, Some(&c("S1"))).expect("home");
    assert_eq!(again, home);
}

#[test]
fn an_imported_project_nested_past_any_depth_raises_and_does_not_overflow() {
    let mut deep = PyValue::str("P10");
    for _ in 0..100_000 {
        deep = PyValue::List(vec![deep]);
    }
    let mut t = tables("asks");
    let q2 = row_of(&t["proposals"], "Q2").clone();
    let evidence = PyValue::Dict(vec![(PyValue::str("imported_project"), deep)]);
    let deep_q = with(
        &with(&q2, "id", PyValue::str("Q90")),
        "evidence_json",
        evidence,
    );
    t.get_mut("proposals").expect("proposals").push(deep_q);
    let mut m = moves::model_over(t, Vec::new()).0;
    let pr = m.proposal(&c("Q90")).expect("Q90");
    let k = m.checkout(&c("K1")).expect("K1");
    let decl = unresolved::declaration(None);
    // `str()` of the value: the reference raises RecursionError.
    match m.answer_import(&pr, &k, &decl, &c("by"), true) {
        Err(Error::Raised(r)) => assert_eq!(r.class, "RecursionError"),
        other => panic!("{other:?}"),
    }
    // Compared against the deep value by another answer: unequal, no
    // overflow.
    let pr = m.proposal(&c("Q2")).expect("Q2");
    m.answer_import(&pr, &k, &decl, &c("by"), false)
        .expect("answered");
    assert_eq!(m.proposal(&c("Q90")).expect("Q90").state, c("open"));
}

#[test]
fn a_checkout_with_many_sessions_takes_one_more() {
    let mut t = tables("world");
    let sessions: Vec<PyValue> = (0..50_000)
        .map(|i| PyValue::Str(cps(&format!("S{i}"))))
        .collect();
    let k3 = row_of(&t["checkouts"], "K3").clone();
    let unresolved_json = PyValue::Dict(vec![
        (PyValue::str("sessions"), PyValue::List(sessions)),
        (PyValue::str("replaced_by"), PyValue::None),
    ]);
    let row = with(&k3, "unresolved_json", unresolved_json);
    let rows = t.get_mut("checkouts").expect("checkouts");
    let at = rows
        .iter()
        .position(|r| r.get("id").map(name).as_deref() == Some("K3"))
        .expect("K3");
    rows[at] = row;
    let mut m = moves::model_over(t, Vec::new()).0;
    let loc = unresolved::location(&spec(&[]));
    m.unresolved_home(&loc, Some(&c("S49999"))).expect("known");
    m.unresolved_home(&loc, Some(&c("new"))).expect("added");
    let k = m.checkout(&c("K3")).expect("K3");
    assert_eq!(k.sessions.len(), 50_001);
    assert_eq!(k.sessions.last(), Some(&c("new")));
}

#[test]
fn many_unresolved_checkouts_at_one_path_settle_without_panic() {
    let mut t = tables("world");
    let k3 = row_of(&t["checkouts"], "K3").clone();
    let views = t["checkout_views"].clone();
    let v3 = views
        .iter()
        .find(|v| v.get("checkout").map(name).as_deref() == Some("K3"))
        .expect("a view of K3")
        .clone();
    for i in 0..300 {
        let kid = format!("KX{i}");
        t.get_mut("checkouts")
            .expect("checkouts")
            .push(with(&k3, "id", PyValue::str(&kid)));
        let v = with(
            &with(&v3, "checkout", PyValue::str(&kid)),
            "path",
            PyValue::str("/w/z"),
        );
        t.get_mut("checkout_views").expect("views").push(v);
    }
    let mut m = moves::model_over(t, Vec::new()).0;
    let loc = unresolved::location(&spec(&[
        ("cwd", PyValue::str("/w/z")),
        ("session", PyValue::str("S2")),
    ]));
    let res = unresolved::resolution(&spec(&[]));
    let got = m.settle_unresolved(&loc, &res).expect("settled");
    // Every one written by S2: merged, no question.
    assert!(got.lines.is_empty());
    let k = m.checkout(&c("KX299")).expect("KX299");
    assert_eq!(k.replaced_by, Some(c("K1")));
}
