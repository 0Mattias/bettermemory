//! Every row of `eval_render_report.jsonl`, and the `report_md` and
//! `usage_text` rows of `eval_render_unicode.jsonl`, against unit
//! eval_render-3b: `render_report_markdown` of each document spec (the
//! answer as one edit of the base document's lines, or the exception's
//! class) and `render_tool_usage_text` of each usage spec; then the drawn
//! documents by count and digest, drawn here by the generator's rule.

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{EvalReport, ReportDocument, ThresholdSweepReport, ToolUsageReport};
use bettermemory_core::eval_model::{RateCI, ThresholdSweepRow, ToolUsageRow};
use bettermemory_core::eval_render as er;
use bettermemory_core::float_repr;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode;
use common::parity::Ledger;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const NAME: &str = "eval_render_report.jsonl";
const UNICODE: &str = "eval_render_unicode.jsonl";
const GENERATED_AT: &str = "2026-11-25T12:00:00.123456+00:00";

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

fn dt(iso: &str) -> DateTime {
    let parsed = DateTime::from_isoformat(&unicode::cps(iso)).expect("an isoformat");
    assert_eq!(parsed.isoformat(), iso, "isoformat round trip");
    parsed
}

/// The generator's `pv` spelling, for the base dicts and the few values
/// a row spells (no int past 64 bits, path or datetime is written here).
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
            } else {
                panic!("no value spelled {v}")
            }
        }
    }
}

/// One edit of a dict spec: the key set (in place when it exists, last
/// when new) or, with no value, removed.
fn edit(out: &mut PyValue, path: &[&str], value: Option<PyValue>) {
    let mut at = out;
    for key in &path[..path.len() - 1] {
        let PyValue::Dict(pairs) = at else {
            panic!("a dict")
        };
        let key = PyValue::str(key);
        at = &mut pairs.iter_mut().find(|(k, _)| *k == key).expect("a key").1;
    }
    let PyValue::Dict(pairs) = at else {
        panic!("a dict")
    };
    let key = PyValue::str(path[path.len() - 1]);
    let found = pairs.iter().position(|(k, _)| *k == key);
    match (value, found) {
        (Some(v), Some(i)) => pairs[i].1 = v,
        (Some(v), None) => pairs.push((key, v)),
        (None, Some(i)) => {
            pairs.remove(i);
        }
        (None, None) => panic!("no key to remove"),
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

fn empty_report() -> EvalReport {
    EvalReport::new(dt(GENERATED_AT))
}

/// A column spec: `n`, `rates`, `by_model` and `surfaces`.
fn column(spec: &Value, header: &Value) -> EvalReport {
    let mut r = empty_report();
    let object = spec.as_object().expect("a column");
    for (name, n) in object
        .get("n")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let n = int(n);
        match name.as_str() {
            "total_events_scanned" => r.total_events_scanned = n,
            "events_in_window" => r.events_in_window = n,
            "retrieval_occurrences" => r.retrieval_occurrences = n,
            "applied_total" => r.applied_total = n,
            "turns_audited" => r.turns_audited = n,
            "turns_no_signal" => r.turns_no_signal = n,
            "repeat_audits" => r.repeat_audits = n,
            other => panic!("no int field {other}"),
        }
    }
    for (name, f) in object
        .get("rates")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let rate = RateCI {
            numerator: int(&f[0]),
            denominator: int(&f[1]),
            rate: opt_float(&f[2]),
            lower: opt_float(&f[3]),
            upper: opt_float(&f[4]),
            torn_read: f[5].as_bool().expect("torn_read"),
        };
        match name.as_str() {
            "memory_helped_rate" => r.memory_helped_rate = rate,
            "endorsement_rate" => r.endorsement_rate = rate,
            "silent_miss_rate" => r.silent_miss_rate = rate,
            other => panic!("no rate {other}"),
        }
    }
    if let Some(models) = object.get("by_model") {
        r.by_model = models
            .as_array()
            .expect("models")
            .iter()
            .map(|m| {
                let counts = m[1].as_array().expect("counts");
                let counts = counts.iter().map(|c| (text(&c[0]), int(&c[1]))).collect();
                (text(&m[0]), counts)
            })
            .collect();
    }
    if let Some(surfaces) = object.get("surfaces") {
        r.surfaces = dict_spec(surfaces, header);
    }
    for key in object.keys() {
        assert!(
            ["n", "rates", "by_model", "surfaces"].contains(&key.as_str()),
            "no column key {key}"
        );
    }
    r
}

