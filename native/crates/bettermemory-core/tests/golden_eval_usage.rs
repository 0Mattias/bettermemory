//! Every row of `eval_usage.jsonl` against
//! `eval::is_admin_recorded_event`, `eval::compute_tool_usage` and
//! `eval::compute_report`: the classification or the exception's class;
//! the tool usage's `to_dict` whole and the SHA-256 of its `json.dumps`
//! text; the report document's summary (its scalar fields, whether the
//! window is the all-time report, and the SHA-256 of each sub-report's
//! `json.dumps` text). Then the draws, by count and digest, drawn here by
//! the generator's rule.

mod common;

use std::collections::HashSet;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{
    compute_report, compute_tool_usage, is_admin_recorded_event, ReportDocument, ReportOptions,
};
use bettermemory_core::json::{self, DumpOptions};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Category, Confidence, Memory, RecordFields, Source};
use bettermemory_core::unicode::{self, cps};
use common::parity::Ledger;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const NAME: &str = "eval_usage.jsonl";

/// A row's value as the reference holds it.
fn plain(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => PyValue::int(i128::from(i)),
            None => PyValue::Float(n.as_f64().expect("a float")),
        },
        Value::String(s) => PyValue::str(s),
        Value::Array(items) => PyValue::List(items.iter().map(plain).collect()),
        Value::Object(m) => match m.get("$i") {
            Some(Value::String(digits)) if m.len() == 1 => {
                PyValue::int_from_decimal(digits).expect("an int")
            }
            _ => PyValue::Dict(m.iter().map(|(k, v)| (PyValue::str(k), plain(v))).collect()),
        },
    }
}

fn dt(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).expect("an isoformat")
}

