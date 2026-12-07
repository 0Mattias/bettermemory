//! Hostile input to unit eval_render-3b: 100,000 models, sweep rows,
//! tool rows and unmapped kinds; megabyte model names, tool names, kinds
//! and versions; `i64` extremes in every count; every float extreme in a
//! rate, a share and a percentage; calendar extremes and odd offsets in
//! `generated_at`. No panic in debug or release, and growth linear
//! (`tests/timing`).

mod timing;

use std::hint::black_box;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{EvalReport, ReportDocument, ThresholdSweepReport, ToolUsageReport};
use bettermemory_core::eval_model::{RateCI, ThresholdSweepRow, ToolUsageRow};
use bettermemory_core::eval_render as er;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;

fn gen() -> DateTime {
    DateTime::new(2026, 11, 25, 12, 0, 0, 123_456, Some(0)).expect("dt")
}

fn usage() -> ToolUsageReport {
    ToolUsageReport {
        generated_at: gen(),
        window_seconds: None,
        total_events_scanned: 0,
        events_in_window: 0,
        total_tool_calls: 0,
        rows: Vec::new(),
        unmapped_event_kinds: Vec::new(),
    }
}

fn doc() -> ReportDocument {
    ReportDocument {
        generated_at: gen(),
        window_seconds: Some(604_800),
        version: cps("9.0.0"),
        active_memory_count: 0,
        total_events: 0,
        distinct_session_count: 0,
        window_eval: Some(EvalReport::new(gen())),
        alltime_eval: EvalReport::new(gen()),
        sweep: ThresholdSweepReport {
            generated_at: gen(),
            window_seconds: None,
            total_events_scanned: 0,
            events_in_window: 0,
            replayable_misses: 1,
            skipped_legacy_event_count: 0,
            v1_drift: 0,
            rows: Vec::new(),
        },
        tool_usage: usage(),
    }
}

/// A text of `n` code points that every escape touches.
fn hostile(n: usize) -> PyStr {
    (0..n as u32)
        .map(|i| [0x5c, 0x7c, 0x1b, 0x0a, 0x41, 0x2a, 0xe9, 0x1f600][(i % 8) as usize])
        .collect()
}

/// A document `n` wide in every list it holds.
fn wide(n: usize) -> ReportDocument {
    let mut d = doc();
    d.alltime_eval.by_model = (0..n)
        .rev()
        .map(|i| {
            let counts = vec![(cps("audited"), i as i64), (cps("misses"), -(i as i64))];
            (cps(&format!("m|{i:06}")), counts)
        })
        .collect();
    d.sweep.replayable_misses = n as i64;
    d.sweep.rows = (0..n)
        .map(|i| ThresholdSweepRow {
            rule: cps(&format!("r{i}")),
            description: cps("d"),
            would_flag: i as i64,
            delta_from_v1: -(i as i64),
            delta_pct: Some(i as f64 / 7.0),
        })
        .collect();
    d.tool_usage = tool_usage(n);
    d
}

fn tool_usage(n: usize) -> ToolUsageReport {
    let mut u = usage();
    u.rows = (0..n)
        .map(|i| {
            let mut r = ToolUsageRow::new(&format!("t{i}"), i as i64, Some(1.0 / (i + 1) as f64));
            r.has_telemetry = i % 3 != 0;
            r
        })
        .collect();
    u.unmapped_event_kinds = (0..n)
        .map(|i| (cps(&format!("k{}", n - i)), (i % 5) as i64))
        .collect();
    u
}

#[test]
fn a_hundred_thousand_rows_grow_linearly() {
    let (small, large) = (wide(10_000), wide(100_000));
    let text = er::render_report_markdown(&large).expect("renders");
    // Models and sweep rows all, ten tool rows and the 33,323 later
    // telemetry-less ones.
    let rows = text
        .split(|&c| c == 10)
        .filter(|l| l.first() == Some(&0x7c))
        .count();
    assert!(rows > 100_000 * 2 + 33_000, "{rows}");
    timing::grows_within(
        "render_report_markdown",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(er::render_report_markdown(&small))),
        &mut || timing::once(|| black_box(er::render_report_markdown(&large))),
    );
    let (small, large) = (tool_usage(10_000), tool_usage(100_000));
    assert!(er::render_tool_usage_text(&large).len() > 100_000 * 2 * 40);
    timing::grows_within(
        "render_tool_usage_text",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(er::render_tool_usage_text(&small))),
        &mut || timing::once(|| black_box(er::render_tool_usage_text(&large))),
    );
}

