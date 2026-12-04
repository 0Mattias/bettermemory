//! Every case of `index_check.jsonl` and `index_check_sqlite.jsonl`
//! against `index_check` and `doctor_model`: stores the create makes,
//! edited by each case's script, checked on a plain or a read-only
//! connection; doctor's index check over scripted reports and front
//! branches; `from_findings`, the model, and `optimize` on a store free,
//! busy, read-only or holding a timeout that does not set. The outcome
//! reduction of `index_check.jsonl` (`gen_index_check._outcome`) is
//! applied here the same way. POSIX only: the create writes and checks
//! the key ring's modes.

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};

use bettermemory_core::doctor_model::{from_findings, not_checked, worst, Finding, Status};
use bettermemory_core::event_hook::BusyTimeout;
use bettermemory_core::index_check::{
    definition_match, doctor_check, fts_integrity, index_problems, index_report, make_again,
    optimize, optimize_apart, quick_check, sqlite_text, tokenizer_drift, CheckError, Found,
    IndexReport, Logged, OptimizeSide, Reopen, Unopened, NOT_MADE, NOT_READ, NO_TABLE,
    NULL_CHARACTER, ONE_STATEMENT,
};
use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::store::reads::{set_busy_timeout, ReadError};
use bettermemory_core::store::StoreError;
use common::jsonl;
use common::opened;
use common::parity::Ledger;
use common::stores::scratch;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};

fn cps(s: &str) -> Vec<u32> {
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

fn spelled(v: Value, root: &Path) -> Value {
    fn walk(v: Value, root: &str) -> Value {
        match v {
            Value::String(s) => Value::String(s.replace(root, "<root>")),
            Value::Array(a) => Value::Array(a.into_iter().map(|x| walk(x, root)).collect()),
            Value::Object(o) => {
                Value::Object(o.into_iter().map(|(k, x)| (k, walk(x, root))).collect())
            }
            other => other,
        }
    }
    walk(v, root.to_str().expect("utf-8"))
}

/// `gen_index_check._outcome`.
pub fn outcome(fts: Option<&str>) -> Value {
    match fts {
        None => Value::Null,
        Some(t) if t == NO_TABLE => json!(t),
        Some(t) => [NOT_READ, NOT_MADE]
            .iter()
            .find(|p| t.starts_with(**p))
            .map_or(json!("<check>"), |p| json!(format!("{p}<sqlite>"))),
    }
}

fn problems_outcome(problems: &[PyValue]) -> Value {
    let mut out = Vec::new();
    for p in problems {
        let mut v = py_json(p);
        let detail = v["detail"].as_str().map(str::to_owned);
        v["detail"] = if v["problem"] == "snapshot_unreadable" {
            json!("<sqlite>")
        } else {
            outcome(detail.as_deref())
        };
        out.push(v);
    }
    Value::Array(out)
}

fn made(dir: &Path, sql: &str) -> PathBuf {
    opened::made("created", dir);
    let file = dir.join("memory.sqlite");
    if !sql.is_empty() {
        let edit = Connection::open(&file).expect("edit");
        edit.execute_batch(sql).expect("the case's script");
    }
    file
}

fn connect(file: &Path, read_only: bool) -> Connection {
    if read_only {
        Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("ro")
    } else {
        Connection::open(file).expect("open")
    }
}

fn ticker(start: f64, step: f64) -> impl FnMut() -> f64 {
    let mut now = start;
    move || {
        let v = now;
        now += step;
        v
    }
}

fn drift_json(d: &Option<(Option<PyStr>, String)>) -> Value {
    match d {
        None => Value::Null,
        Some((stored, live)) => json!([stored.as_ref().map(|s| text(s)), live]),
    }
}

fn store_error_class(e: &StoreError) -> &'static str {
    match e {
        StoreError::Sqlite(_) | StoreError::NotUtf8 { .. } => "DatabaseError",
        StoreError::Py(PyError::TypeError) => "TypeError",
        StoreError::Py(other) => other.name(),
        _ => "other",
    }
}

fn raised(e: &CheckError) -> Value {
    match e {
        CheckError::Store(s) => json!({"raised": store_error_class(s)}),
        CheckError::Sqlite(_) => json!({"raised": "sqlite"}),
    }
}

