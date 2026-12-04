//! Every row of `health_model_report.jsonl` against unit health_model-3:
//! `Recommendation`, `ProvenanceRow`, `ProvenanceDebt` and `HealthReport`
//! with their `to_dict`, the caps and `RECOMMENDATION_KINDS`; and the sweep
//! of drawn reports by count and digest, drawn here by the generator's rule
//! (`draw_report` over the pools of units 1 and 2, in
//! `common::health_report`, which `golden_health_recommend.rs` shares). The
//! readers and draws of units 1 and 2 are those of
//! `golden_health_model_debt.rs`.

mod common;

use bettermemory_core::float_repr;
use bettermemory_core::health_model::{self as hm, HealthModelError};
use bettermemory_core::json::{self, DumpOptions};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode;
use common::health_report::{draw_report, pdebt_of, prow_of, rec_of, report_of, texts, Draw};
use common::{assert_count, jsonl};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const NAME: &str = "health_model_report.jsonl";

/// `_common.neutral` of a value `to_dict` answers.
fn to_neutral(v: &PyValue) -> Value {
    match v {
        PyValue::None => json!({"t": "null"}),
        PyValue::Bool(b) => json!({"t": "bool", "v": b}),
        PyValue::Int(t) => json!({"t": "int", "v": t}),
        PyValue::Float(f) => float_neutral(*f),
        PyValue::Str(s) => match unicode::to_string(s) {
            Some(text) => json!({"t": "str", "v": text}),
            None => json!({"t": "str", "v_cps": s}),
        },
        PyValue::List(items) => {
            json!({"t": "list", "v": items.iter().map(to_neutral).collect::<Vec<_>>()})
        }
        PyValue::Dict(items) => json!({"t": "dict", "v": items
            .iter()
            .map(|(k, v)| json!([to_neutral(k), to_neutral(v)]))
            .collect::<Vec<_>>()}),
        other => panic!("no answer holds {other:?}"),
    }
}

fn float_neutral(f: f64) -> Value {
    json!({"t": "float", "bits": format!("{:016x}", f.to_bits()), "repr": float_repr::repr(f)})
}

fn err(e: HealthModelError) -> Value {
    json!({"x": e.name()})
}

fn answer(a: Result<PyValue, HealthModelError>) -> Value {
    a.map_or_else(err, |v| to_neutral(&v))
}

fn ascii(text: &[u32]) -> String {
    text.iter()
        .map(|&c| char::from_u32(c).filter(char::is_ascii).expect("ASCII"))
        .collect()
}

fn digest(lines: &[String]) -> String {
    let h = Sha256::digest(lines.join("\n").as_bytes());
    h.iter().map(|b| format!("{b:02x}")).collect()
}

fn report_sweep(seed: u64, count: usize) -> (String, usize) {
    let t = texts();
    let mut d = Draw(seed);
    let mut lines = Vec::with_capacity(count);
    let mut raised = 0;
    for i in 0..count {
        lines.push(match draw_report(&mut d, i, &t).to_dict() {
            Ok(v) => ascii(&json::dumps(&v, DumpOptions::DEFAULT).expect("dumps")),
            Err(e) => {
                raised += 1;
                e.name().to_owned()
            }
        });
    }
    (digest(&lines), raised)
}

#[test]
fn health_model_report_every_row() {
    let lines = jsonl(NAME);
    let header = &lines[0];
    let count = header["count"].as_u64().expect("count") as usize;
    assert_eq!(lines.len(), count + 2, "{NAME}: header, rows, the sweep");
    let caps = &header["caps"];
    assert_eq!(
        caps["recommendation_row"],
        json!(hm::RECOMMENDATION_ROW_CAP)
    );
    assert_eq!(
        caps["recommendation_size_floor"],
        json!(hm::RECOMMENDATION_SIZE_FLOOR)
    );
    assert_eq!(caps["provenance_row"], json!(hm::PROVENANCE_ROW_CAP));
    assert_eq!(header["kinds"], json!(hm::RECOMMENDATION_KINDS));
    let mut failures = Vec::new();
    let mut checked = 0;
    let mut raised = 0;
    for (n, row) in lines[1..=count].iter().enumerate() {
        let i = &row["in"];
        let got = match row["k"].as_str().expect("kind") {
            "rec" => to_neutral(&rec_of(i).to_dict()),
            "prow" => to_neutral(&prow_of(i).to_dict()),
            "pdebt" => to_neutral(&pdebt_of(i).to_dict()),
            "report" => answer(report_of(i).to_dict()),
            other => panic!("unknown kind {other}"),
        };
        if row["d"].get("x").is_some() {
            raised += 1;
        }
        if got != row["d"] {
            failures.push(format!("row {n}: {row}\n got {got}"));
        }
        checked += 1;
    }
    assert!(
        failures.is_empty(),
        "{} rows differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(raised > 0, "the file pins the raising rows");
    assert_count(NAME, checked, count);
}

#[test]
fn health_model_report_sweep() {
    let lines = jsonl(NAME);
    let count = lines[0]["count"].as_u64().expect("count") as usize;
    let s = &lines[count + 1];
    assert_eq!(s["k"], "report");
    let n = s["count"].as_u64().expect("count") as usize;
    assert!(n > 0, "an empty sweep");
    let (got, raised) = report_sweep(s["seed"].as_u64().expect("seed"), n);
    assert!(raised > 0 && raised < n, "the sweep raises on some reports");
    assert_eq!(got, s["sha256"].as_str().expect("sha256"), "sweep {s}");
}
