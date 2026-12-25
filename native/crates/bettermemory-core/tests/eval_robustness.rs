//! `compute_eval` and the threshold sweep over hostile input, with no
//! panic in debug or release:
//!
//! - 3,000 drawn cases of random logs (every kind either reads, stamps of
//!   every form, the calendar's ends, values that are not dicts, ints past
//!   64 bits), records, windows (spans at the integer bounds, naive and
//!   aware datetimes), floors, limits, ratios and rules: each answers a
//!   report or an exception's class;
//! - a log of 100,000 events reports within `TENFOLD` of 10,000, and a
//!   sweep of 200,000 misses within `TENFOLD` of 20,000 (`tests/timing`);
//! - 10,000 rules sort within `TENFOLD` of 1,000; a miss with 1,000,000
//!   hits reads two of them;
//! - a recent count of 5,000 digits, hits nested 100,000 deep, the floor,
//!   the limit and the ratio at their extremes, and `whole_seconds` at the
//!   ends of `i128`.

mod timing;

use std::collections::HashSet;
use std::hint::black_box;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{
    compute_eval, compute_threshold_sweep, sweep_rows, whole_seconds, EvalOptions,
};
use bettermemory_core::eval_model::{Bound, ThresholdRule, THRESHOLD_RULES, WIDENING_RULES};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Category, Confidence, Memory, RecordFields, Source};
use bettermemory_core::unicode::cps;

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn d(pairs: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(pairs.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn dt(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).expect("an isoformat")
}

fn now() -> DateTime {
    dt("2026-10-20T00:00:00+00:00")
}

fn memory(id: &str, scope: &str, category: Option<Category>) -> Memory {
    let at = dt("2026-10-01T00:00:00+00:00");
    Memory {
        fields: RecordFields {
            id: cps(id),
            created: at,
            updated: at,
            scopes: vec![cps(scope)],
            confidence: Confidence::MEMBERS[0].1,
            source: Source::MEMBERS[0].1,
            body: cps("A body. More."),
            origin: None,
            actor: None,
            last_verified_at: None,
            category,
            verified_paths: Vec::new(),
            verified_commits: Vec::new(),
            verified_versions: Vec::new(),
            verified_absent_paths: Vec::new(),
            verified_path_targets: None,
            verified_absent_path_targets: None,
            claims: Vec::new(),
            verified_head: None,
            verified_blobs: None,
            valid_until: None,
        },
        links: Vec::new(),
        corroborations: "0".to_owned(),
        last_corroborated: None,
    }
}

struct Draw(u64);

impl Draw {
    fn pick(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n as u64) as usize
    }
}

const KINDS: [&str; 15] = [
    "search",
    "list",
    "show",
    "use",
    "turn_audited",
    "search_miss",
    "search_miss",
    "silent_miss_cutoff",
    "miss_ack",
    "review_issued",
    "write",
    "review_grade",
    "session_brief",
    "prompt_recall",
    "other",
];
const STAMPS: [&str; 9] = [
    "2026-10-02T00:00:00Z",
    "2026-10-09T01:00:00+02:00",
    "2026-10-12T00:00:00",
    "2026-10-16T00:00:00.500000Z",
    "0001-01-01T00:00:00Z",
    "9999-12-31T23:59:59.999999+00:00",
    "9999-12-31T23:50:00-14:00",
    "bad",
    "",
];
const IDS: [&str; 4] = ["a", "b", "c", "z"];

fn value(r: &mut Draw) -> PyValue {
    match r.pick(9) {
        0 => PyValue::None,
        1 => PyValue::Bool(r.pick(2) == 0),
        2 => PyValue::int(i128::from(r.pick(5) as i64 - 2)),
        3 => PyValue::int_from_decimal("123456789012345678901234567890").expect("an int"),
        4 => PyValue::Float([f64::NAN, f64::INFINITY, -0.0, 50.0, 1e308][r.pick(5)]),
        5 => s(IDS[r.pick(4)]),
        6 => s(STAMPS[r.pick(STAMPS.len())]),
        7 => PyValue::List((0..r.pick(3)).map(|_| s(IDS[r.pick(4)])).collect()),
        _ => d(vec![("relevance", s("high")), ("score", PyValue::int(80))]),
    }
}

fn hit(r: &mut Draw) -> PyValue {
    match r.pick(4) {
        0 => value(r),
        _ => d(vec![
            ("id", s(IDS[r.pick(4)])),
            ("relevance", s(["high", "medium", "low"][r.pick(3)])),
            ("relevance_v2", s(["high", "medium"][r.pick(2)])),
            ("score", value(r)),
        ]),
    }
}

