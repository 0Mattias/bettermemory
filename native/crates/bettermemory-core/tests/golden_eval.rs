//! Every row of `eval.jsonl` and `eval_unicode.jsonl` against
//! `eval::compute_eval` (with `eval_report`) and
//! `eval::compute_threshold_sweep`: each report's `to_dict` as its
//! difference from the header's base, by the generator's rule, and the
//! SHA-256 of its `json.dumps` text, which pins every byte and the key
//! order; or the class of the exception. Then the draws of each, by count
//! and digest, drawn here by the generator's rule.

mod common;

use std::collections::HashSet;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{compute_eval, compute_threshold_sweep, EvalOptions};
use bettermemory_core::eval_model::{
    rule_named, Bound, ThresholdRule, THRESHOLD_RULES, WIDENING_RULES,
};
use bettermemory_core::json::{self, DumpOptions};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Category, Confidence, Memory, RecordFields, Source};
use bettermemory_core::unicode::{self, cps};
use common::parity::Ledger;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

const NAME: &str = "eval.jsonl";
const UNICODE: &str = "eval_unicode.jsonl";

/// A row's value as the reference holds it: JSON, an `int` outside 64
/// bits written `{"$i": decimal}`.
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
fn span(v: &Value) -> i128 {
    match v.as_i64() {
        Some(us) => i128::from(us),
        None => v["$i"]
            .as_str()
            .and_then(|t| t.parse().ok())
            .expect("a span"),
    }
}

fn bound(v: &Value) -> Option<Bound> {
    if v.is_null() {
        return None;
    }
    if let Some(us) = v.get("span") {
        return Some(Bound::Span(span(us)));
    }
    Some(Bound::At(dt(v["at"].as_str().expect("an isoformat"))))
}

fn rule(name: &str) -> ThresholdRule {
    *rule_named(&THRESHOLD_RULES, name)
        .or_else(|| rule_named(&WIDENING_RULES, name))
        .unwrap_or_else(|| panic!("no rule {name}"))
}

/// One case of either kind, as a row or a draw holds it.
struct Case {
    sweep: bool,
    events: Vec<PyValue>,
    now: DateTime,
    since: Option<Bound>,
    until: Option<Bound>,
    scope: Option<PyStr>,
    floor: i64,
    limit: i64,
    tomb: Option<HashSet<PyStr>>,
    ratio: f64,
    mems: Option<Vec<usize>>,
    rules: Option<Vec<(PyStr, ThresholdRule)>>,
}

/// The report's `to_dict` as `json.dumps` writes it, or the class.
fn answer(c: &Case, table: &[Value]) -> Result<String, &'static str> {
    let dict = if c.sweep {
        let since = c.since.map(|b| match b {
            Bound::Span(us) => us,
            Bound::At(_) => panic!("a sweep's since is a span"),
        });
        compute_threshold_sweep(&c.events, c.rules.as_deref(), since, &c.now)
            .map(|r| r.to_dict())
            .map_err(|e| e.name())?
    } else {
        let picked: Vec<usize> = c.mems.clone().unwrap_or_else(|| (0..table.len()).collect());
        let options = EvalOptions {
            since: c.since,
            until: c.until,
            scope: c.scope.clone(),
            endorsement_min_retrievals: c.floor,
            silent_miss_limit: c.limit,
            tombstoned_ids: c.tomb.clone(),
            cold_endorsement_ratio_threshold: c.ratio,
        };
        compute_eval(
            picked.iter().map(|&i| memory(&table[i])),
            &c.events,
            &c.now,
            &options,
        )
        .map(|r| r.to_dict())
        .map_err(|e| e.name())?
    };
    let text = json::dumps(&dict, DumpOptions::DEFAULT).expect("to_dict dumps");
    Ok(unicode::to_string(&text).expect("ASCII"))
}

/// The generator's `_same`: equal as JSON text, so 0, 0.0 and false
/// differ, and so do 0.0 and -0.0, which `Value`'s `==` holds equal.
fn same(a: &Value, b: &Value) -> bool {
    let text = |v: &Value| serde_json::to_string(v).expect("JSON");
    text(a) == text(b)
}

