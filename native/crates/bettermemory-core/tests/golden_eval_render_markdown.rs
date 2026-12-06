//! Every row of `eval_render_markdown.jsonl` against unit eval_render-3a:
//! `_md_escape_cell`, `_md_rate_cell` of a `RateCI` and of
//! `_rate_from_dict`, `_count_phrase`, `_md_denominator_note`,
//! `_surface_markdown_lines` and `_rule_split_markdown_lines` over edits
//! of the header's window and all-time dicts, and
//! `render_threshold_sweep_text`; then the drawn pairs by count and
//! digest, drawn here by the generator's rule.

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{EvalReport, ThresholdSweepReport};
use bettermemory_core::eval_model::{RateCI, ThresholdSweepRow};
use bettermemory_core::eval_render as er;
use bettermemory_core::float_repr;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode;
use common::parity::Ledger;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const NAME: &str = "eval_render_markdown.jsonl";

fn text(v: &Value) -> PyStr {
    match v {
        Value::String(s) => unicode::cps(s),
        other => common::cps_of(&other["cps"]),
    }
}

fn text_json(s: &[u32]) -> Value {
    match unicode::to_string(s) {
        Some(t) => json!(t),
        None => json!({ "cps": s }),
    }
}

fn float(v: &Value) -> f64 {
    let spelled = v.as_str().expect("a float's repr");
    let f: f64 = spelled.parse().expect("a float");
    assert_eq!(float_repr::repr(f), spelled, "repr round trip");
    f
}

fn opt_float(v: &Value) -> Option<f64> {
    (!v.is_null()).then(|| float(v))
}

fn int(v: &Value) -> i64 {
    v.as_i64().expect("an int")
}

/// The generator's `pv` spelling of a Python value.
fn pv(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => PyValue::int(i128::from(n.as_i64().expect("a 64-bit int"))),
        Value::String(s) => PyValue::str(s),
        Value::Array(items) => PyValue::List(items.iter().map(pv).collect()),
        Value::Object(m) => {
            if let Some(f) = m.get("f") {
                PyValue::Float(float(f))
            } else if let Some(digits) = m.get("int") {
                let zeros = m["zeros"].as_u64().expect("zeros") as usize;
                let text = format!("{}{}", digits.as_str().expect("digits"), "0".repeat(zeros));
                PyValue::int_from_decimal(&text).expect("an int")
            } else if m.contains_key("cps") {
                PyValue::Str(text(v))
            } else if let Some(items) = m.get("tuple") {
                PyValue::Tuple(items.as_array().expect("items").iter().map(pv).collect())
            } else if let Some(pairs) = m.get("d") {
                PyValue::Dict(
                    pairs
                        .as_array()
                        .expect("pairs")
                        .iter()
                        .map(|p| (pv(&p[0]), pv(&p[1])))
                        .collect(),
                )
            } else if let Some(iso) = m.get("dt") {
                let iso = iso.as_str().expect("iso");
                PyValue::DateTime(DateTime::from_isoformat(&unicode::cps(iso)).expect("a dt"))
            } else if let Some(p) = m.get("path") {
                PyValue::Path(unicode::cps(p.as_str().expect("a path")))
            } else {
                panic!("no value spelled {v}")
            }
        }
    }
}

/// The dict at `path` under `out`, when every step is a dict's key.
fn dict_at<'a>(out: &'a mut PyValue, path: &[&str]) -> Option<&'a mut Vec<(PyValue, PyValue)>> {
    let mut at = out;
    for key in path {
        let PyValue::Dict(pairs) = at else {
            return None;
        };
        let key = PyValue::str(key);
        at = &mut pairs.iter_mut().find(|(k, _)| *k == key)?.1;
    }
    match at {
        PyValue::Dict(pairs) => Some(pairs),
        _ => None,
    }
}