fn event(r: &mut Draw) -> PyValue {
    if r.pick(20) == 0 {
        return value(r);
    }
    let kind = KINDS[r.pick(KINDS.len())];
    let mut pairs = vec![("kind", s(kind)), ("ts", s(STAMPS[r.pick(STAMPS.len())]))];
    let fields = [
        "returned",
        "ids",
        "id",
        "outcome",
        "auto",
        "attribution",
        "triggered_from",
        "claim_excerpts",
        "repeat",
        "verdict",
        "client_model",
        "event_id",
        "cutoff_ts",
        "top_hit_ids",
        "recent_retrieval_count",
        "threshold_rule",
        "review_id",
        "status",
        "session",
        "shown_ids",
        "rule",
        "sample_ts",
        "right_answers",
        "right_action",
        "surface",
    ];
    for field in fields {
        if r.pick(3) == 0 {
            let v = match field {
                "outcome" => s(["applied", "ignored"][r.pick(2)]),
                "triggered_from" => s("stop_hook"),
                "attribution" => s(["hook", "model", "auto"][r.pick(3)]),
                "status" => s("committed"),
                "rule" => s(["rs-v9", "rs-v4"][r.pick(2)]),
                _ => value(r),
            };
            pairs.push((field, v));
        }
    }
    if r.pick(2) == 0 {
        let hits = (0..r.pick(4)).map(|_| hit(r)).collect();
        pairs.push(("top_hits", PyValue::List(hits)));
    }
    d(pairs)
}

fn bound(r: &mut Draw) -> Option<Bound> {
    match r.pick(10) {
        0..=2 => None,
        3 => Some(Bound::Span(0)),
        4 => Some(Bound::Span(5 * 86_400_000_000)),
        5 => Some(Bound::Span(-86_400_000_000)),
        6 => Some(Bound::Span(
            [i128::MAX, i128::MIN, i128::from(i64::MAX)][r.pick(3)],
        )),
        7 => Some(Bound::At(dt("2026-10-08T00:00:00+00:00"))),
        8 => Some(Bound::At(dt("2026-10-08T00:00:00"))),
        _ => Some(Bound::At(dt([
            "0001-01-01T00:00:00+00:00",
            "9999-12-31T23:59:59.999999+00:00",
        ][r.pick(2)]))),
    }
}

fn all_rules() -> Vec<ThresholdRule> {
    THRESHOLD_RULES
        .iter()
        .chain(WIDENING_RULES.iter())
        .copied()
        .collect()
}

#[test]
fn drawn_cases_answer_without_panic() {
    let mut r = Draw(20_261_128);
    let nows = [
        "2026-10-20T00:00:00+00:00",
        "2026-10-20T00:00:00",
        "0001-01-01T00:00:00+00:00",
        "9999-12-31T23:59:59.999999+00:00",
        "2026-10-20T00:00:00-05:00",
    ];
    let rules = all_rules();
    let mut answered = 0;
    for _ in 0..3_000 {
        let events: Vec<PyValue> = (0..r.pick(30)).map(|_| event(&mut r)).collect();
        let now = dt(nows[r.pick(nows.len())]);
        let memories: Vec<Memory> = (0..r.pick(5))
            .map(|_| {
                let category = [None, Some(Category::Ambient), Some(Category::Fact)][r.pick(3)];
                memory(IDS[r.pick(4)], ["global", "repo:x"][r.pick(2)], category)
            })
            .collect();
        let tomb: Option<HashSet<PyStr>> = match r.pick(3) {
            0 => None,
            _ => Some(
                IDS.iter()
                    .filter(|_| r.pick(2) == 0)
                    .map(|i| cps(i))
                    .collect(),
            ),
        };
        let options = EvalOptions {
            since: bound(&mut r),
            until: bound(&mut r),
            scope: [None, Some(cps("global")), Some(cps(""))][r.pick(3)].clone(),
            endorsement_min_retrievals: [i64::MIN, -1, 0, 1, 2, i64::MAX][r.pick(6)],
            silent_miss_limit: [i64::MIN, -1, 0, 1, 20, i64::MAX][r.pick(6)],
            tombstoned_ids: tomb,
            cold_endorsement_ratio_threshold: [f64::NAN, f64::INFINITY, -1.0, 0.0, 0.5, 1.0]
                [r.pick(6)],
        };
        let got = black_box(compute_eval(memories, &events, &now, &options));
        if let Err(e) = &got {
            assert!(
                ["TypeError", "OverflowError", "AttributeError"].contains(&e.name()),
                "{}",
                e.name()
            );
        }
        let picked: Vec<(PyStr, ThresholdRule)> = (0..r.pick(4))
            .map(|i| {
                let rule = rules[r.pick(rules.len())];
                (cps(["v1_top1_high", "x", "a", "v1_top1_high"][i]), rule)
            })
            .collect();
        let since = match bound(&mut r) {
            Some(Bound::Span(us)) => Some(us),
            _ => None,
        };
        let got = black_box(compute_threshold_sweep(&events, Some(&picked), since, &now));
        if let Err(e) = &got {
            assert!(["TypeError", "OverflowError", "AttributeError"].contains(&e.name()));
        }
        answered += 1;
    }
    assert_eq!(answered, 3_000);
}

