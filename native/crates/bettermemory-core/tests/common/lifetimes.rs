//! The record a row of `lifetimes.jsonl` or `rules.jsonl` spells.

use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::records::Memory;
use bettermemory_core::unicode::cps;
use serde_json::Value;

pub fn at(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).expect("a datetime")
}

/// The memory of `gen_lifetimes.py`'s `_record`; a field that is null or
/// absent is not set.
pub fn memory(m: &Value) -> Memory {
    let s = PyValue::str;
    let text = |key: &str| m[key].as_str();
    let updated = text("u").expect("u");
    let scopes = m["s"].as_array().expect("s").iter();
    let mut row = vec![
        (s("id"), s("01ARZ3NDEKTSV4RRFFQ69G5FAV")),
        (s("created"), s(updated)),
        (s("updated"), s(updated)),
        (
            s("scopes"),
            PyValue::List(scopes.map(|v| s(v.as_str().expect("a scope"))).collect()),
        ),
        (s("confidence"), s("medium")),
        (s("source"), s(text("src").expect("src"))),
        (s("body"), s(text("b").expect("b"))),
    ];
    for (key, field) in [
        ("c", "category"),
        ("v", "last_verified_at"),
        ("re", "last_corroborated"),
    ] {
        if let Some(value) = text(key) {
            row.push((s(field), s(value)));
        }
    }
    Memory::from_payload(&PyValue::Dict(row)).expect("a memory")
}
