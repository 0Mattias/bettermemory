//! Every case of `response_counts.jsonl` (not gated) against
//! `response_counts`: the two appliers, `stamp_hit_drift`, and
//! `attach_commit_drift_counts` over the scripted legs of
//! `response_counts_double`, rows compared whole with their key order
//! (`tests/contract/gen_response_counts.py`). The file writes a row after
//! a call as its changes over the row before, and a long text as an index
//! into the header's `texts`; both are expanded here before the compare.

mod common;
mod response_counts_double;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::commit_legs::{CommitLegUnchecked, Leg};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::origin_history::HistoryUnread;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::records::summaries::MemoryHit;
use bettermemory_core::records::Confidence;
use bettermemory_core::response_counts::{
    apply_commit_drift_unchecked, apply_commit_drift_unread, attach_commit_drift_counts,
    stamp_hit_drift, CountError,
};
use bettermemory_core::response_trust::Row;
use bettermemory_core::unicode;
use bettermemory_core::verdict::Resolved;
use bettermemory_core::verify::status::ResolvedCommitDrift;
use common::parity::Ledger;
use response_counts_double::{open, record, Log, Script};
use serde_json::{json, Map, Value};

const FILE: &str = "response_counts.jsonl";

/// A value in the file's form: `{"d": pairs}` a dict in its order.
fn py(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) if n.is_f64() => PyValue::Float(n.as_f64().unwrap()),
        Value::Number(n) => PyValue::int_from_decimal(&n.to_string()).unwrap(),
        Value::String(s) => PyValue::str(s),
        Value::Array(a) => PyValue::List(a.iter().map(py).collect()),
        Value::Object(m) => {
            let pairs = m["d"].as_array().expect("a dict's pairs");
            PyValue::Dict(pairs.iter().map(|p| (py(&p[0]), py(&p[1]))).collect())
        }
    }
}

fn js(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(t) => serde_json::from_str(t).unwrap(),
        PyValue::Float(f) => json!(f),
        PyValue::Str(s) => json!(unicode::to_string(s).unwrap()),
        PyValue::List(a) | PyValue::Tuple(a) => Value::Array(a.iter().map(js).collect()),
        PyValue::Dict(d) => {
            json!({"d": d.iter().map(|(k, v)| json!([js(k), js(v)])).collect::<Vec<_>>()})
        }
        other => panic!("unexpected {other:?}"),
    }
}

fn row(v: &Value) -> Row {
    match &py(v) {
        PyValue::Dict(d) => d.clone(),
        other => panic!("a row, got {other:?}"),
    }
}

fn row_js(r: &Row) -> Value {
    js(&PyValue::Dict(r.clone()))
}

fn strs(v: &Value) -> Vec<Vec<u32>> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|s| unicode::cps(s.as_str().unwrap()))
                .collect()
        })
        .unwrap_or_default()
}

fn hit(v: &Value) -> MemoryHit {
    let now = DateTime::from_isoformat(&unicode::cps("2026-01-01T00:00:00+00:00")).unwrap();
    let mut h = MemoryHit::new(
        unicode::cps(v["id"].as_str().unwrap()),
        vec![],
        Confidence::High,
        unicode::cps("s"),
        1.0,
        now,
        now,
    );
    h.last_verified_at = v["v"]
        .as_str()
        .map(|s| DateTime::from_isoformat(&unicode::cps(s)).unwrap());
    h.path_drift_claim_anchored_missing_paths = strs(&v["a"]);
    h.path_drift_missing_paths = strs(&v["m"]);
    h.path_drift_present_but_attested_absent = strs(&v["p"]);
    h
}

fn leg(v: &Value) -> Leg {
    if v.is_null() {
        return Resolved::None;
    }
    if let Some(why) = v.get("u") {
        return Resolved::Unread(HistoryUnread::from_value(why.as_str().unwrap()).unwrap());
    }
    if let Some(why) = v.get("c") {
        return Resolved::Unchecked(CommitLegUnchecked::new(why.as_str().unwrap()));
    }
    let r = &v["r"];
    Resolved::Drift(ResolvedCommitDrift {
        count: r[0].as_i64().unwrap(),
        claims_checked: r[1].as_i64().unwrap(),
        claims_drifted: strs(&r[2]),
        basis: r[3].as_str().unwrap().to_owned(),
    })
}

fn mutated(mut r: Row, f: impl FnOnce(&mut Row) -> Result<(), String>) -> Value {
    let mut out = Map::new();
    if let Err(class) = f(&mut r) {
        out.insert("raised".into(), json!(class));
    }
    out.insert("row".into(), row_js(&r));
    Value::Object(out)
}

/// The rows of an `at` case by their changes.
fn at_rows(specs: &Value) -> Vec<Row> {
    let specs = specs.as_array().unwrap();
    specs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let mut r: Row = vec![
                (PyValue::str("id"), PyValue::str(&format!("r{i}"))),
                (
                    PyValue::str("staleness_verdict"),
                    s.get("verdict").map_or(PyValue::str("fresh"), py),
                ),
                (
                    PyValue::str("verification"),
                    PyValue::Dict(vec![(
                        PyValue::str("status"),
                        s.get("status").map_or(PyValue::str("fresh"), py),
                    )]),
                ),
            ];
            if let Some(t) = s.get("trust_unavailable") {
                r.push((PyValue::str("trust_unavailable"), py(t)));
            }
            r
        })
        .collect()
}

/// `v` with each `{"x": i}` the header's `texts[i]`.
fn expand(v: &Value, texts: &[Value]) -> Value {
    match v {
        Value::Object(m) if m.contains_key("x") => texts[m["x"].as_u64().unwrap() as usize].clone(),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| (k.clone(), expand(x, texts)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|x| expand(x, texts)).collect()),
        other => other.clone(),
    }
}