/// One edit: the key set (in place when it exists, last when new) or,
/// with no value, removed; nothing when the path does not lead to a dict.
fn edit(out: &mut PyValue, path: &[&str], value: Option<PyValue>) {
    let Some(pairs) = dict_at(out, &path[..path.len() - 1]) else {
        return;
    };
    let key = PyValue::str(path[path.len() - 1]);
    let found = pairs.iter().position(|(k, _)| *k == key);
    match (value, found) {
        (Some(v), Some(i)) => pairs[i].1 = v,
        (Some(v), None) => pairs.push((key, v)),
        (None, Some(i)) => {
            pairs.remove(i);
        }
        (None, None) => {}
    }
}

/// A dict spec: null, `{"v": pv}` or `{"base": ..., "with": edits}`.
fn dict_spec(spec: &Value, header: &Value) -> Option<PyValue> {
    if spec.is_null() {
        return None;
    }
    if let Some(v) = spec.get("v") {
        return Some(pv(v));
    }
    let mut out = pv(&header[spec["base"].as_str().expect("a base")]);
    for e in spec["with"].as_array().expect("edits") {
        let path: Vec<&str> = e[0]
            .as_array()
            .expect("a path")
            .iter()
            .map(|k| k.as_str().expect("a key"))
            .collect();
        edit(&mut out, &path, e.get(1).map(pv));
    }
    Some(out)
}

fn apply(base: &[PyStr], ops: &Value) -> Vec<PyStr> {
    let mut out = Vec::new();
    let mut at = 0;
    for op in ops.as_array().expect("ops") {
        let keep = op[0].as_u64().expect("keep") as usize;
        let drop = op[1].as_u64().expect("drop") as usize;
        out.extend_from_slice(&base[at..at + keep]);
        at += keep + drop;
        out.extend(op[2].as_array().expect("lines").iter().map(text));
    }
    out.extend_from_slice(&base[at..]);
    out
}

fn lines_json(lines: &[PyStr]) -> Value {
    Value::Array(lines.iter().map(|l| text_json(l)).collect())
}

fn base_lines(header: &Value, key: &str) -> Vec<PyStr> {
    header[key]
        .as_array()
        .expect("lines")
        .iter()
        .map(text)
        .collect()
}

fn lines_answer(got: Result<Vec<PyStr>, er::RenderError>) -> Value {
    match got {
        Ok(lines) => lines_json(&lines),
        Err(e) => json!({ "x": e.name() }),
    }
}

fn want_lines(row: &Value, base: &[PyStr]) -> Value {
    match row.get("x") {
        Some(x) => json!({ "x": x }),
        None => lines_json(&apply(base, &row["ops"])),
    }
}

fn text_answer(got: Result<PyStr, er::RenderError>) -> Value {
    match got {
        Ok(t) => text_json(&t),
        Err(e) => json!({ "x": e.name() }),
    }
}

fn want_text(row: &Value) -> Value {
    match row.get("x") {
        Some(x) => json!({ "x": x }),
        None => text_json(&common::text_field(row, "r")),
    }
}

/// The note's report: the generator's `build({"n": n})`.
fn note_report(n: &Value) -> EvalReport {
    let mut r =
        EvalReport::new(DateTime::new(2026, 11, 25, 12, 0, 0, 123_456, Some(0)).expect("dt"));
    for (name, v) in n.as_object().expect("ints") {
        let v = int(v);
        match name.as_str() {
            "total_events_scanned" => r.total_events_scanned = v,
            "events_in_window" => r.events_in_window = v,
            "retrieval_occurrences" => r.retrieval_occurrences = v,
            "applied_total" => r.applied_total = v,
            "turns_audited" => r.turns_audited = v,
            "turns_no_signal" => r.turns_no_signal = v,
            "repeat_audits" => r.repeat_audits = v,
            other => panic!("no int field {other}"),
        }
    }
    r
}

/// The generator's `_sweep_report(spec)`.
fn sweep_report(spec: &Value) -> ThresholdSweepReport {
    let n = |key: &str| spec.get("n").and_then(|n| n.get(key)).map_or(0, int);
    ThresholdSweepReport {
        generated_at: DateTime::new(2026, 11, 25, 12, 0, 0, 123_456, Some(0)).expect("dt"),
        window_seconds: spec.get("ws").and_then(Value::as_i64),
        total_events_scanned: n("total_events_scanned"),
        events_in_window: n("events_in_window"),
        replayable_misses: n("replayable_misses"),
        skipped_legacy_event_count: n("skipped_legacy_event_count"),
        v1_drift: n("v1_drift"),
        rows: spec["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|r| ThresholdSweepRow {
                rule: text(&r[0]),
                description: text(&r[1]),
                would_flag: int(&r[2]),
                delta_from_v1: int(&r[3]),
                delta_pct: opt_float(&r[4]),
            })
            .collect(),
    }
}

