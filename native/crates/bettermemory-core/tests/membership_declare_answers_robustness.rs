//! Hostile input for the declaration answers: a question's codes of
//! hundreds of thousands of items, a remote text of a megabyte, evidence
//! nested a hundred thousand deep, an int past `str()`'s 4,300 digits, a
//! checkout with thousands of remotes and a signature of a million items.
//! No input panics, in debug or release; the codes are read in linear
//! time, as the reference's `set()` reads them.

#[path = "common/membership_declare_answers.rs"]
mod answers;
mod common;
#[path = "common/membership_declare_moves.rs"]
mod moves;
mod timing;

use bettermemory_core::membership::Error;
use bettermemory_core::membership_records::records::{Checkout, Proposal};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::membership_rows::{lines, name};

fn c(text: &str) -> PyStr {
    cps(text)
}

fn model() -> answers::Model {
    let header = lines(answers::FILE).remove(0);
    answers::model_over(answers::world(&header)).0
}

fn read(m: &answers::Model, pr: &str, k: &str) -> (Proposal, Checkout) {
    (
        m.proposal(&c(pr)).expect("the proposal"),
        m.checkout(&c(k)).expect("the checkout"),
    )
}

fn evidence(pairs: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        pairs
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

fn nested(depth: usize) -> PyValue {
    let mut v = PyValue::str("R");
    for _ in 0..depth {
        v = PyValue::List(vec![v]);
    }
    v
}

fn class<T: std::fmt::Debug>(got: Result<T, Error<PyStr>>) -> &'static str {
    match got {
        Err(Error::Raised(r)) => r.class,
        other => panic!("not a raise: {other:?}"),
    }
}

fn puts_of(m: &answers::Model, kind: &str) -> usize {
    m.store()
        .0
        .inner
        .0
        .borrow()
        .log
        .iter()
        .filter(|call| match call {
            PyValue::List(v) => name(&v[0]) == "put" && name(&v[1]) == kind,
            _ => false,
        })
        .count()
}

/// A first-sight question of K1 whose codes for P3 are `n` texts and R.
fn codes_case(n: usize) -> (answers::Model, Proposal, Checkout) {
    let m = model();
    let (mut pr, k) = read(&m, "QG1", "K1");
    let mut codes: Vec<PyValue> = (0..n).map(|i| PyValue::str(&format!("c{i}"))).collect();
    codes.push(PyValue::str("R"));
    pr.evidence = evidence(vec![("P3", PyValue::List(codes))]);
    (m, pr, k)
}

#[test]
fn codes_of_hundreds_of_thousands_are_read_in_linear_time() {
    let by = c(answers::BY);
    let decl = answers::declaration(None);
    let run = |n: usize| {
        let (mut m, pr, k) = codes_case(n);
        let took = timing::once(|| {
            assert_eq!(m.answer_join(&pr, &k, &decl, &by).expect("joined"), c("P3"));
        });
        assert_eq!(puts_of(&m, "declared_remote"), 2);
        took
    };
    timing::grows_within(
        "answer_join: codes of 20,000 and 200,000",
        timing::TENFOLD,
        &mut || run(20_000),
        &mut || run(200_000),
    );
}

/// A remote question of K1 whose `new` is a text of `n` code points over
/// a to z, answered `join`: 26 remotes added.
fn remote_text_case(n: usize) -> std::time::Duration {
    let mut m = model();
    let (mut pr, k) = read(&m, "QR1", "K1");
    let text: String = (0..n).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
    pr.evidence = evidence(vec![("new", PyValue::str(&text))]);
    let decl = answers::declaration(None);
    let took = timing::once(|| {
        let got = m.answer_join(&pr, &k, &decl, &c(answers::BY));
        assert_eq!(got.expect("joined"), c("P1"));
    });
    assert_eq!(puts_of(&m, "project_remote"), 26);
    took
}

#[test]
fn a_megabyte_remote_text_adds_each_distinct_code_point_once() {
    // The distinct code points are found before any per-key work, as the
    // reference's `set()` finds them: the time grows with the text alone.
    timing::grows_within(
        "answer_join: a remote text of 128 KiB and 1 MiB",
        timing::TENFOLD,
        &mut || remote_text_case(1 << 17),
        &mut || remote_text_case(1 << 20),
    );
}

#[test]
fn evidence_nested_a_hundred_thousand_deep_raises_without_a_write() {
    let decl = answers::declaration(None);
    let by = c(answers::BY);
    // The codes and the remotes: an unhashable item, TypeError.
    let mut m = model();
    let (mut pr, k) = read(&m, "QG1", "K1");
    pr.evidence = evidence(vec![("P3", nested(100_000))]);
    assert_eq!(class(m.answer_join(&pr, &k, &decl, &by)), "TypeError");
    assert_eq!(m.rows().len(), 0);
    let mut m = model();
    let (mut pr, k) = read(&m, "QR1", "K1");
    pr.evidence = evidence(vec![("new", nested(100_000))]);
    assert_eq!(class(m.answer_join(&pr, &k, &decl, &by)), "TypeError");
    assert_eq!(m.rows().len(), 0);
    // A folder `str()` cannot spell: RecursionError before the mint, as
    // the reference's `repr` raises it.
    let mut m = model();
    let (mut pr, k) = read(&m, "QS1", "K1");
    pr.evidence = evidence(vec![("dir", nested(100_000))]);
    let mut decl = answers::declaration(None);
    decl.file_id = Some(c("FN"));
    assert_eq!(class(m.answer_new(&pr, &k, &decl, &by)), "RecursionError");
    assert_eq!(m.rows().len(), 0);
}

#[test]
fn an_int_past_four_thousand_three_hundred_digits_is_a_value_error() {
    // CPython 3.11 and later refuse `str()` of such an int (the
    // reference, run over QD3 with `first` 7 * 10**4300 under 3.13.13,
    // raises ValueError after the checkout's move).
    let mut m = model();
    let (mut pr, k) = read(&m, "QD3", "K1");
    let digits = format!("7{}", "0".repeat(4300));
    pr.evidence = evidence(vec![("first", PyValue::Int(digits))]);
    let decl = answers::declaration(None);
    assert_eq!(
        class(m.answer_join(&pr, &k, &decl, &c(answers::BY))),
        "ValueError"
    );
    assert!(puts_of(&m, "checkout") > 0);
    let mut m = model();
    let (mut pr, k) = read(&m, "QD3", "K1");
    pr.evidence = evidence(vec![(
        "first",
        PyValue::Int(format!("7{}", "0".repeat(4299))),
    )]);
    assert_eq!(
        class(m.answer_join(&pr, &k, &decl, &c(answers::BY))),
        "KeyError"
    );
}

#[test]
fn thousands_of_remotes_and_a_million_item_signature() {
    let mut m = model();
    let (mut pr, mut k) = read(&m, "QG1", "K1");
    k.remotes = (0..2_000).map(|i| c(&format!("r{i}"))).collect();
    let mut signature = vec![PyValue::None; 1 << 20];
    signature.push(PyValue::Bool(true));
    pr.signature = Some(signature);
    let decl = answers::declaration(None);
    let got = m.answer_join(&pr, &k, &decl, &c(answers::BY));
    assert_eq!(got.expect("joined"), c("P3"));
    assert_eq!(puts_of(&m, "declared_remote"), 2_000);
}
