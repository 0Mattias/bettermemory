//! Cases a plausible wrong port of unit eval_render-3b fails: the window
//! note on the scanned total, the window column read from all time, the
//! top ten without the pinned telemetry-less rows, the known-tool total
//! over the published rows, the unmapped kinds sorted by kind alone or by
//! count ascending, `or 0.0` read as a test of zero, `isoformat` with
//! zero microseconds written out or the offset as `Z`, the all-time
//! tool-usage header without `last`, the torn note skipped for one
//! column, models sorted by the escaped text, the markdown passed through
//! `printable`, and the singular for any count but one.

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{EvalReport, ReportDocument, ThresholdSweepReport, ToolUsageReport};
use bettermemory_core::eval_model::{RateCI, ThresholdSweepRow, ToolUsageRow};
use bettermemory_core::eval_render as er;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};

fn gen() -> DateTime {
    DateTime::new(2026, 11, 25, 12, 0, 0, 0, Some(0)).expect("dt")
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
        window_seconds: None,
        version: cps("9.0.0"),
        active_memory_count: 0,
        total_events: 0,
        distinct_session_count: 0,
        window_eval: None,
        alltime_eval: EvalReport::new(gen()),
        sweep: ThresholdSweepReport {
            generated_at: gen(),
            window_seconds: None,
            total_events_scanned: 0,
            events_in_window: 0,
            replayable_misses: 0,
            skipped_legacy_event_count: 0,
            v1_drift: 0,
            rows: Vec::new(),
        },
        tool_usage: usage(),
    }
}

fn md(d: &ReportDocument) -> String {
    to_string(&er::render_report_markdown(d).expect("renders")).expect("no surrogate")
}

fn lines(v: Vec<PyStr>) -> Vec<String> {
    v.iter().map(|l| to_string(l).expect("text")).collect()
}

fn row(tool: &str, count: i64, share: Option<f64>, telemetry: bool) -> ToolUsageRow {
    let mut r = ToolUsageRow::new(tool, count, share);
    r.has_telemetry = telemetry;
    r
}

#[test]
fn the_window_note_counts_events_in_window_not_the_scanned_total() {
    let mut d = doc();
    d.window_seconds = Some(604_800);
    let mut window = EvalReport::new(gen());
    window.events_in_window = 3;
    window.total_events_scanned = 999;
    d.window_eval = Some(window);
    let text = md(&d);
    assert!(text.contains("- last 7d: 3 events scanned · "));
    assert!(!text.contains("999"));
}

#[test]
fn the_window_column_is_the_window_report() {
    let mut d = doc();
    d.window_seconds = Some(86_400);
    let mut window = EvalReport::new(gen());
    window.memory_helped_rate = RateCI::from_counts(1, 4);
    d.window_eval = Some(window);
    d.alltime_eval.memory_helped_rate = RateCI::from_counts(3, 4);
    let got = lines(er::md_rate_lines(&d, false, &cps("last 1d")));
    let row = got
        .iter()
        .find(|l| l.starts_with("| `memory_helped_rate`"))
        .expect("the row");
    assert!(
        row.starts_with("| `memory_helped_rate` | 1/4 = **0.25** ["),
        "{row}"
    );
    assert!(row.contains(" | 3/4 = 0.75 ["), "{row}");
    // The same report twice (`window_eval` None) is one column's numbers.
    d.window_eval = None;
    let got = lines(er::md_rate_lines(&d, false, &cps("last 1d")));
    assert!(got
        .iter()
        .any(|l| l.starts_with("| `memory_helped_rate` | 3/4 = **0.75**")));
}

#[test]
fn one_column_still_reads_the_window_reports_torn_flag() {
    let mut d = doc();
    let mut window = EvalReport::new(gen());
    window.silent_miss_rate = RateCI::from_counts(5, 2);
    d.window_eval = Some(window);
    let text = md(&d);
    assert!(text.contains("> Note: a numerator exceeded its denominator"));
    assert!(!text.contains("5/2"), "one column shows all time only");
    d.window_eval = None;
    assert!(!md(&d).contains("> Note:"));
}

#[test]
fn past_ten_rows_only_the_telemetry_less_ones_are_published() {
    let mut d = doc();
    d.tool_usage.rows = (0..13)
        .map(|i| row(&format!("t{i:02}"), 13 - i, Some(0.1), i != 11))
        .collect();
    d.tool_usage.total_tool_calls = 1;
    let got = lines(er::md_tool_usage_lines(&d));
    assert!(got.iter().any(|l| l == "| `t09` | 4 | 10.0% |"));
    assert!(!got.iter().any(|l| l.contains("`t10`")));
    assert!(got.iter().any(|l| l == "| `t11` (no telemetry) | — | — |"));
    assert!(!got.iter().any(|l| l.contains("`t12`")));
    assert!(got.contains(&"1 tool call total across 13 known tools.".to_owned()));
}

#[test]
fn unmapped_kinds_sort_by_count_descending_then_kind() {
    let mut u = usage();
    u.unmapped_event_kinds = vec![
        (cps("zeta"), 2),
        (cps("a"), 1),
        (cps("mid"), 5),
        (cps("Alpha"), 2),
    ];
    let text = to_string(&er::render_tool_usage_text(&u)).expect("text");
    let order: Vec<usize> = ["mid ", "Alpha ", "zeta ", "a "]
        .iter()
        .map(|k| text.find(&format!("  {k}")).expect(k))
        .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{text}");
}

