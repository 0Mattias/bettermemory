//! Hostile input for `declare`: ten thousand open proposals, each
//! scanned once by `_join_question`; a target of a mebibyte; evidence
//! nested a hundred thousand deep, in a question the declaration does not
//! read and in a part question's folder it does. No input panics, in
//! debug or release; the scan grows linearly with the proposals and with
//! the target.

#[path = "common/membership_declare_answers.rs"]
mod answers;
mod common;
#[path = "common/membership_declare_entry.rs"]
mod entry;
#[path = "common/membership_declare_moves.rs"]
mod moves;
mod timing;

use std::collections::BTreeMap;

use bettermemory_core::membership::Error;
use bettermemory_core::membership_records::outcomes::Declaration;
use bettermemory_core::membership_records::records::Proposal;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::membership_rows::{lines, name};

fn c(text: &str) -> PyStr {
    cps(text)
}

fn tables(qs: &[&str]) -> BTreeMap<String, Vec<PyValue>> {
    let header = lines(entry::FILE).remove(0);
    let qs: Vec<String> = qs.iter().map(|q| (*q).to_string()).collect();
    entry::tables_for(&answers::world(&header), &qs)
}

fn identity(path: &[u32]) -> Result<PyStr, Error<PyStr>> {
    Ok(path.to_vec())
}

fn nested(depth: usize) -> PyValue {
    let mut v = PyValue::str("x");
    for _ in 0..depth {
        v = PyValue::List(vec![v]);
    }
    v
}

/// The pool's row `of`.
fn pool_row(of: &str) -> PyValue {
    let header = lines(entry::FILE).remove(0);
    answers::world(&header)["proposals"]
        .iter()
        .find(|r| r.get("id").map(name).as_deref() == Some(of))
        .expect("the pool's row")
        .clone()
}

/// A row like the pool's `of`, its id and evidence replaced.
fn row_like(of: &str, id: &str, evidence: PyValue) -> PyValue {
    like(&pool_row(of), id, evidence)
}

/// `row`, its id and evidence replaced.
fn like(row: &PyValue, id: &str, evidence: PyValue) -> PyValue {
    let PyValue::Dict(items) = row else {
        panic!("a row")
    };
    PyValue::Dict(
        items
            .iter()
            .map(|(k, v)| match name(k).as_str() {
                "id" => (k.clone(), PyValue::str(id)),
                "evidence_json" => (k.clone(), evidence.clone()),
                _ => (k.clone(), v.clone()),
            })
            .collect(),
    )
}

/// `n` open part questions, none offering P3, then QA1, which does.
fn opened(m: &entry::Model, n: usize) -> Vec<Proposal> {
    let qa1 = m.proposal(&c("QA1")).expect("QA1");
    let mut out: Vec<Proposal> = (0..n)
        .map(|i| {
            let mut q = qa1.clone();
            q.id = c(&format!("QN{i}"));
            q.kind = c("subproject_contradiction");
            q.candidates = vec![c(&format!("PX{i}")), c("P8")];
            q
        })
        .collect();
    out.push(qa1);
    out
}

#[test]
fn ten_thousand_open_proposals_are_each_scanned_once() {
    let (mut m, _) = entry::model_over(tables(&["QA1"]), false);
    let run = |m: &mut entry::Model, n: usize| {
        let all = opened(m, n);
        timing::once(|| {
            let got = m.join_question(&all, &c("P3")).expect("answered");
            assert_eq!(got.map(|q| q.id), Some(c("QA1")));
        })
    };
    let (mut small, _) = entry::model_over(tables(&["QA1"]), false);
    timing::grows_within(
        "join_question: 1,000 and 10,000 open proposals",
        timing::TENFOLD,
        &mut || run(&mut small, 1_000),
        &mut || run(&mut m, 10_000),
    );
}

#[test]
fn ten_thousand_open_proposals_through_declare() {
    let mut t = tables(&[]);
    let qs3 = pool_row("QS3");
    let pool: Vec<PyValue> = (0..10_000)
        .map(|i| like(&qs3, &format!("QN{i}"), PyValue::Dict(Vec::new())))
        .collect();
    t.insert("proposals".into(), pool);
    let (mut m, _) = entry::model_over(t, false);
    let mut d = Declaration::new(c("join"), c("user"));
    d.checkout = Some(c("K1"));
    d.target = Some(c("P3"));
    let got = m.declare(&d, &mut identity).expect("declared");
    // No part question offers P3 and none is the checkout's: the checkout
    // is joined and the row written.
    assert_eq!(got.project, Some(c("P3")));
    assert_eq!(got.rows.len(), 2);
}

#[test]
fn a_mebibyte_target_is_compared_in_linear_time() {
    let run = |n: usize| {
        let (mut m, _) = entry::model_over(tables(&["QA1"]), false);
        let all = opened(&m, 100);
        let target: PyStr = std::iter::repeat_n(u32::from('P'), n).collect();
        timing::once(|| {
            let got = m.join_question(&all, &target).expect("answered");
            // No question offers it: the first not a part's.
            assert_eq!(got.map(|q| q.id), Some(c("QA1")));
        })
    };
    timing::grows_within(
        "join_question: a target of 128 KiB and 1 MiB",
        timing::TENFOLD,
        &mut || run(1 << 17),
        &mut || run(1 << 20),
    );
    let (mut m, _) = entry::model_over(tables(&[]), false);
    let mut d = Declaration::new(c("join"), c("user"));
    d.checkout = Some(c("K2"));
    d.target = Some(std::iter::repeat_n(u32::from('P'), 1 << 20).collect());
    // An unknown project: K2's project is merged into it, as the
    // reference merges into an id it does not hold (a KeyError there or
    // the merge written; either way no panic).
    let _ = m.declare(&d, &mut identity);
}

#[test]
fn evidence_nested_a_hundred_thousand_deep_in_an_unrelated_question() {
    let mut t = tables(&["QA1"]);
    let deep = PyValue::Dict(vec![
        (PyValue::str("imported_project"), nested(100_000)),
        (PyValue::str("more"), nested(100_000)),
    ]);
    let row = row_like("QA1", "QDEEP", deep);
    t.get_mut("proposals").expect("proposals").push(row);
    let (mut m, _) = entry::model_over(t, false);
    let mut d = Declaration::new(c("join"), c("user"));
    d.checkout = Some(c("K1"));
    d.target = Some(c("P3"));
    let got = m.declare(&d, &mut identity).expect("declared");
    assert_eq!(got.project, Some(c("P3")));
}

#[test]
fn a_part_question_folder_nested_a_hundred_thousand_deep_raises() {
    // `str()` of the folder passes `repr`'s depth: RecursionError, as the
    // reference raises it, and nothing written.
    let mut t = tables(&[]);
    let deep = PyValue::Dict(vec![(PyValue::str("dir"), nested(100_000))]);
    let row = row_like("QS1", "QDEEP", deep);
    t.get_mut("proposals").expect("proposals").push(row);
    let (mut m, _) = entry::model_over(t, false);
    let mut d = Declaration::new(c("init_new"), c("user"));
    d.checkout = Some(c("K1"));
    d.file_id = Some(c("FN"));
    d.directory = Some(c("/w/r/sub"));
    match m.declare(&d, &mut identity) {
        Err(Error::Raised(r)) => assert_eq!(
            (r.class, r.message.as_str()),
            (
                "RecursionError",
                "maximum recursion depth exceeded while getting the repr of an object"
            )
        ),
        other => panic!("not a raise: {other:?}"),
    }
    assert!(m.rows().is_empty());
}