/// The generator's `_delta`: None where nothing differs.
fn delta(value: &Value, base: &Value) -> Option<Value> {
    if let (Value::Object(v), Value::Object(b)) = (value, base) {
        let mut out = Map::new();
        for (key, x) in v {
            match b.get(key) {
                None => {
                    out.insert(key.clone(), x.clone());
                }
                Some(y) => {
                    if let Some(d) = delta(x, y) {
                        out.insert(key.clone(), d);
                    }
                }
            }
        }
        let gone: Vec<Value> = b
            .keys()
            .filter(|k| !v.contains_key(*k))
            .map(|k| json!(k))
            .collect();
        if !gone.is_empty() {
            out.insert("-".into(), Value::Array(gone));
        }
        return (!out.is_empty()).then_some(Value::Object(out));
    }
    if same(value, base) {
        return None;
    }
    if let (Value::Array(v), Value::Array(b)) = (value, base) {
        if v.len() == b.len() {
            return Some(Value::Array(
                v.iter()
                    .zip(b)
                    .map(|(x, y)| delta(x, y).unwrap_or_else(|| json!({})))
                    .collect(),
            ));
        }
    }
    Some(value.clone())
}

/// The generator's `_answer`.
fn row_answer(c: &Case, table: &[Value], base: &Value) -> Value {
    match answer(c, table) {
        Err(class) => json!({ "x": class }),
        Ok(text) => {
            let got: Value = serde_json::from_str(&text).expect("JSON");
            json!({
                "r": delta(&got, base).unwrap_or_else(|| json!({})),
                "sha256": common::hex(&Sha256::digest(text.as_bytes())),
            })
        }
    }
}

fn texts(v: &Value) -> Vec<PyStr> {
    v.as_array()
        .expect("texts")
        .iter()
        .map(|s| cps(s.as_str().expect("a text")))
        .collect()
}

fn row_case(row: &Value, header: &Value) -> Case {
    let events = match &row["events"] {
        Value::String(name) => &header["logs"][name],
        list => list,
    };
    let sweep = row["k"] == "sweep";
    Case {
        sweep,
        events: events
            .as_array()
            .expect("events")
            .iter()
            .map(plain)
            .collect(),
        now: dt(row["now"].as_str().expect("now")),
        since: if sweep {
            Some(&row["since"])
                .filter(|v| !v.is_null())
                .map(|v| Bound::Span(span(v)))
        } else {
            bound(&row["since"])
        },
        until: row.get("until").and_then(bound),
        scope: row.get("scope").and_then(Value::as_str).map(cps),
        floor: row.get("min").and_then(Value::as_i64).unwrap_or(0),
        limit: row.get("limit").and_then(Value::as_i64).unwrap_or(0),
        tomb: row
            .get("tomb")
            .filter(|t| !t.is_null())
            .map(|t| texts(t).into_iter().collect()),
        ratio: row
            .get("ratio")
            .and_then(Value::as_str)
            .map_or(0.0, |r| r.parse().expect("a float's repr")),
        mems: row.get("mems").map(|m| {
            m.as_array()
                .expect("mems")
                .iter()
                .map(|i| i.as_u64().expect("a position") as usize)
                .collect()
        }),
        rules: row.get("rules").filter(|r| !r.is_null()).map(|r| {
            r.as_array()
                .expect("rules")
                .iter()
                .map(|pair| {
                    (
                        cps(pair[0].as_str().expect("a name")),
                        rule(pair[1].as_str().expect("a rule")),
                    )
                })
                .collect()
        }),
    }
}

