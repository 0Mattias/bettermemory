//! Hostile input for the top-hit expansion: a row of hundreds of
//! thousands of keys, a recommendation nested a million tuples deep, a
//! body of ten million code points, a million rows, a path drift report of
//! a million paths, and scores at every float and integer boundary. No
//! panic in debug or release; the time over the row's size grows linearly.

mod common;
mod search_expand_double;
mod timing;

use bettermemory_core::handlers::search_request::expand::{apply_expanded_drift, expand_top_hit};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::response_trust::{get, Row};
use bettermemory_core::unicode::cps;
use search_expand_double::{loaded, shown, Scripted, Store, TOP};
use serde_json::{json, Value};

fn hit(relevance: &str, score: PyValue) -> Row {
    vec![
        (PyValue::str("id"), PyValue::str(TOP)),
        (PyValue::str("relevance"), PyValue::str(relevance)),
        (PyValue::str("score"), score),
        (PyValue::str("staleness_verdict"), PyValue::str("fresh")),
        (
            PyValue::str("verification"),
            PyValue::Dict(vec![(PyValue::str("status"), PyValue::str("fresh"))]),
        ),
    ]
}

fn expand(out: &mut [Row], body: &str, v: Value) -> Result<Value, String> {
    let mut store = Store {
        load: json!({}),
        memory: loaded(&json!({"id": TOP, "body": body})),
        asked: Vec::new(),
    };
    let mut verdict = Scripted {
        v,
        texts: json!([]),
        asked: Vec::new(),
    };
    let id = cps(TOP);
    expand_top_hit(&mut store, &mut verdict, out, Some(&id), true)
        .map(|t| search_expand_double::te(&t))
        .map_err(|e| search_expand_double::class(&e, String::clone, String::clone))
}

fn wide(n: usize) -> Row {
    let mut r = hit("high", PyValue::Float(1.0));
    for i in 0..n {
        r.push((PyValue::str(&format!("k{i}")), PyValue::Int(i.to_string())));
    }
    for k in [
        "commit_drift",
        "commit_drift_count",
        "claim_drift",
        "commit_drift_unread",
    ] {
        r.push((PyValue::str(k), PyValue::Bool(true)));
    }
    r
}

#[test]
fn a_wide_row_expands_in_linear_time() {
    let v = json!({"u": "timeout", "pd": {"missing": ["a"]}, "cd": null});
    let run = |n: usize| {
        let mut out = vec![wide(n)];
        timing::once(|| expand(&mut out, "b", v.clone()).unwrap())
    };
    timing::grows_within(
        "expansion: rows of 20,000 and 200,000 keys",
        timing::TENFOLD,
        &mut || run(20_000),
        &mut || run(200_000),
    );
    let mut out = vec![wide(1000)];
    expand(&mut out, "b", v).unwrap();
    assert_eq!(
        get(&out[0], "commit_drift_unread"),
        Some(&PyValue::Bool(true))
    );
    assert!(get(&out[0], "commit_drift_count").is_none());
}

#[test]
fn a_deeply_nested_recommendation_is_read_without_recursion() {
    let mut deep = PyValue::str("x");
    for _ in 0..1_000_000 {
        deep = PyValue::Tuple(vec![deep]);
    }
    let mut top = hit("high", PyValue::Float(1.0));
    top[4].1 = PyValue::Dict(vec![
        (PyValue::str("status"), PyValue::str("fresh")),
        (PyValue::str("recommendation"), deep),
    ]);
    top.push((PyValue::str("commit_drift_unread"), PyValue::Bool(true)));
    let mut out = vec![top];
    assert!(expand(&mut out, "b", json!({"rec": "r"})).is_ok());
    // A list at the bottom makes it unhashable: TypeError, no overflow.
    let mut deep = PyValue::List(vec![]);
    for _ in 0..1_000_000 {
        deep = PyValue::Tuple(vec![deep]);
    }
    out[0][4].1 = PyValue::Dict(vec![(PyValue::str("recommendation"), deep)]);
    out[0].push((PyValue::str("commit_drift_unchecked"), PyValue::Bool(true)));
    assert_eq!(
        expand(&mut out, "b", json!({})),
        Err("TypeError".to_owned())
    );
}

