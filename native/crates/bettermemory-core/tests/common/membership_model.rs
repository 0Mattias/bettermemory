//! The ops of `store_membership_model.jsonl`
//! (`tests/contract/gen_store_membership_model.py`, `_do`) run against the
//! native model bound to a native writing store, and what the tests of
//! the binding share: the store the fixture's cases open, a provider the
//! test can refill between steps, and the model over the binding.

#![allow(dead_code)]

use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::json::{self, DumpOptions};
use bettermemory_core::log::Key;
use bettermemory_core::membership::queries::ScopeReader;
use bettermemory_core::membership::{
    Error, LivenessSeam, Membership, MembershipStore, Options, Query,
};
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::caller::Val;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::store::open::open_for_writing;
use bettermemory_core::store::write::WriteError;
use bettermemory_core::unicode::{self, cps};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};

use super::common::gitobjects::sha;
use super::common::opened;
use super::common::rows::{refusal, Replay};
use super::common::stores::{scratch, Scratch};
use super::common::written;

pub type Model = Membership<MembershipBinding>;

/// The step's clocks and mints, refilled by the test before each step.
#[derive(Clone)]
pub struct Shared(pub Rc<RefCell<Replay>>);

impl Shared {
    pub fn new() -> Shared {
        Shared(Rc::new(RefCell::new(Replay::of(&json!({
            "log_clock": [], "wall_clock": [], "minted": []
        })))))
    }
}

impl Provider for Shared {
    fn store_id(&mut self) -> io::Result<String> {
        self.0.borrow_mut().store_id()
    }
    fn key(&mut self) -> io::Result<Key> {
        self.0.borrow_mut().key()
    }
    fn membership_store_id(&mut self) -> io::Result<String> {
        self.0.borrow_mut().membership_store_id()
    }
    fn now(&mut self) -> io::Result<DateTime> {
        self.0.borrow_mut().now()
    }
    fn wall_now(&mut self) -> io::Result<DateTime> {
        self.0.borrow_mut().wall_now()
    }
    fn engine_version(&self) -> String {
        self.0.borrow().engine_version()
    }
    fn ulid(&mut self) -> io::Result<String> {
        self.0.borrow_mut().ulid()
    }
}

/// A store `gen_store_open._made("created")` makes and the writing open
/// opens, its scratch folder, and its file.
pub struct Opened {
    pub dir: Scratch,
    pub root: PathBuf,
    pub case: PathBuf,
    pub file: PathBuf,
}

pub fn created(
    header: &Value,
    name: &str,
) -> (Opened, bettermemory_core::store::open::WritableStore) {
    let dir = scratch(name);
    let root = dir.0.clone();
    let case = root.join("c");
    let file = case.join("memory.sqlite");
    opened::made("created", &case);
    let provider = opened::provider(header);
    let store = open_for_writing(&file, &case.join("keys"), &provider).expect("the open");
    (
        Opened {
            dir,
            root,
            case,
            file,
        },
        store,
    )
}

/// The fixture's model: machine `M1`, session `s1`, every view
/// `missing`, every stamp `now`.
pub fn model(binding: &MembershipBinding, now: DateTime) -> Model {
    Membership::new(
        binding.clone(),
        cps("M1"),
        Options {
            liveness: LivenessSeam::Given(Box::new(|_, _| cps("missing"))),
            token_writer: None,
            now: Box::new(move || now),
            session: Some(cps("s1")),
        },
    )
}

/// What an op raised, by class.
pub fn class(e: &Error<WriteError>) -> String {
    match e {
        Error::Raised(r) => r.class.to_owned(),
        Error::Store(e) => refusal(e).0,
    }
}

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn text(v: &Value) -> PyStr {
    cps(v.as_str().expect("a text"))
}

fn arg(v: &Value) -> PyValue {
    written::payload(&serde_json::to_string(v).expect("json"))
}

fn val(v: &Val) -> PyValue {
    match v {
        Val::Null => PyValue::None,
        Val::Bool(b) => PyValue::Bool(*b),
        Val::Int(t) => PyValue::Int(t.clone()),
        Val::Real(f) => PyValue::Float(*f),
        Val::Text(t) => PyValue::Str(t.clone()),
        Val::Blob(_) => panic!("a blob"),
    }
}

fn opt(v: Option<PyStr>) -> PyValue {
    v.map_or(PyValue::None, PyValue::Str)
}