/// `n` events cycling through every kind the report reads, over 1,000 ids.
fn many_events(n: usize) -> Vec<PyValue> {
    (0..n)
        .map(|i| {
            let id = s(&format!("m{}", i % 1000));
            let ts = s(&format!("2026-10-{:02}T00:00:00Z", 1 + i % 19));
            match i % 7 {
                0 => d(vec![
                    ("kind", s("search")),
                    ("returned", PyValue::List(vec![id])),
                    ("ts", ts),
                ]),
                1 => d(vec![
                    ("kind", s("use")),
                    ("outcome", s("applied")),
                    ("ids", PyValue::List(vec![id])),
                    ("triggered_from", s("stop_hook")),
                    ("ts", ts),
                ]),
                2 => d(vec![
                    ("kind", s("turn_audited")),
                    ("client_model", s("m")),
                    ("ts", ts),
                ]),
                3 => d(vec![
                    ("kind", s("search_miss")),
                    ("session_id", s("s")),
                    (
                        "top_hits",
                        PyValue::List(vec![d(vec![("id", id), ("relevance", s("high"))])]),
                    ),
                    ("ts", ts),
                ]),
                4 => d(vec![
                    ("kind", s("review_issued")),
                    ("review_id", id),
                    ("ts", ts),
                ]),
                5 => d(vec![
                    ("kind", s("session_brief")),
                    ("session", s("c1")),
                    ("ids", PyValue::List(vec![id])),
                    ("ts", ts),
                ]),
                _ => d(vec![("kind", s("show")), ("id", id), ("ts", ts)]),
            }
        })
        .collect()
}

#[test]
fn a_long_log_reports_in_linear_time() {
    let small = many_events(10_000);
    let large = many_events(100_000);
    let options = EvalOptions {
        since: Some(Bound::Span(10 * 86_400_000_000)),
        endorsement_min_retrievals: 1,
        ..EvalOptions::default()
    };
    let run = |events: &[PyValue]| {
        compute_eval(Vec::<Memory>::new(), events, &now(), &options)
            .expect("a report")
            .total_events_scanned
    };
    timing::grows_within(
        "compute_eval over 100,000 events",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(run(&small))),
        &mut || timing::once(|| black_box(run(&large))),
    );
}

fn misses(n: usize) -> Vec<PyValue> {
    (0..n)
        .map(|i| {
            let score = PyValue::int(i128::from((i % 100) as i64));
            d(vec![
                ("kind", s("search_miss")),
                ("ts", s("2026-10-10T00:00:00Z")),
                (
                    "top_hits",
                    PyValue::List(vec![
                        d(vec![("relevance", s("high")), ("score", score.clone())]),
                        d(vec![("score", score)]),
                    ]),
                ),
                (
                    "recent_retrieval_count",
                    PyValue::int(i128::from((i % 3) as i64)),
                ),
            ])
        })
        .collect()
}

#[test]
fn a_long_sweep_replays_in_linear_time() {
    let small = misses(20_000);
    let large = misses(200_000);
    let run = |events: &[PyValue]| {
        compute_threshold_sweep(events, None, Some(30 * 86_400_000_000), &now())
            .expect("a report")
            .replayable_misses
    };
    assert_eq!(run(&small), 20_000);
    timing::grows_within(
        "the sweep over 200,000 misses",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(run(&small))),
        &mut || timing::once(|| black_box(run(&large))),
    );
}