#[test]
fn a_huge_body_and_a_million_rows() {
    let body = "\u{10FFFF}".repeat(10_000_000);
    let mut out: Vec<Row> = (0..1_000_000)
        .map(|_| hit("low", PyValue::Float(0.0)))
        .collect();
    out[0] = hit("high", PyValue::Float(1.0));
    let got = expand(&mut out, &body, json!({})).unwrap();
    assert_eq!(got[0], TOP);
    match get(&out[0], "body") {
        Some(PyValue::Str(s)) => assert_eq!(s.len(), 10_000_000),
        other => panic!("{other:?}"),
    }
    assert!(get(&out[1], "body").is_none());
}

#[test]
fn a_million_paths_of_drift() {
    let missing: Vec<String> = (0..1_000_000).map(|i| format!("p{i}")).collect();
    let mut s = shown(&json!({}), &json!([]));
    s.path_drift.missing = missing.clone();
    s.path_drift.checked = missing;
    let mut r = hit("high", PyValue::Float(1.0));
    apply_expanded_drift::<(), ()>(&mut r, &s).unwrap();
    assert_eq!(
        get(&r, "path_drift_missing"),
        Some(&PyValue::Int("1000000".into()))
    );
}

/// `value <= 0` for a number as Python compares it.
fn at_most_zero(v: &PyValue) -> bool {
    match v {
        PyValue::Float(f) => *f <= 0.0,
        PyValue::Int(t) => t.starts_with('-') || t == "0",
        PyValue::Bool(b) => !b,
        _ => false,
    }
}

/// `value > 0` for a number as Python compares it.
fn above_zero(v: &PyValue) -> bool {
    match v {
        PyValue::Float(f) => *f > 0.0,
        PyValue::Int(t) => !t.starts_with('-') && t != "0",
        PyValue::Bool(b) => *b,
        _ => false,
    }
}

#[test]
fn scores_at_every_boundary() {
    let floats = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        5e-324,
        -0.0,
        0.0,
    ];
    let ints = [
        "0",
        "1",
        "-1",
        "9223372036854775808",
        "-9223372036854775809",
        &format!("1{}", "0".repeat(400)),
    ];
    let mut values: Vec<PyValue> = floats.iter().map(|f| PyValue::Float(*f)).collect();
    values.extend(ints.iter().map(|t| PyValue::Int((*t).to_owned())));
    values.extend([
        PyValue::Bool(true),
        PyValue::Bool(false),
        PyValue::None,
        PyValue::List(vec![]),
    ]);
    for a in &values {
        for b in &values {
            let mut out = vec![hit("low", a.clone()), hit("low", b.clone())];
            let got = expand(&mut out, "b", json!({}));
            let numeric =
                |v: &PyValue| matches!(v, PyValue::Float(_) | PyValue::Int(_) | PyValue::Bool(_));
            // The runner-up is read first; `float(int)` of one past the
            // float range raises OverflowError before the top is read.
            let huge = matches!(b, PyValue::Int(t) if t.len() > 400);
            let want: Result<(), String> = if !numeric(b) {
                Err("TypeError".to_owned())
            } else if huge {
                Err("OverflowError".to_owned())
            } else if !numeric(a) {
                Err("TypeError".to_owned())
            } else {
                let fired = !got.as_ref().expect("no raise")[0].is_null();
                // `next_score <= 0.0` is False for NaN, and so is every
                // compare with the NaN the margin scales it to: a NaN
                // runner-up never fires, whatever the top.
                if matches!(b, PyValue::Float(f) if f.is_nan()) {
                    assert!(!fired, "{a:?} over a NaN runner-up fired");
                }
                // A runner-up at or below zero fires for a top above zero.
                if at_most_zero(b) {
                    assert_eq!(fired, above_zero(a), "{a:?} {b:?}");
                }
                continue;
            };
            assert_eq!(got.map(|_| ()), want, "{a:?} {b:?}");
        }
    }
}
