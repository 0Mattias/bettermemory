//! `health_stats::StatsAccumulator` over hostile input, with no panic in
//! debug or release:
//!
//! - a log of 1,000,000 events of every handled kind walks within
//!   `TENFOLD` of 100,000 (`tests/timing`);
//! - a `use` row of 100,000 ids, all one id, counts once, within `TENFOLD`
//!   of 10,000;
//! - 100,000 distinct actors, markers and sessions keep their order and
//!   their counts;
//! - values nested 100,000 deep wherever the walk reads a field, and a
//!   control token preview of 1,000,000 code points.

mod timing;

use std::collections::HashSet;
use std::hint::black_box;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model::MemoryStats;
use bettermemory_core::health_stats::{
    parse_silent_miss_event, AccumulatorRollups, StatsAccumulator,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn d(pairs: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(pairs.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn list(items: Vec<PyValue>) -> PyValue {
    PyValue::List(items)
}

fn table(n: usize) -> Vec<(PyStr, MemoryStats)> {
    let at = DateTime::from_isoformat(&cps("2026-10-01T00:00:00+00:00")).expect("a datetime");
    (0..n)
        .map(|i| {
            let id = cps(&format!("m{i}"));
            (
                id.clone(),
                MemoryStats::new(id, vec![cps("global")], cps("s"), at, at),
            )
        })
        .collect()
}

fn walk(
    by_id: Vec<(PyStr, MemoryStats)>,
    events: &[PyValue],
) -> (Vec<(PyStr, MemoryStats)>, AccumulatorRollups) {
    let mut acc = StatsAccumulator::new(by_id, HashSet::new());
    for ev in events {
        acc.handle_event(ev).expect("walks");
    }
    acc.rollups()
}

fn many_events(n: usize) -> Vec<PyValue> {
    (0..n)
        .map(|i| {
            let id = s(&format!("m{}", i % 1000));
            let ts = s(&format!("2026-10-{:02}T{:02}:00:00Z", 1 + i % 28, i % 24));
            let actor = d(vec![("client", s(&format!("c{}", i % 7)))]);
            match i % 8 {
                0 => d(vec![
                    ("kind", s("search")),
                    ("returned", list(vec![id])),
                    ("ts", ts),
                    ("actor", actor),
                ]),
                1 => d(vec![
                    ("kind", s("show")),
                    ("id", id),
                    ("session", s(&format!("s{}", (i / 8) % 500))),
                ]),
                2 => d(vec![
                    ("kind", s("use")),
                    (
                        "outcome",
                        s(["applied", "contradicted", "corrected"][i % 3]),
                    ),
                    ("ids", list(vec![id])),
                    ("ts", ts),
                    ("note", s("a note")),
                ]),
                3 => d(vec![("kind", s("update")), ("id", id), ("ts", ts)]),
                4 => d(vec![
                    ("kind", s("write")),
                    ("status", s("duplicate")),
                    ("markers", list(vec![s("sha:874b0b0")])),
                ]),
                5 => d(vec![
                    ("kind", s("turn_audited")),
                    ("ts", ts),
                    ("triggered_from", s("stop_hook")),
                ]),
                6 => d(vec![
                    ("kind", s("search_miss")),
                    ("ts", ts),
                    ("probe_query", s("q <|im_start|>")),
                ]),
                _ => d(vec![("kind", s("silent_miss_cutoff")), ("cutoff_ts", ts)]),
            }
        })
        .collect()
}

fn whole(events: &[PyValue]) -> i64 {
    let (_, r) = walk(table(1000), events);
    r.total_events
}

#[test]
fn a_million_events_in_linear_time() {
    let small = many_events(100_000);
    let large = many_events(1_000_000);
    let (by_id, r) = walk(table(1000), &large);
    assert_eq!(r.total_events, 1_000_000);
    assert_eq!(r.hook_telemetry_events, 125_000);
    assert_eq!(r.silent_miss_events.len(), 125_000);
    assert_eq!(r.marker_fires.items(), &[(cps("sha:<commit>"), 125_000)]);
    assert_eq!(r.sessions.len(), 500);
    assert_eq!(r.actor_events.items().len(), 8);
    let retrievals: i64 = by_id.iter().map(|(_, s)| s.retrieval_count).sum();
    assert_eq!(retrievals, 125_000);
    timing::grows_within(
        "the walk over a log",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(whole(&small))),
        &mut || timing::once(|| black_box(whole(&large))),
    );
}

fn duplicate_use(n: usize) -> Vec<PyValue> {
    vec![d(vec![
        ("kind", s("use")),
        ("outcome", s("applied")),
        ("ids", list(vec![s("m0"); n])),
    ])]
}

#[test]
fn one_use_of_a_hundred_thousand_duplicate_ids() {
    let small = duplicate_use(10_000);
    let large = duplicate_use(100_000);
    let (by_id, r) = walk(table(1), &large);
    assert_eq!(by_id[0].1.applied_count, 1);
    assert_eq!(r.actor_applies.items(), &[(None, 1)]);
    timing::grows_within(
        "one use of duplicate ids",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(walk(table(1), &small).1.total_events)),
        &mut || timing::once(|| black_box(walk(table(1), &large).1.total_events)),
    );
}

#[test]
fn a_hundred_thousand_distinct_keys_keep_their_order() {
    let n = 100_000;
    let events: Vec<PyValue> = (0..n)
        .rev()
        .map(|i| {
            d(vec![
                ("kind", s("write")),
                ("forced", PyValue::Bool(true)),
                ("markers", list(vec![s(&format!("k{i}"))])),
                ("actor", d(vec![("client", s(&format!("c{i}")))])),
                ("session", s(&format!("s{i}"))),
            ])
        })
        .collect();
    let (_, r) = walk(table(0), &events);
    assert_eq!(r.marker_fires.items().len(), n);
    assert_eq!(r.marker_fires.items()[0], (cps(&format!("k{}", n - 1)), 1));
    assert_eq!(
        r.actor_events.items().last().expect("one"),
        &(Some(cps("c0")), 1)
    );
    assert_eq!(r.sessions.len(), n);
}

fn nested(depth: usize, leaf: PyValue) -> PyValue {
    let mut v = leaf;
    for _ in 0..depth {
        v = list(vec![v]);
    }
    v
}

fn nested_dict(depth: usize) -> PyValue {
    let mut v = s("a");
    for _ in 0..depth {
        v = d(vec![("client", v)]);
    }
    v
}

#[test]
fn values_nested_deep() {
    let deep = || nested(100_000, s("m0"));
    let events = vec![
        d(vec![
            ("kind", s("search")),
            ("returned", deep()),
            ("ts", deep()),
        ]),
        d(vec![
            ("kind", s("use")),
            ("outcome", s("applied")),
            ("ids", deep()),
        ]),
        d(vec![
            ("kind", s("use")),
            ("outcome", s("contradicted")),
            ("ids", list(vec![s("m0")])),
            ("note", deep()),
            ("ts", nested_dict(100_000)),
        ]),
        d(vec![
            ("kind", s("turn_audited")),
            ("repeat", deep()),
            ("verdict", deep()),
        ]),
        d(vec![
            ("kind", s("search_miss")),
            ("top_hits", deep()),
            ("probe_query", nested_dict(100_000)),
        ]),
        d(vec![
            ("kind", s("write")),
            ("markers_acknowledged", deep()),
            ("markers", deep()),
        ]),
        d(vec![
            ("kind", s("show")),
            ("id", deep()),
            ("actor", nested_dict(100_000)),
        ]),
        d(vec![
            ("kind", s("miss_ack")),
            ("event_id", deep()),
            ("session", deep()),
        ]),
        d(vec![
            ("kind", s("silent_miss_cutoff")),
            ("cutoff_ts", deep()),
        ]),
    ];
    let (by_id, r) = walk(table(1), &events);
    assert_eq!(by_id[0].1.retrieval_count, 0);
    assert_eq!(by_id[0].1.contradicted_count, 1);
    assert_eq!(r.silent_miss_audited.len(), 0);
    assert_eq!(r.silent_miss_events.len(), 1);
    assert!(r.marker_fires.items().is_empty());
    assert!(r.sessions.is_empty());
    assert_eq!(r.resolution_events_by_id[0].1.len(), 1);
    // An unhashable kind, however deep, raises TypeError at once.
    let mut acc = StatsAccumulator::new(table(0), HashSet::new());
    let bad = d(vec![("kind", deep()), ("session", s("s1"))]);
    assert_eq!(
        acc.handle_event(&bad).expect_err("raises").name(),
        "TypeError"
    );
}

#[test]
fn a_long_preview_and_note() {
    let long = "x <|im_start|> ".repeat(70_000);
    let ev = d(vec![
        ("kind", s("search_miss")),
        ("probe_query", d(vec![("preview", s(&long))])),
    ]);
    let parsed = parse_silent_miss_event(&ev).expect("parses");
    assert_eq!(
        parsed.query_preview.expect("a preview").len(),
        "x im_start ".len() * 70_000
    );
    let raw = d(vec![("kind", s("search_miss")), ("probe_query", s(&long))]);
    let parsed = parse_silent_miss_event(&raw).expect("parses");
    assert_eq!(parsed.query_preview, Some(cps("x im_start x im_start x ")));
}
