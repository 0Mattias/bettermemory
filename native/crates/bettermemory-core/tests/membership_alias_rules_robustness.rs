//! The alias rule's helpers over hostile logs and values: payloads nested
//! past the decoder's limit (RecursionError, as the reference's `_loads`
//! lets it pass, and no overflow of the native stack), `_values` over a
//! value nested a million deep, the memos' bounds, a store reopened with
//! the same store id and a new memo identity, sequence numbers at the
//! integer bounds, and reads linear in the log.

#[path = "common/membership_alias.rs"]
mod alias;
mod common;
mod timing;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use bettermemory_core::membership::Error;
use bettermemory_core::membership_alias as ma;
use bettermemory_core::membership_records::records::Checkout;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::membership_rows::{field, lines};

fn header() -> PyValue {
    lines("membership_alias_rules.jsonl").swap_remove(0)
}

fn model(h: &PyValue, rows: &alias::Rows, committed: Option<i64>) -> alias::Model {
    let tables = field(field(h, "tables"), "base");
    alias::model(tables, rows.clone(), Rc::new(Cell::new(committed)))
}

fn rows_of(log: Vec<(String, String)>) -> alias::Rows {
    Rc::new(RefCell::new(log))
}

fn clone(h: &PyValue, id: &str, project: &str) -> Checkout {
    let pair = PyValue::List(vec![PyValue::str(id), PyValue::str(project)]);
    alias::clone_of(field(h, "checkout"), &pair)
}

