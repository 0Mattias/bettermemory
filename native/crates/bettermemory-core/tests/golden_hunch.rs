//! Every case of `hunch.jsonl` against the native build: the header's
//! `models.Category` values and `models.HUNCH_FADE_DAYS`,
//! `models.hunch_faded` (`search::outer::hunch_faded`) and
//! `ResponseBuilder.render_hit` over a row that carries a category
//! (`tests/contract/gen_hunch.py`).

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::records::{Category, Memory};
use bettermemory_core::response_render::render_hit;
use bettermemory_core::search::outer::{hunch_faded, HUNCH_FADE_DAYS};
use bettermemory_core::unicode;
use common::jsonl;
use common::parity::Ledger;
use serde_json::{json, Value};

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

/// A row's value as the reference holds it: `str`, `None`, `bool` or
/// `int`, the kinds the file's rows hold.
fn value(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => PyValue::Int(n.to_string()),
        Value::String(t) => s(t),
        other => panic!("a value of another kind: {other}"),
    }
}

/// [`value`]'s inverse, for a hit's pairs.
fn back(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(n) => json!(n.parse::<i64>().expect("an int")),
        PyValue::Str(t) => json!(unicode::to_string(t).expect("text")),
        other => panic!("a value of another kind: {other:?}"),
    }
}

/// A record of `category` (null: none) created and last changed at
/// `updated`.
fn memory(category: &Value, updated: &str) -> Memory {
    let mut m = vec![
        (s("id"), s("01ARZ3NDEKTSV4RRFFQ69G5FAV")),
        (s("created"), s(updated)),
        (s("updated"), s(updated)),
        (s("scopes"), PyValue::List(vec![s("global")])),
        (s("confidence"), s("medium")),
        (s("source"), s("explicit-statement")),
        (s("body"), s("b")),
    ];
    if let Some(c) = category.as_str() {
        m.push((s("category"), s(c)));
    }
    Memory::from_payload(&PyValue::Dict(m)).expect("a memory")
}

fn answer(case: &Value) -> Value {
    match case["k"].as_str().expect("k") {
        "faded" => {
            let record = memory(&case["c"], case["u"].as_str().expect("u"));
            let now = DateTime::from_isoformat(&unicode::cps(case["n"].as_str().expect("n")))
                .expect("a datetime");
            match hunch_faded(&record, &now) {
                Ok(faded) => json!(faded),
                Err(e) => json!({"e": e.name()}),
            }
        }
        "hit" => {
            let row: Vec<(PyValue, PyValue)> = case["a"]
                .as_object()
                .expect("a")
                .iter()
                .map(|(k, v)| (s(k), value(v)))
                .collect();
            let out = render_hit(&row).expect("a hit");
            Value::Array(out.iter().map(|(k, v)| json!([back(k), back(v)])).collect())
        }
        other => panic!("unknown kind {other}"),
    }
}

#[test]
fn hunch_every_case() {
    let name = "hunch.jsonl";
    let lines = jsonl(name);
    let header = &lines[0];
    let categories: Vec<&str> = Category::MEMBERS.iter().map(|(v, _)| *v).collect();
    assert_eq!(header["categories"], json!(categories));
    assert_eq!(
        header["days"].as_i64().map(i128::from),
        Some(HUNCH_FADE_DAYS)
    );
    let in_file = header["cases"].as_u64().expect("cases") as usize;
    assert_eq!(in_file, lines.len() - 1);
    let mut ledger = Ledger::new("hunch_every_case", name);
    for (i, case) in lines[1..].iter().enumerate() {
        ledger.case(format!("case {i} ({})", case["k"]), || {
            let mut got = case.clone();
            got["r"] = answer(case);
            assert_eq!(got, *case, "{name} case {i}");
        });
    }
    ledger.finish(in_file);
}
