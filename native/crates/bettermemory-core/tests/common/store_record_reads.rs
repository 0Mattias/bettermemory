//! The stores and calls of `store_record_reads.jsonl`: the header's tables
//! replayed into an in-memory SQLite file holding the reference's schema
//! (with the membership tables and the digest's, or without the
//! membership tables for `bare`), the bulk store of `store_reads_seams`
//! with its `standing` and `homes` rows by `gen_store_record_reads`' rule,
//! and each case's call answered as the generator spells it.

use bettermemory_core::digest_reads::{MarkError, MarkSource};
use bettermemory_core::float_repr;
use bettermemory_core::json::{dumps, utf8_text, DumpOptions};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Memory, RecordError, Tombstone};
use bettermemory_core::store::admission::reference_schema_json;
use bettermemory_core::store::digest::DIGEST_SCHEMA;
use bettermemory_core::store::record_reads::{self as rr, CandidateError, ReadError};
use bettermemory_core::store::tombstone_reads as tr;
use bettermemory_core::unicode;
use rusqlite::types::Value as Sql;
use rusqlite::Connection;
use serde_json::{json, Value};

use super::store_reads::{bulk as seams_bulk, digest, ulid};

pub const STAMP: &str = "2001-02-03T04:05:06.000000Z";

fn schema(i: usize) -> String {
    let v: Value = serde_json::from_str(reference_schema_json()).unwrap();
    v["texts"][i].as_str().unwrap().to_owned()
}

/// A store with the reference's `SCHEMA`, `MEMBERSHIP_SCHEMA` unless
/// `bare`, and the digest's `_SCHEMA`.
pub fn schema_store(membership: bool) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(&schema(0)).unwrap();
    if membership {
        conn.execute_batch(&schema(1)).unwrap();
    }
    conn.execute_batch(DIGEST_SCHEMA).unwrap();
    conn
}

fn sql_of(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Number(n) => match n.as_i64() {
            Some(i) => Sql::Integer(i),
            None => Sql::Real(n.as_f64().unwrap()),
        },
        Value::String(s) => Sql::Text(s.clone()),
        other => panic!("no column value {other}"),
    }
}