/// A payload nested past the decoder's limit raises RecursionError out of
/// `_first_remotes` and `_declared`; one nested within it is read, and
/// `str()` of a deep evidence list is taken without recursion.
#[test]
fn deep_payloads() {
    let _t = alias::serial();
    ma::clear();
    let h = header();
    let deep = format!(
        r#"{{"project": "P1", "x": {}0{}, "principal": 1}}"#,
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    let rows = rows_of(vec![
        ("project_minted".into(), deep.clone()),
        ("resolution_new".into(), deep.replace("P1", "K1")),
    ]);
    let mut m = model(&h, &rows, None);
    for got in [
        m.first_remotes(&cps("P1")).map(|_| ()),
        m.declared(&cps("P1"), &cps("P2"), &[clone(&h, "K1", "P1")], &[])
            .map(|_| ()),
    ] {
        match got {
            Err(Error::Raised(r)) => assert_eq!(r.class, "RecursionError"),
            other => panic!("{other:?}"),
        }
    }
    let within = format!(
        r#"{{"checkout": "K2", "evidence": {}"declaration"{}}}"#,
        "[".repeat(9_000),
        "]".repeat(9_000)
    );
    let rows = rows_of(vec![("project_file_bound".into(), within)]);
    let mut m = model(&h, &rows, None);
    let got = m.declared(&cps("P1"), &cps("P2"), &[], &[clone(&h, "K2", "P2")]);
    assert_eq!(got.ok(), Some(true));
}

/// `_values` over a list nested a million deep, built and dropped without
/// recursion.
#[test]
fn values_at_any_depth() {
    let mut v = PyValue::str("deep");
    for i in 0..1_000_000 {
        v = if i % 2 == 0 {
            PyValue::List(vec![v, PyValue::int(1)])
        } else {
            PyValue::Dict(vec![(PyValue::str("k"), v)])
        };
    }
    let got: Vec<PyStr> = ma::values(&v).into_iter().collect();
    assert_eq!(got, vec![cps("deep")]);
}

/// `_FIRST` keeps at most `_KEPT` projects for a store, the oldest
/// evicted; `_DECLARED` at most `_KEPT` pairs.
#[test]
fn memo_bounds() {
    let _t = alias::serial();
    ma::clear();
    let h = header();
    let n = ma::KEPT + 10;
    let mut log = Vec::new();
    for i in 0..n {
        log.push(("project_minted".into(), format!(r#"{{"project": "X{i}"}}"#)));
        log.push((
            "checkout_put".into(),
            format!(r#"{{"checkout": {{"project": "X{i}", "remotes_json": ["r{i}"]}}}}"#),
        ));
    }
    log.push((
        "resolution_new".into(),
        r#"{"checkout": "K1", "principal": "u"}"#.into(),
    ));
    let rows = rows_of(log);
    let mut m = model(&h, &rows, None);
    for i in 0..n {
        assert!(m.first_remotes(&cps(&format!("X{i}"))).unwrap().is_some());
    }
    let memo = m.store().memo;
    let kept = |i: usize| ma::first_kept(memo, &cps("S1"), &cps(&format!("X{i}"))).is_some();
    assert!(!kept(0) && !kept(9) && kept(10) && kept(n - 1));
    let k1 = [clone(&h, "K1", "P1")];
    for i in 0..n {
        let q = cps(&format!("Q{i}"));
        assert!(m.declared(&cps("P1"), &q, &k1, &[]).unwrap());
    }
    assert!(!ma::declared_kept(&cps("S1"), &cps("P1"), &cps("Q0")));
    assert!(ma::declared_kept(
        &cps("S1"),
        &cps("P1"),
        &cps(&format!("Q{}", n - 1))
    ));
}

/// A store reopened with the same store id takes a new memo identity and
/// finds `_FIRST` and `_SCANNED` empty: it reads the log again and answers
/// the same.
#[test]
fn reopened_store_starts_empty() {
    let _t = alias::serial();
    ma::clear();
    let h = header();
    let rows = rows_of(vec![
        ("project_minted".into(), r#"{"project": "P1"}"#.into()),
        (
            "checkout_put".into(),
            r#"{"checkout": {"project": "P1", "remotes_json": ["r"]}}"#.into(),
        ),
        (
            "resolution_new".into(),
            r#"{"checkout": "K7", "principal": "u"}"#.into(),
        ),
    ]);
    let k1 = [clone(&h, "K1", "P1")];
    let at: BTreeSet<PyStr> = [cps("K1")].into_iter().collect();
    let mut a = model(&h, &rows, None);
    let first = a.first_remotes(&cps("P1")).unwrap();
    assert!(!a.declared(&cps("P1"), &cps("P2"), &k1, &[]).unwrap());
    let mut b = model(&h, &rows, None);
    assert_ne!(a.store().memo, b.store().memo);
    assert!(ma::first_kept(b.store().memo, &cps("S1"), &cps("P1")).is_none());
    assert!(ma::scanned_kept(b.store().memo, &cps("P1"), &cps("P2"), &at).is_none());
    assert_eq!(b.first_remotes(&cps("P1")).unwrap(), first);
    assert!(!b.declared(&cps("P1"), &cps("P2"), &k1, &[]).unwrap());
    assert_eq!(
        ma::scanned_kept(b.store().memo, &cps("P1"), &cps("P2"), &at),
        Some(3)
    );
}

/// `_committed` at the integer bounds: no overflow, the reference's
/// branches.
#[test]
fn committed_at_the_bounds() {
    let (lo, hi) = (i64::MIN, i64::MAX);
    assert_eq!(ma::committed(Some(lo), hi, (None, 0, None)), None);
    assert_eq!(
        ma::committed(Some(hi), lo, (Some(hi), hi, None)),
        Some((Some(hi), hi, None))
    );
    assert_eq!(
        ma::committed(Some(lo), lo, (Some(lo + 1), hi, None)),
        Some((None, lo, None))
    );
    assert_eq!(
        ma::committed(None, hi, (None, lo, None)),
        Some((None, lo, None))
    );
}

fn marked_log(n: usize) -> alias::Rows {
    let mut log: Vec<(String, String)> = (0..n)
        .map(|i| {
            (
                "resolution_joined".to_string(),
                format!(r#"{{"checkout": "N{i}", "principal": "u"}}"#),
            )
        })
        .collect();
    log.insert(0, ("project_minted".into(), r#"{"project": "P1"}"#.into()));
    for i in 0..n {
        log.push((
            "checkout_put".into(),
            format!(r#"{{"checkout": {{"project": "Z{i}", "remotes_json": ["P1"]}}}}"#),
        ));
    }
    rows_of(log)
}

/// `_declared` over a log of marked rows none of which says anything, and
/// `_first_remotes` over checkout rows that name the project's id only as
/// text: each row is read once, so ten times the rows cost under
/// `TENFOLD` times the time.
#[test]
fn reads_are_linear_in_the_log() {
    let _t = alias::serial();
    let h = header();
    let small = marked_log(2_000);
    let large = marked_log(20_000);
    let run = |rows: &alias::Rows| {
        ma::clear();
        let mut m = model(&h, rows, None);
        let k1 = [clone(&h, "K1", "P1")];
        assert!(!m.declared(&cps("P1"), &cps("P2"), &k1, &[]).unwrap());
        assert!(m.first_remotes(&cps("P1")).unwrap().is_none());
    };
    timing::grows_within(
        "declared and first_remotes: 2,000 and 20,000 rows",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}