/// A `store` row of `index_check.jsonl`.
fn store_row(case: &Value, dir: &Path) -> Value {
    let file = made(dir, case["sql"].as_str().unwrap());
    let conn = connect(&file, case["ro"].as_bool().unwrap());
    let pages = quick_check(&conn).expect("quick_check");
    let (fts, copied) = fts_integrity(&conn).expect("fts_integrity");
    let drift = match tokenizer_drift(&conn) {
        Ok(d) => drift_json(&d),
        Err(e) => json!({"raised": store_error_class(&e)}),
    };
    let mut clock = ticker(0.0, 1.0);
    let (report, problems) = match index_report(&conn, &mut clock) {
        Ok(r) => {
            let problems = problems_outcome(
                &index_problems(&conn, &mut ticker(0.0, 1.0)).expect("index_problems"),
            );
            (
                json!({"pages": !r.pages.is_empty(), "fts": outcome(r.fts.as_deref()),
                       "tokenizer": drift_json(&r.tokenizer), "memories": r.memories}),
                problems,
            )
        }
        Err(e) => (raised(&e), raised(&e)),
    };
    let mut got = json!({
        "k": "store", "case": case["case"], "sql": case["sql"], "ro": case["ro"],
        "pages": !pages.is_empty(), "fts": outcome(fts.as_deref()), "copied": copied,
        "drift": drift, "report": report, "problems": problems,
    });
    if case["pages"].is_null() {
        got["pages"] = Value::Null;
        got["problems"] = Value::Null;
        if got["report"].get("pages").is_some() {
            got["report"]["pages"] = Value::Null;
        }
    }
    got
}

fn report_of(spec: &Value, live: &str) -> IndexReport {
    let a = spec.as_array().unwrap();
    let tokenizer = a[2].as_array().map(|t| {
        let stored = t[0].as_str().map(cps);
        let l = t[1].as_str().unwrap();
        (
            stored,
            if l == "@live" {
                live.to_owned()
            } else {
                l.to_owned()
            },
        )
    });
    IndexReport {
        pages: a[0]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap().to_owned())
            .collect(),
        fts: a[1].as_str().map(str::to_owned),
        tokenizer,
        memories: a[3].as_u64().unwrap(),
        seconds: a[4].as_f64().unwrap(),
    }
}

fn doctor_row(case: &Value, root: &Path, live: &str) -> Value {
    let setup = case["setup"].as_str().unwrap();
    let directory = case["dir"].as_str().map(|d| root.join(d));
    if setup == "store" {
        let dir = directory.clone().unwrap();
        made(&dir, case["sql"].as_str().unwrap());
    }
    let found = match setup {
        "absent" => Found::Absent,
        "directory" => Found::NotAFile,
        _ => Found::File,
    };
    let report = case["report"]
        .as_array()
        .map(|_| report_of(&case["report"], live));
    let opened = case["open"].as_str().unwrap().to_owned();
    let check = doctor_check(
        directory.as_deref(),
        report,
        |_| found,
        |_| setup == "bundle",
        |path| match opened.as_str() {
            "restore" => Err(Unopened::RestoreRunning),
            "store" => {
                let conn = connect(path, true);
                index_report(&conn, &mut ticker(100.0, 0.125)).map_err(Unopened::Raised)
            }
            _ => Err(Unopened::DoesNotOpen),
        },
    )
    .expect("doctor_check");
    spelled(py_json(&check.to_dict()), root)
}

fn status(s: &str) -> Status {
    match s {
        "ok" => Status::Ok,
        "warn" => Status::Warn,
        "fail" => Status::Fail,
        other => panic!("status {other}"),
    }
}

fn to_py(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => PyValue::int(i128::from(n.as_i64().unwrap())),
        Value::String(s) => PyValue::str(s),
        Value::Array(a) => PyValue::List(a.iter().map(to_py).collect()),
        Value::Object(_) => panic!("no object"),
    }
}

fn findings_row(case: &Value) -> Value {
    let findings: Vec<Finding> = case["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| Finding {
            status: status(f[0].as_str().unwrap()),
            summary: cps(f[1].as_str().unwrap()),
            remedy: f[2].as_str().map(cps),
        })
        .collect();
    let details: Vec<(PyValue, PyValue)> = case["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kv| (to_py(&kv[0]), to_py(&kv[1])))
        .collect();
    py_json(&from_findings("x", &findings, cps("all ok"), &details).to_dict())
}

