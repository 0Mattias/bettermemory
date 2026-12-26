//! Every call of `store_bind_reads.jsonl` against `store_bind::StoreReads`
//! as `ObjectionStore` and as `ShowStore`, and against
//! `store::index_reads::links_for_many` as it stores the rows: each case's
//! store built from the header's tables (its `sql` run on a fresh copy),
//! its calls made on one binding, each answer or raise compared.

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::handlers::show::ShowStore;
use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::response_objections::{
    AdmissionError, Admit, Edge, LinkMap, ObjectionStore, ReadError as Family,
};
use bettermemory_core::response_trust::Row;
use bettermemory_core::store::index_reads::{links_for_many, RawLink};
use bettermemory_core::store::SqlValue;
use bettermemory_core::store_bind::{BindError, StoreReads};
use bettermemory_core::unicode;
use bettermemory_core::use_reads::UseReads;
use common::jsonl;
use common::parity::Ledger;
use common::store_record_reads::store;
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn text(t: &[u32]) -> String {
    unicode::to_string(t).expect("a text")
}

/// An argument: a string, or `{"cps": [...]}`.
fn arg(v: &Value) -> PyStr {
    match v {
        Value::String(s) => unicode::cps(s),
        Value::Object(o) => o["cps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_u64().unwrap() as u32)
            .collect(),
        other => panic!("no argument {other}"),
    }
}

fn args(v: &Value) -> Vec<PyStr> {
    v.as_array().unwrap().iter().map(arg).collect()
}

/// `["L0999" .. "L0000", "L0000" .. "L0009", "absent"]`
/// (`gen_store_bind_reads.sweep_ids`).
fn sweep_ids() -> Vec<PyStr> {
    let mut ids: Vec<String> = (0..1000).rev().map(|k| format!("L{k:04}")).collect();
    ids.extend((0..10).map(|k| format!("L{k:04}")));
    ids.push("absent".into());
    ids.iter().map(|s| unicode::cps(s)).collect()
}

fn family(f: &Family) -> Value {
    match f {
        Family::MemoryNotFound => json!("MemoryNotFound"),
        Family::Tombstoned => json!("Tombstoned"),
        Family::Os => json!("Os"),
        Family::Sqlite => json!("Sqlite"),
        Family::Other(c) => json!(["Other", c]),
    }
}

fn raw_cell(v: &SqlValue) -> Value {
    match v {
        SqlValue::Null => Value::Null,
        SqlValue::Text(t) => json!(t),
        SqlValue::Blob(b) => {
            json!({"bytes": b.iter().map(|x| format!("{x:02x}")).collect::<String>()})
        }
        other => panic!("no link value {other:?}"),
    }
}

fn raw_rows(rows: &[RawLink]) -> Value {
    Value::Array(
        rows.iter()
            .map(|(a, b, c)| json!([raw_cell(a), raw_cell(b), raw_cell(c)]))
            .collect(),
    )
}

fn edges(rows: &[Edge]) -> Value {
    Value::Array(
        rows.iter()
            .map(|(k, o, n)| json!([text(k), text(o), n.as_deref().map(text)]))
            .collect(),
    )
}

fn py_cell(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Str(s) => json!(text(s)),
        other => panic!("no link value {other:?}"),
    }
}

/// Whether an expected answer holds a BLOB value.
fn has_bytes(v: &Value) -> bool {
    match v {
        Value::Object(o) => o.contains_key("bytes"),
        Value::Array(a) => a.iter().any(has_bytes),
        _ => false,
    }
}

fn events(rows: Vec<Row>) -> Value {
    let list = PyValue::List(rows.into_iter().map(PyValue::Dict).collect());
    json!(text(&dumps(&list, DumpOptions::DEFAULT).unwrap()))
}

/// `gen_store_bind_reads._sweep_digest`.
fn sweep_digest(map: &LinkMap) -> Value {
    let mut hash = Sha256::new();
    for (id, (outbound, inbound)) in map {
        for (way, rows) in [(">", outbound), ("<", inbound)] {
            for (k, o, n) in rows {
                let note = n.as_deref().map_or("~".to_owned(), text);
                let line = [text(id), way.into(), text(k), text(o), note].join("\t");
                hash.update(format!("{line}\n").as_bytes());
            }
        }
    }
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    json!({"count": map.len(), "sha256": hex})
}

