//! Plausible wrong builds of unit eval_render-3a, each killed: the
//! singular read as identity with 1 (or never for 1.0 and True), the
//! scanned total in the denominator note, subscription where the
//! reference calls `.get` and `.get` where it subscripts, a missing
//! window read as an error or skipped instead of empty cells, `printable`
//! before the cell escape, the all-time sweep header without `last`, and
//! the smaller choices around them.

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{EvalReport, ThresholdSweepReport};
use bettermemory_core::eval_model::{RateCI, ThresholdSweepRow};
use bettermemory_core::eval_render::{self as er, RenderError};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn d(pairs: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(pairs.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn n(v: i128) -> PyValue {
    PyValue::int(v)
}

fn st(text: &[u32]) -> String {
    to_string(text).expect("UTF-8")
}

fn joined(lines: &[PyStr]) -> String {
    lines.iter().map(|l| st(l)).collect::<Vec<_>>().join("\n")
}

fn rate(k: i128, total: i128, r: f64) -> PyValue {
    d(vec![
        ("numerator", n(k)),
        ("denominator", n(total)),
        ("rate", PyValue::Float(r)),
        ("ci95_lower", PyValue::Float(r / 2.0)),
        ("ci95_upper", PyValue::Float(0.9)),
        ("torn_read", PyValue::Bool(false)),
    ])
}

fn tally(deliveries: i128, shown: PyValue) -> PyValue {
    let mut pairs = vec![("deliveries", n(deliveries)), ("shown", shown)];
    for name in er::SURFACE_RATES {
        pairs.push((name, rate(1, 4, 0.25)));
    }
    d(pairs)
}

fn surfaces(note: PyValue, by_rule: Option<PyValue>) -> PyValue {
    let mut pairs = vec![
        ("brief", tally(1, n(2))),
        ("recall", tally(0, n(0))),
        ("settlements", d(vec![("brief", n(1)), ("recall", n(0))])),
        ("segments", d(vec![("opened", n(0))])),
        ("review_unanswered", d(vec![("chains", n(0))])),
        ("note", note),
    ];
    if let Some(by_rule) = by_rule {
        pairs.push(("by_rule", by_rule));
    }
    pairs.push((
        "membership_delta",
        d(vec![
            ("rows", n(1)),
            ("rows_differing", n(0)),
            ("delivered_not_rc3", n(0)),
            ("rc3_not_delivered", n(0)),
        ]),
    ));
    d(pairs)
}

fn split() -> PyValue {
    d(vec![("brief", tally(1, n(1))), ("recall", tally(0, n(0)))])
}

#[test]
fn singular_is_python_equality_with_one() {
    let phrase = |v: PyValue| st(&er::count_phrase(&v, "brief", "briefs").expect("spells"));
    assert_eq!(phrase(n(1)), "1 brief");
    assert_eq!(phrase(PyValue::Float(1.0)), "1.0 brief");
    assert_eq!(phrase(PyValue::Bool(true)), "True brief");
    assert_eq!(phrase(PyValue::Bool(false)), "False briefs");
    assert_eq!(phrase(n(0)), "0 briefs");
    assert_eq!(phrase(n(-1)), "-1 briefs");
    assert_eq!(phrase(s("1")), "1 briefs");
    assert_eq!(phrase(PyValue::List(vec![n(1)])), "[1] briefs");
    assert_eq!(phrase(PyValue::Float(f64::NAN)), "nan briefs");
}

#[test]
fn the_note_reads_the_window_not_the_scanned_total() {
    let mut r = EvalReport::new(DateTime::new(2026, 1, 1, 0, 0, 0, 0, Some(0)).expect("dt"));
    r.total_events_scanned = 999;
    r.events_in_window = 1;
    let note = st(&er::md_denominator_note(&cps("last 7d"), &r));
    assert_eq!(
        note,
        "- last 7d: 1 event scanned · 0 retrieval occurrences · 0 applied use events \
         · 0 turns audited."
    );
    // Non-zero, so a negative count is written too.
    r.repeat_audits = -1;
    r.turns_no_signal = 1;
    let note = st(&er::md_denominator_note(&cps("w"), &r));
    assert!(note.ends_with("· 1 no-signal turn excluded · -1 repeat audits deduped."));
    r.repeat_audits = 0;
    r.turns_no_signal = -1;
    let note = st(&er::md_denominator_note(&cps("w"), &r));
    assert!(note.ends_with("· 0 turns audited · -1 no-signal turns excluded."));
}

#[test]
fn subscripts_and_gets_where_the_reference_does() {
    let label = cps("last 7d");
    // `alltime[surface]` subscripts: no brief is KeyError, not nothing.
    let alltime = d(vec![("recall", tally(0, n(0)))]);
    assert_eq!(
        er::surface_markdown_lines(None, Some(&alltime), &label, false),
        Err(RenderError::KeyError)
    );
    // `alltime.get("by_rule")`: absent is no section, not KeyError.
    let alltime = surfaces(s("n"), None);
    let lines = er::surface_markdown_lines(None, Some(&alltime), &label, false).expect("lines");
    assert!(!joined(&lines).contains("### By rule"));
    // Not a dict: no section, the membership delta lines with it.
    let alltime = surfaces(s("n"), Some(PyValue::List(Vec::new())));
    let lines = er::surface_markdown_lines(None, Some(&alltime), &label, false).expect("lines");
    assert!(!joined(&lines).contains("membership_delta"));
    // `.get` on a window that is not a dict is AttributeError, also when
    // the single column never subscripts it.
    let alltime = surfaces(s("n"), Some(d(vec![("rc3", split())])));
    let window = PyValue::List(Vec::new());
    assert_eq!(
        er::surface_markdown_lines(Some(&window), Some(&alltime), &label, true),
        Err(RenderError::AttributeError)
    );
    assert_eq!(
        er::rule_split_markdown_lines(None, &s("x"), &label, false),
        Err(RenderError::AttributeError)
    );
    // An empty dict is read (an identity test for None) and raises.
    assert_eq!(
        er::surface_markdown_lines(None, Some(&d(vec![])), &label, false),
        Err(RenderError::KeyError)
    );
    assert_eq!(
        er::surface_markdown_lines(None, Some(&PyValue::None), &label, false),
        Ok(Vec::new())
    );
}

#[test]
fn a_missing_window_reads_as_empty_cells() {
    let label = cps("last 7d");
    let alltime = surfaces(s("note."), Some(d(vec![("rc3", split())])));
    let lines = er::surface_markdown_lines(None, Some(&alltime), &label, false).expect("lines");
    let text = joined(&lines);
    assert!(text.contains("| surface | rate | last 7d | all time |"));
    assert!(
        text.contains("| brief | `ignored_rate` | n/a (k=0, n=0) | 1/4 = 0.25 [0.12, 0.90] |"),
        "{text}"
    );
    assert!(text.contains("| rc3 | brief | `shown_used_rate` | n/a (k=0, n=0) | 1/4 = 0.25"));
    // No counts line for the absent window.
    assert!(!text.contains("- last 7d:"));
    assert!(text.contains("- all time: 1 brief · 0 recall deliveries · 2 pointers shown"));
    // A window whose by_rule lacks the group reads that group empty.
    let window = surfaces(s("w"), Some(d(vec![("other", split())])));
    let lines =
        er::rule_split_markdown_lines(Some(&window), &alltime, &label, false).expect("lines");
    assert!(joined(&lines).contains("| rc3 | brief | `shown_opened_rate` | n/a (k=0, n=0) |"));
}

#[test]
fn group_membership_is_python_key_equality() {
    let label = cps("w");
    let alltime = surfaces(
        s("n"),
        Some(PyValue::Dict(vec![(PyValue::Bool(true), split())])),
    );
    let window = surfaces(
        s("n"),
        Some(PyValue::Dict(vec![(PyValue::Float(1.0), split())])),
    );
    let lines =
        er::rule_split_markdown_lines(Some(&window), &alltime, &label, false).expect("lines");
    assert!(joined(&lines).contains("| True | brief | `shown_opened_rate` | 1/4 = **0.25**"));
    let window = surfaces(s("n"), Some(d(vec![("True", split())])));
    let lines =
        er::rule_split_markdown_lines(Some(&window), &alltime, &label, false).expect("lines");
    assert!(joined(&lines).contains("| True | brief | `shown_opened_rate` | n/a (k=0, n=0)"));
    // -0.0 equals 0 and False and hashes as they do, so the window finds
    // an all-time group keyed -0.0 by either.
    let alltime = surfaces(
        s("n"),
        Some(PyValue::Dict(vec![(PyValue::Float(-0.0), split())])),
    );
    for key in [n(0), PyValue::Bool(false)] {
        let window = surfaces(s("n"), Some(PyValue::Dict(vec![(key, split())])));
        let lines =
            er::rule_split_markdown_lines(Some(&window), &alltime, &label, false).expect("lines");
        assert!(
            joined(&lines).contains("| -0.0 | brief | `shown_opened_rate` | 1/4 = **0.25**"),
            "{}",
            joined(&lines)
        );
    }
}

#[test]
fn counts_add_as_python_does() {
    let add = |a: PyValue, b: PyValue| er::py_add(&a, &b);
    let big = PyValue::int_from_decimal(&format!("1{}", "0".repeat(30))).expect("int");
    assert_eq!(
        add(big.clone(), big),
        Ok(PyValue::int_from_decimal(&format!("2{}", "0".repeat(30))).expect("int"))
    );
    assert_eq!(
        add(n(i64::MAX.into()), n(1)),
        Ok(n(i128::from(i64::MAX) + 1))
    );
    assert_eq!(add(PyValue::Bool(true), PyValue::Bool(true)), Ok(n(2)));
    assert_eq!(
        add(PyValue::Bool(true), PyValue::Float(0.5)),
        Ok(PyValue::Float(1.5))
    );
    assert_eq!(add(s("a"), s("b")), Ok(s("ab")));
    assert_eq!(add(s("a"), n(1)), Err(RenderError::TypeError));
    assert_eq!(
        add(PyValue::List(vec![n(1)]), PyValue::Tuple(vec![n(2)])),
        Err(RenderError::TypeError)
    );
    assert_eq!(add(PyValue::None, n(1)), Err(RenderError::TypeError));
    let huge = PyValue::int_from_decimal(&format!("1{}", "0".repeat(400))).expect("int");
    assert_eq!(
        add(huge, PyValue::Float(0.5)),
        Err(RenderError::OverflowError)
    );
    // A non-str note is TypeError from `str + note`.
    let alltime = surfaces(PyValue::Float(1.0), None);
    assert_eq!(
        er::surface_markdown_lines(None, Some(&alltime), &cps("w"), true),
        Err(RenderError::TypeError)
    );
}

#[test]
fn the_cell_escapes_before_printable() {
    assert_eq!(st(&er::md_escape_cell(&cps("\\\x1b"))), "\\\\\\x1b");
    assert_eq!(st(&er::md_escape_cell(&cps("a|b\nc"))), "a\\|b\\nc");
    assert_eq!(
        st(&er::md_escape_cell(&cps("[x](y) <b>&amp; !*_~`"))),
        "\\[x\\](y) \\<b\\>\\&amp; \\!\\*\\_\\~\\`"
    );
    assert_eq!(
        st(&er::md_escape_cell(&cps("@me www.x.com"))),
        "@me www.x.com"
    );
}

#[test]
fn the_rate_cell_bolds_the_value_only() {
    let r = RateCI {
        numerator: 1,
        denominator: 8,
        rate: Some(0.125),
        lower: Some(0.005),
        upper: Some(2.675),
        torn_read: false,
    };
    assert_eq!(
        st(&er::md_rate_cell(&r, true)),
        "1/8 = **0.12** [0.01, 2.67]"
    );
    assert_eq!(st(&er::md_rate_cell(&r, false)), "1/8 = 0.12 [0.01, 2.67]");
    let r = RateCI { upper: None, ..r };
    assert_eq!(st(&er::md_rate_cell(&r, true)), "n/a (k=1, n=8)");
    // The rate's format runs before the counts' `str()`.
    let fields = d(vec![
        (
            "numerator",
            PyValue::int_from_decimal(&"9".repeat(4301)).expect("int"),
        ),
        ("denominator", n(2)),
        ("rate", PyValue::List(vec![])),
        ("ci95_lower", PyValue::Float(0.1)),
        ("ci95_upper", PyValue::Float(0.2)),
        ("torn_read", PyValue::Bool(false)),
    ]);
    let got = er::rate_from_dict(&fields).and_then(|f| er::md_rate_cell_fields(&f, false));
    assert_eq!(got, Err(RenderError::TypeError));
}

fn sweep(window_seconds: Option<i64>, rows: Vec<ThresholdSweepRow>) -> ThresholdSweepReport {
    ThresholdSweepReport {
        generated_at: DateTime::new(2026, 1, 1, 0, 0, 0, 0, Some(0)).expect("dt"),
        window_seconds,
        total_events_scanned: 999,
        events_in_window: 5,
        replayable_misses: i64::from(!rows.is_empty()) * 4,
        skipped_legacy_event_count: 0,
        v1_drift: 0,
        rows,
    }
}

fn row(rule: &str, delta: i64, pct: Option<f64>) -> ThresholdSweepRow {
    ThresholdSweepRow {
        rule: cps(rule),
        description: cps("d"),
        would_flag: 4,
        delta_from_v1: delta,
        delta_pct: pct,
    }
}

#[test]
fn the_sweep_header_always_reads_last() {
    let text = st(&er::render_threshold_sweep_text(&sweep(None, vec![])));
    assert!(text.starts_with("bettermemory eval --threshold-sweep — last all time\n"));
    assert!(text.contains("Events scanned             5\n"));
    assert!(text.contains("No replayable misses in window."));
    assert!(!text.contains("rule "));
    let text = st(&er::render_threshold_sweep_text(&sweep(Some(5400), vec![])));
    assert!(text.starts_with("bettermemory eval --threshold-sweep — last 90m\n"));
}

#[test]
fn the_sweep_rows_pad_by_code_points() {
    let rows = vec![
        row("v1_top1_high", 0, Some(1.0)),
        row("ééé", -1, Some(0.125)),
        row("x", 0, None),
        row("y", 2, Some(f64::NAN)),
    ];
    let text = st(&er::render_threshold_sweep_text(&sweep(Some(60), rows)));
    assert!(text.contains("\n  v1_top1_high                         4        —  100.0%\n"));
    assert!(text.contains(&format!(
        "\n  ééé{}       4       -1   12.5%\n",
        " ".repeat(27)
    )));
    assert!(text.contains(&format!(
        "\n  x{}       4       +0       —\n",
        " ".repeat(29)
    )));
    assert!(text.contains("+2    nan%\n"));
    assert!(text.ends_with("see --widening-preview.\n"));
}
