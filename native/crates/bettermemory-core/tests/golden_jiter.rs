//! Every input of `jiter.jsonl`: what pydantic-core 2.50.1's `from_json`
//! returned for it, value for value and type for type (a float by its
//! bits), or the `ValueError` it raised with its message, against
//! `jiter::from_json`.

mod common;

use bettermemory_core::float_repr;
use bettermemory_core::jiter;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode;
use common::parity::Ledger;
use common::{jsonl, unhex};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// `_common.neutral` of the values `from_json` returns.
fn to_neutral(v: &PyValue) -> Value {
    match v {
        PyValue::None => json!({"t": "null"}),
        PyValue::Bool(b) => json!({"t": "bool", "v": b}),
        PyValue::Int(t) => json!({"t": "int", "v": t}),
        PyValue::Float(f) => json!({
            "t": "float",
            "bits": format!("{:016x}", f.to_bits()),
            "repr": float_repr::repr(*f),
        }),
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
        other => panic!("from_json returns no {other:?}"),
    }
}

fn depth(value: &Value) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(value, 1)];
    while let Some((item, d)) = stack.pop() {
        deepest = deepest.max(d);
        match item {
            Value::Object(map) => stack.extend(map.values().map(|v| (v, d + 1))),
            Value::Array(items) => stack.extend(items.iter().map(|v| (v, d + 1))),
            _ => {}
        }
    }
    deepest
}

#[test]
fn jiter_every_input() {
    let lines = jsonl("jiter.jsonl");
    let header = &lines[0];
    assert_eq!(header["fixture"], "jiter");
    let records = &lines[1..];
    assert_eq!(header["inputs"].as_u64(), Some(records.len() as u64));
    let ledger = Ledger::new("golden_jiter", "jiter.jsonl");
    let mut failures = Vec::new();
    for (i, record) in records.iter().enumerate() {
        let data = match record["doc"].as_str() {
            Some(doc) => doc.as_bytes().to_vec(),
            None => unhex(record["doc_hex"].as_str().expect("an input")),
        };
        let got = match jiter::from_json(&data) {
            Ok(value) => {
                let shown = to_neutral(&value);
                // serde_json writes a Value with sorted keys, compact,
                // ASCII-safe here, as the generator's `dumps_line` does.
                if depth(&shown) > 100 {
                    let text = serde_json::to_string(&shown).expect("JSON");
                    let sha: String = Sha256::digest(text.as_bytes())
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    json!({ "ok_sha256": sha })
                } else {
                    json!({ "ok": shown })
                }
            }
            Err(msg) => json!({
                "err": "ValueError",
                "msg": unicode::to_string(&msg).expect("a message is text"),
            }),
        };
        let mut want = record.clone();
        let fields = want.as_object_mut().expect("an object");
        fields.remove("doc");
        fields.remove("doc_hex");
        if got != want {
            let shown: String = String::from_utf8_lossy(&data).chars().take(120).collect();
            failures.push(format!("#{i} {shown:?}: native {got} reference {want}"));
        }
    }
    ledger.settle(records.len(), &failures);
}