fn ids(op: &Value) -> Vec<PyStr> {
    if let Some(many) = op.get("many") {
        let prefix = many[0].as_str().expect("prefix");
        let n = many[1].as_u64().expect("count");
        let once: Vec<PyStr> = (0..n).map(|i| cps(&format!("{prefix}{i:04}"))).collect();
        return once.iter().chain(once.iter()).cloned().collect();
    }
    op["records"]
        .as_array()
        .expect("records")
        .iter()
        .map(text)
        .collect()
}

fn each(m: &mut Model, b: &MembershipBinding, ops: &Value) -> Result<PyValue, Error<WriteError>> {
    let mut out = Vec::new();
    for inner in ops.as_array().expect("ops") {
        out.push(run(m, b, inner)?);
    }
    Ok(PyValue::List(out))
}

fn last(m: &Model) -> PyValue {
    PyValue::int(i128::from(*m.rows().last().expect("a row written")))
}

/// `_do(model, store, op)`.
pub fn run(m: &mut Model, b: &MembershipBinding, op: &Value) -> Result<PyValue, Error<WriteError>> {
    let what = op["op"].as_str().expect("op");
    Ok(match what {
        "call" => m.call(|m| each(m, b, &op["do"]))?,
        "batch" => b.batch(&mut || each(m, b, &op["do"]))?,
        "try" => match run(m, b, &op["do"]) {
            Ok(v) => PyValue::Dict(vec![(s("returned"), v)]),
            Err(e) => PyValue::Dict(vec![(s("raised"), s(&class(&e)))]),
        },
        "put" => {
            m.put(op["kind"].as_str().expect("kind"), &arg(&op["row"]))?;
            last(m)
        }
        "delete" => {
            m.delete(op["kind"].as_str().expect("kind"), &arg(&op["key"]))?;
            last(m)
        }
        "event" => {
            let payload = arg(&op["payload"]);
            let PyValue::Dict(items) = &payload else {
                panic!("a payload")
            };
            let names: Vec<String> = items
                .iter()
                .map(|(k, _)| match k {
                    PyValue::Str(k) => unicode::to_string(k).expect("a name"),
                    other => panic!("a key {other:?}"),
                })
                .collect();
            let given = names
                .iter()
                .zip(items)
                .map(|(k, (_, v))| (k.as_str(), v.clone()))
                .collect();
            m.event(op["kind"].as_str().expect("kind"), given)?;
            last(m)
        }
        "mint" => {
            let p = m.mint_project(
                &text(&op["name"]),
                &text(&op["reason"]),
                None,
                None,
                None,
                false,
                false,
            )?;
            PyValue::Str(p.id)
        }
        "raise" => {
            return Err(Error::Raised(Raised {
                class: "Scripted",
                message: "scripted".into(),
            }))
        }
        "rows" => {
            let where_ = op.get("where").map(|w| match &arg(w) {
                PyValue::Dict(items) => items
                    .iter()
                    .map(|(k, v)| match k {
                        PyValue::Str(k) => (k.clone(), v.clone()),
                        other => panic!("a column {other:?}"),
                    })
                    .collect(),
                other => panic!("where {other:?}"),
            });
            let column_in = op.get("column_in").map(|c| match &arg(&c[1]) {
                PyValue::List(v) => (text(&c[0]), v.clone()),
                other => panic!("values {other:?}"),
            });
            let order_by = op["order_by"]
                .as_array()
                .into_iter()
                .flatten()
                .map(text)
                .collect();
            let query = Query {
                where_,
                column_in,
                order_by,
            };
            PyValue::List(
                b.membership_rows(op["table"].as_str().expect("table"), &query)
                    .map_err(Error::Store)?,
            )
        }
        "next_id" => PyValue::Str(
            b.next_membership_id(
                op["table"].as_str().expect("table"),
                op["prefix"].as_str().expect("prefix"),
            )
            .map_err(Error::Store)?,
        ),
        "next_number" => PyValue::int(i128::from(
            b.next_membership_number(
                op["table"].as_str().expect("table"),
                op["column"].as_str().expect("column"),
            )
            .map_err(Error::Store)?,
        )),
        "in_batch" => PyValue::Bool(b.in_batch()),
        "scopes" => {
            let mut found: Vec<(PyStr, Vec<PyStr>)> = b
                .declared_scopes(&ids(op))
                .map_err(Error::Store)?
                .into_iter()
                .collect();
            found.sort();
            PyValue::List(
                found
                    .into_iter()
                    .map(|(k, v)| {
                        PyValue::List(vec![
                            PyValue::Str(k),
                            PyValue::List(v.into_iter().map(PyValue::Str).collect()),
                        ])
                    })
                    .collect(),
            )
        }
        "project" => {
            let p = m.project(&text(&op["id"]))?;
            PyValue::List(vec![PyValue::Str(p.id), PyValue::Str(p.name)])
        }
        "projects" => PyValue::List(
            m.projects()?
                .into_iter()
                .map(|p| PyValue::Str(p.id))
                .collect(),
        ),
        "homes" => {
            let records: Vec<PyStr> = ids(op);
            PyValue::List(
                m.homes(&records)?
                    .into_iter()
                    .map(|(k, h)| {
                        let mut named: Vec<PyValue> = h.home.named.iter().map(val).collect();
                        named.sort_by(|a, b| match (a, b) {
                            (PyValue::Str(a), PyValue::Str(b)) => a.cmp(b),
                            _ => panic!("a named project that is no str"),
                        });
                        PyValue::List(vec![
                            PyValue::Str(k),
                            val(&h.home.project),
                            h.checkout,
                            PyValue::List(named),
                        ])
                    })
                    .collect(),
            )
        }
        "why" => {
            let w = m.why(&text(&op["record"]))?;
            PyValue::List(vec![
                PyValue::Str(w.text),
                PyValue::List(
                    w.rows
                        .iter()
                        .map(|r| PyValue::int(i128::from(r.seq)))
                        .collect(),
                ),
            ])
        }
        "retired_into" => {
            let k = m.checkout(&text(&op["checkout"]))?;
            opt(m.retired_into(&k)?)
        }
        "folded" => PyValue::List(
            m.folded(&text(&op["checkout"]))?
                .into_iter()
                .map(PyValue::Str)
                .collect(),
        ),
        "joined_silently" => PyValue::Bool(m.joined_silently_by_token(&text(&op["checkout"]))?),
        "sql" => {
            for statement in op["statements"].as_array().expect("statements") {
                let params: Vec<String> = statement[1]
                    .as_array()
                    .expect("params")
                    .iter()
                    .map(|p| p.as_str().expect("a text parameter").to_owned())
                    .collect();
                b.with_connection(|c| {
                    c.execute(
                        statement[0].as_str().expect("sql"),
                        rusqlite::params_from_iter(params),
                    )
                })
                .expect("sql");
            }
            PyValue::None
        }
        other => panic!("op {other} is not run here"),
    })
}

