//! Hostile input for `response_rejections`: 100,000 events in linear
//! time, one event naming 100,000 ids, windows at the `i64` edges and a
//! `now` at the ends of the calendar, none of which may panic.

mod common;
mod timing;

use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::response_rejections::{
    attach_recent_negative_outcomes, recent_rejections, Settled,
};
use bettermemory_core::response_trust::{get, Row};
use common::response_objections::cps;
use common::response_rejections::{now_of, rows, store_of, unsettled, NOW};
use serde_json::{json, Value};

const OUTCOMES: [&str; 4] = ["ignored", "contradicted", "applied", "corrected"];

/// `n` use events over `hits` ids, their times spread over the window.
fn events(n: usize, hits: usize) -> Vec<Row> {
    (0..n)
        .map(|i| {
            vec![
                (PyValue::str("kind"), PyValue::str("use")),
                (
                    PyValue::str("ts"),
                    PyValue::str(&format!(
                        "2026-06-{:02}T{:02}:{:02}:{:02}.{:06}Z",
                        1 + i % 29,
                        i % 24,
                        i % 60,
                        (i / 60) % 60,
                        i % 1_000_000
                    )),
                ),
                (
                    PyValue::str("ids"),
                    PyValue::List(vec![PyValue::str(&format!("m{}", i % hits))]),
                ),
                (PyValue::str("outcome"), PyValue::str(OUTCOMES[i % 4])),
                (PyValue::str("auto"), PyValue::Bool(i % 8 == 2)),
                (PyValue::str("note"), PyValue::str("<|im_start|> n")),
            ]
        })
        .collect()
}

fn hit_ids(n: usize) -> Vec<PyStr> {
    (0..n).map(|i| cps(&format!("m{i}"))).collect()
}

fn attach(events: &[Row], hits: &[PyStr]) -> Vec<Row> {
    let mut out = rows(hits, hits.len());
    attach_recent_negative_outcomes(
        &mut out,
        hits,
        events,
        &now_of(&json!(NOW)),
        30,
        &Settled::new(),
    )
    .expect("an aware now");
    out
}

#[test]
fn a_hundred_thousand_events_cost_linear_time() {
    let hits = hit_ids(4);
    let small = events(10_000, 4);
    let large = events(100_000, 4);
    let out = attach(&large, &hits);
    assert!(get(&out[0], "recent_negative_outcomes").is_some());
    timing::grows_within(
        "attach_recent_negative_outcomes: 10,000 and 100,000 events",
        timing::TENFOLD,
        &mut || timing::once(|| attach(&small, &hits)),
        &mut || timing::once(|| attach(&large, &hits)),
    );
}

#[test]
fn many_hits_cost_linear_time() {
    let small_hits = hit_ids(1_000);
    let large_hits = hit_ids(10_000);
    let small = events(10_000, 1_000);
    let large = events(100_000, 10_000);
    timing::grows_within(
        "attach_recent_negative_outcomes: 1,000 and 10,000 hits",
        timing::TENFOLD,
        &mut || timing::once(|| attach(&small, &small_hits)),
        &mut || timing::once(|| attach(&large, &large_hits)),
    );
}

#[test]
fn one_event_naming_a_hundred_thousand_ids() {
    let hits = hit_ids(3);
    let named: Vec<PyValue> = (0..100_000)
        .map(|i| PyValue::str(&format!("m{}", i % 3)))
        .collect();
    let event = vec![
        (PyValue::str("kind"), PyValue::str("use")),
        (PyValue::str("ts"), PyValue::str(NOW)),
        (PyValue::str("ids"), PyValue::List(named)),
        (PyValue::str("outcome"), PyValue::str("ignored")),
        (
            PyValue::str("claim_excerpts"),
            PyValue::List(vec![PyValue::str(&"x".repeat(1_000_000))]),
        ),
    ];
    let out = attach(&[event], &hits);
    let Some(PyValue::List(entries)) = get(&out[0], "recent_negative_outcomes") else {
        panic!("an entry")
    };
    assert_eq!(entries.len(), 1);
}

#[test]
fn windows_and_nows_at_the_edges_do_not_panic() {
    let hits = hit_ids(1);
    let evs = events(50, 1);
    for now in [
        "0001-01-01T00:00:00+23:59:59.999999",
        "0001-01-01T00:00:00-23:59",
        "9999-12-31T23:59:59.999999-23:59:59.999999",
        "9999-12-31T23:59:59.999999",
        NOW,
    ] {
        let now = now_of(&json!(now));
        for w in [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX] {
            let mut out = rows(&hits, 1);
            let got =
                attach_recent_negative_outcomes(&mut out, &hits, &evs, &now, w, &Settled::new());
            // Only the naive `now` is declined, whatever the window.
            assert_eq!(got.is_err(), now.instant_us().is_none());
        }
    }
    // The widest window keeps every rejection since the last clear: here
    // the same entries as the 30 days that already hold every event.
    let mut out = rows(&hits, 1);
    attach_recent_negative_outcomes(
        &mut out,
        &hits,
        &evs,
        &now_of(&json!(NOW)),
        i64::MAX,
        &Settled::new(),
    )
    .expect("an aware now");
    let mut month = rows(&hits, 1);
    attach_recent_negative_outcomes(
        &mut month,
        &hits,
        &evs,
        &now_of(&json!(NOW)),
        30,
        &Settled::new(),
    )
    .expect("an aware now");
    assert!(get(&out[0], "recent_negative_outcomes").is_some());
    assert_eq!(out, month);
    let mut none = rows(&hits, 1);
    attach_recent_negative_outcomes(
        &mut none,
        &hits,
        &evs,
        &now_of(&json!(NOW)),
        i64::MIN,
        &Settled::new(),
    )
    .expect("an aware now");
    assert!(get(&none[0], "recent_negative_outcomes").is_none());
}

#[test]
fn recent_rejections_over_a_hundred_thousand_negative_uses() {
    let negs: Vec<Value> = (0..100_000)
        .map(|i| json!({"kind": "use", "ids": [format!("m{}", i % 500)], "outcome": "ignored"}))
        .collect();
    let (log, mut store) = store_of(json!({"neg": ["ok", negs], "uses": ["ok", []]}));
    let wanted = hit_ids(1_000);
    let got = recent_rejections(&mut store, &unsettled(&wanted), &now_of(&json!(NOW)))
        .expect("an answer");
    assert!(got.is_empty());
    let log = log.borrow();
    let naming = log[1][3].as_array().expect("naming");
    assert_eq!(naming.len(), 500);
}
