//! What the store tail's tests share: `gen_store_tail`'s stores set up and
//! written as the generator writes them, and the answers spelled as the
//! fixture records them.

use std::path::{Path, PathBuf};

use bettermemory_core::datetime::DateTime;
use bettermemory_core::log::ring::KeyFiles;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::create::Fixed;
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use bettermemory_core::store::rows::Field;
use bettermemory_core::store::status::{status, Status, StatusError};
use bettermemory_core::store::tables::{Quarantine, Verification};
use bettermemory_core::store::write::WriteError;
use bettermemory_core::store::SqlValue;
use bettermemory_core::unicode;
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use super::opened::{self, engine_provider};
use super::rows::{py, value};
use super::stores::scratch;

/// A provider whose clock holds one reading, which repeats.
pub fn provider() -> Fixed {
    Fixed {
        clock: vec![
            DateTime::from_isoformat(&unicode::cps("2001-02-03T04:05:06.123456+00:00"))
                .expect("a time"),
        ],
        ..engine_provider()
    }
}

/// `gen_store_tail._opened`: `intact` rebuilt at `case` with `recipe`,
/// opened by its owner.
pub fn open_case(case: &Path, recipe: &Value, store_id: &str) -> WritableStore {
    opened::made("intact", case);
    opened::setup(recipe.as_array().expect("recipe"), case, store_id);
    open_for_writing(&case.join("memory.sqlite"), &case.join("keys"), &provider())
        .expect("the owner's open")
}

/// `sql` run on a second connection to the case's store.
pub fn second_connection(case: &Path, sql: &str) {
    let conn = Connection::open(case.join("memory.sqlite")).expect("open");
    conn.execute_batch(sql).expect("sql");
}

fn opt(v: &Value) -> PyValue {
    if v.is_null() {
        PyValue::None
    } else {
        py(v)
    }
}

fn list(v: &Value) -> Vec<PyValue> {
    v.as_array()
        .map(|a| a.iter().map(py).collect())
        .unwrap_or_default()
}

fn targets(v: &Value) -> Option<Vec<(PyValue, PyValue)>> {
    v.as_object()
        .map(|m| m.iter().map(|(k, v)| (PyValue::str(k), opt(v))).collect())
}

/// `gen_store_tail._write`: one of the header's writes.
pub fn write(store: &mut WritableStore, case: &Path, op: &Value) -> Result<(), WriteError> {
    let p = &mut provider();
    if let Some(sql) = op.get("sql") {
        second_connection(case, sql.as_str().expect("sql"));
    } else if let Some(v) = op.get("verification") {
        let at = v["verified_at"].as_str().expect("at");
        store.put_verification(
            &Verification {
                memory_id: py(&v["memory_id"]),
                verified_at: DateTime::from_isoformat(&unicode::cps(at)).expect("a time"),
                machine_id: opt(&v["machine_id"]),
                verified_head: opt(&v["verified_head"]),
                verified_paths: list(&v["verified_paths"]),
                verified_commits: list(&v["verified_commits"]),
                verified_versions: list(&v["verified_versions"]),
                verified_absent_paths: list(&v["verified_absent_paths"]),
                verified_path_targets: targets(&v["verified_path_targets"]),
                verified_absent_path_targets: targets(&v["verified_absent_path_targets"]),
            },
            None,
            p,
        )?;
    } else if let Some(v) = op.get("import") {
        store.put_import(
            &py(&v["source"]),
            &py(&v["content_hash"]),
            &py(&v["imported_at"]),
            &opt(&v["memory_id"]),
            None,
            p,
        )?;
    } else {
        let v = &op["quarantine"];
        store.put_quarantine(
            &Quarantine {
                name: py(&v["name"]),
                reason: py(&v["reason"]),
                at: py(&v["at"]),
                detail: opt(&v["detail"]),
                remote: opt(&v["remote"]),
                size: opt(&v["size"]),
                sha256: opt(&v["sha256"]),
            },
            None,
            p,
        )?;
    }
    Ok(())
}

/// A cell as `json.dumps` writes what `sqlite3` gave.
pub fn cell(v: &SqlValue) -> Value {
    match v {
        SqlValue::Null => Value::Null,
        SqlValue::Integer(i) => Value::from(*i),
        SqlValue::Real(f) => Value::from(*f),
        SqlValue::Text(t) => Value::from(t.as_str()),
        SqlValue::Blob(_) | SqlValue::NotText(_) => panic!("no fixture row holds a blob"),
    }
}

/// A stamp of `verifications_for` as a JSON object.
pub fn stamp(items: &[(&'static str, Field)]) -> Value {
    let mut out = Map::new();
    for (k, v) in items {
        out.insert(
            (*k).to_owned(),
            match v {
                Field::Column(c) => cell(c),
                Field::Py(p) => value(p),
            },
        );
    }
    Value::Object(out)
}

/// `{column: cell}` of a listed row.
pub fn listed(columns: &[&str], cells: &[SqlValue]) -> Value {
    Value::Object(
        columns
            .iter()
            .zip(cells)
            .map(|(k, v)| ((*k).to_owned(), cell(v)))
            .collect(),
    )
}

/// The sizes of `path` and its `-wal`, where each can be stat'ed.
pub fn sizes(path: &Path) -> u64 {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    [path.to_path_buf(), PathBuf::from(wal)]
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum()
}

/// `gen_store_tail.bulk_ids`.
pub fn bulk_ids() -> Vec<String> {
    (0..650)
        .rev()
        .chain(0..10)
        .map(|i| format!("b{i:03}"))
        .collect()
}

fn spelled(s: &Status, path: &Path, keys: &Path) -> Value {
    assert_eq!(s.path, path);
    assert_eq!(s.keys_dir, keys);
    assert_eq!(s.size_bytes, sizes(path), "size_bytes is the stat's");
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

/// `store_tail.jsonl`: the case's `Store.status` as the fixture spells it.
pub fn status_answer(header: &Value, row: &Value) -> Value {
    let dir = scratch("store_tail_status");
    let path = dir.0.join(row["name"].as_str().expect("name"));
    let keys = dir.0.join("keys");
    std::fs::create_dir(&keys).expect("keys");
    let conn = Connection::open(&path).expect("open");
    conn.execute_batch(header["status_sql"].as_str().expect("sql"))
        .expect("tables");
    for pair in row["meta"].as_array().expect("meta") {
        let v: rusqlite::types::Value = match &pair[1] {
            Value::String(s) => s.clone().into(),
            Value::Number(n) if n.is_i64() => n.as_i64().expect("int").into(),
            Value::Number(n) => n.as_f64().expect("float").into(),
            other => panic!("{other}"),
        };
        conn.execute(
            "INSERT INTO meta VALUES (?, ?)",
            rusqlite::params![pair[0].as_str().expect("key"), v],
        )
        .expect("meta");
    }
    let store_id = header["store_id"].as_str().expect("id");
    let ring = KeyFiles::new(&keys, &PyValue::str(store_id)).expect("ring");
    let out = match status(&conn, &path, store_id, &ring, false) {
        Ok(s) => spelled(&s, &path, &keys),
        Err(StatusError::Value(e)) => json!({"raised": e.name()}),
        Err(e) => panic!("{e:?}"),
    };
    conn.close().expect("close");
    out
}