fn model_row(case: &Value) -> Value {
    let all = [Status::Ok, Status::Warn, Status::Fail];
    let rank: serde_json::Map<String, Value> = all
        .iter()
        .map(|s| (s.as_str().to_owned(), json!(s.rank())))
        .collect();
    let exit: serde_json::Map<String, Value> = all
        .iter()
        .map(|s| (s.as_str().to_owned(), json!(s.exit_code())))
        .collect();
    let worsts: Vec<Value> = case["worst"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            let given: Vec<Status> = w[0]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| status(s.as_str().unwrap()))
                .collect();
            json!([w[0], worst(&given).as_str()])
        })
        .collect();
    json!({"k": "model", "rank": rank, "exit_codes": exit, "worst": worsts,
           "not_checked": py_json(&not_checked("index", "why", "remedy").to_dict())})
}

/// A store as `gen_index_check._Held` holds one.
struct Held {
    conn: Connection,
    path: PathBuf,
    wait: f64,
}

impl BusyTimeout<ReadError> for Held {
    fn busy_timeout(&self) -> Option<f64> {
        Some(self.wait)
    }
    fn set_busy_timeout(&mut self, seconds: f64) -> Result<(), ReadError> {
        set_busy_timeout(&self.conn, seconds)?;
        self.wait = seconds;
        Ok(())
    }
}

impl OptimizeSide<ReadError> for Held {
    fn connection(&self) -> &Connection {
        &self.conn
    }
    fn path(&self) -> &Path {
        &self.path
    }
}

/// `gen_index_check._seconds` read back: None is NaN, `"inf"` infinity.
fn seconds_of(v: &Value) -> f64 {
    match v {
        Value::String(s) if s == "inf" => f64::INFINITY,
        other => other.as_f64().unwrap_or(f64::NAN),
    }
}

/// `gen_index_check._seconds`.
fn seconds_json(x: f64) -> Value {
    if x.is_nan() {
        Value::Null
    } else if x == f64::INFINITY {
        json!("inf")
    } else {
        json!(x)
    }
}

fn line(logged: &Logged, root: &Path, sqlite_words: bool) -> Value {
    let mut t = text(&logged.text).replace(root.to_str().unwrap(), "<root>");
    if sqlite_words && t.contains("skipped: ") {
        t = format!("{}skipped: <sqlite>", t.split("skipped: ").next().unwrap());
    }
    json!([logged.level, t])
}

fn optimize_row(case: &Value, root: &Path) -> Value {
    let name = case["case"].as_str().unwrap();
    let held = case["held"].as_str().unwrap();
    let dir = root.join(format!("opt_{name}"));
    let file = made(&dir, MEMORIES);
    let holder = (held == "busy").then(|| {
        let h = Connection::open(&file).unwrap();
        h.execute_batch("BEGIN IMMEDIATE").unwrap();
        h
    });
    let wait = seconds_of(&case["wait"]);
    let mut store = Held {
        conn: connect(&file, held == "read_only"),
        path: file.clone(),
        wait,
    };
    let mut clock = ticker(10.0, 0.0015);
    let mut reopened: Vec<(f64, bool)> = Vec::new();
    let (answer, logged) = if case["apart"].as_bool().unwrap() {
        let refusal = case["refusal"].as_str().map(str::to_owned);
        let slot = std::cell::RefCell::new(&mut reopened);
        optimize_apart(
            &file,
            "schedule",
            || match refusal.as_deref() {
                Some("sqlite") => Err(Reopen::Skipped("unable to open database file".into())),
                Some("os") => Err(Reopen::Skipped(
                    "[Errno 2] No such file or directory".into(),
                )),
                Some(_) => Err(Reopen::Skipped("refused".into())),
                None => {
                    let mut other = Held {
                        conn: Connection::open(&file).unwrap(),
                        path: file.clone(),
                        wait: 0.0,
                    };
                    other.set_busy_timeout(0.0).map_err(Reopen::Raised)?;
                    Ok(other)
                }
            },
            |other: Held| {
                slot.borrow_mut().push((other.wait, true));
                other.conn.close().map_err(|(_, e)| ReadError::Sqlite(e))
            },
            &mut clock,
        )
        .expect("optimize_apart")
    } else {
        optimize(&mut store, "shutdown", &mut clock).expect("optimize")
    };
    drop(holder);
    let stats: i64 = Connection::open(&file)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'sqlite_stat1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // A timeout that does not set is the answer over SQLite's refusal.
    let sqlite_words = (held == "busy" || held == "read_only") && wait.is_finite();
    let log = if logged.text.is_empty() {
        vec![]
    } else {
        vec![line(&logged, root, sqlite_words)]
    };
    json!({
        "k": "optimize", "case": name, "held": held, "apart": case["apart"],
        "wait": case["wait"], "refusal": case["refusal"], "r": answer,
        "after": seconds_json(store.wait),
        "reopened": reopened.iter().map(|(b, c)| json!([b, c])).collect::<Vec<_>>(),
        "stat1": stats > 0, "log": log,
    })
}