fn expected(row: &Value) -> Value {
    let mut out = Map::new();
    for key in ["x", "r", "sha256"] {
        if let Some(v) = row.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    Value::Object(out)
}

fn every_row(name: &str, trailer: usize) {
    let lines = common::jsonl(name);
    let header = &lines[0];
    let rows = &lines[1..lines.len() - trailer];
    assert_eq!(
        header["count"].as_u64().expect("count") as usize,
        rows.len()
    );
    let table = header["memories"].as_array().expect("memories");
    let mut ledger = Ledger::new("golden_eval", name);
    let mut failures = Vec::new();
    let mut kinds = HashSet::new();
    for (i, row) in rows.iter().enumerate() {
        kinds.insert(row["k"].as_str().expect("a kind").to_owned());
        let base = &header["bases"][row["base"].as_str().expect("a base")];
        let got = row_answer(&row_case(row, header), table, base);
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
        "{name}: {} rows differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(kinds.contains("eval"), "{name}: no eval row");
    ledger.finish(rows.len());
}

#[test]
fn eval_every_row() {
    every_row(NAME, 1);
}

#[test]
fn eval_unicode_every_row() {
    every_row(UNICODE, 0);
}

/// The header's bases are what the generator says they are: the empty
/// log's report, the full log's under the cases' defaults, and the sweep
/// of no log.
#[test]
fn eval_bases_are_the_reports_they_name() {
    let lines = common::jsonl(NAME);
    let header = &lines[0];
    let table = header["memories"].as_array().expect("memories");
    let eval = |events: &Value, floor| Case {
        sweep: false,
        events: events
            .as_array()
            .expect("a log")
            .iter()
            .map(plain)
            .collect(),
        now: dt("2026-10-20T00:00:00+00:00"),
        since: None,
        until: None,
        scope: None,
        floor,
        limit: 20,
        tomb: None,
        ratio: 0.0,
        mems: None,
        rules: None,
    };
    let mut sweep = eval(&json!([]), 0);
    sweep.sweep = true;
    let cases = [
        ("empty", eval(&json!([]), 30)),
        ("full", eval(&header["logs"]["full"], 1)),
        ("sweep", sweep),
    ];
    for (name, case) in &cases {
        let text = answer(case, table).expect("a report");
        let got: Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(got, header["bases"][*name], "base {name}");
    }
    common::assert_count("eval.jsonl bases", cases.len(), 3);
}

// ---------------------------------------------------------------------------
// the draws, by the generator's rule
// ---------------------------------------------------------------------------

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
}

const DAY: i128 = 86_400_000_000;
const NOW: &str = "2026-10-20T00:00:00+00:00";
const NAIVE_NOW: &str = "2026-10-20T00:00:00";
const D_IDS: [&str; 5] = ["a", "b", "c", "d", "z"];
const D_STAMPS: [&str; 6] = [
    "2026-10-02T00:00:00Z",
    "2026-10-06T12:00:00+00:00",
    "2026-10-09T01:00:00+02:00",
    "2026-10-12T00:00:00",
    "2026-10-16T00:00:00.500000Z",
    "bad",
];
const D_KINDS: [&str; 14] = [
    "search",
    "list",
    "show",
    "use",
    "use",
    "turn_audited",
    "search_miss",
    "silent_miss_cutoff",
    "miss_ack",
    "review_issued",
    "write",
    "session_brief",
    "prompt_recall",
    "other",
];
const D_NOWS: [&str; 5] = [NOW, NOW, NOW, "2026-10-14T00:00:00+02:00", NAIVE_NOW];
const D_SCOPES: [Option<&str>; 5] = [None, None, Some("global"), Some("repo:x"), Some("nowhere")];
const D_MINS: [i64; 5] = [-1, 0, 1, 2, 30];
const D_LIMITS: [i64; 4] = [-1, 0, 1, 20];
const D_RATIOS: [&str; 6] = ["0.0", "0.5", "1.0", "-1.0", "nan", "2.0"];
const D_ACKS: [&str; 4] = ["e0", "e1", "e2", ""];

fn d_bound(i: usize) -> Option<Bound> {
    match i {
        0 | 1 => None,
        2 => Some(Bound::Span(5 * DAY)),
        3 => Some(Bound::Span(12 * DAY)),
        4 => Some(Bound::At(dt("2026-10-08T00:00:00Z"))),
        _ => Some(Bound::Span(0)),
    }
}

fn d_tomb(i: usize) -> Option<HashSet<PyStr>> {
    match i {
        0 => None,
        1 => Some(HashSet::new()),
        2 => Some([cps("a")].into_iter().collect()),
        _ => Some([cps("a"), cps("c")].into_iter().collect()),
    }
}

fn d_recent(i: usize) -> PyValue {
    match i {
        0 | 1 => PyValue::int(0),
        2 => PyValue::int(1),
        3 => PyValue::Bool(true),
        4 => PyValue::int(-1),
        _ => PyValue::str("2"),
    }
}

/// A dict built in Python's insertion order.
struct Ev(Vec<(PyValue, PyValue)>);

impl Ev {
    fn set(&mut self, key: &str, value: PyValue) {
        let key = PyValue::str(key);
        match self.0.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key, value)),
        }
    }
}

fn ids(d: &mut Draw, n: usize) -> PyValue {
    let count = d.pick(n);
    PyValue::List((0..count).map(|_| PyValue::str(D_IDS[d.pick(5)])).collect())
}

