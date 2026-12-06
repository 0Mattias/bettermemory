//! Hostile input to unit eval_render-3a: `by_rule` 10,000 groups wide in
//! both columns under `str` and under number keys, megabyte cells, labels
//! and rule names, counts past `i64` and past `str()`'s 4,300 digits,
//! values nested 10,000 deep, every float extreme in a cell and in the
//! sweep's percentage, 100,000 sweep rows; growth linear
//! (`tests/timing`), no panic in debug or release.

mod timing;

use std::hint::black_box;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{EvalReport, ThresholdSweepReport};
use bettermemory_core::eval_model::{RateCI, ThresholdSweepRow};
use bettermemory_core::eval_render::{self as er, RenderError};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn d(pairs: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(pairs.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn n(v: i128) -> PyValue {
    PyValue::int(v)
}

fn big(digits: usize) -> PyValue {
    PyValue::int_from_decimal(&format!("1{}", "0".repeat(digits - 1))).expect("an int")
}

fn rate(r: PyValue) -> PyValue {
    d(vec![
        ("numerator", n(1)),
        ("denominator", n(2)),
        ("rate", r),
        ("ci95_lower", PyValue::Float(0.25)),
        ("ci95_upper", PyValue::Float(0.75)),
        ("torn_read", PyValue::Bool(false)),
    ])
}

fn tally(shown: PyValue) -> PyValue {
    let mut pairs = vec![("deliveries", n(1)), ("shown", shown)];
    for name in er::SURFACE_RATES {
        pairs.push((name, rate(PyValue::Float(0.5))));
    }
    d(pairs)
}

fn split() -> PyValue {
    d(vec![("brief", tally(n(1))), ("recall", tally(n(0)))])
}

fn column(brief_shown: PyValue, recall_shown: PyValue, by_rule: PyValue) -> PyValue {
    d(vec![
        ("brief", tally(brief_shown)),
        ("recall", tally(recall_shown)),
        ("settlements", d(vec![("brief", n(1)), ("recall", n(0))])),
        ("segments", d(vec![("opened", n(0))])),
        ("review_unanswered", d(vec![("chains", n(0))])),
        ("by_rule", by_rule),
        ("note", s("n")),
    ])
}

fn plain(by_rule: PyValue) -> PyValue {
    column(n(1), n(1), by_rule)
}

fn groups(count: usize, key: impl Fn(usize) -> PyValue) -> PyValue {
    PyValue::Dict((0..count).map(|i| (key(i), split())).collect())
}

fn lines(window: &PyValue, alltime: &PyValue) -> Result<Vec<PyStr>, RenderError> {
    er::surface_markdown_lines(Some(window), Some(alltime), &cps("w"), false)
}

#[test]
fn wide_by_rule_grows_linearly() {
    // Text keys, and number keys spelled differently in the two columns
    // (an int beside its float), each found in the window's column.
    let text_key = |i: usize| s(&format!("g{i}"));
    let int_key = |i: usize| n(i as i128);
    let float_key = |i: usize| PyValue::Float(i as f64);
    for (name, all_key, part_key) in [
        (
            "text keys",
            &text_key as &dyn Fn(usize) -> PyValue,
            &text_key as &dyn Fn(usize) -> PyValue,
        ),
        ("int keys found by float", &int_key, &float_key),
    ] {
        let make = |count: usize| {
            (
                plain(groups(count, part_key)),
                plain(groups(count, all_key)),
            )
        };
        let (small_w, small_a) = make(1_000);
        let (large_w, large_a) = make(10_000);
        let got = lines(&large_w, &large_a).expect("renders");
        assert!(got.len() > 10_000 * 8);
        assert!(!got
            .iter()
            .any(|l| l.ends_with(&cps("| n/a (k=0, n=0) | 1/2 = 0.50 [0.25, 0.75] |"))));
        timing::grows_within(
            name,
            timing::TENFOLD,
            &mut || timing::once(|| black_box(lines(&small_w, &small_a))),
            &mut || timing::once(|| black_box(lines(&large_w, &large_a))),
        );
    }
}

fn hostile_text(count: usize) -> PyStr {
    (0..count as u32)
        .map(|i| [0x5c, 0x7c, 0x1b, 0x0a, 0x41, 0x2a, 0x3c][(i % 7) as usize])
        .collect()
}

#[test]
fn megabyte_cells_and_labels_grow_linearly() {
    let (small, large) = (hostile_text(100_000), hostile_text(1_000_000));
    let escaped = er::md_escape_cell(&large);
    assert!(escaped.len() > large.len() * 2);
    timing::grows_within(
        "md_escape_cell",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(er::md_escape_cell(&small))),
        &mut || timing::once(|| black_box(er::md_escape_cell(&large))),
    );
    let (w, a) = (
        plain(groups(2, |i| n(i as i128))),
        plain(groups(2, |i| n(i as i128))),
    );
    let got = er::surface_markdown_lines(Some(&w), Some(&a), &large, false).expect("renders");
    assert!(got.iter().any(|l| l.len() > 1_000_000));
    timing::grows_within(
        "a megabyte window label",
        timing::TENFOLD,
        &mut || {
            timing::once(|| {
                black_box(er::surface_markdown_lines(
                    Some(&w),
                    Some(&a),
                    &small,
                    false,
                ))
            })
        },
        &mut || {
            timing::once(|| {
                black_box(er::surface_markdown_lines(
                    Some(&w),
                    Some(&a),
                    &large,
                    false,
                ))
            })
        },
    );
}

#[test]
fn counts_past_i64_and_past_the_digit_limit() {
    let empty = PyValue::Dict(Vec::new());
    // 10**3999 twice: exact, 4,000 digits, spelled.
    let w = plain(empty.clone());
    let a = column(big(4_000), big(4_000), empty.clone());
    let got = lines(&w, &a).expect("renders");
    let want = format!("2{} pointers shown", "0".repeat(3_999));
    assert!(got
        .iter()
        .any(|l| l.windows(want.len()).any(|x| x == cps(&want).as_slice())));
    // A sum of 4,301 digits: `str()` refuses it.
    let nines = PyValue::int_from_decimal(&"9".repeat(4_300)).expect("an int");
    let a = column(nines, n(1), empty.clone());
    assert_eq!(lines(&w, &a), Err(RenderError::ValueError));
    // Past the doubles beside a float.
    let a = column(big(400), PyValue::Float(0.5), empty.clone());
    assert_eq!(lines(&w, &a), Err(RenderError::OverflowError));
    // `i64` extremes add without wrapping.
    let a = column(n(i64::MIN.into()), n(i64::MIN.into()), empty);
    let got = lines(&w, &a).expect("renders");
    let want = cps(&format!("{} pointers shown", i128::from(i64::MIN) * 2));
    assert!(got
        .iter()
        .any(|l| l.windows(want.len()).any(|x| x == want.as_slice())));
    for v in [i64::MIN, i64::MAX, 0, 1] {
        let mut r = EvalReport::new(DateTime::new(2026, 1, 1, 0, 0, 0, 0, Some(0)).expect("dt"));
        r.events_in_window = v;
        r.retrieval_occurrences = v;
        r.applied_total = v;
        r.turns_audited = v;
        r.turns_no_signal = v;
        r.repeat_audits = v;
        black_box(er::md_denominator_note(&cps("w"), &r));
    }
}

fn nested(depth: usize, leaf: PyValue) -> PyValue {
    (0..depth).fold(leaf, |v, _| PyValue::List(vec![v]))
}

#[test]
fn deep_values_raise_without_panic() {
    let empty = PyValue::Dict(Vec::new());
    let w = plain(empty.clone());
    // Two lists nested 10,000 deep concatenate, and `str()` meets the
    // recursion limit.
    let deep = nested(10_000, n(1));
    let a = column(deep.clone(), deep, empty);
    assert_eq!(lines(&w, &a), Err(RenderError::RecursionError));
    // A group key nested 10,000 deep, in a tuple.
    let key = PyValue::Tuple(vec![nested(10_000, n(1))]);
    let a = plain(PyValue::Dict(vec![(key, split())]));
    assert_eq!(
        er::surface_markdown_lines(None, Some(&a), &cps("w"), true),
        Err(RenderError::RecursionError)
    );
    // A note nested deep is not a `str`: TypeError from `str + note`.
    let mut whole = plain(PyValue::Dict(Vec::new()));
    let PyValue::Dict(pairs) = &mut whole else {
        unreachable!()
    };
    let mut pairs = std::mem::take(pairs);
    pairs[6].1 = nested(10_000, s("n"));
    assert_eq!(
        er::surface_markdown_lines(None, Some(&PyValue::Dict(pairs.clone())), &cps("w"), true),
        Err(RenderError::TypeError)
    );
    // A tally nested deep where the brief's belongs: not a dict.
    pairs[0].1 = nested(10_000, s("x"));
    assert_eq!(
        er::surface_markdown_lines(None, Some(&PyValue::Dict(pairs)), &cps("w"), true),
        Err(RenderError::TypeError)
    );
}

const FLOATS: [f64; 12] = [
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::MAX,
    -f64::MAX,
    f64::MIN_POSITIVE,
    5e-324,
    -5e-324,
    0.0,
    -0.0,
    0.995,
    0.005,
];

#[test]
fn every_float_extreme_in_a_cell_and_a_percentage() {
    for f in FLOATS {
        let r = RateCI {
            numerator: i64::MIN,
            denominator: i64::MAX,
            rate: Some(f),
            lower: Some(f),
            upper: Some(f),
            torn_read: true,
        };
        let cell = er::md_rate_cell(&r, true);
        assert!(!cell.is_empty());
        let fields = rate(PyValue::Float(f));
        let got = er::rate_from_dict(&fields).and_then(|x| er::md_rate_cell_fields(&x, false));
        assert!(got.is_ok());
        let report = sweep(vec![row(&cps("r"), Some(f))]);
        let text = er::render_threshold_sweep_text(&report);
        assert!(text.len() > 100);
    }
    let text = er::render_threshold_sweep_text(&sweep(vec![row(&cps("r"), Some(f64::MAX))]));
    assert!(String::from_iter(text.iter().filter_map(|&c| char::from_u32(c))).contains("    inf%"));
}

fn row(rule: &[u32], pct: Option<f64>) -> ThresholdSweepRow {
    ThresholdSweepRow {
        rule: rule.to_vec(),
        description: cps("d"),
        would_flag: i64::MAX,
        delta_from_v1: i64::MIN,
        delta_pct: pct,
    }
}

fn sweep(rows: Vec<ThresholdSweepRow>) -> ThresholdSweepReport {
    ThresholdSweepReport {
        generated_at: DateTime::new(2026, 1, 1, 0, 0, 0, 0, Some(0)).expect("dt"),
        window_seconds: Some(i64::MIN),
        total_events_scanned: i64::MAX,
        events_in_window: i64::MIN,
        replayable_misses: i64::MAX,
        skipped_legacy_event_count: i64::MAX,
        v1_drift: i64::MIN,
        rows,
    }
}

#[test]
fn wide_sweeps_and_long_rules_grow_linearly() {
    let many = |count: usize| {
        sweep(
            (0..count)
                .map(|i| row(&cps(&format!("rule-{i}")), Some(0.5)))
                .collect(),
        )
    };
    let (small, large) = (many(10_000), many(100_000));
    assert!(er::render_threshold_sweep_text(&large).len() > 100_000 * 40);
    timing::grows_within(
        "render_threshold_sweep_text over rows",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(er::render_threshold_sweep_text(&small))),
        &mut || timing::once(|| black_box(er::render_threshold_sweep_text(&large))),
    );
    let long = |count: usize| sweep(vec![row(&hostile_text(count), None)]);
    let (small, large) = (long(100_000), long(1_000_000));
    timing::grows_within(
        "a megabyte rule name",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(er::render_threshold_sweep_text(&small))),
        &mut || timing::once(|| black_box(er::render_threshold_sweep_text(&large))),
    );
}