const MEMORIES: &str = "INSERT INTO memories(rowid, id, created, updated, confidence, body, \
body_fts, scopes_text, scopes_fts, scopes_json, provenance, source) VALUES \
(1, 'm1', 't', 't', 'high', 'b', 'alpha running beta', 's', 'scope one', '[]', 'p', 's'), \
(2, 'm2', 't', 't', 'high', 'b', 'gamma delta', 's', 'scope two', '[]', 'p', 's'), \
(3, 'm3', 't', 't', 'high', 'b', 'epsilon runs', 's', '', '[]', 'p', 's');";

/// Numbers compared as numbers: Python writes `0` where it holds an int.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

#[test]
fn index_check_every_case() {
    let name = "index_check.jsonl";
    let mut lines = jsonl(name);
    let header = lines.remove(0);
    assert_eq!(header["cases"].as_u64(), Some(lines.len() as u64));
    let live = header["live"].as_str().unwrap();
    assert_eq!(
        live,
        bettermemory_core::lexicon::python_tokenizer_fingerprint()
    );
    assert_eq!(header["no_table"], NO_TABLE);
    assert_eq!(header["prefixes"], json!([NOT_READ, NOT_MADE]));
    let base = scratch("idx");
    let root = base.0.clone();
    let mut failures = Vec::new();
    let mut stated = 0;
    for (i, case) in lines.iter().enumerate() {
        let kind = case["k"].as_str().unwrap();
        let (got, want) = match kind {
            "store" => {
                let dir = root.join(format!("s{i}"));
                let mut want = case.clone();
                if let Some(id) = want.as_object_mut().unwrap().remove("difference") {
                    want.as_object_mut().unwrap().remove("reference");
                    assert!(
                        header["stated_differences"]
                            .get(id.as_str().unwrap())
                            .is_some(),
                        "difference {id} is not in the header"
                    );
                    stated += 1;
                }
                (store_row(case, &dir), want)
            }
            "definitions" => {
                let r: Vec<Value> = case["r"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|d| json!([d[0], definition_match(&cps(d[0].as_str().unwrap()))]))
                    .collect();
                (json!(r), case["r"].clone())
            }
            "makes" => {
                let r: Vec<Value> = case["r"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|d| {
                        let scratch = Connection::open_in_memory().unwrap();
                        scratch
                            .execute_batch(
                                "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, body_fts TEXT, \
                                 scopes_fts TEXT)",
                            )
                            .unwrap();
                        let (made, said) = match make_again(&scratch, d[0].as_str().unwrap()) {
                            Ok(()) => ("made", Value::Null),
                            Err(e) => {
                                let t = sqlite_text(&e);
                                let own = t == ONE_STATEMENT || t == NULL_CHARACTER;
                                ("refused", json!(if own { t.as_str() } else { "<sqlite>" }))
                            }
                        };
                        let attached: i64 = scratch
                            .query_row("SELECT count(*) FROM pragma_database_list", [], |r| {
                                r.get(0)
                            })
                            .unwrap();
                        let tables: i64 = scratch
                            .query_row(
                                "SELECT count(*) FROM sqlite_master WHERE name = 'memories_fts'",
                                [],
                                |r| r.get(0),
                            )
                            .unwrap();
                        json!([d[0], made, attached, said, tables])
                    })
                    .collect();
                (json!(r), case["r"].clone())
            }
            "doctor" => (doctor_row(case, &root, live), case["r"].clone()),
            "findings" => (findings_row(case), case["r"].clone()),
            "model" => (model_row(case), case.clone()),
            "optimize" => (optimize_row(case, &root), case.clone()),
            other => panic!("kind {other}"),
        };
        if !same(&got, &want) {
            failures.push(format!(
                "#{i} {kind} {}:\n native    {got}\n reference {want}",
                case["case"]
            ));
        }
    }
    drop(base);
    let named = header["stated_differences"]
        .as_object()
        .map_or(0, |m| m.len());
    assert!(
        named == 0 || stated > 0,
        "the header names differences no row carries"
    );
    Ledger::new("golden_index_check", name).settle(lines.len(), &failures);
}