/// `node[path...] = value` over the pair form: a key held keeps its place,
/// a new one is appended.
fn set_path(node: &mut Value, path: &[Value], value: Value) {
    let (key, rest) = path.split_first().expect("a path");
    let pairs = node["d"].as_array_mut().expect("a dict's pairs");
    match pairs.iter_mut().find(|p| p[0] == *key) {
        Some(p) if rest.is_empty() => p[1] = value,
        Some(p) => set_path(&mut p[1], rest, value),
        None => {
            assert!(rest.is_empty(), "a path through a missing key: {path:?}");
            pairs.push(json!([key, value]));
        }
    }
}

/// The row the file's changes make of `before`.
fn changed(before: &Value, changes: &Value) -> Value {
    let mut row = before.clone();
    for c in changes.as_array().expect("a list of changes") {
        set_path(&mut row, c[0].as_array().expect("a path"), c[1].clone());
    }
    row
}

/// The answer the file pins, with every row whole.
fn expected(case: &Value, base: &Value) -> Value {
    let (a, o) = (&case["a"], &case["o"]);
    let mut whole = o.clone();
    match case["f"].as_str().unwrap() {
        "un" => whole = changed(&a["row"], o),
        "uc" | "st" => whole["row"] = changed(&a["row"], &o["row"]),
        "at" => {
            let specs = a.get("rows").unwrap_or(&base["rows"]);
            let rows = at_rows(specs);
            let out = o["out"].as_array().unwrap();
            assert_eq!(rows.len(), out.len());
            whole["out"] = rows
                .iter()
                .zip(out)
                .map(|(r, c)| changed(&row_js(r), c))
                .collect();
        }
        other => panic!("unknown case {other}"),
    }
    whole
}

fn attach(base: &Value, changes: &Value) -> Value {
    let mut a = base.as_object().unwrap().clone();
    for (k, v) in changes.as_object().unwrap() {
        a.insert(k.clone(), v.clone());
    }
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut script = Script::new(&log);
    script.active = a["active"].as_bool().unwrap();
    script.fail = a["fail"].as_str().map(str::to_owned);
    for (t, root) in a["roots"].as_object().unwrap() {
        if let Some(root) = root.as_str() {
            script.roots.insert(t.clone(), root.to_owned());
        }
    }
    for (t, l) in a["legs"].as_object().unwrap() {
        script.legs.insert(t.clone(), leg(l));
    }
    if let Some(r) = a["resume"].as_array() {
        script.resume(r[0].as_str().unwrap(), r[1].as_bool().unwrap());
    }
    let mut rows = at_rows(&a["rows"]);
    let hits: Vec<MemoryHit> = a["hits"].as_array().unwrap().iter().map(hit).collect();
    let mems: Vec<_> = a["mems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| record(m["id"].as_str().unwrap(), m["t"].as_str().unwrap()))
        .collect();
    let got = attach_commit_drift_counts(&mut rows, &hits, &mems, || open(script));
    let mut out = Map::new();
    match got {
        Ok(()) => {}
        Err(CountError::Legs(_)) => {
            out.insert("raised".into(), json!("RuntimeError"));
        }
        Err(CountError::Row(r)) => {
            out.insert("raised".into(), json!(format!("{r:?}")));
        }
    }
    out.insert(
        "out".into(),
        Value::Array(rows.iter().map(row_js).collect()),
    );
    out.insert("log".into(), Value::Array(log.borrow().clone()));
    Value::Object(out)
}

fn answer(case: &Value, base: &Value) -> Value {
    let a = &case["a"];
    match case["f"].as_str().unwrap() {
        "un" => {
            let mut r = row(&a["row"]);
            let why = HistoryUnread::from_value(a["why"].as_str().unwrap()).unwrap();
            apply_commit_drift_unread(&mut r, why);
            row_js(&r)
        }
        "uc" => {
            let why = CommitLegUnchecked::new(a["why"].as_str().unwrap());
            mutated(row(&a["row"]), |r| {
                apply_commit_drift_unchecked(r, &why).map_err(|e| format!("{e:?}"))
            })
        }
        "st" => {
            let (h, l) = (hit(&a["hit"]), leg(&a["leg"]));
            mutated(row(&a["row"]), |r| {
                stamp_hit_drift(r, &h, &l).map_err(|e| format!("{e:?}"))
            })
        }
        "at" => attach(base, a),
        other => panic!("unknown case {other}"),
    }
}

#[test]
fn response_counts_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    let cases = &lines[1..];
    assert_eq!(header["count"].as_u64().unwrap() as usize, cases.len());
    let base = &header["at_base"];
    let texts = header["texts"].as_array().unwrap();
    assert!(!texts.is_empty(), "the recommendations are pinned");
    let mut ledger = Ledger::new("golden_response_counts", FILE);
    let mut kinds = [0usize; 4];
    for (i, case) in cases.iter().enumerate() {
        let f = case["f"].as_str().unwrap();
        kinds[["un", "uc", "st", "at"]
            .iter()
            .position(|k| *k == f)
            .unwrap()] += 1;
        ledger.case(format!("#{i} {f}"), || {
            let case = &expand(case, texts);
            assert_eq!(
                answer(case, base),
                expected(case, base),
                "case #{i} {}",
                case["a"]
            );
        });
    }
    assert!(
        kinds.iter().all(|&n| n > 0),
        "every kind checked: {kinds:?}"
    );
    ledger.finish(cases.len());
}