fn check(row: &Value, header: &Value) -> (Value, Value) {
    let bold = || row["bold"].as_bool().expect("bold");
    match row["k"].as_str().expect("a kind") {
        "escape" => (
            text_json(&er::md_escape_cell(&text(&row["v"]))),
            want_text(row),
        ),
        "rate" => {
            let f = &row["rate"];
            let rate = RateCI {
                numerator: int(&f[0]),
                denominator: int(&f[1]),
                rate: opt_float(&f[2]),
                lower: opt_float(&f[3]),
                upper: opt_float(&f[4]),
                torn_read: false,
            };
            (text_json(&er::md_rate_cell(&rate, bold())), want_text(row))
        }
        "rate_dict" => {
            let d = pv(&row["in"]);
            let got = er::rate_from_dict(&d).and_then(|f| er::md_rate_cell_fields(&f, bold()));
            (text_answer(got), want_text(row))
        }
        "phrase" => (
            text_answer(er::count_phrase(&pv(&row["n"]), "brief", "briefs")),
            want_text(row),
        ),
        "note" => (
            text_json(&er::md_denominator_note(
                &text(&row["label"]),
                &note_report(&row["n"]),
            )),
            want_text(row),
        ),
        kind @ ("surfaces" | "split") => {
            let window = dict_spec(&row["w"], header);
            let alltime = dict_spec(&row["a"], header);
            let label = text(&row["label"]);
            let single = row["single"].as_bool().expect("single");
            let (got, base) = if kind == "split" {
                let alltime = alltime.unwrap_or(PyValue::None);
                (
                    er::rule_split_markdown_lines(window.as_ref(), &alltime, &label, single),
                    "split",
                )
            } else {
                (
                    er::surface_markdown_lines(window.as_ref(), alltime.as_ref(), &label, single),
                    if single { "single_lines" } else { "lines" },
                )
            };
            (
                lines_answer(got),
                want_lines(row, &base_lines(header, base)),
            )
        }
        "sweep_text" => (
            text_json(&er::render_threshold_sweep_text(&sweep_report(&row["in"]))),
            want_text(row),
        ),
        other => panic!("unknown kind {other}"),
    }
}