#[test]
fn many_rules_sort_in_n_log_n() {
    let rows = misses(10);
    let replayable: Vec<(&[PyValue], String)> = rows
        .iter()
        .map(|ev| match ev.get("top_hits") {
            Some(PyValue::List(hits)) => (hits.as_slice(), "0".to_owned()),
            _ => unreachable!(),
        })
        .collect();
    let rules = |n: usize| -> Vec<(PyStr, ThresholdRule)> {
        let all = all_rules();
        (0..n)
            .map(|i| (cps(&format!("r{:06}", (i * 7919) % n)), all[i % all.len()]))
            .collect()
    };
    let (small, large) = (rules(1_000), rules(10_000));
    let (_, sorted) = sweep_rows(&large, &replayable).expect("rows");
    assert_eq!(sorted.len(), 10_000);
    assert!(sorted
        .windows(2)
        .all(|w| (-w[0].would_flag, &w[0].rule) <= (-w[1].would_flag, &w[1].rule)));
    timing::grows_within(
        "sweep_rows over 10,000 rules",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(sweep_rows(&small, &replayable).expect("rows").0)),
        &mut || timing::once(|| black_box(sweep_rows(&large, &replayable).expect("rows").0)),
    );
}

fn nested(depth: usize, leaf: PyValue) -> PyValue {
    let mut v = leaf;
    for _ in 0..depth {
        v = PyValue::List(vec![v]);
    }
    v
}

#[test]
fn extremes_answer_without_panic() {
    let huge = PyValue::int_from_decimal(&"9".repeat(5_000)).expect("an int");
    let deep = || nested(100_000, s("a"));
    let many_hits: Vec<PyValue> = (0..1_000_000)
        .map(|_| d(vec![("relevance", s("high")), ("score", PyValue::int(90))]))
        .collect();
    let events = vec![
        d(vec![
            ("kind", s("search_miss")),
            (
                "top_hits",
                PyValue::List(vec![d(vec![("relevance", s("high"))])]),
            ),
            ("recent_retrieval_count", huge),
        ]),
        d(vec![
            ("kind", s("search_miss")),
            ("top_hits", PyValue::List(vec![d(vec![]), deep()])),
        ]),
        d(vec![
            ("kind", s("search_miss")),
            ("top_hits", PyValue::List(vec![d(vec![("score", deep())])])),
        ]),
        d(vec![
            ("kind", s("search_miss")),
            ("top_hits", PyValue::List(many_hits)),
        ]),
        d(vec![
            ("kind", s("silent_miss_cutoff")),
            ("cutoff_ts", deep()),
            ("ts", deep()),
        ]),
        d(vec![
            ("kind", s("prompt_recall")),
            ("session", s("c1")),
            ("shown_ids", deep()),
            ("rule", deep()),
        ]),
        d(vec![
            ("kind", s("review_issued")),
            ("review_id", s("r")),
            ("related", deep()),
        ]),
    ];
    let r = compute_threshold_sweep(&events, None, None, &now()).expect("a report");
    assert_eq!((r.replayable_misses, r.skipped_legacy_event_count), (3, 1));
    assert_eq!(r.rows[0].would_flag, 1);
    for (floor, limit, ratio) in [
        (i64::MIN, i64::MIN, f64::NAN),
        (i64::MAX, i64::MAX, f64::INFINITY),
        (0, 0, f64::NEG_INFINITY),
        (1, -1, f64::MIN_POSITIVE),
    ] {
        let options = EvalOptions {
            endorsement_min_retrievals: floor,
            silent_miss_limit: limit,
            cold_endorsement_ratio_threshold: ratio,
            ..EvalOptions::default()
        };
        let r = compute_eval(vec![memory("a", "global", None)], &events, &now(), &options)
            .expect("a report");
        assert_eq!(r.endorsement_min_retrievals, floor.max(1));
    }
    for us in [
        i128::MAX,
        i128::MIN,
        i128::from(i64::MAX),
        i128::from(i64::MIN),
    ] {
        black_box(whole_seconds(us));
        let got = compute_threshold_sweep(&events, None, Some(us), &now());
        assert_eq!(got.map(|_| ()).unwrap_err().name(), "OverflowError");
        let options = EvalOptions {
            since: Some(Bound::Span(us)),
            ..EvalOptions::default()
        };
        let got = compute_eval(Vec::new(), &events, &now(), &options);
        assert_eq!(got.map(|_| ()).unwrap_err().name(), "OverflowError");
    }
}