/// A store by its name: `main`, `bare`, `empty`, or `bulk`.
pub fn store(header: &Value, name: &str) -> Connection {
    match name {
        "bulk" => bulk(header),
        "empty" => schema_store(true),
        "main" | "bare" => {
            let membership = name == "main";
            let conn = schema_store(membership);
            for (table, t) in header["tables"].as_object().unwrap() {
                if !membership && (table == "homes" || table == "standing") {
                    continue;
                }
                let columns: Vec<&str> = t["columns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| c.as_str().unwrap())
                    .collect();
                let sql = format!(
                    "INSERT INTO {table} ({}) VALUES ({})",
                    columns.join(","),
                    vec!["?"; columns.len()].join(",")
                );
                for row in t["rows"].as_array().unwrap() {
                    let values: Vec<Sql> = row.as_array().unwrap().iter().map(sql_of).collect();
                    conn.execute(&sql, rusqlite::params_from_iter(values.iter()))
                        .unwrap();
                }
            }
            conn
        }
        other => panic!("no store {other}"),
    }
}

/// `gen_store_reads_seams`' bulk store, then the membership and digest
/// tables and `gen_store_record_reads._bulk`'s rows.
pub fn bulk(header: &Value) -> Connection {
    let conn = seams_bulk(header);
    conn.execute_batch(&schema(1)).unwrap();
    conn.execute_batch(DIGEST_SCHEMA).unwrap();
    let n = header["bulk"]["n"].as_u64().unwrap();
    for i in 1..=n {
        if i % 3 == 0 {
            conn.execute(
                "INSERT INTO standing (record_id, probability, body_sha256, source, \
                 answered_by, answered) VALUES (?, ?, ?, 'model', 'm', ?)",
                rusqlite::params![ulid(i), (i % 10) as f64 / 10.0, format!("s{i}"), STAMP],
            )
            .unwrap();
        }
        if i % 5 == 0 {
            conn.execute(
                "INSERT INTO homes (record_id, kind, project, checkout, rule, decided) \
                 VALUES (?, 'project', ?, NULL, 'r', ?)",
                rusqlite::params![ulid(i), format!("p{}", i % 4), STAMP],
            )
            .unwrap();
        }
    }
    conn
}

/// A case's argument by its rule: `@ids` is `ulid(n + 2)` down to
/// `ulid(1)`; `@spread` is `ulid(1)`, `ulid(1000)` to `ulid(1499)` and
/// `ulid(5)`; `@link101` is `ulid(1)`, `ulid(1000)` to `ulid(1098)` and
/// `ulid(2)`.
pub fn bulk_arg(arg: &Value, n: u64) -> Value {
    let around = |first: u64, fill: u64, last: u64| {
        let mut ids = vec![ulid(first)];
        ids.extend((1000..1000 + fill).map(ulid));
        ids.push(ulid(last));
        json!(ids)
    };
    match arg.as_str() {
        Some("@ids") => json!((1..=n + 2).rev().map(ulid).collect::<Vec<_>>()),
        Some("@spread") => around(1, 500, 5),
        Some("@link101") => around(1, 99, 2),
        _ => arg.clone(),
    }
}

/// The digest's mark as the generator's stand-in answers it.
pub struct Mark(pub Value);

impl MarkSource for Mark {
    fn digest_mark(&mut self, _build: bool) -> Result<Option<String>, MarkError> {
        match self.0.as_str() {
            None => Ok(None),
            Some("OverflowError") => Err(MarkError::Overflow),
            Some("IndexError") => Err(MarkError::Index),
            Some(mark) => Ok(Some(mark.to_owned())),
        }
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect()
}

fn pystrs(v: &Value) -> Vec<PyStr> {
    strings(v).iter().map(|s| unicode::cps(s)).collect()
}

fn text(t: &[u32]) -> String {
    utf8_text(t)
}

fn memory(m: &Memory) -> Value {
    json!(m.payload_text().expect("a payload"))
}

fn tombstone(t: &Tombstone) -> Value {
    json!(t.payload_text().expect("a payload"))
}

/// `json.dumps(value, sort_keys=True)`.
pub fn dumped(value: PyValue) -> String {
    let options = DumpOptions {
        sort_keys: true,
        ..DumpOptions::DEFAULT
    };
    text(&dumps(&value, options).unwrap())
}

pub fn standing(row: &rr::StandingRowRead) -> Value {
    json!([
        row.id,
        row.category,
        row.updated,
        dumped(PyValue::List(row.scopes.clone())),
        row.recorded,
        row.log_mac,
        row.probability.map(float_repr::repr),
        row.body_sha256,
    ])
}

fn raised(class: String, text: Option<PyStr>) -> Value {
    match text {
        Some(t) => json!({"raised": class, "text": utf8_text(&t)}),
        None => json!({ "raised": class }),
    }
}

fn read_error(e: &ReadError) -> Value {
    raised(e.class(), e.text())
}

/// The admit stand-in's own error, which the generator records by class.
fn admit_error() -> ReadError {
    ReadError::Record(RecordError::Raised("_Raised"))
}

/// The case's answer, as the generator writes it (before any digest).
pub fn call(conn: &Connection, path: &str, func: &str, args: &[Value]) -> Value {
    let s = |i: usize| args[i].as_str().unwrap().to_owned();
    let scopes = |i: usize| -> Option<Vec<PyStr>> { args[i].as_array().map(|_| pystrs(&args[i])) };
    let mut saw: Vec<Value> = Vec::new();
    let result: Result<Value, ReadError> = match func {
        "standing_rows" => {
            let ids = args[0].as_array().map(|_| strings(&args[0]));
            rr::standing_rows(conn, ids.as_deref())
                .map(|rows| Value::Array(rows.iter().map(standing).collect()))
        }
        "texts_of" => rr::texts_of(conn, &strings(&args[0])).map(|mut rows| {
            rows.sort_by(|a, b| a.id.cmp(&b.id));
            json!(rows
                .iter()
                .map(|r| json!([r.id, r.category, r.source, r.body]))
                .collect::<Vec<_>>())
        }),
        "ids_scoped" => rr::ids_scoped(conn, &s(0)).map(|ids| json!(ids)),
        "records_linking_to" => {
            let ids = pystrs(&args[0]);
            let spec = args[1].clone();
            let mut admit = |ids: &[PyStr]| -> Result<Vec<PyStr>, ReadError> {
                saw.push(json!(ids.iter().map(|i| text(i)).collect::<Vec<_>>()));
                match spec.as_str().unwrap() {
                    "raise" => Err(admit_error()),
                    "@even" => Ok(ids.iter().step_by(2).cloned().collect()),
                    // Each id in two chunks of 100 for the load.
                    "@twice" => Ok(ids
                        .iter()
                        .cloned()
                        .chain((2000..2100).map(|k| unicode::cps(&ulid(k))))
                        .chain(ids.iter().cloned())
                        .collect()),
                    drop => Ok(ids.iter().filter(|i| text(i) != drop).cloned().collect()),
                }
            };
            let got = if args[1].is_null() {
                rr::records_linking_to::<ReadError, ReadError>(conn, &ids, None)
            } else {
                rr::records_linking_to::<ReadError, ReadError>(conn, &ids, Some(&mut admit))
            };
            let mut out = match got {
                Ok(ms) => json!({"ok": ms.iter().map(memory).collect::<Vec<_>>()}),
                Err(e) => read_error(&e),
            };
            out["admit_saw"] = Value::Array(saw);
            return out;
        }
        "standing_candidate_ids" => {
            let tau = args[0].as_f64();
            let mut mark = Mark(args[1].clone());
            return match rr::standing_candidate_ids(conn, path, &mut mark, tau) {
                Ok(answer) => json!({"ok": answer.rows, "warning": answer.warning}),
                Err(e @ CandidateError::Digest(_)) | Err(e @ CandidateError::Read(_)) => {
                    raised(e.class(), e.text())
                }
            };
        }
        "load_all" => rr::load_all(conn).map(|ms| ms.iter().map(memory).collect()),
        "iter_active" => rr::iter_active(conn).map(|ms| ms.iter().map(memory).collect()),
        "load_many" => {
            rr::load_many(conn, &strings(&args[0])).map(|ms| ms.iter().map(memory).collect())
        }
        "iter_memory_rows" => rr::iter_memory_rows(conn).map(|rows| {
            rows.iter()
                .map(|r| json!([memory(&r.memory), r.provenance, r.filename]))
                .collect()
        }),
        "list_summaries" => tr::list_summaries(conn, scopes(0).as_deref()).map(|rows| {
            rows.iter()
                .map(|r| {
                    json!([
                        text(&r.id),
                        r.scopes.iter().map(|s| text(s)).collect::<Vec<_>>(),
                        text(&r.summary),
                        r.updated.isoformat()
                    ])
                })
                .collect()
        }),
        "list_tombstones" => tr::list_tombstones(conn, scopes(0).as_deref()).map(|rows| {
            rows.iter()
                .map(|r| {
                    json!([
                        text(&r.id),
                        r.scopes.iter().map(|s| text(s)).collect::<Vec<_>>(),
                        text(&r.summary),
                        r.updated.isoformat(),
                        r.removed.isoformat(),
                        text(&r.removed_reason),
                        r.removed_session.as_ref().map(|s| text(s)),
                    ])
                })
                .collect()
        }),
        "get_tombstone" => tr::get_tombstone(conn, &s(0)).map(|t| tombstone(&t)),
        "load_tombstone" => tr::load_tombstone(conn, &unicode::cps(&s(0))).map(|t| tombstone(&t)),
        "tombstone_links" => tr::tombstone_links(conn, &s(0)).map(|links| {
            links
                .iter()
                .map(|l| {
                    json!([
                        l.link_type.value(),
                        text(&l.target_id),
                        l.note.as_ref().map(|n| text(n))
                    ])
                })
                .collect()
        }),
        "iter_tombstones" => tr::iter_tombstones(conn).map(|ts| ts.iter().map(tombstone).collect()),
        "load_tombstones" => tr::load_tombstones(conn).map(|ts| ts.iter().map(tombstone).collect()),
        "iter_tombstone_rows" => tr::iter_tombstone_rows(conn).map(|rows| {
            rows.iter()
                .map(|r| {
                    json!([
                        tombstone(&r.tombstone),
                        r.provenance,
                        r.filename,
                        dumped(PyValue::List(r.links.clone())),
                        r.corroborations,
                        r.last_corroborated.map(|d| d.isoformat()),
                    ])
                })
                .collect()
        }),
        "count_tombstones" => tr::count_tombstones(conn).map(|n| json!(n)),
        other => panic!("no call {other}"),
    };
    match result {
        Ok(v) => json!({ "ok": v }),
        Err(e) => read_error(&e),
    }
}

/// A case's store, its `sql` run, and the call's answer; a bulk case's
/// answer digested as the generator digests it.
pub fn answer(header: &Value, case: &Value) -> Value {
    let name = case["store"].as_str().unwrap();
    let conn = store(header, name);
    if let Some(sql) = case.get("sql") {
        for statement in sql.as_array().unwrap() {
            conn.execute_batch(statement.as_str().unwrap()).unwrap();
        }
    }
    let func = case["fn"].as_str().unwrap();
    let path = header["path"].as_str().unwrap_or("/scratch/store.db");
    let n = header["bulk"]["n"].as_u64().unwrap();
    let args: Vec<Value> = case["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| bulk_arg(a, n))
        .collect();
    let got = call(&conn, path, func, &args);
    if name != "bulk" {
        return got;
    }
    let mut out = digest(&got);
    if let Some(w) = got.get("warning") {
        out["warning"] = w.clone();
    }
    out
}
