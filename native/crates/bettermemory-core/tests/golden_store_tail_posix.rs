//! Every case of `store_tail_posix.jsonl`: the table reads and
//! `Store.status` over a store written as the header's writes say,
//! `writes_rolled_back` through the membership binding, and
//! `_fit_read_only`.
//!
//! POSIX only, as the fixture is; `store_tail_not_posix.rs` records the
//! gap.

#![cfg(unix)]

mod common;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use bettermemory_core::log::ring::KeyFiles;
use bettermemory_core::membership::{Error, MembershipStore};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::request_caller::RolledBack;
use bettermemory_core::store::key_read::fit_read_only;
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::store::restore_lock;
use bettermemory_core::store::tables::{
    list_imports, list_quarantine, verifications_for, IMPORT_COLUMNS, QUARANTINE_COLUMNS,
};
use bettermemory_core::store::write::WriteError;
use bettermemory_core::unicode::cps;
use common::jsonl;
use common::parity::Ledger;
use common::rows::{py, value};
use common::store_tail::{self as tail, provider};
use common::stores::scratch;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const NAME: &str = "store_tail_posix.jsonl";

fn rows_of(part: &str) -> (Value, Vec<(usize, Value)>) {
    let rows = jsonl(NAME);
    let header = rows[0].clone();
    let picked = rows
        .into_iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| r["part"] == part)
        .collect();
    (header, picked)
}

fn status_json(s: &bettermemory_core::store::status::Status, case: &Path) -> Value {
    assert_eq!(s.path, case.join("memory.sqlite"));
    assert_eq!(s.keys_dir, case.join("keys"));
    assert_eq!(
        s.size_bytes,
        tail::sizes(&s.path),
        "size_bytes is the stat's"
    );
    json!({
        "path": "<store>",
        "keys_dir": "<keys>",
        "size_bytes": "stat",
        "store_id": s.store_id,
        "schema_version": value(&s.schema_version),
        "engine_version": s.engine_version,
        "memories": s.memories,
        "tombstones": s.tombstones,
        "episodes": s.episodes,
        "log_rows": s.log_rows,
        "key_fingerprint": s.key_fingerprint,
        "key_present": s.key_present,
        "head_seq": s.head_seq.as_ref().map(value),
    })
}

#[test]
fn tables_every_case() {
    let (header, rows) = rows_of("tables");
    let dir = scratch("store_tail_tables");
    let case = dir.0.join("c");
    let store_id = header["store_id"].as_str().expect("id");
    // The cells are labelled with the port's constants: they hold the
    // reference's column order.
    assert_eq!(header["import_columns"], json!(IMPORT_COLUMNS));
    assert_eq!(header["quarantine_columns"], json!(QUARANTINE_COLUMNS));
    let mut store = tail::open_case(&case, &header["recipe"], store_id);
    for op in header["writes"].as_array().expect("writes") {
        tail::write(&mut store, &case, op).expect("write");
    }
    let mut ledger = Ledger::new("tables_every_case", NAME);
    let mut checked = 0;
    for (i, row) in &rows {
        checked += 1;
        ledger.case(format!("{NAME}:{}", i + 1), || {
            let conn = store.connection();
            if let Some(want) = row.get("status") {
                let got = store.status().expect("status");
                assert_eq!(&status_json(&got, &case), want);
            } else if let Some(asked) = row.get("asked") {
                let ids: Vec<&str> = asked
                    .as_array()
                    .expect("ids")
                    .iter()
                    .map(|v| v.as_str().expect("id"))
                    .collect();
                let got = verifications_for(conn, &ids).expect("read");
                let got: Vec<Value> = got
                    .iter()
                    .map(|(k, stamps)| {
                        json!([k, stamps.iter().map(|s| tail::stamp(s)).collect::<Vec<_>>()])
                    })
                    .collect();
                assert_eq!(Value::from(got), row["answer"], "{row}");
            } else if row.get("bulk").is_some() {
                let ids = tail::bulk_ids();
                let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                let got = verifications_for(conn, &ids).expect("read");
                let mut lines = String::new();
                let mut stamps = 0;
                for (k, v) in &got {
                    for s in v {
                        stamps += 1;
                        let field = |n: &str| s.iter().find(|(k, _)| *k == n).map(|(_, v)| v);
                        let machine = match field("machine_id") {
                            Some(bettermemory_core::store::rows::Field::Column(
                                bettermemory_core::store::SqlValue::Text(t),
                            )) => t.clone(),
                            _ => "None".to_owned(),
                        };
                        let merged = field("verified_path_targets").is_some()
                            || field("verified_absent_path_targets").is_some();
                        lines.push_str(&format!("{k}|{machine}|{}\n", u8::from(merged)));
                    }
                }
                assert_eq!(row["stamps"], stamps);
                assert_eq!(row["keys"], got.len());
                assert_eq!(
                    row["sha256"],
                    common::hex(&Sha256::digest(lines.as_bytes()))
                );
            } else if let Some(want) = row.get("imports") {
                let got: Vec<Value> = list_imports(conn)
                    .expect("imports")
                    .iter()
                    .map(|c| tail::listed(&IMPORT_COLUMNS, c))
                    .collect();
                assert_eq!(&Value::from(got), want);
            } else {
                let got: Vec<Value> = list_quarantine(conn)
                    .expect("quarantine")
                    .iter()
                    .map(|c| tail::listed(&QUARANTINE_COLUMNS, c))
                    .collect();
                assert_eq!(&Value::from(got), &row["quarantine"]);
            }
        });
    }
    assert!(checked > 0);
    ledger.finish(rows.len());
    store.close().expect("close");
}

