//! Every case of `doctor_store.jsonl` and, under the SQLite gate,
//! `doctor_store_sqlite.jsonl` against `doctor_store`: `check_store` over
//! the stand-ins each row names (a bundle manifest, what the open raises
//! as `OpenFailure::from` classifies it, or the reads of an opened
//! store), `check_restore` over a scripted restore state and
//! `check_index` over a scripted report. The rows spell the scratch root
//! `<T>`; the stand-in cases run on that literal root, and the SQLite
//! cases on real files under a scratch folder. POSIX only: the paths are
//! the host's spelling.

#![cfg(unix)]

mod common;

use std::io;
use std::path::{Path, PathBuf};

use bettermemory_core::doctor_model::{Check, Context};
use bettermemory_core::doctor_store::{
    check_index, check_restore, check_store, Escaped, KeyView, OpenFailure, Opened, Said,
};
use bettermemory_core::index_check::{CheckError, Found, IndexReport};
use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::log::Head;
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::store::admission::{self, AdmitError, Refusal};
use bettermemory_core::store::reads::failure_of;
use bettermemory_core::store::restore_lock::{Finding, State};
use bettermemory_core::store::versions::StoreVersionError;
use bettermemory_core::store::{StoreError, StoreFile};
use common::jsonl;
use common::parity::Ledger;
use common::stores::scratch;
use rusqlite::Connection;
use serde_json::{json, Value};

const UNREADABLE: &str =
    "it is not a store this build wrote, or it is damaged: its schema cannot be read (";

fn cps(s: &str) -> PyStr {
    s.chars().map(u32::from).collect()
}

fn text(p: &[u32]) -> String {
    p.iter()
        .map(|&c| char::from_u32(c).expect("no surrogate"))
        .collect()
}

fn py_json(v: &PyValue) -> Value {
    let out = dumps(v, DumpOptions::DEFAULT).expect("dumps");
    serde_json::from_str(&text(&out)).expect("json")
}

/// A JSON value as the Python value it stands for (an object's keys in
/// the file's order).
fn to_py(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => PyValue::int(i128::from(n.as_i64().expect("an int"))),
        Value::String(s) => PyValue::str(s),
        Value::Array(a) => PyValue::List(a.iter().map(to_py).collect()),
        Value::Object(o) => {
            PyValue::Dict(o.iter().map(|(k, v)| (PyValue::str(k), to_py(v))).collect())
        }
    }
}

fn pairs(v: &Value) -> Vec<(PyValue, PyValue)> {
    v.as_array()
        .expect("pairs")
        .iter()
        .map(|p| (to_py(&p[0]), to_py(&p[1])))
        .collect()
}

fn opt_text(v: &Value) -> Option<PyStr> {
    v.as_str().map(cps)
}

/// `gen_doctor_store._check`: `to_dict()` with the details as pairs.
pub fn check_json(c: &Check) -> Value {
    let details: Vec<Value> = c
        .details
        .iter()
        .map(|(k, v)| json!([py_json(k), py_json(v)]))
        .collect();
    json!({
        "id": c.id,
        "status": c.status.as_str(),
        "summary": text(&c.summary),
        "remedy": c.remedy.as_deref().map(text),
        "details": details,
    })
}

fn spelled(v: Value, root: &Path) -> Value {
    fn walk(v: Value, root: &str) -> Value {
        match v {
            Value::String(s) => Value::String(s.replace(root, "<T>")),
            Value::Array(a) => Value::Array(a.into_iter().map(|x| walk(x, root)).collect()),
            Value::Object(o) => {
                Value::Object(o.into_iter().map(|(k, x)| (k, walk(x, root))).collect())
            }
            other => other,
        }
    }
    walk(v, root.to_str().expect("utf-8"))
}

fn key_name(k: &Value) -> Option<&'static str> {
    k.as_str()
        .map(|k| &*Box::leak(k.to_owned().into_boxed_str()))
}

fn sqlite_error(class: &str, code: i32, message: &str) -> rusqlite::Error {
    let e = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), Some(message.into()));
    let made = failure_of(&e).expect("an SQLite failure").0;
    assert_eq!(made, class, "code {code} is not a {class}");
    e
}

