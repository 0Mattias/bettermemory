//! Hostile input for `eval::usage`:
//!
//! - a rollup of 200,000 events within `TENFOLD` of 20,000, and one of
//!   100,000 distinct unmapped kinds within `TENFOLD` of 10,000
//!   (`tests/timing`): the unmapped tally is a lookup, not a scan;
//! - counts near the top of `i64` share without overflow or panic, and
//!   the shares of a total past 2**53 round as two ints divide;
//! - spans at the ends of `i128` answer OverflowError, never a panic, and
//!   a kind nested 100,000 deep is unhashable without recursion.

mod timing;

use std::hint::black_box;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{
    compute_report, compute_tool_usage, is_admin_recorded_event, tool_counters, usage_rows,
    ReportOptions,
};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::cps;

fn now() -> DateTime {
    DateTime::from_isoformat(&cps("2026-10-20T00:00:00+00:00")).expect("now")
}

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn ev(fields: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(fields.into_iter().map(|(k, v)| (s(k), v)).collect())
}

const KINDS: [&str; 6] = ["search", "use", "capture_grade", "other", "show", "write"];

fn log(n: usize) -> Vec<PyValue> {
    (0..n)
        .map(|i| {
            ev(vec![
                ("kind", s(KINDS[i % KINDS.len()])),
                ("ts", s("2026-10-19T00:00:00Z")),
            ])
        })
        .collect()
}

fn unmapped(n: usize) -> Vec<PyValue> {
    (0..n)
        .map(|i| ev(vec![("kind", s(&format!("kind_{i}")))]))
        .collect()
}

#[test]
fn a_large_log_rolls_up_in_linear_time() {
    let (small, large) = (log(20_000), log(200_000));
    let run = |events: &[PyValue]| {
        compute_tool_usage(events, Some(5 * 86_400_000_000), &now())
            .expect("usage")
            .total_tool_calls
    };
    assert_eq!(run(&large), 200_000 / 6 * 4 + 2);
    timing::grows_within(
        "compute_tool_usage over 200,000 events",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(run(&small))),
        &mut || timing::once(|| black_box(run(&large))),
    );
}

#[test]
fn many_unmapped_kinds_tally_in_linear_time() {
    let (small, large) = (unmapped(10_000), unmapped(100_000));
    let run = |events: &[PyValue]| {
        compute_tool_usage(events, None, &now())
            .expect("usage")
            .unmapped_event_kinds
            .len()
    };
    assert_eq!(run(&large), 100_000);
    timing::grows_within(
        "100,000 unmapped kinds",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(run(&small))),
        &mut || timing::once(|| black_box(run(&large))),
    );
}

#[test]
fn counts_near_the_top_share_without_overflow() {
    let names: Vec<&str> = tool_counters().iter().map(|(t, _)| *t).collect();
    let max = i64::MAX;
    let per: Vec<(&str, i64)> = names.iter().map(|&t| (t, max - 1)).collect();
    let rows = usage_rows(&per, max);
    assert_eq!(rows.len(), names.len());
    for row in &rows {
        assert_eq!(row.share, Some(1.0));
        assert_eq!(row.count, max - 1);
    }
    let rows = usage_rows(&[("a", 1), ("b", 0)], max);
    assert_eq!(rows[0].share, Some(1.0 / 9_223_372_036_854_775_807.0));
    assert_eq!(rows[1].share, Some(0.0));
    let rows = usage_rows(&[("a", 0)], 0);
    assert_eq!(rows[0].share, None);
}

#[test]
fn spans_at_the_integer_ends_overflow() {
    for since in [
        i128::MAX,
        i128::MIN,
        i128::from(i64::MAX),
        i128::from(i64::MIN),
    ] {
        let e = compute_tool_usage(&[], Some(since), &now()).expect_err("OverflowError");
        assert_eq!(e.name(), "OverflowError", "{since}");
        let options = ReportOptions {
            since: Some(since),
            tombstoned_ids: None,
            version: cps("9"),
            cold_endorsement_ratio_threshold: 0.0,
        };
        let e = compute_report(Vec::new(), &[], &now(), &options).expect_err("OverflowError");
        assert_eq!(e.name(), "OverflowError", "{since}");
    }
}

#[test]
fn a_deeply_nested_kind_is_unhashable_without_recursion() {
    let mut kind = PyValue::List(Vec::new());
    for _ in 0..100_000 {
        kind = PyValue::Tuple(vec![kind]);
    }
    let event = ev(vec![("kind", kind)]);
    let e = is_admin_recorded_event(&event).expect_err("TypeError");
    assert_eq!(e.name(), "TypeError");
    let usage = compute_tool_usage(std::slice::from_ref(&event), None, &now()).expect("usage");
    assert_eq!(usage.events_in_window, 1);
    assert_eq!(usage.total_tool_calls, 0);
}