/// What a `batch` that begins and commits nothing answers.
fn batch_class(binding: &MembershipBinding) -> String {
    match binding.batch(&mut || Ok::<(), Error<WriteError>>(())) {
        Ok(()) => "ok".to_owned(),
        Err(Error::Store(WriteError::LaterWriter { .. })) => "OperationalError".to_owned(),
        Err(Error::Store(WriteError::Sqlite(rusqlite::Error::SqliteFailure(e, _))))
            if e.code == rusqlite::ErrorCode::ReadOnly =>
        {
            "OperationalError".to_owned()
        }
        Err(Error::Store(e @ WriteError::Version(_))) => e.class().to_owned(),
        Err(e) => panic!("{e:?}"),
    }
}

fn count(binding: &MembershipBinding, sql: &str, arg: &str) -> i64 {
    binding.with_connection(|c| c.query_row(sql, [arg], |r| r.get(0)).expect("count"))
}

/// The block: a machines row put, a membership event recorded, and what
/// the block then sees of them.
fn block(binding: &MembershipBinding, header: &Value, seen: &RefCell<Value>) {
    binding
        .put_membership(&cps("machine"), &py(&header["machine"]), None)
        .expect("put");
    binding
        .record_membership(
            &cps(header["event"][0].as_str().expect("kind")),
            &py(&header["event"][1]),
            None,
        )
        .expect("record");
    let mut s = seen.borrow_mut();
    s["inside_rows"] = count(
        binding,
        "SELECT COUNT(*) FROM machines WHERE id = ?",
        "mach-x",
    )
    .into();
    s["inside_events"] = count(
        binding,
        "SELECT COUNT(*) FROM log WHERE kind = ?",
        "resolution_new",
    )
    .into();
}

pub fn rolled_row(case_name: &str, header: &Value) -> Value {
    let dir = scratch("store_tail_rolled");
    let case = dir.0.join("c");
    let store = tail::open_case(
        &case,
        &header["recipe"],
        header["store_id"].as_str().expect("id"),
    );
    if let Some(sql) = header["set_writer"].get(case_name) {
        tail::second_connection(&case, sql.as_str().expect("sql"));
    } else if !matches!(case_name, "writable" | "in_batch") {
        tail::second_connection(&case, header["raise_writer"].as_str().expect("sql"));
    }
    let binding = MembershipBinding::new(store, Box::new(provider()));
    let seen = Rc::new(RefCell::new(json!({
        "part": "rolled_back", "case": case_name, "yields": [],
    })));
    let yielded = |rb: bool| {
        seen.borrow_mut()["yields"]
            .as_array_mut()
            .expect("yields")
            .push(rb.into())
    };
    let mut handle = binding.clone();
    match case_name {
        "in_batch" => {
            let out = binding.batch(&mut || {
                binding
                    .put_membership(&cps("machine"), &py(&header["outer"]), None)
                    .map_err(Error::Store)?;
                binding
                    .with_connection(|c| c.execute_batch("PRAGMA query_only = ON"))
                    .expect("pragma");
                let mut inner = binding.clone();
                inner
                    .writes_rolled_back(|rb| {
                        yielded(rb);
                        block(&binding, header, &seen);
                    })
                    .map_err(Error::Store)
            });
            out.expect("the outer batch commits");
        }
        "nested" => {
            let mut inner = binding.clone();
            handle
                .writes_rolled_back(|rb| {
                    yielded(rb);
                    inner
                        .writes_rolled_back(|rb| {
                            yielded(rb);
                            block(&binding, header, &seen);
                        })
                        .expect("inner")
                })
                .expect("outer");
        }
        _ => {
            let out = handle.writes_rolled_back(|rb| {
                yielded(rb);
                block(&binding, header, &seen);
                if case_name == "fails" {
                    Err("body")
                } else {
                    Ok(())
                }
            });
            match out {
                Ok(Ok(())) => {}
                Ok(Err(e)) => seen.borrow_mut()["raised"] = e.into(),
                Err(e @ WriteError::Version(_)) => seen.borrow_mut()["raised"] = e.class().into(),
                Err(e) => panic!("the context: {e:?}"),
            }
        }
    }
    let mut s = seen.borrow().clone();
    s["rows_after"] = count(
        &binding,
        "SELECT COUNT(*) FROM machines WHERE id = ?",
        "mach-x",
    )
    .into();
    s["outer_after"] = count(
        &binding,
        "SELECT COUNT(*) FROM machines WHERE id = ?",
        "mach-outer",
    )
    .into();
    s["events_after"] = count(
        &binding,
        "SELECT COUNT(*) FROM log WHERE kind = ?",
        "resolution_new",
    )
    .into();
    s["query_only_after"] = binding
        .with_connection(|c| c.query_row("PRAGMA query_only", [], |r| r.get::<_, i64>(0)))
        .expect("pragma")
        .into();
    s["batch_after"] = batch_class(&binding).into();
    drop(handle);
    let parts = binding.into_parts().ok().expect("the parts back");
    parts.store.close().expect("close");
    s
}