/// What `admit` refuses on a connection in memory made by `sql`.
fn admitted(sql: &str) -> Refusal {
    let mut conn = Connection::open_in_memory().expect("memory");
    conn.execute_batch(sql).expect("script");
    admitted_on(&mut conn)
}

fn admitted_on(conn: &mut Connection) -> Refusal {
    let deadline = admission::install(conn).expect("install");
    match admission::admit(conn, &deadline) {
        Err(AdmitError::Refused(r)) => r,
        other => panic!("not refused: {other:?}"),
    }
}

/// The hex text's bytes.
fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

/// What the row's `open` names (not `opened`), as `OpenFailure::from`
/// classifies it: the `StoreError` with what it does not carry of the
/// text (the undecodable value, a `ValueError`'s message).
fn open_failure(spec: &Value, path: &Path, version: &str) -> OpenFailure {
    let undecodable = spec["not_utf8"].as_str().map(unhex);
    let said = Said {
        undecodable: undecodable.as_deref(),
        message: spec["message"].as_str(),
    };
    OpenFailure::from(store_error(spec, path), path, version, said)
}

/// The `StoreError` the row's `open` names (not `opened`); `path` is the
/// store file, which a vanished store's row opens for real.
fn store_error(spec: &Value, path: &Path) -> StoreError {
    if spec.get("restore").is_some() {
        return StoreError::RestoreRunning;
    }
    if spec.get("changed").is_some() {
        return StoreError::Changed;
    }
    if spec.get("vanished").is_some() {
        // Nothing is at the literal `<T>` path: the open's own error.
        return match StoreFile::open(path) {
            Ok(_) => panic!("nothing there"),
            Err(e) => e,
        };
    }
    if spec.get("not_utf8").is_some() {
        return StoreError::NotUtf8 {
            table: "meta",
            column: "value",
        };
    }
    if let Some(sql) = spec.get("admit") {
        return StoreError::Admission(admitted(sql.as_str().unwrap()));
    }
    if let Some(why) = spec.get("refused") {
        return StoreError::Admission(Refusal {
            why: why.as_str().unwrap().to_owned(),
            timed_out: spec["timed_out"].as_bool().unwrap(),
            holds_meta: None,
            later: None,
            reference_raises: None,
        });
    }
    if let Some(raised) = spec.get("operational") {
        let raised = raised.as_str().unwrap();
        return StoreError::Admission(Refusal {
            why: format!("{UNREADABLE}{raised})"),
            timed_out: false,
            holds_meta: None,
            later: None,
            reference_raises: Some(raised.to_owned()),
        });
    }
    if let Some(v) = spec.get("version") {
        return StoreError::Version(StoreVersionError {
            message: v[0].as_str().unwrap().to_owned(),
            key: key_name(&v[1]),
            needed: v[2].as_i64(),
        });
    }
    if let Some(s) = spec.get("sqlite") {
        let code = i32::try_from(s[1].as_i64().unwrap()).unwrap();
        return StoreError::Sqlite(sqlite_error(
            s[0].as_str().unwrap(),
            code,
            s[2].as_str().unwrap(),
        ));
    }
    if let Some(o) = spec.get("os") {
        return StoreError::Io(match o[0].as_i64() {
            Some(n) => io::Error::from_raw_os_error(i32::try_from(n).unwrap()),
            None => io::Error::other(o[1].as_str().unwrap().to_owned()),
        });
    }
    if let Some(v) = spec.get("value") {
        return StoreError::Refused(v.as_str().unwrap().to_owned());
    }
    StoreError::Py(match spec["py"].as_str().unwrap() {
        "ValueError" => PyError::ValueError,
        "TypeError" => PyError::TypeError,
        "OverflowError" => PyError::OverflowError,
        "RecursionError" => PyError::RecursionError,
        other => panic!("py {other}"),
    })
}

fn int_value(v: &Value) -> PyValue {
    match v {
        Value::String(s) => PyValue::int_from_decimal(s).expect("a decimal"),
        other => PyValue::int(i128::from(other.as_i64().expect("an int"))),
    }
}