/// The generator's `_hit`.
fn hit(d: &mut Draw) -> PyValue {
    if d.pick(8) == 0 {
        return PyValue::str("junk");
    }
    let mut h = Ev(Vec::new());
    h.set("id", PyValue::str(D_IDS[d.pick(5)]));
    h.set(
        "relevance",
        PyValue::str(["high", "high", "medium", "low"][d.pick(4)]),
    );
    if d.pick(3) != 0 {
        h.set("relevance_v2", PyValue::str(["high", "medium"][d.pick(2)]));
    }
    match d.pick(5) {
        0 => h.set("score", PyValue::int(10)),
        1 => h.set("score", PyValue::int(50)),
        2 => h.set("score", PyValue::int(80)),
        3 => h.set("score", PyValue::Float(25.5)),
        _ => {}
    }
    PyValue::Dict(h.0)
}

/// The generator's `draw_event`. Python evaluates an assignment's value
/// before its subscript, and a comprehension's `range` before its items.
fn draw_event(d: &mut Draw, miss: bool) -> PyValue {
    if d.pick(25) == 0 {
        return [
            PyValue::None,
            PyValue::str("s"),
            PyValue::int(3),
            PyValue::List(vec![PyValue::int(1)]),
        ][d.pick(4)]
        .clone();
    }
    let kind = if miss && d.pick(2) != 0 {
        "search_miss"
    } else {
        D_KINDS[d.pick(D_KINDS.len())]
    };
    let mut ev = Ev(Vec::new());
    ev.set("kind", PyValue::str(kind));
    let s = d.pick(D_STAMPS.len() + 1);
    if s < D_STAMPS.len() {
        ev.set("ts", PyValue::str(D_STAMPS[s]));
    }
    match kind {
        "search" | "list" => {
            let v = ids(d, 4);
            ev.set("returned", v);
        }
        "show" => ev.set("id", PyValue::str(D_IDS[d.pick(5)])),
        "use" => {
            let outcome = if d.pick(4) != 0 { "applied" } else { "ignored" };
            ev.set("outcome", PyValue::str(outcome));
            match d.pick(3) {
                0 => ev.set("auto", PyValue::Bool(true)),
                1 => ev.set("attribution", PyValue::str("hook")),
                _ => {}
            }
            if d.pick(3) == 0 {
                ev.set("triggered_from", PyValue::str("stop_hook"));
            }
            let v = ids(d, 4);
            ev.set("ids", v);
            if d.pick(2) != 0 {
                let count = d.pick(4);
                let items = (0..count)
                    .map(|_| {
                        [PyValue::str(""), PyValue::str("x"), PyValue::None][d.pick(3)].clone()
                    })
                    .collect();
                ev.set("claim_excerpts", PyValue::List(items));
            }
        }
        "turn_audited" => {
            if d.pick(5) == 0 {
                ev.set("repeat", PyValue::Bool(true));
            }
            if d.pick(3) == 0 {
                ev.set("verdict", PyValue::str("no_signal"));
            }
            if d.pick(2) == 0 {
                ev.set("triggered_from", PyValue::str("stop_hook"));
            }
            if d.pick(2) != 0 {
                ev.set("client_model", PyValue::str(["m1", "m2"][d.pick(2)]));
            }
        }
        "search_miss" => {
            if d.pick(4) != 0 {
                ev.set("session_id", PyValue::str("s1"));
            }
            match d.pick(4) {
                0 => ev.set("top_hit_ids", PyValue::List(vec![PyValue::str("a")])),
                1 | 2 => {
                    let count = d.pick(4);
                    let hits = (0..count).map(|_| hit(d)).collect();
                    ev.set("top_hits", PyValue::List(hits));
                }
                _ => ev.set("top_hits", PyValue::str("junk")),
            }
            ev.set("event_id", PyValue::str(D_ACKS[d.pick(4)]));
            ev.set("recent_retrieval_count", d_recent(d.pick(6)));
            if d.pick(2) != 0 {
                ev.set(
                    "threshold_rule",
                    PyValue::str(["v1_top1_high", "r2"][d.pick(2)]),
                );
            }
        }
        "silent_miss_cutoff" => {
            ev.set("cutoff_ts", PyValue::str(D_STAMPS[d.pick(D_STAMPS.len())]));
        }
        "miss_ack" => ev.set("event_id", PyValue::str(D_ACKS[d.pick(4)])),
        "review_issued" => ev.set("review_id", PyValue::str(["r1", "r2"][d.pick(2)])),
        "write" => {
            ev.set("review_id", PyValue::str(["r1", "r2"][d.pick(2)]));
            ev.set("status", PyValue::str("committed"));
        }
        "session_brief" => {
            ev.set("session", PyValue::str("c1"));
            let v = ids(d, 3);
            ev.set("ids", v);
        }
        "prompt_recall" => {
            ev.set("session", PyValue::str("c1"));
            let v = ids(d, 3);
            ev.set("shown_ids", v);
            ev.set("rule", PyValue::str(["rs-v9", "rs-v4"][d.pick(2)]));
        }
        _ => {}
    }
    PyValue::Dict(ev.0)
}