#[test]
fn rolled_back_every_case() {
    let (header, rows) = rows_of("rolled_back");
    let mut ledger = Ledger::new("rolled_back_every_case", NAME);
    for (i, row) in &rows {
        ledger.case(format!("{NAME}:{} {}", i + 1, row["case"]), || {
            let got = rolled_row(row["case"].as_str().expect("case"), &header);
            assert_eq!(&got, row);
        });
    }
    assert_eq!(rows.len(), 7);
    ledger.finish(rows.len());
}

pub fn fit_answer(case_name: &str, header: &Value) -> Value {
    let dir = scratch("store_tail_fit");
    let case = dir.0.join("c");
    let store_id = header["store_id"].as_str().expect("id");
    tail::open_case(&case, &header["recipe"], store_id)
        .close()
        .expect("close");
    let keys = case.join("keys");
    let mut store_file = case.join("memory.sqlite");
    let ring = KeyFiles::new(&keys, &PyValue::str(store_id)).expect("ring");
    let key = ring.load_current().expect("key");
    let mut held = None;
    match case_name {
        "unclaimed" => {
            std::fs::remove_file(keys.join(format!("{store_id}.path"))).expect("unbind");
            tail::second_connection(&case, "DELETE FROM log WHERE seq > 1");
        }
        "missing" => store_file = case.join("absent.sqlite"),
        "not_a_store" => {
            store_file = case.join("notes.txt");
            std::fs::write(&store_file, b"not a database\n".repeat(100)).expect("write");
        }
        "refused" => tail::second_connection(&case, "CREATE VIEW admitted_never AS SELECT 1"),
        _ if header["not_utf8"].get(case_name).is_some() => {
            tail::second_connection(&case, header["not_utf8"][case_name].as_str().expect("sql"));
        }
        "restore_locked" => {
            held = Some(
                restore_lock::acquire(&store_file, std::time::Duration::ZERO)
                    .expect("lock")
                    .expect("held"),
            );
        }
        _ => {}
    }
    let fit = fit_read_only(&store_file, &ring, key.as_ref()).expect("fit");
    if let Some(h) = held {
        h.release(true);
    }
    match fit {
        None => Value::Null,
        Some(fit) => json!({
            "origin": [fit.origin.status, fit.origin.seq, fit.origin.reason],
            "head_seq": fit.head.as_ref().map(|h| value(&h.seq)),
            "head_status": fit.head_status.name(),
            "log_end": fit.log_end.as_ref().map(|r| r.seq),
            "fits": fit.fits(),
        }),
    }
}

#[test]
fn fit_every_case() {
    let (header, rows) = rows_of("fit");
    let mut ledger = Ledger::new("fit_every_case", NAME);
    for (i, row) in &rows {
        ledger.case(format!("{NAME}:{} {}", i + 1, row["case"]), || {
            let got = fit_answer(row["case"].as_str().expect("case"), &header);
            assert_eq!(got, row["answer"], "{row}");
        });
    }
    assert_eq!(rows.len(), 8);
    let total = jsonl(NAME).len() - 1;
    assert_eq!(header["cases"].as_u64(), Some(total as u64));
    ledger.finish(rows.len());
}
