//! Hostile inputs to the ladder's entry: 2,000 open questions on one
//! checkout, a project chain 1,000 deep, and a history that wants git's
//! reading of 100 distinct commit sets, one per attempt, each answered and
//! the ladder run again as the reference's loop runs it.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_observe_cases;
mod membership_resolve_cases;
#[path = "common/membership_rung.rs"]
mod rung;
#[path = "membership_sight_cases/mod.rs"]
mod sight;
mod timing;

use std::collections::BTreeMap;

use bettermemory_core::pyvalue::PyValue;
use common::membership_rows::{dec, enc, field, lines, list, name};
use membership_resolve_cases::{named, question, run};

const FILE: &str = "membership_resolve.jsonl";

fn rows() -> BTreeMap<String, PyValue> {
    named(&lines(FILE))
}

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn at(o: &PyValue, i: usize) -> PyValue {
    list(o)[i].clone()
}

fn count(calls: &PyValue, kind: &str) -> usize {
    list(calls)
        .iter()
        .filter(|c| matches!(c, PyValue::List(v) if v.first() == Some(&s(kind))))
        .count()
}

/// `case` with its `key` set to `value`.
fn with(case: &PyValue, key: &str, value: PyValue) -> PyValue {
    let PyValue::Dict(items) = case else {
        panic!("a case")
    };
    let mut items: Vec<(PyValue, PyValue)> = items
        .iter()
        .filter(|(k, _)| *k != s(key))
        .cloned()
        .collect();
    items.push((s(key), value));
    PyValue::Dict(items)
}

/// `case` with its table `table` holding `rows`.
fn with_table(case: &PyValue, table: &str, rows: Vec<PyValue>) -> PyValue {
    let tables = with(field(case, "tables"), table, enc(&PyValue::List(rows)));
    with(case, "tables", tables)
}

fn project(bases: &PyValue, id: &str, parent: Option<&str>, boundary: bool) -> PyValue {
    let row = dec(field(bases, "project"));
    let PyValue::Dict(items) = &row else {
        panic!("a project row")
    };
    let items = items.clone();
    let set = |k: &str, v: PyValue| (s(k), v);
    let mut out: Vec<(PyValue, PyValue)> = Vec::new();
    for (k, v) in items {
        out.push(match name(&k).as_str() {
            "id" => set("id", s(id)),
            "name" => set("name", s(&id.to_lowercase())),
            "parent" => set("parent", parent.map_or(PyValue::None, s)),
            "boundary" => set("boundary", PyValue::int(i128::from(boundary))),
            _ => (k, v),
        });
    }
    PyValue::Dict(out)
}

fn questions(n: usize) -> Vec<PyValue> {
    (0..n)
        .map(|i| {
            let line = format!("bettermemory: \"/w/r\" question {i}");
            question(&format!("Q{i:05}"), &line)
        })
        .collect()
}

#[test]
fn two_thousand_open_questions_on_one_checkout() {
    let rows = rows();
    let base = &rows["caller_open_proposals"];
    let run_with = |n: usize| run(&with_table(base, "proposals", questions(n)));
    let ran = run_with(2000);
    assert_eq!(at(&ran.o, 0), s("ask"));
    assert_eq!(at(&ran.o, 4), s("Q00000"));
    assert_eq!(list(&at(&ran.o, 9)).len(), 2000);
    timing::grows_within(
        "the caller's resolution over 200 and 2,000 open questions",
        timing::TENFOLD,
        &mut || timing::once(|| run_with(200)),
        &mut || timing::once(|| run_with(2000)),
    );
}

#[test]
fn a_project_chain_a_thousand_deep() {
    let all = lines(FILE);
    let bases = field(&all[0], "base");
    let rows = named(&all);
    let base = &rows["rung_two_birth"];
    let chain = |n: usize| {
        let mut ps = Vec::with_capacity(n + 2);
        ps.push(project(bases, "P1", Some("C1"), false));
        for i in 1..n {
            let parent = if i + 1 < n {
                Some(format!("C{}", i + 1))
            } else {
                None
            };
            ps.push(project(
                bases,
                &format!("C{i}"),
                parent.as_deref(),
                i + 1 == n,
            ));
        }
        ps.push(project(bases, "P2", None, false));
        with_table(base, "projects", ps)
    };
    let deep = chain(1000);
    let ran = run(&deep);
    assert_eq!(at(&ran.o, 0), s("silent"));
    assert_eq!(list(&at(&ran.o, 7)).len(), 1000);
    assert_eq!(at(&ran.o, 8), s("C999"));
    let small = chain(100);
    let (t_small, t_large) = (timing::once(|| run(&small)), timing::once(|| run(&deep)));
    eprintln!("a chain 100 deep: {t_small:?}; 1,000 deep: {t_large:?}");
}

#[test]
fn a_hundred_distinct_commit_sets_are_each_read_once() {
    let rows = rows();
    let base = &rows["need_answered"];
    let needs = |n: usize| {
        let sets = (0..n)
            .map(|i| PyValue::List(vec![s(&"a".repeat(40)), s(&format!("{i:040}"))]))
            .collect();
        with(base, "needs", PyValue::List(sets))
    };
    let hundred = needs(100);
    let ran = run(&hundred);
    assert_eq!(count(&ran.calls, "attempt"), 101);
    assert_eq!(count(&ran.calls, "independent"), 100);
    assert_eq!(count(&ran.calls, "prefetch"), 1);
    assert_eq!(count(&ran.calls, "rollback"), 100);
    assert_eq!(at(&ran.o, 0), s("ask"));
    let ten = needs(10);
    timing::grows_within(
        "the ladder retried over 10 and 100 commit sets",
        timing::TENFOLD,
        &mut || timing::once(|| run(&ten)),
        &mut || timing::once(|| run(&hundred)),
    );
}