fn objection<T>(r: Result<T, Family>, ok: impl FnOnce(T) -> Value) -> Value {
    match r {
        Ok(v) => json!({ "ok": ok(v) }),
        Err(e) => json!({ "family": family(&e) }),
    }
}

/// Compares one call: pushes a description of each difference.
fn check(
    conn: &Connection,
    reads: &mut StoreReads<'_, '_>,
    call: &[Value],
    want: &Value,
) -> Vec<String> {
    let mut diffs = Vec::new();
    let mut same = |what: &str, got: Value, expected: Value| {
        if got != expected {
            diffs.push(format!("{what}: got {got}, want {expected}"));
        }
    };
    let want_family = || json!({ "family": want["family"] });
    let fn_name = call[0].as_str().unwrap();
    let declining = want.get("ok").is_some_and(has_bytes);
    match fn_name {
        "links_for_many" => {
            let sweep = call[1] == "@sweep";
            let ids = if sweep { sweep_ids() } else { args(&call[1]) };
            if !sweep {
                let raw = links_for_many(conn, &ids).map(|map| {
                    Value::Array(
                        map.iter()
                            .map(|(id, (o, i))| json!([text(id), raw_rows(o), raw_rows(i)]))
                            .collect(),
                    )
                });
                match (&raw, want.get("ok")) {
                    (Ok(got), Some(expected)) => same("raw links", got.clone(), expected.clone()),
                    (r, expected) => same(
                        "raw links outcome",
                        json!(r.is_ok()),
                        json!(expected.is_some()),
                    ),
                }
            }
            let got = objection(reads.links_for_many(&ids), |map| {
                if sweep {
                    sweep_digest(&map)
                } else {
                    Value::Array(
                        map.iter()
                            .map(|(id, (o, i))| json!([text(id), edges(o), edges(i)]))
                            .collect(),
                    )
                }
            });
            if declining {
                same(
                    "declined",
                    got,
                    json!({"family": ["Other", "native:not_ported"]}),
                );
                same(
                    "declined kept",
                    json!(reads.take_declined().is_some()),
                    json!(true),
                );
            } else {
                let expected = match want.get("ok") {
                    Some(ok) => json!({ "ok": ok }),
                    None => want_family(),
                };
                same("links", got, expected);
            }
        }
        "load_one" => {
            let id = arg(&call[1]);
            let got = objection(ObjectionStore::load_one(reads, &id), |m| {
                json!(m.payload_text().unwrap())
            });
            let expected = match want.get("ok") {
                Some(ok) => json!({ "ok": ok }),
                None => want_family(),
            };
            same("objection load", got, expected);
            let shown = match ShowStore::load_one(reads, &id) {
                Ok(m) => json!({"ok": m.payload_text().unwrap()}),
                Err(BindError::Raised { class, text: t }) => {
                    let mut v = json!({ "raised": class });
                    if let Some(t) = t.filter(|_| want.get("text").is_some()) {
                        v["text"] = json!(text(&t));
                    }
                    v
                }
                Err(BindError::NotPorted(what)) => json!({ "declined": what }),
            };
            let mut expected = want.clone();
            if let Some(o) = expected.as_object_mut() {
                o.remove("family");
            }
            same("show load", shown, expected);
        }
        "records_linking_to" => {
            let ids = args(&call[1]);
            let spec = call[2].as_str().map(str::to_owned);
            let mut saw: Vec<Value> = Vec::new();
            let mut admit = |ids: &[PyStr]| -> Result<Vec<PyStr>, AdmissionError> {
                saw.push(json!(ids.iter().map(|i| text(i)).collect::<Vec<_>>()));
                match spec.as_deref() {
                    Some("raise") => Err(AdmissionError("_Refused".into())),
                    Some(drop) => Ok(ids.iter().filter(|i| text(i) != drop).cloned().collect()),
                    None => unreachable!(),
                }
            };
            let filter: Option<Admit<'_>> = if call[2].is_null() {
                None
            } else {
                Some(&mut admit)
            };
            let got = objection(reads.records_linking_to(&ids, filter), |found| {
                json!(found
                    .iter()
                    .map(|m| m.payload_text().unwrap())
                    .collect::<Vec<_>>())
            });
            let expected = match want.get("ok") {
                Some(ok) => json!({ "ok": ok }),
                None => want_family(),
            };
            same("linking", got, expected);
            same("admit saw", json!(saw), want["admit_saw"].clone());
        }
        "scopes_for" => {
            let ids = args(&call[1]);
            let got = objection(reads.scopes_for(&ids), |found| {
                json!(found
                    .iter()
                    .map(|(id, s)| json!([text(id), s.iter().map(|x| text(x)).collect::<Vec<_>>()]))
                    .collect::<Vec<_>>())
            });
            let expected = match want.get("ok") {
                Some(ok) => json!({ "ok": ok }),
                None => want_family(),
            };
            same("scopes", got, expected);
        }
        "negative_uses" | "events_of_kinds" => {
            let at = if fn_name == "negative_uses" { 1 } else { 2 };
            let since = DateTime::from_isoformat(&arg(&call[at])).unwrap();
            let got = if fn_name == "negative_uses" {
                objection(reads.negative_uses(&since), events)
            } else {
                let kinds: Vec<String> = args(&call[1]).iter().map(|k| text(k)).collect();
                let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
                let naming = (!call[3].is_null()).then(|| args(&call[3]));
                objection(
                    reads.events_of_kinds(&kinds, &since, naming.as_deref()),
                    events,
                )
            };
            let expected = match want.get("ok") {
                Some(ok) => json!({ "ok": ok }),
                None => want_family(),
            };
            same(fn_name, got, expected);
        }
        "links_with_status" => {
            let id = call[1].as_str().unwrap();
            let got = match reads.links_with_status(id) {
                Ok(found) => {
                    let inbound: Vec<Value> = found
                        .inbound
                        .iter()
                        .map(|(k, s, n)| json!([py_cell(k), py_cell(s), py_cell(n)]))
                        .collect();
                    json!({"ok": [inbound, found.trust.is_some()]})
                }
                Err(BindError::Raised { class, .. }) => json!({ "raised": class }),
                Err(BindError::NotPorted(_)) => json!({"declined": true}),
            };
            let expected = match want.get("ok") {
                Some(ok) if has_bytes(&ok[1]) => json!({"declined": true}),
                Some(ok) => json!({"ok": [ok[1], !ok[2].is_null()]}),
                None => json!({ "raised": want["raised"] }),
            };
            same("links_with_status", got, expected);
        }
        "can_verify" => same("can_verify", json!(reads.can_verify()), want["ok"].clone()),
        other => panic!("no call {other}"),
    }
    diffs
}