#[test]
fn the_bar_reads_share_or_zero() {
    let mut u = usage();
    u.rows = vec![
        row("none", 1, None, true),
        row("nan", 1, Some(f64::NAN), true),
        row("zero", 1, Some(-0.0), true),
        row("half", 1, Some(0.5), true),
        row("off", 1, Some(0.5), false),
    ];
    let text = to_string(&er::render_tool_usage_text(&u)).expect("text");
    let full = "▇".repeat(10);
    let empty = "▁".repeat(10);
    let line = |tool: &str| {
        text.lines()
            .find(|l| l.starts_with(&format!("  {tool} ")))
            .expect(tool)
            .to_owned()
    };
    assert!(line("none").ends_with(&format!("  —  {empty}")));
    assert!(line("nan").ends_with(&format!("  nan%  {full}")));
    assert!(line("zero").ends_with(&format!(" -0.0%  {empty}")));
    assert!(line("half").ends_with(&format!(" 50.0%  {}{}", "▇".repeat(5), "▁".repeat(5))));
    assert!(line("off").ends_with("        1  —  (no telemetry)"));
}

#[test]
fn isoformat_drops_zero_microseconds_and_keeps_the_offset() {
    let mut d = doc();
    assert!(md(&d).contains("Generated 2026-11-25T12:00:00+00:00 · window: all time\n"));
    d.generated_at = DateTime::new(2026, 11, 25, 12, 0, 0, 7, Some(19_800_000_000)).expect("dt");
    d.window_seconds = Some(90);
    assert!(md(&d)
        .contains("Generated 2026-11-25T12:00:00.000007+05:30 · window: last 90s vs all time\n"));
    d.generated_at = DateTime::new(2026, 11, 25, 12, 0, 0, 0, None).expect("dt");
    assert!(md(&d).contains("Generated 2026-11-25T12:00:00 · "));
}

#[test]
fn the_all_time_tool_usage_header_still_reads_last() {
    let text = to_string(&er::render_tool_usage_text(&usage())).expect("text");
    assert!(text.starts_with("bettermemory eval --tool-usage — last all time\n"));
    let mut u = usage();
    u.window_seconds = Some(3_600);
    let text = to_string(&er::render_tool_usage_text(&u)).expect("text");
    assert!(text.starts_with("bettermemory eval --tool-usage — last 1h\n"));
    assert!(text.contains(&format!("\n{:<32} {:>7}  share\n", "tool", "count")));
}

#[test]
fn models_sort_by_code_point_before_the_escape() {
    let mut d = doc();
    d.alltime_eval.by_model = ["b", "_", "a", "Z", "\\"]
        .iter()
        .map(|m| (cps(m), vec![(cps("misses"), 2)]))
        .collect();
    let got = lines(er::md_per_model_lines(&d));
    let models: Vec<&str> = got[4..9]
        .iter()
        .map(|l| &l[..l.find(" |").expect("a cell")])
        .collect();
    assert_eq!(models, ["| Z", "| \\\\", "| \\_", "| a", "| b"]);
    assert_eq!(got[4], "| Z | 0 | 0 | 2 |");
}

#[test]
fn the_markdown_is_not_passed_through_printable() {
    let mut d = doc();
    d.version = cps("v\u{1b}");
    d.tool_usage.rows = vec![row("t\u{1b}", 1, Some(1.0), true)];
    let text = md(&d);
    assert!(text.contains("| `t\u{1b}` | 1 | 100.0% |"));
    assert!(text
        .ends_with("`bettermemory eval --report` vv\u{1b} (metric definitions: docs/eval.md).\n"));
    assert!(!text.ends_with("\n\n"));
}

#[test]
fn nouns_are_singular_only_for_one() {
    let mut d = doc();
    d.active_memory_count = 1;
    d.total_events = 0;
    d.distinct_session_count = -1;
    let header = lines(er::md_header_lines(&d, true, &cps("all time")));
    assert!(header[4].starts_with(
        "Store shape: **1** active memory · **0** logged events · **-1** distinct sessions. "
    ));
    d.sweep.replayable_misses = 1;
    d.sweep.skipped_legacy_event_count = -1;
    let sweep = lines(er::md_sweep_lines(&d));
    assert!(sweep
        .iter()
        .any(|l| l.starts_with("1 replayable miss. Stricter")));
    assert!(sweep
        .contains(&"Skipped -1 legacy events carrying no replayable relevance label.".to_owned()));
    d.sweep.skipped_legacy_event_count = 0;
    assert!(!lines(er::md_sweep_lines(&d))
        .iter()
        .any(|l| l.starts_with("Skipped")));
}

#[test]
fn the_sweep_table_signs_deltas_and_dashes_v1() {
    let mut d = doc();
    d.sweep.replayable_misses = 3;
    d.sweep.rows = vec![
        ThresholdSweepRow {
            rule: cps("v1_top1_high"),
            description: cps("v1"),
            would_flag: 3,
            delta_from_v1: 0,
            delta_pct: Some(1.0),
        },
        ThresholdSweepRow {
            rule: cps("other"),
            description: cps("d"),
            would_flag: 3,
            delta_from_v1: 0,
            delta_pct: None,
        },
    ];
    let got = lines(er::md_sweep_lines(&d));
    assert!(got.contains(&"| `v1_top1_high` | 3 | — | 100.0% |".to_owned()));
    assert!(got.contains(&"| `other` | 3 | +0 | — |".to_owned()));
}

#[test]
fn the_reading_guide_has_the_trend_bullet_only_for_two_columns() {
    let one = lines(er::md_reading_guide_lines(true));
    let two = lines(er::md_reading_guide_lines(false));
    assert_eq!(two.len(), one.len() + 1);
    assert!(two[3].starts_with("- The window column vs the all-time column"));
}