fn draw_events(d: &mut Draw, miss: bool) -> Vec<PyValue> {
    let count = d.pick(20);
    (0..count).map(|_| draw_event(d, miss)).collect()
}

/// The generator's `draw_eval`.
fn draw_eval(d: &mut Draw) -> Case {
    let events = draw_events(d, false);
    let now = dt(D_NOWS[d.pick(D_NOWS.len())]);
    let since = d_bound(d.pick(6));
    let until = d_bound(d.pick(6));
    let scope = D_SCOPES[d.pick(D_SCOPES.len())].map(cps);
    let floor = D_MINS[d.pick(D_MINS.len())];
    let limit = D_LIMITS[d.pick(D_LIMITS.len())];
    let tomb = d_tomb(d.pick(4));
    let ratio = D_RATIOS[d.pick(D_RATIOS.len())].parse().expect("a float");
    Case {
        sweep: false,
        events,
        now,
        since,
        until,
        scope,
        floor,
        limit,
        tomb,
        ratio,
        mems: None,
        rules: None,
    }
}

fn d_rules(i: usize) -> Option<Vec<(PyStr, ThresholdRule)>> {
    let named = |pairs: &[(&str, &str)]| {
        Some(
            pairs
                .iter()
                .map(|(n, r)| (cps(n), rule(r)))
                .collect::<Vec<_>>(),
        )
    };
    match i {
        0 | 1 => None,
        2 => Some(Vec::new()),
        3 => named(&[
            ("v2", "v2_top1_high_score_50"),
            ("v1_top1_high", "v1_top1_high"),
        ]),
        4 => named(&[
            ("w1", "w1_top1_v2_high"),
            ("w2", "w2_top1_v2_high_from_medium"),
        ]),
        _ => named(&[
            ("z", "v1_top1_high"),
            ("a", "v3_top1_high_dominant"),
            ("v1_top1_high", "v4_top1_high_strict_combined"),
        ]),
    }
}

/// The generator's `draw_sweep`.
fn draw_sweep(d: &mut Draw) -> Case {
    let events = draw_events(d, true);
    let now = dt(D_NOWS[d.pick(D_NOWS.len())]);
    let since = [
        None,
        None,
        Some(0),
        Some(5 * DAY),
        Some(12 * DAY),
        Some(-DAY),
    ][d.pick(6)];
    let rules = d_rules(d.pick(6));
    Case {
        sweep: true,
        events,
        now,
        since: since.map(Bound::Span),
        until: None,
        scope: None,
        floor: 0,
        limit: 0,
        tomb: None,
        ratio: 0.0,
        mems: None,
        rules,
    }
}

fn draws(which: &str, sweep: bool) {
    let lines = common::jsonl(NAME);
    let header = &lines[0];
    let row = lines.last().expect("the draws");
    assert_eq!(row["k"], "draws");
    let table = header["memories"].as_array().expect("memories");
    let spec = &row[which];
    let count = spec[1].as_u64().expect("count") as usize;
    assert!(count > 0);
    let mut d = Draw(spec[0].as_u64().expect("seed"));
    let mut digest = Sha256::new();
    let mut drawn = 0;
    for _ in 0..count {
        let case = if sweep {
            draw_sweep(&mut d)
        } else {
            draw_eval(&mut d)
        };
        let line = match answer(&case, table) {
            Ok(text) => text,
            Err(class) => format!("{{\"x\": \"{class}\"}}"),
        };
        digest.update(line.as_bytes());
        digest.update(b"\n");
        drawn += 1;
    }
    common::assert_count(&format!("{NAME} {which} draws"), drawn, count);
    assert_eq!(
        common::hex(&digest.finalize()),
        spec[2].as_str().expect("sha256"),
        "{which} draws digest"
    );
}

#[test]
fn eval_draws() {
    draws("eval", false);
}

#[test]
fn sweep_draws() {
    draws("sweep", true);
}