/// The generator's `_sweep_report(spec)`.
fn sweep_report(spec: &Value) -> ThresholdSweepReport {
    let n = |key: &str| spec.get("n").and_then(|n| n.get(key)).map_or(0, int);
    let rows = spec.get("rows").and_then(Value::as_array);
    ThresholdSweepReport {
        generated_at: dt(GENERATED_AT),
        window_seconds: spec.get("ws").and_then(Value::as_i64),
        total_events_scanned: n("total_events_scanned"),
        events_in_window: n("events_in_window"),
        replayable_misses: n("replayable_misses"),
        skipped_legacy_event_count: n("skipped_legacy_event_count"),
        v1_drift: n("v1_drift"),
        rows: rows
            .into_iter()
            .flatten()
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

/// The generator's `_usage(spec)`.
fn usage(spec: &Value) -> ToolUsageReport {
    let n = |key: &str| spec.get("n").and_then(|n| n.get(key)).map_or(0, int);
    let list = |key: &str| spec.get(key).and_then(Value::as_array).cloned();
    ToolUsageReport {
        generated_at: dt(GENERATED_AT),
        window_seconds: spec.get("ws").and_then(Value::as_i64),
        total_events_scanned: n("total_events_scanned"),
        events_in_window: n("events_in_window"),
        total_tool_calls: n("total_tool_calls"),
        rows: list("rows")
            .into_iter()
            .flatten()
            .map(|r| ToolUsageRow {
                tool: text(&r[0]),
                count: int(&r[1]),
                share: opt_float(&r[2]),
                has_telemetry: r[3].as_bool().expect("has_telemetry"),
            })
            .collect(),
        unmapped_event_kinds: list("unmapped")
            .into_iter()
            .flatten()
            .map(|k| (text(&k[0]), int(&k[1])))
            .collect(),
    }
}

/// The generator's `doc(spec)`: a window absent or `same` is the
/// all-time report itself (`window_eval` None).
fn document(spec: &Value, header: &Value) -> ReportDocument {
    let alltime = spec
        .get("alltime")
        .map_or_else(empty_report, |c| column(c, header));
    let window = match spec.get("window") {
        None => None,
        Some(Value::String(s)) if s == "same" => None,
        Some(c) => Some(column(c, header)),
    };
    let shape = |i: usize| spec.get("shape").map_or(0, |s| int(&s[i]));
    ReportDocument {
        generated_at: dt(spec
            .get("gen")
            .map_or(GENERATED_AT, |g| g.as_str().expect("gen"))),
        window_seconds: spec.get("ws").and_then(Value::as_i64),
        version: spec
            .get("version")
            .map_or_else(|| text(&header["version"]), text),
        active_memory_count: shape(0),
        total_events: shape(1),
        distinct_session_count: shape(2),
        window_eval: window,
        alltime_eval: alltime,
        sweep: sweep_report(spec.get("sweep").unwrap_or(&json!({}))),
        tool_usage: usage(spec.get("usage").unwrap_or(&json!({}))),
    }
}

fn split_lines(text: &[u32]) -> Vec<PyStr> {
    text.split(|&c| c == u32::from(b'\n'))
        .map(<[u32]>::to_vec)
        .collect()
}

fn base_lines(header: &Value) -> Vec<PyStr> {
    header["report_lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(text)
        .collect()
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

fn check(row: &Value, header: &Value) -> (Value, Value) {
    match row["k"].as_str().expect("a kind") {
        "report" | "report_md" => {
            let got = match er::render_report_markdown(&document(&row["in"], header)) {
                Ok(t) => lines_json(&split_lines(&t)),
                Err(e) => json!({ "x": e.name() }),
            };
            let want = match row.get("x") {
                Some(x) => json!({ "x": x }),
                None => lines_json(&apply(&base_lines(header), &row["ops"])),
            };
            (got, want)
        }
        "usage" | "usage_text" => (
            text_json(&er::render_tool_usage_text(&usage(&row["in"]))),
            text_json(&common::text_field(row, "r")),
        ),
        other => panic!("unknown kind {other}"),
    }
}

fn every_row(name: &str, rows: &[&Value], header: &Value) {
    assert!(!rows.is_empty(), "{name}: no row of this unit");
    let mut ledger = Ledger::new("golden_eval_render_report", name);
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
        "{name}: {} rows differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    ledger.finish(rows.len());
}

#[test]
fn eval_render_report_every_row() {
    let lines = common::jsonl(NAME);
    let header = &lines[0];
    let rows: Vec<&Value> = lines[1..lines.len() - 1].iter().collect();
    assert_eq!(
        header["count"].as_u64().expect("count") as usize,
        rows.len()
    );
    assert!(rows.iter().any(|r| r["k"] == "report"));
    assert!(rows.iter().any(|r| r["k"] == "usage"));
    every_row(NAME, &rows, header);
}

#[test]
fn eval_render_report_unicode_rows() {
    let header = &common::jsonl(NAME)[0];
    let lines = common::jsonl(UNICODE);
    let rows: Vec<&Value> = lines[1..]
        .iter()
        .filter(|r| matches!(r["k"].as_str(), Some("report_md" | "usage_text")))
        .collect();
    every_row(UNICODE, &rows, header);
}

#[test]
fn header_base_is_the_ports_own() {
    let header = &common::jsonl(NAME)[0];
    let got = er::render_report_markdown(&document(&json!({}), header)).expect("the base");
    assert_eq!(split_lines(&got), base_lines(header));
}

// ---------------------------------------------------------------------------
// the drawn documents, by the generator's rule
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

    /// `_draw_count`.
    fn count(&mut self) -> i64 {
        const COUNTS: [i64; 9] = [0, 1, 7, 99999, 100000, 123456, -3, i64::MAX, i64::MIN];
        if self.pick(2) == 0 {
            COUNTS[self.pick(COUNTS.len())]
        } else {
            self.pick(1000) as i64
        }
    }
}

const SECONDS: [i64; 12] = [
    0, 1, 59, 60, 90, 3600, 5400, 86400, 172800, -60, -86400, 2592000,
];
const MODELS: [&str; 7] = ["claude", "Claude", "gpt", "_", "a", "aa", "z9"];
const COUNT_KEYS: [&str; 3] = ["audited", "misses", "no_signal"];
const DOC_DATES: [&str; 4] = [
    GENERATED_AT,
    "2026-11-25T12:00:00+00:00",
    "2026-11-25T12:00:00.000010-03:30",
    "2026-11-25T12:00:00",
];
const VERSIONS: [&str; 3] = ["9.0.0", "", "9.1.0.dev3"];
const SWEEP_POOL: [(&str, &str); 10] = [
    ("v1_top1_high", "v1"),
    ("v2_strict", "d"),
    ("none_pct", "d"),
    ("tiny", "d"),
    ("half_up", "d"),
    ("negative", "d"),
    ("negative_zero", "d"),
    ("nan", "d"),
    ("inf", "d"),
    ("a|b`c", "d"),
];
const SHARE_POOL: [Option<f64>; 7] = [
    None,
    Some(0.0),
    Some(0.5),
    Some(1.0),
    Some(0.125),
    Some(f64::NAN),
    Some(-0.0),
];
const KIND_POOL: [&str; 7] = ["k_a", "k_b", "K", "_", "zz", "a", "esc\x1b"];

fn draw_column(d: &mut Draw, bases: &(PyValue, PyValue)) -> EvalReport {
    let mut r = empty_report();
    r.events_in_window = d.count();
    r.retrieval_occurrences = d.count();
    r.applied_total = d.count();
    r.turns_audited = d.count();
    r.turns_no_signal = d.count();
    r.repeat_audits = d.count();
    for slot in [
        &mut r.memory_helped_rate,
        &mut r.endorsement_rate,
        &mut r.silent_miss_rate,
    ] {
        if d.pick(4) != 0 {
            let k = d.pick(12) as i64;
            *slot = RateCI::from_counts(k, d.pick(12) as i64);
        }
    }
    let start = d.pick(MODELS.len());
    for i in 0..d.pick(4) {
        let mut counts = Vec::new();
        for key in COUNT_KEYS {
            if d.pick(3) != 0 {
                counts.push((unicode::cps(key), d.count()));
            }
        }
        r.by_model
            .push((unicode::cps(MODELS[(start + i) % MODELS.len()]), counts));
    }
    match d.pick(8) {
        0 => r.surfaces = Some(bases.1.clone()),
        1 => r.surfaces = Some(bases.0.clone()),
        _ => {}
    }
    r
}

fn draw_doc(d: &mut Draw, bases: &(PyValue, PyValue)) -> ReportDocument {
    let gen = dt(DOC_DATES[d.pick(DOC_DATES.len())]);
    let ws = (d.pick(3) != 0).then(|| SECONDS[d.pick(SECONDS.len())]);
    let alltime = draw_column(d, bases);
    let window = (d.pick(2) != 0).then(|| draw_column(d, bases));
    let version = unicode::cps(VERSIONS[d.pick(VERSIONS.len())]);
    let shape = [d.count(), d.count(), d.count()];
    let mut sweep = sweep_report(&json!({}));
    for _ in 0..d.pick(5) {
        let (rule, desc) = SWEEP_POOL[d.pick(SWEEP_POOL.len())];
        let pct = SHARE_POOL[d.pick(SHARE_POOL.len())];
        let would_flag = d.count();
        sweep.rows.push(ThresholdSweepRow {
            rule: unicode::cps(rule),
            description: unicode::cps(desc),
            would_flag,
            delta_from_v1: d.count(),
            delta_pct: pct,
        });
    }
    sweep.replayable_misses = if d.pick(3) == 0 { 0 } else { d.count() };
    sweep.skipped_legacy_event_count = if d.pick(2) == 0 { 0 } else { d.count() };
    let mut tool_usage = usage(&json!({}));
    tool_usage.window_seconds = (d.pick(2) != 0).then(|| SECONDS[d.pick(SECONDS.len())]);
    tool_usage.events_in_window = d.count();
    tool_usage.total_tool_calls = d.count();
    for i in 0..d.pick(15) {
        let count = d.count();
        let share = SHARE_POOL[d.pick(SHARE_POOL.len())];
        tool_usage.rows.push(ToolUsageRow {
            tool: unicode::cps(&format!("memory_t{i:02}")),
            count,
            share,
            has_telemetry: d.pick(4) != 0,
        });
    }
    let start = d.pick(KIND_POOL.len());
    for i in 0..d.pick(5) {
        let kind = unicode::cps(KIND_POOL[(start + i) % KIND_POOL.len()]);
        tool_usage
            .unmapped_event_kinds
            .push((kind, d.pick(3) as i64));
    }
    ReportDocument {
        generated_at: gen,
        window_seconds: ws,
        version,
        active_memory_count: shape[0],
        total_events: shape[1],
        distinct_session_count: shape[2],
        window_eval: window,
        alltime_eval: alltime,
        sweep,
        tool_usage,
    }
}

#[test]
fn eval_render_report_sweep() {
    let lines = common::jsonl(NAME);
    let header = &lines[0];
    let sweep = lines.last().expect("the sweep");
    assert_eq!(sweep["k"], "sweep");
    let count = sweep["count"].as_u64().expect("count") as usize;
    assert!(count > 0);
    let bases = (pv(&header["window"]), pv(&header["surfaces"]));
    let mut d = Draw(sweep["seed"].as_u64().expect("seed"));
    let mut digest = Sha256::new();
    let mut drawn = 0;
    for _ in 0..count {
        let doc = draw_doc(&mut d, &bases);
        let mut answer = match er::render_report_markdown(&doc) {
            Ok(t) => t,
            Err(e) => unicode::cps(&format!("!{}", e.name())),
        };
        answer.push(0x1e);
        answer.extend(er::render_tool_usage_text(&doc.tool_usage));
        answer.push(0x1e);
        digest.update(
            unicode::to_string(&answer)
                .expect("no surrogate")
                .as_bytes(),
        );
        drawn += 1;
    }
    assert_eq!(drawn, count);
    let mut ledger = Ledger::new("golden_eval_render_report", NAME);
    let got = common::hex(&digest.finalize());
    let same = got == sweep["sha256"].as_str().expect("sha256");
    assert!(
        !ledger.differs_fatally("sweep", same),
        "the drawn documents' digest differs: {got}"
    );
    ledger.finish(1);
}