#[test]
fn every_bound_read_answers_as_the_reference() {
    let name = "store_bind_reads.jsonl";
    let lines = jsonl(name);
    let header = &lines[0];
    let cases = &lines[1..];
    assert_eq!(header["cases"].as_u64().unwrap() as usize, cases.len());
    let ledger = Ledger::new("golden_store_bind_reads", name);
    let mut failures = Vec::new();
    let mut total = 0;
    let local = |_: &DateTime| -> Option<i32> { panic!("every since is aware") };
    for case in cases {
        let conn = store(header, "main");
        for sql in case
            .get("sql")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            conn.execute_batch(sql.as_str().unwrap()).unwrap();
        }
        let mut uses = UseReads::new();
        let mut reads = StoreReads::new(&conn, false, &mut uses, None, &local);
        let calls = case["calls"].as_array().unwrap();
        let outs = case["out"].as_array().unwrap();
        assert_eq!(calls.len(), outs.len());
        for (i, (call, want)) in calls.iter().zip(outs).enumerate() {
            total += 1;
            let label = format!("{} call {i} {}", case["case"], call[0]);
            let diffs = check(&conn, &mut reads, call.as_array().unwrap(), want);
            if !diffs.is_empty() {
                failures.push(format!("{label}: {}", diffs.join("; ")));
            }
        }
    }
    assert!(total > 0);
    ledger.settle(total, &failures);
}
