//! The scripts of `store_use_reads.jsonl` and `store_use_reads_naive.jsonl`:
//! the header's DDL run into an in-memory SQLite file per script, each
//! `sql` line run on it, and each call answered through one
//! [`UseReads`] held across the script, as the generator spells it
//! (`out`, `raise`, `read`).

use std::collections::HashMap;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode;
use bettermemory_core::use_reads::{pending_conflict_pairs, UseReads};
use rusqlite::types::Value as Sql;
use rusqlite::Connection;
use serde_json::{json, Value};

fn untag(v: &Value) -> Sql {
    if v.is_null() {
        return Sql::Null;
    }
    let t = &v[1];
    match v[0].as_str().unwrap() {
        "i" => Sql::Integer(t.as_i64().unwrap()),
        "s" => Sql::Text(t.as_str().unwrap().to_owned()),
        _ => Sql::Blob(super::unhex(t.as_str().unwrap())),
    }
}

/// Runs a `sql` line's statement with its tagged parameters.
pub fn run_sql(conn: &Connection, sql: &Value) {
    let params: Vec<Sql> = sql[1].as_array().unwrap().iter().map(untag).collect();
    conn.execute(
        sql[0].as_str().unwrap(),
        rusqlite::params_from_iter(params.iter()),
    )
    .unwrap();
}

/// A fresh store: the header's DDL.
pub fn store(ddl: &Value) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    for sql in ddl.as_array().unwrap() {
        conn.execute(sql.as_str().unwrap(), []).unwrap();
    }
    conn
}

fn dumped(v: &PyValue) -> Value {
    json!(unicode::to_string(&dumps(v, DumpOptions::DEFAULT).unwrap()).unwrap())
}

/// The call's answer as the file spells it.
pub fn run(conn: &Connection, memo: &mut UseReads, case: &Value, offset: Option<i32>) -> Value {
    let args = &case["args"];
    let local = move |_: &DateTime| offset;
    let s = |t: &str| PyValue::Str(unicode::cps(t));
    let answer = match case["call"].as_str().unwrap() {
        name @ ("contradicted_at" | "renewed_at") => {
            let ids: Vec<_> = args["ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(super::event_reads::text)
                .collect();
            let read = if name == "renewed_at" {
                UseReads::renewed_at
            } else {
                UseReads::contradicted_at
            };
            read(memo, conn, &ids).map(|at| {
                PyValue::List(
                    at.into_iter()
                        .map(|(id, at)| PyValue::List(vec![PyValue::Str(id), s(&at.isoformat())]))
                        .collect(),
                )
            })
        }
        "negative_uses" => {
            let since =
                DateTime::from_isoformat(&unicode::cps(args["since"].as_str().unwrap())).unwrap();
            memo.negative_uses(conn, &since, &local)
                .map(|events| PyValue::List(events.iter().map(|e| (**e).clone()).collect()))
        }
        "pending_conflict_pairs" => pending_conflict_pairs(conn).map(|pairs| {
            PyValue::List(
                pairs
                    .into_iter()
                    .map(|(a, b, id)| PyValue::List(vec![s(&a), s(&b), s(&id)]))
                    .collect(),
            )
        }),
        other => panic!("no call {other}"),
    };
    let read = match memo.last_read() {
        Some(span) => json!({ "after": span.after, "rows": span.rows }),
        None => Value::Null,
    };
    let read = if case["call"] == "pending_conflict_pairs" {
        Value::Null
    } else {
        read
    };
    match answer {
        Ok(v) => json!({ "out": dumped(&v), "read": read }),
        Err(e) => json!({ "out": null, "raise": e.class(), "read": read }),
    }
}

/// What the file holds for the call, in the shape [`run`] answers.
pub fn expected(case: &Value) -> Value {
    let mut v = json!({ "out": case["out"], "read": case["read"] });
    if let Some(r) = case.get("raise") {
        v["raise"] = r.clone();
    }
    v
}

/// Runs every script of `name`: how many calls the file holds, how many
/// were checked, and the differences.
pub fn check_file(name: &str, offset: Option<i32>) -> (usize, usize, Vec<String>) {
    let lines = super::jsonl(name);
    let ddl = lines[0]["ddl"].clone();
    let mut scripts: HashMap<String, (Connection, UseReads)> = HashMap::new();
    let (mut calls, mut checked, mut failures) = (0, 0, Vec::new());
    for (i, line) in lines.iter().enumerate().skip(1) {
        let script = line["script"].as_str().unwrap().to_owned();
        let (conn, memo) = scripts
            .entry(script)
            .or_insert_with(|| (store(&ddl), UseReads::new()));
        if let Some(sql) = line.get("sql") {
            run_sql(conn, sql);
            continue;
        }
        calls += 1;
        let got = run(conn, memo, line, offset);
        let want = expected(line);
        if got != want {
            failures.push(format!("#{i} {line}\n  got {got}"));
        }
        checked += 1;
    }
    (calls, checked, failures)
}