#[test]
fn index_check_sqlite_every_case() {
    let name = "index_check_sqlite.jsonl";
    let mut lines = jsonl(name);
    let header = lines.remove(0);
    assert_eq!(header["cases"].as_u64(), Some(lines.len() as u64));
    let base = scratch("idxs");
    let root = base.0.clone();
    let mut failures = Vec::new();
    for (i, case) in lines.iter().enumerate() {
        let dir = root.join(format!("w{i}"));
        let got = if case["k"] == "damaged" {
            damaged(case, &root)
        } else {
            let file = made(&dir, case["sql"].as_str().unwrap());
            let conn = connect(&file, case["ro"].as_bool().unwrap());
            let pages = quick_check(&conn).expect("quick_check");
            let (fts, copied) = fts_integrity(&conn).expect("fts_integrity");
            let problems = match index_problems(&conn, &mut ticker(0.0, 1.0)) {
                Ok(p) => Value::Array(p.iter().map(py_json).collect()),
                Err(e) => raised(&e),
            };
            json!({"k": "store", "case": case["case"], "sql": case["sql"], "ro": case["ro"],
                   "pages": pages, "fts": fts, "copied": copied, "problems": problems})
        };
        if !same(&checked(got.clone()), &checked(case.clone())) {
            failures.push(format!(
                "#{i} {}:\n native    {got}\n reference {case}",
                case["case"]
            ));
        }
    }
    drop(base);
    Ledger::new("golden_index_check", name).settle(lines.len(), &failures);
}

/// A row of `index_check_sqlite.jsonl` as compared: the texts whole,
/// but what FTS5's integrity-check itself said as its outcome. The
/// reference reads it after `sqlite3` resets the statement, and under
/// SQLite 3.50.4 that leaves the code's generic words ("database disk
/// image is malformed"); the port's SQLite (3.54.1, rusqlite's bundled
/// one) keeps FTS5's own ("fts5: checksum mismatch for table ...").
fn checked(mut row: Value) -> Value {
    if let Some(fts) = row.get("fts").and_then(Value::as_str).map(str::to_owned) {
        let kept = outcome(Some(&fts));
        if kept == "<check>" {
            row["fts"] = kept.clone();
            if let Some(problems) = row["problems"].as_array_mut() {
                for p in problems
                    .iter_mut()
                    .filter(|p| p["problem"] == "index_drift")
                {
                    p["detail"] = kept.clone();
                }
            }
        }
    }
    row
}

fn damaged(case: &Value, root: &Path) -> Value {
    let name = case["case"].as_str().unwrap();
    let dir = root.join(name);
    let file = made(&dir, case["sql"].as_str().unwrap());
    let edit = Connection::open(&file).unwrap();
    edit.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    edit.query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(()))
        .unwrap();
    let size: i64 = edit
        .query_row("PRAGMA page_size", [], |r| r.get(0))
        .unwrap();
    let size = size as usize;
    drop(edit);
    let byte = case["byte"].as_u64().unwrap() as u8;
    let mut data = std::fs::read(&file).unwrap();
    for span in case["spans"].as_array().unwrap() {
        let [page, from, to] = [0, 1, 2].map(|i| span[i].as_u64().unwrap() as usize);
        let at = (page - 1) * size;
        data[at + from..at + to].fill(byte);
    }
    std::fs::write(&file, data).unwrap();
    let conn = Connection::open(&file).unwrap();
    let pages = quick_check(&conn).unwrap();
    let (fts, copied) = fts_integrity(&conn).unwrap();
    let problems: Vec<Value> = index_problems(&conn, &mut ticker(0.0, 1.0))
        .unwrap()
        .iter()
        .map(py_json)
        .collect();
    drop(conn);
    let report = IndexReport {
        pages: pages.clone(),
        fts: fts.clone(),
        tokenizer: None,
        memories: copied,
        seconds: 0.5,
    };
    let check = doctor_check(
        Some(&dir),
        Some(report),
        |_| Found::File,
        |_| false,
        |_| Err(Unopened::DoesNotOpen),
    )
    .unwrap();
    json!({"k": "damaged", "case": name, "sql": case["sql"], "spans": case["spans"],
           "byte": byte, "pages": pages, "fts": fts, "copied": copied, "problems": problems,
           "check": spelled(py_json(&check.to_dict()), root)})
}
