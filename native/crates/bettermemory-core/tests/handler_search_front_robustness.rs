//! Hostile input to memory_search's ranking front: event logs ten times
//! larger in linear time, deeply nested and odd event values, a large
//! served page for the event, and queries the full-text syntax, NUL,
//! length and widths at the integer bounds make awkward, with no panic.

mod common;
mod timing;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::handlers::search_request::event::{record_search, SearchEvent};
use bettermemory_core::handlers::search_request::prior::find_prior_session_boundary;
use bettermemory_core::handlers::search_request::TopExpansion;
use bettermemory_core::pyvalue::PyValue;
use common::search_front::{self as sf, cps, Case};
use serde_json::json;

/// The rows handed to the visitor, then no read error.
fn over(rows: &[PyValue]) -> impl FnOnce(&mut dyn FnMut(&PyValue)) -> Option<()> + '_ {
    move |visit| {
        rows.iter().for_each(visit);
        None
    }
}

fn events(n: usize) -> Vec<PyValue> {
    (0..n)
        .map(|i| {
            PyValue::Dict(vec![
                (
                    PyValue::str("ts"),
                    PyValue::str(&format!(
                        "2026-01-01T{:02}:{:02}:{:02}Z",
                        (i / 3600) % 24,
                        (i / 60) % 60,
                        i % 60
                    )),
                ),
                (
                    PyValue::str("session"),
                    PyValue::str(if i % 3 == 0 { "a" } else { "b" }),
                ),
                (PyValue::str("kind"), PyValue::str("search")),
            ])
        })
        .collect()
}

#[test]
fn the_boundary_grows_linearly_with_the_log() {
    let (small, large) = (events(10_000), events(100_000));
    let current = cps("a");
    timing::grows_within(
        "the boundary over 10,000 and 100,000 events",
        timing::TENFOLD,
        &mut || {
            timing::once(|| find_prior_session_boundary(over(&small), Some(&current), None, None))
        },
        &mut || {
            timing::once(|| find_prior_session_boundary(over(&large), Some(&current), None, None))
        },
    );
}

#[test]
fn odd_event_values_are_skipped() {
    let mut nested = PyValue::str("b");
    for _ in 0..1_000 {
        nested = PyValue::List(vec![nested]);
    }
    let rows = vec![
        PyValue::Dict(vec![
            (PyValue::str("session"), nested.clone()),
            (PyValue::str("ts"), PyValue::str("2026-01-01T00:00:00Z")),
        ]),
        PyValue::Dict(vec![
            (PyValue::str("session"), PyValue::str("b")),
            (PyValue::str("ts"), nested),
        ]),
        PyValue::Dict(vec![
            (PyValue::str("session"), PyValue::str("b")),
            (PyValue::str("ts"), PyValue::Str(vec![0xD800; 10_000])),
        ]),
        PyValue::Dict(vec![
            (PyValue::str("session"), PyValue::str("b")),
            (
                PyValue::str("ts"),
                PyValue::str("9999-12-31T23:59:59.999999-23:59"),
            ),
        ]),
        PyValue::Dict(vec![
            (PyValue::str("session"), PyValue::str("b")),
            (
                PyValue::str("ts"),
                PyValue::str("0001-01-01T00:00:00+23:59"),
            ),
        ]),
        PyValue::Dict(vec![(PyValue::Int("1".into()), PyValue::None)]),
        PyValue::Float(f64::NAN),
    ];
    let found = find_prior_session_boundary(over(&rows), Some(&cps("a")), Some(&[0xDC80]), None)
        .expect("no error");
    // The latest instant, past year 9999 in UTC, is still ordered.
    assert_eq!(
        found.map(|d| d.isoformat()).as_deref(),
        Some("9999-12-31T23:59:59.999999-23:59")
    );
}

#[test]
fn a_large_page_records_one_row() {
    let expansion = TopExpansion {
        expanded_id: Some(vec![0xD800]),
        drift_missing: "1".repeat(4_000),
        commit_drift_status: None,
        commits_since_verify: Some("-9223372036854775809".to_owned()),
    };
    let row = PyValue::Dict(vec![
        (PyValue::str("id"), PyValue::str("A")),
        (PyValue::str("relevance"), PyValue::str("low")),
        (PyValue::str("score"), PyValue::Float(f64::INFINITY)),
        (
            PyValue::str("match_terms"),
            PyValue::List(vec![PyValue::None; 1_000]),
        ),
    ]);
    let out = vec![row; 100_000];
    let query = vec![0u32; 100_000];
    let ev = SearchEvent {
        query: &query,
        scopes: None,
        exclude_scopes: None,
        client: None,
        model: None,
        max_results: i64::MAX,
        expand_top: true,
        expansion: &expansion,
        auto_scope: false,
        surface: "search_unscoped",
        nothing: Some(""),
        since_prior_session: true,
        prior_boundary: None,
        whole: &[],
    };
    let mut rec = sf::Rec {
        session: cps("s"),
        rows: Vec::new(),
    };
    record_search(&mut rec, &out, &[], &ev).expect("event");
    assert_eq!(rec.rows.len(), 1);
}

#[test]
fn hostile_queries_and_widths_do_not_panic() {
    let opened = sf::open("main", &[]);
    let now = DateTime::from_isoformat(&cps("2026-06-01T12:00:00+00:00")).expect("now");
    let long = "docker ".repeat(20_000);
    let queries = [
        "\"",
        "*",
        "NEAR(docker",
        "docker AND OR NOT",
        "\u{0}",
        "(((",
        "^docker",
        "\u{10FFFF}",
        "docker\u{0}compose",
        long.as_str(),
        "   ",
        "-docker",
    ];
    let widths = [
        json!(i64::MAX),
        json!(i64::MIN),
        json!(-1),
        json!(1.0e300),
        json!(true),
        json!("7"),
    ];
    let extras = [json!({}), json!({"session": "s-current"})];
    for (i, query) in queries.iter().enumerate() {
        let mode = ["hybrid", "bm25", "keyword"][i % 3];
        let width = widths[i % widths.len()].clone();
        let request = json!({
            "query": query,
            "max_results": width,
            "since_prior_session": i % 3 == 0,
            "mode": mode,
        });
        let extra = &extras[i % 2];
        let ran = sf::run(
            &Case {
                opened: &opened,
                who: "alpha/unscoped",
                request: &request,
                extra,
            },
            now,
        );
        if let Ok(front) = ran.result {
            assert!(front.hits.len() as i64 <= front.max_results.max(0));
            assert!((1..=50).contains(&front.max_results));
        }
    }
}