#[test]
fn eval_render_markdown_every_row() {
    let lines = common::jsonl(NAME);
    let header = &lines[0];
    let rows = &lines[1..lines.len() - 1];
    assert_eq!(
        header["count"].as_u64().expect("count") as usize,
        rows.len()
    );
    assert!(!rows.is_empty());
    let mut ledger = Ledger::new("golden_eval_render_markdown", NAME);
    let mut failures = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let (got, want) = check(row, header);
        if ledger.differs_fatally(format!("row {i}"), got == want) {
            failures.push(format!(
                "row {i} {row}\n native    {got}\n reference {want}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{NAME}: {} rows differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    ledger.finish(rows.len());
}

#[test]
fn header_base_lines_are_the_ports_own() {
    let header = &common::jsonl(NAME)[0];
    let (window, alltime) = (pv(&header["window"]), pv(&header["surfaces"]));
    let label = text(&header["label"]);
    for (single, key) in [(false, "lines"), (true, "single_lines")] {
        let got = er::surface_markdown_lines(Some(&window), Some(&alltime), &label, single);
        assert_eq!(got.expect("the base"), base_lines(header, key), "{key}");
    }
    let got = er::rule_split_markdown_lines(Some(&window), &alltime, &label, false);
    assert_eq!(got.expect("the base"), base_lines(header, "split"));
}

// ---------------------------------------------------------------------------
// the drawn pairs, by the generator's rule
// ---------------------------------------------------------------------------

struct Draw(u64);

impl Draw {
    fn nxt(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn pick(&mut self, n: usize) -> usize {
        (self.nxt() % n as u64) as usize
    }
}

const PAIR_PATHS: [&[&str]; 18] = [
    &["brief", "deliveries"],
    &["brief", "shown"],
    &["recall", "shown"],
    &["settlements", "brief"],
    &["settlements", "recall"],
    &["segments", "opened"],
    &["review_unanswered", "chains"],
    &["note"],
    &["by_rule"],
    &["membership_delta"],
    &["membership_delta", "rows"],
    &["brief", "shown_opened_rate", "rate"],
    &["recall", "ignored_rate", "ci95_lower"],
    &["brief", "delivery_helped_rate", "numerator"],
    &["by_rule", "rc3", "brief", "shown_used_rate", "ci95_upper"],
    &["by_rule", "earlier"],
    &["recall"],
    &["brief", "ignored_rate"],
];

/// `PAIR_VALUES[i]`, None for the removal.
fn pair_value(i: usize) -> Option<PyValue> {
    Some(match i {
        0 => return None,
        1 => PyValue::int(0),
        2 => PyValue::int(1),
        3 => PyValue::int(2),
        4 => PyValue::int(-1),
        5 => PyValue::Bool(true),
        6 => PyValue::Bool(false),
        7 => PyValue::Float(1.0),
        8 => PyValue::Float(0.5),
        9 => PyValue::Float(f64::NAN),
        10 => PyValue::None,
        11 => PyValue::str("s"),
        12 => PyValue::str(""),
        13 => PyValue::List(vec![PyValue::int(1)]),
        14 => PyValue::List(Vec::new()),
        15 => PyValue::Dict(Vec::new()),
        16 => PyValue::int(10i128.pow(20)),
        17 => PyValue::int(i64::MAX.into()),
        _ => unreachable!(),
    })
}

const PAIR_VALUES: usize = 18;
const PAIR_LABELS: [&str; 4] = ["last 7d", "window", "a|b", ""];

#[test]
fn eval_render_markdown_pairs() {
    let lines = common::jsonl(NAME);
    let header = &lines[0];
    let pairs = lines.last().expect("the pairs");
    assert_eq!(pairs["k"], "pairs");
    let count = pairs["count"].as_u64().expect("count") as usize;
    let (base_window, base_alltime) = (pv(&header["window"]), pv(&header["surfaces"]));
    let mut d = Draw(pairs["seed"].as_u64().expect("seed"));
    let mut digest = Sha256::new();
    let mut drawn = 0;
    for _ in 0..count {
        let mut window = (d.pick(4) != 0).then(|| base_window.clone());
        let mut alltime = (d.pick(16) != 0).then(|| base_alltime.clone());
        for _ in 0..d.pick(4) {
            let target = if d.pick(2) == 0 {
                &mut window
            } else {
                &mut alltime
            };
            let path = PAIR_PATHS[d.pick(PAIR_PATHS.len())];
            let value = pair_value(d.pick(PAIR_VALUES));
            if let Some(root) = target {
                edit(root, path, value);
            }
        }
        let label = unicode::cps(PAIR_LABELS[d.pick(PAIR_LABELS.len())]);
        let single = d.pick(2) == 1;
        let answer =
            match er::surface_markdown_lines(window.as_ref(), alltime.as_ref(), &label, single) {
                Ok(lines) => {
                    let mut out = Vec::new();
                    for (i, line) in lines.iter().enumerate() {
                        if i > 0 {
                            out.push(u32::from(b'\n'));
                        }
                        out.extend_from_slice(line);
                    }
                    out
                }
                Err(e) => unicode::cps(&format!("!{}", e.name())),
            };
        let mut bytes = unicode::to_string(&answer).expect("UTF-8").into_bytes();
        bytes.push(0x1e);
        digest.update(&bytes);
        drawn += 1;
    }
    assert!(count > 0);
    assert_eq!(drawn, count);
    assert_eq!(
        common::hex(&digest.finalize()),
        pairs["sha256"].as_str().expect("sha256"),
        "the drawn pairs differ"
    );
}