/// `encoded_json(value)`.
pub fn encoded(value: &PyValue) -> String {
    let text = json::dumps(value, DumpOptions::SORTED_ASCII_COMPACT).expect("dumps");
    unicode::to_string(&text).expect("ascii")
}

/// `answer(value)`: a list of more than 40 items as its count and
/// SHA-256, else its `encoded_json` text.
pub fn answer(value: &PyValue) -> Value {
    match value {
        PyValue::List(items) if items.len() > 40 => {
            json!({"count": items.len(), "sha256": sha(encoded(value).as_bytes())})
        }
        other => Value::String(encoded(other)),
    }
}

/// `gen_store_membership_model.TABLES`.
pub const TABLES: [&str; 12] = [
    "machines",
    "projects",
    "project_witnesses",
    "project_blobs",
    "project_remotes",
    "project_files",
    "declared_remotes",
    "checkouts",
    "checkout_views",
    "homes",
    "proposals",
    "native_membership_rows",
];

/// `_tables(file)`: each membership table that holds rows, read from
/// another connection.
pub fn tables(file: &Path) -> Value {
    let conn = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
    let mut out = serde_json::Map::new();
    for table in TABLES {
        let mut st = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .expect("prepare");
        let width = st.column_count();
        let mut rows = st.query([]).expect("query");
        let mut all = Vec::new();
        while let Some(r) = rows.next().expect("row") {
            let row = (0..width)
                .map(|i| match r.get_ref(i).expect("cell") {
                    ValueRef::Null => PyValue::None,
                    ValueRef::Integer(n) => PyValue::int(i128::from(n)),
                    ValueRef::Real(f) => PyValue::Float(f),
                    ValueRef::Text(t) => PyValue::str(std::str::from_utf8(t).expect("utf-8")),
                    ValueRef::Blob(_) => panic!("a blob in {table}"),
                })
                .collect();
            all.push(PyValue::List(row));
        }
        if all.is_empty() {
            continue;
        }
        let n = all.len();
        let text = encoded(&PyValue::List(all));
        let v = if n > 8 {
            json!({"count": n, "sha256": sha(text.as_bytes())})
        } else {
            Value::String(text)
        };
        out.insert(table.to_owned(), v);
    }
    Value::Object(out)
}