fn megabyte(n: usize) -> ReportDocument {
    let mut d = doc();
    d.alltime_eval.by_model = vec![(hostile(n), Vec::new())];
    d.version = hostile(n);
    d.tool_usage.rows = vec![ToolUsageRow::new("t", 1, None)];
    d.tool_usage.rows[0].tool = hostile(n);
    d.tool_usage.unmapped_event_kinds = vec![(hostile(n), 1)];
    d
}

#[test]
fn megabyte_names_grow_linearly() {
    let (small, large) = (megabyte(100_000), megabyte(1_000_000));
    let text = er::render_report_markdown(&large).expect("renders");
    assert!(text.len() > 3_000_000);
    timing::grows_within(
        "megabyte names in the markdown",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(er::render_report_markdown(&small))),
        &mut || timing::once(|| black_box(er::render_report_markdown(&large))),
    );
    assert!(er::render_tool_usage_text(&large.tool_usage).len() > 2_000_000);
    timing::grows_within(
        "megabyte names in the tool usage text",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(er::render_tool_usage_text(&small.tool_usage))),
        &mut || timing::once(|| black_box(er::render_tool_usage_text(&large.tool_usage))),
    );
}

const FLOATS: [f64; 12] = [
    f64::NAN,
    -f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::MAX,
    f64::MIN,
    f64::MIN_POSITIVE,
    5e-324,
    -0.0,
    0.0,
    1e300,
    -1e-300,
];

#[test]
fn integer_and_float_extremes_do_not_panic() {
    for &count in &[i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX] {
        let mut d = wide(3);
        d.active_memory_count = count;
        d.total_events = count;
        d.distinct_session_count = count;
        d.window_seconds = Some(count);
        d.sweep.replayable_misses = count;
        d.sweep.skipped_legacy_event_count = count;
        d.tool_usage.total_tool_calls = count;
        d.tool_usage.window_seconds = Some(count);
        d.tool_usage.events_in_window = count;
        for r in &mut d.sweep.rows {
            r.would_flag = count;
            r.delta_from_v1 = count;
        }
        for r in &mut d.tool_usage.rows {
            r.count = count;
        }
        for k in &mut d.tool_usage.unmapped_event_kinds {
            k.1 = count;
        }
        let rate = RateCI::from_counts(count, count);
        d.alltime_eval.memory_helped_rate = rate;
        d.alltime_eval.events_in_window = count;
        d.alltime_eval.turns_no_signal = count;
        d.alltime_eval.repeat_audits = count;
        let text = er::render_report_markdown(&d).expect("renders");
        assert!(text.ends_with(&cps("(metric definitions: docs/eval.md).\n")));
        black_box(er::render_tool_usage_text(&d.tool_usage));
    }
    for &f in &FLOATS {
        let mut d = wide(3);
        d.alltime_eval.endorsement_rate = RateCI {
            numerator: 1,
            denominator: 1,
            rate: Some(f),
            lower: Some(f),
            upper: Some(f),
            torn_read: f.is_nan(),
        };
        for r in &mut d.sweep.rows {
            r.delta_pct = Some(f);
        }
        for r in &mut d.tool_usage.rows {
            r.share = Some(f);
        }
        black_box(er::render_report_markdown(&d).expect("renders"));
        black_box(er::render_tool_usage_text(&d.tool_usage));
    }
}

#[test]
fn calendar_extremes_and_odd_offsets_render() {
    let dates = [
        DateTime::new(1, 1, 1, 0, 0, 0, 0, Some(0)),
        DateTime::new(9999, 12, 31, 23, 59, 59, 999_999, Some(0)),
        DateTime::new(2026, 1, 1, 0, 0, 0, 1, Some(86_399_999_999)),
        DateTime::new(2026, 1, 1, 0, 0, 0, 0, Some(-86_399_999_999)),
        DateTime::new(2026, 1, 1, 0, 0, 0, 0, None),
    ];
    for date in dates {
        let mut d = doc();
        d.generated_at = date.expect("dt");
        let iso = d.generated_at.isoformat();
        let text = er::render_report_markdown(&d).expect("renders");
        let line = &text[text.iter().position(|&c| c == u32::from(b'G')).expect("G")..];
        assert!(line.starts_with(&cps(&format!("Generated {iso} · "))));
    }
}