fn opened(spec: &Value, dir: &Path) -> Opened {
    let status = &spec["status"];
    let key = &spec["key"];
    let int = |k: &str| status[k].as_i64().unwrap();
    Opened {
        store_id: cps(status["store_id"].as_str().unwrap()),
        schema_version: int_value(&status["schema_version"]),
        memories: int("memories"),
        tombstones: int("tombstones"),
        episodes: int("episodes"),
        log_rows: int("log_rows"),
        size_bytes: status["size_bytes"].as_u64().unwrap(),
        status_head_seq: (!spec["head_seq"].is_null()).then(|| int_value(&spec["head_seq"])),
        orphans: spec["orphans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| dir.join(o.as_str().unwrap()))
            .collect(),
        key: KeyView {
            present: key["present"].as_bool().unwrap(),
            summary: cps(key["summary"].as_str().unwrap()),
            remedy: opt_text(&key["remedy"]),
            details: pairs(&key["details"]),
        },
        keys_dir: PathBuf::from(spec["keys_dir"].as_str().unwrap()),
        head_path: PathBuf::from(spec["head_path"].as_str().unwrap()),
        head: spec["head"].as_array().map(|h| Head {
            seq: int_value(&h[0]),
            mac: cps(h[1].as_str().unwrap()),
        }),
        tail: spec["tail"]
            .as_array()
            .map(|t| (t[0].as_i64().unwrap(), cps(t[1].as_str().unwrap()))),
        index: report(spec["memories_index"].as_u64().unwrap()),
    }
}

fn report(memories: u64) -> IndexReport {
    IndexReport {
        pages: Vec::new(),
        fts: None,
        tokenizer: None,
        memories,
        seconds: 0.0,
    }
}

fn answer(result: Result<Vec<Check>, Escaped>) -> Value {
    match result {
        Ok(checks) => Value::Array(checks.iter().map(check_json).collect()),
        Err(Escaped::Open(class)) => json!({"raises": class}),
        Err(Escaped::Read(CheckError::Sqlite(e))) => {
            json!({"raises": failure_of(&e).expect("SQLite's").0})
        }
        Err(Escaped::Read(other)) => panic!("read raised {other:?}"),
    }
}

fn store_row(case: &Value, version: &str) -> Value {
    let dir = PathBuf::from(format!("<T>/{}", case["dir"].as_str().unwrap()));
    let store_file = dir.join("memory.sqlite");
    let mut ctx = Context {
        directory: Some(dir.clone()),
        ..Context::default()
    };
    let spec = &case["open"];
    let bundle = case["bundle"].as_str().map(|b| dir.join(b));
    let result = check_store(
        &mut ctx,
        |p| {
            assert_eq!(p, store_file);
            Found::File
        },
        |_| panic!("a store file is there"),
        |_| bundle,
        |_| spec.get("unfinished").is_some(),
        |p| match spec.get("opened") {
            Some(o) => Ok(o),
            None => Err(open_failure(spec, p, version)),
        },
        |o| match o["read_raises"].as_str() {
            Some(class) => {
                let code = if class == "OperationalError" { 1 } else { 11 };
                Err(CheckError::Sqlite(sqlite_error(
                    class,
                    code,
                    "status raised",
                )))
            }
            None => Ok(opened(o, &dir)),
        },
    );
    let index = ctx.index.as_ref().map(|r| r.memories);
    let mut row = case.clone();
    row["r"] = answer(result);
    row["index"] = json!(index);
    row
}

fn state(name: &str) -> State {
    match name {
        "clear" => State::Clear,
        "running" => State::Running,
        "unfinished" => State::Unfinished,
        other => panic!("state {other}"),
    }
}

fn restore_row(case: &Value) -> Value {
    let ctx = Context {
        directory: case["dir"]
            .as_str()
            .map(|d| PathBuf::from(format!("<T>/{d}"))),
        ..Context::default()
    };
    let mut asked = Vec::new();
    let result = check_restore(&ctx, |p| {
        asked.push(json!(p.to_str().unwrap()));
        if case["raises"].as_bool().unwrap() {
            return Err("PermissionError");
        }
        let f = &case["finding"];
        Ok(Finding {
            state: state(f[0].as_str().unwrap()),
            summary: cps(f[1].as_str().unwrap()),
            remedy: opt_text(&f[2]),
            details: pairs(&f[3]),
        })
    });
    let mut row = case.clone();
    row["asked"] = Value::Array(asked);
    row["r"] = match result {
        Ok(c) => check_json(&c),
        Err(class) => json!({"raises": class}),
    };
    row
}

fn index_row(case: &Value) -> Value {
    let mut ctx = Context {
        directory: case["dir"]
            .as_str()
            .map(|d| PathBuf::from(format!("<T>/{d}"))),
        ..Context::default()
    };
    ctx.index = case["memories"].as_u64().map(report);
    let found = match case["at"].as_str() {
        Some("file") => Found::File,
        Some("dir") => Found::NotAFile,
        _ => Found::Absent,
    };
    let check = check_index(
        &ctx,
        |_| found,
        |_| false,
        |_| panic!("the store check's report is there"),
    )
    .expect("no raise");
    let mut row = case.clone();
    row["r"] = check_json(&check);
    row
}

#[test]
fn doctor_store_every_case() {
    let name = "doctor_store.jsonl";
    let mut lines = jsonl(name);
    let header = lines.remove(0);
    assert_eq!(header["cases"].as_u64(), Some(lines.len() as u64));
    assert_eq!(
        header["live"].as_str().unwrap(),
        bettermemory_core::lexicon::python_tokenizer_fingerprint()
    );
    let version = header["version"].as_str().unwrap();
    let mut failures = Vec::new();
    let mut kinds = std::collections::BTreeMap::new();
    for (i, case) in lines.iter().enumerate() {
        let kind = case["k"].as_str().unwrap();
        *kinds.entry(kind).or_insert(0) += 1;
        let got = match kind {
            "store" => store_row(case, version),
            "restore" => restore_row(case),
            "index" => index_row(case),
            other => panic!("kind {other}"),
        };
        if got != *case {
            failures.push(format!(
                "#{i} {kind} {}:\n native    {}\n reference {}",
                case["case"], got["r"], case["r"]
            ));
        }
    }
    assert!(kinds.get("store").copied().unwrap_or(0) > 0);
    Ledger::new("golden_doctor_store", name).settle(lines.len(), &failures);
}

fn not_a_database(path: &Path) {
    std::fs::write(path, vec![b'x'; 4096]).expect("write");
}

fn first_page_corrupt(path: &Path) {
    let conn = Connection::open(path).expect("create");
    conn.execute_batch("CREATE TABLE t(x)").expect("table");
    drop(conn);
    let mut data = std::fs::read(path).expect("read");
    data[100] = 0x99;
    std::fs::write(path, data).expect("write");
}

#[test]
fn doctor_store_sqlite_every_case() {
    let name = "doctor_store_sqlite.jsonl";
    let mut lines = jsonl(name);
    let header = lines.remove(0);
    assert_eq!(header["cases"].as_u64(), Some(lines.len() as u64));
    let base = scratch("dsq");
    let root = base.0.clone();
    let mut failures = Vec::new();
    for (i, case) in lines.iter().enumerate() {
        let dir = root.join(case["case"].as_str().unwrap());
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("memory.sqlite");
        match case["how"].as_str().unwrap() {
            "junk" => not_a_database(&file),
            _ => first_page_corrupt(&file),
        }
        let mut ctx = Context {
            directory: Some(dir.clone()),
            ..Context::default()
        };
        let result = check_store(
            &mut ctx,
            |_| Found::File,
            |_| panic!("a store file is there"),
            |_| None,
            |_| false,
            |p| -> Result<(), OpenFailure> {
                let mut conn = Connection::open(p).expect("open");
                let refusal = admitted_on(&mut conn);
                Err(OpenFailure::from(
                    StoreError::Admission(refusal),
                    p,
                    "0.0.0+fixture",
                    Said::default(),
                ))
            },
            |()| panic!("refused"),
        );
        let mut row = case.clone();
        row["r"] = spelled(answer(result), &root);
        if row != *case {
            failures.push(format!(
                "#{i} {}:\n native    {}\n reference {}",
                case["case"], row["r"], case["r"]
            ));
        }
    }
    drop(base);
    Ledger::new("golden_doctor_store", name).settle(lines.len(), &failures);
}