fn memory(row: &Value) -> Memory {
    let at = dt("2026-10-01T00:00:00+00:00");
    let category = row[3].as_str().map(|c| match c {
        "fact" => Category::Fact,
        "user-inference" => Category::UserInference,
        "ambient" => Category::Ambient,
        other => panic!("no category {other}"),
    });
    Memory {
        fields: RecordFields {
            id: cps(row[0].as_str().expect("an id")),
            created: at,
            updated: at,
            scopes: row[1]
                .as_array()
                .expect("scopes")
                .iter()
                .map(|s| cps(s.as_str().expect("a scope")))
                .collect(),
            confidence: Confidence::MEMBERS[0].1,
            source: Source::MEMBERS[0].1,
            body: cps(row[2].as_str().expect("a body")),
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

/// A span in microseconds: an `int`, `{"$i": decimal}` past 64 bits.
fn span(v: &Value) -> Option<i128> {
    if v.is_null() {
        return None;
    }
    Some(match v.as_i64() {
        Some(us) => i128::from(us),
        None => v["$i"]
            .as_str()
            .and_then(|t| t.parse().ok())
            .expect("a span"),
    })
}

fn dumps(value: &PyValue) -> String {
    let text = json::dumps(value, DumpOptions::DEFAULT).expect("dumps");
    unicode::to_string(&text).expect("ASCII")
}

fn sha(text: &str) -> String {
    common::hex(&Sha256::digest(text.as_bytes()))
}

fn dict(fields: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        fields
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

fn class(name: &str) -> PyValue {
    dict(vec![("x", PyValue::str(name))])
}

/// The generator's `admin_answer`: the classification or the class.
fn admin_answer(event: &PyValue) -> PyValue {
    match is_admin_recorded_event(event) {
        Ok(b) => PyValue::Bool(b),
        Err(e) => PyValue::str(e.name()),
    }
}

/// The generator's `usage_report`: the `to_dict`, or `{"x": class}`.
fn usage_report(events: &[PyValue], now: &DateTime, since: Option<i128>) -> PyValue {
    match compute_tool_usage(events, since, now) {
        Ok(report) => report.to_dict(),
        Err(e) => class(e.name()),
    }
}

/// The generator's `report_summary`.
fn report_summary(doc: &ReportDocument) -> PyValue {
    let int = |n: i64| PyValue::int(i128::from(n));
    let digest = |v: &PyValue| PyValue::str(&sha(&dumps(v)));
    dict(vec![
        ("generated_at", PyValue::str(&doc.generated_at.isoformat())),
        (
            "window_seconds",
            doc.window_seconds.map_or(PyValue::None, int),
        ),
        ("version", PyValue::Str(doc.version.clone())),
        ("active_memory_count", int(doc.active_memory_count)),
        ("total_events", int(doc.total_events)),
        ("distinct_session_count", int(doc.distinct_session_count)),
        (
            "window_is_alltime",
            PyValue::Bool(doc.window_eval.is_none()),
        ),
        ("window_eval", digest(&doc.window().to_dict())),
        ("alltime_eval", digest(&doc.alltime_eval.to_dict())),
        ("sweep", digest(&doc.sweep.to_dict())),
        ("tool_usage", digest(&doc.tool_usage.to_dict())),
    ])
}

/// JSON as `json.dumps` writes it, read back for comparison.
fn value(v: &PyValue) -> Value {
    serde_json::from_str(&dumps(v)).expect("JSON")
}

struct ReportCase<'a> {
    events: &'a [PyValue],
    now: DateTime,
    since: Option<i128>,
    tomb: Option<HashSet<PyStr>>,
    ratio: f64,
    mems: Option<Vec<usize>>,
}

/// The generator's `report_answer`.
fn report_answer(c: ReportCase<'_>, table: &[Value], version: &str) -> PyValue {
    let picked: Vec<usize> = c.mems.unwrap_or_else(|| (0..table.len()).collect());
    let options = ReportOptions {
        since: c.since,
        tombstoned_ids: c.tomb,
        version: cps(version),
        cold_endorsement_ratio_threshold: c.ratio,
    };
    match compute_report(
        picked.iter().map(|&i| memory(&table[i])),
        c.events,
        &c.now,
        &options,
    ) {
        Ok(doc) => report_summary(&doc),
        Err(e) => class(e.name()),
    }
}

fn events_of(row: &Value, header: &Value) -> Vec<PyValue> {
    let events = match &row["events"] {
        Value::String(name) => &header["logs"][name],
        list => list,
    };
    events
        .as_array()
        .expect("events")
        .iter()
        .map(plain)
        .collect()
}

fn tomb_of(v: &Value) -> Option<HashSet<PyStr>> {
    v.as_array().map(|ids| {
        ids.iter()
            .map(|s| cps(s.as_str().expect("an id")))
            .collect()
    })
}

/// The answer a row holds, in the generator's form.
fn row_answer(row: &Value, header: &Value) -> Value {
    let table = header["memories"].as_array().expect("memories");
    let version = header["version"].as_str().expect("a version");
    let now = || dt(row["now"].as_str().expect("now"));
    match row["k"].as_str().expect("a kind") {
        "admin" => match admin_answer(&plain(&row["ev"])) {
            PyValue::Bool(b) => json!({ "r": b }),
            other => json!({ "x": value(&other) }),
        },
        "usage" => {
            let got = usage_report(&events_of(row, header), &now(), span(&row["since"]));
            let text = dumps(&got);
            let got = value(&got);
            if got.get("x").is_some() {
                return got;
            }
            json!({ "r": got, "sha256": sha(&text) })
        }
        "report" => {
            let events = events_of(row, header);
            let got = report_answer(
                ReportCase {
                    events: &events,
                    now: now(),
                    since: span(&row["since"]),
                    tomb: tomb_of(&row["tomb"]),
                    ratio: row["ratio"]
                        .as_str()
                        .expect("a ratio")
                        .parse()
                        .expect("a float"),
                    mems: row.get("mems").map(|m| {
                        m.as_array()
                            .expect("positions")
                            .iter()
                            .map(|i| i.as_u64().expect("a position") as usize)
                            .collect()
                    }),
                },
                table,
                version,
            );
            let got = value(&got);
            if got.get("x").is_some() {
                got
            } else {
                json!({ "r": got })
            }
        }
        other => panic!("no row kind {other}"),
    }
}

fn expected(row: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in ["x", "r", "sha256"] {
        if let Some(v) = row.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    Value::Object(out)
}

#[test]
fn eval_usage_every_row() {
    let lines = common::jsonl(NAME);
    let header = &lines[0];
    let rows = &lines[1..lines.len() - 1];
    let count = header["count"].as_u64().expect("count") as usize;
    common::assert_count(NAME, rows.len(), count);
    let mut ledger = Ledger::new("golden_eval_usage", NAME);
    let mut failures = Vec::new();
    let mut kinds = HashSet::new();
    for (i, row) in rows.iter().enumerate() {
        kinds.insert(row["k"].as_str().expect("a kind").to_owned());
        let got = row_answer(row, header);
        let want = expected(row);
        if ledger.differs_fatally(format!("row {i}"), got == want) {
            failures.push(format!(
                "row {i} {}\n native    {got}\n reference {want}",
                row["name"]
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{NAME}: {} rows differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    for kind in ["admin", "usage", "report"] {
        assert!(kinds.contains(kind), "{NAME}: no {kind} row");
    }
    ledger.finish(rows.len());
}

struct Draw(u64);

impl Draw {
    fn nxt(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn pick(&mut self, n: usize) -> usize {
        (self.nxt() % n as u64) as usize
    }

    /// The generator's `_maybe`: one of the options, or None for absent.
    fn maybe<T: Clone>(&mut self, options: &[T]) -> Option<T> {
        let i = self.pick(options.len() + 1);
        options.get(i).cloned()
    }
}

const DAY: i128 = 86_400_000_000;
const NOW: &str = "2026-10-20T00:00:00+00:00";
const NAIVE_NOW: &str = "2026-10-20T00:00:00";

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn u_kinds() -> Vec<PyValue> {
    let mut out: Vec<PyValue> = [
        "search",
        "show",
        "use",
        "use",
        "write",
        "episode_write",
        "restore",
        "rename_scope",
        "miss_ack",
        "capture_grade",
        "recall_grade",
        "silent_miss_cutoff",
        "search_miss",
        "session_brief",
        "turn_audited",
        "other",
        "zeta",
        "Search",
    ]
    .iter()
    .map(|k| s(k))
    .collect();
    out.extend([PyValue::None, PyValue::int(3), PyValue::Bool(true)]);
    out
}

/// The generator's `draw_usage_event`.
fn draw_usage_event(d: &mut Draw) -> PyValue {
    if d.pick(25) == 0 {
        return [
            PyValue::None,
            s("s"),
            PyValue::int(3),
            PyValue::List(vec![PyValue::int(1)]),
        ][d.pick(4)]
        .clone();
    }
    let stamps: Vec<PyValue> = [
        "2026-10-02T00:00:00Z",
        "2026-10-12T00:00:00+02:00",
        "2026-10-16T00:00:00",
        "2026-10-19T23:00:00Z",
        "2026-10-20T00:00:00Z",
        "bad",
    ]
    .iter()
    .map(|t| s(t))
    .collect();
    let attrs = [
        s("model"),
        s("hook"),
        s("cli_restore"),
        s("CLI_restore"),
        s("cli"),
        PyValue::int(5),
    ];
    let sids = [s("s1"), s("s2"), s(""), PyValue::None, PyValue::int(0)];
    let sessions = [s("c1"), s("s1"), s("")];
    let mut out: Vec<(PyValue, PyValue)> = Vec::new();
    let fields: [(&str, &[PyValue]); 5] = [
        ("kind", &u_kinds()),
        ("ts", &stamps),
        ("attribution", &attrs),
        ("session_id", &sids),
        ("session", &sessions),
    ];
    for (key, options) in fields {
        if let Some(value) = d.maybe(options) {
            out.push((s(key), value));
        }
    }
    let is_use = out
        .iter()
        .rev()
        .find(|(k, _)| *k == s("kind"))
        .is_some_and(|(_, v)| *v == s("use"));
    if is_use {
        if let Some(surface) = d.maybe(&[s("brief"), s("recall"), s("other")]) {
            out.push((s("surface"), surface));
        }
    }
    PyValue::Dict(out)
}

/// The generator's `usage_draw_answer` of `draw_usage`'s next case.
fn draw_answer(d: &mut Draw, table: &[Value], version: &str) -> PyValue {
    let events: Vec<PyValue> = (0..d.pick(16)).map(|_| draw_usage_event(d)).collect();
    let now = dt([NOW, NOW, "2026-10-14T00:00:00+02:00", NAIVE_NOW][d.pick(4)]);
    let since = [
        None,
        None,
        Some(0),
        Some(5 * DAY),
        Some(12 * DAY),
        Some(-DAY),
    ][d.pick(6)];
    let tomb = [None, Some(vec![cps("a")])][d.pick(2)].clone();
    let admin: Vec<PyValue> = events
        .iter()
        .map(|e| match e {
            PyValue::Dict(_) => admin_answer(e),
            _ => PyValue::None,
        })
        .collect();
    let usage = usage_report(&events, &now, since);
    let report = report_answer(
        ReportCase {
            events: &events,
            now,
            since,
            tomb: tomb.map(|t| t.into_iter().collect()),
            ratio: 0.0,
            mems: None,
        },
        table,
        version,
    );
    dict(vec![
        ("admin", PyValue::List(admin)),
        ("usage", usage),
        ("report", report),
    ])
}

#[test]
fn eval_usage_draws() {
    let lines = common::jsonl(NAME);
    let header = &lines[0];
    let table = header["memories"].as_array().expect("memories");
    let version = header["version"].as_str().expect("a version");
    let draws = lines.last().expect("the draws");
    assert_eq!(draws["k"], "draws");
    let spec = &draws["usage"];
    let seed = spec[0].as_u64().expect("a seed");
    let count = spec[1].as_u64().expect("a count") as usize;
    assert!(count > 0, "no draws");
    let mut d = Draw(seed);
    let mut digest = Sha256::new();
    let mut checked = 0;
    for _ in 0..count {
        let line = dumps(&draw_answer(&mut d, table, version));
        digest.update(line.as_bytes());
        digest.update(b"\n");
        checked += 1;
    }
    common::assert_count(NAME, checked, count);
    assert_eq!(
        common::hex(&digest.finalize()),
        spec[2].as_str().expect("a digest"),
        "the draws of {NAME}"
    );
}
