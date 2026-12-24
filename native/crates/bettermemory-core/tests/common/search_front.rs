//! The harness of `handler_search_front_platform.jsonl`
//! (`gen_handler_search_front`): `search_store.jsonl`'s main and big
//! stores rebuilt from its header (the main one with that file's recipe
//! after its rows, and a row's own statements after that), the admission double
//! that answers from the data `search_store.jsonl` pins, the recorder
//! double, the scripted session effects, the drift read of a caller with
//! no repository, and the generator's `compact` spelling of a value.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bettermemory_core::attestation_paths::Paths;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::handlers::search_request::front::{
    begin_with, front, Behavior, Deps, Front, FrontError, Host, Request,
};
use bettermemory_core::handlers::search_request::width::Width;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::response_rows::ResponseBuilder;
use bettermemory_core::search::hit::Drift;
use bettermemory_core::search::outer::{Admission, EffectError};
use bettermemory_core::session::{self, SessionState};
use bettermemory_core::store::exception::StoreException;
use bettermemory_core::store::pool::{self, PoolReader};
use bettermemory_core::store::StoreFile;
use bettermemory_core::unicode;
use bettermemory_core::use_tokens::{Row, UseLog};
use bettermemory_core::verify_anchoring::anchor::AnchorPaths;
use bettermemory_core::verify_anchoring::detect::DriftError;
use bettermemory_core::verify_anchoring::passes::ReadAnchor;
use bettermemory_core::verify_anchoring::report::PathDriftReport;
use serde_json::{json, Value};

use super::{jsonl, stores};

/// The golden file of the `front` rows, whose header holds the recipe.
pub const FRONT_FILE: &str = "handler_search_front_platform.jsonl";

pub fn cps(s: &str) -> PyStr {
    unicode::cps(s)
}

/// A store of `search_store.jsonl`, rebuilt in a scratch directory. The
/// store is declared before the directory, so it is closed before the
/// directory is removed (fields drop in declaration order; Windows
/// refuses to remove an open file).
pub struct Opened {
    pub store: StoreFile,
    /// The store's file.
    pub file: PathBuf,
    pub admissions: HashMap<String, pool::Admission>,
    pub _dir: stores::Scratch,
}

fn json_value(v: &Value) -> rusqlite::types::Value {
    match v {
        Value::Null => rusqlite::types::Value::Null,
        Value::Number(n) => rusqlite::types::Value::Integer(n.as_i64().expect("an integer")),
        Value::String(t) => rusqlite::types::Value::Text(t.clone()),
        other => panic!("a column value: {other}"),
    }
}

/// `gen_store_path.rebuild_store`: the schema's tables, the rows, the rest
/// of the schema, the journal mode, then `recipe`.
pub fn rebuild(schema: &Value, tables: &Value, recipe: &[Value], path: &Path) {
    let conn = rusqlite::Connection::open(path).expect("create");
    conn.execute_batch(&format!(
        "PRAGMA page_size = {}",
        schema["page_size"].as_i64().expect("page_size")
    ))
    .expect("page size");
    for sql in schema["tables"].as_array().expect("tables") {
        conn.execute_batch(sql.as_str().expect("sql"))
            .expect("table");
    }
    for (table, content) in tables.as_object().expect("tables") {
        let rows = content["rows"].as_array().expect("rows");
        if rows.is_empty() {
            continue;
        }
        let columns: Vec<String> = content["columns"]
            .as_array()
            .expect("columns")
            .iter()
            .map(|c| format!("\"{}\"", c.as_str().expect("column")))
            .collect();
        let marks = vec!["?"; columns.len()].join(", ");
        let sql = format!(
            "INSERT INTO \"{table}\"({}) VALUES ({marks})",
            columns.join(", ")
        );
        let mut statement = conn.prepare(&sql).expect("insert");
        for row in rows {
            let values: Vec<_> = row
                .as_array()
                .expect("row")
                .iter()
                .map(json_value)
                .collect();
            statement
                .execute(rusqlite::params_from_iter(values))
                .expect("row");
        }
    }
    for sql in schema["rest"].as_array().expect("rest") {
        conn.execute_batch(sql.as_str().expect("sql"))
            .expect("statement");
    }
    let mode = schema["journal_mode"].as_str().expect("journal_mode");
    conn.query_row(&format!("PRAGMA journal_mode = {mode}"), [], |_| Ok(()))
        .expect("journal mode");
    for sql in recipe {
        conn.execute_batch(sql.as_str().expect("sql"))
            .expect("recipe");
    }
}

fn admission(data: &Value) -> pool::Admission {
    pool::Admission {
        projects: data["projects"]
            .as_object()
            .expect("projects")
            .iter()
            .map(|(k, v)| (k.clone(), v.as_bool().expect("bool")))
            .collect(),
        global_rows: data["global_rows"]
            .as_array()
            .expect("global_rows")
            .iter()
            .map(|pair| {
                let scopes = pair[0]
                    .as_array()
                    .expect("scopes")
                    .iter()
                    .map(|s| s.as_str().expect("scope").to_owned())
                    .collect();
                (scopes, pair[1].as_bool().expect("bool"))
            })
            .collect(),
    }
}

/// The store `name` (`main` or `big`) with `extra` SQL after it (the
/// main store's recipe first).
pub fn open(name: &str, extra: &[Value]) -> Opened {
    let store_header = &jsonl("search_store.jsonl")[0];
    let own = &jsonl(FRONT_FILE)[0];
    let (tables, mut recipe, admissions) = match name {
        "main" => (
            &store_header["store"]["tables"],
            own["recipe"].as_array().expect("recipe").clone(),
            &store_header["admissions"],
        ),
        "big" => {
            let entry = &store_header["stores"]["big"];
            (
                &entry["tables"],
                entry["recipe"].as_array().expect("recipe").clone(),
                &entry["admissions"],
            )
        }
        other => panic!("no store {other}"),
    };
    recipe.extend_from_slice(extra);
    let dir = stores::scratch("search-front");
    let path = dir.0.join("store");
    std::fs::create_dir_all(&path).expect("dir");
    let file = path.join("memory.sqlite");
    rebuild(&store_header["schema"], tables, &recipe, &file);
    let store = StoreFile::open(&file).expect("the store opens");
    Opened {
        store,
        file,
        admissions: admissions
            .as_object()
            .expect("admissions")
            .iter()
            .map(|(k, v)| (k.clone(), admission(v)))
            .collect(),
        _dir: dir,
    }
}

/// A recipe statement that leaves the store out of WAL mode, so the
/// store's open reads the file itself rather than a private copy and a
/// later [`tamper`] reaches its connection.
pub const UNSHARED: &str = "PRAGMA journal_mode = DELETE";

/// Runs `sql` on the store's file through a connection of its own, which
/// may write where the store's own connection is read only (a test's way
/// to give a store a shape the store's open would refuse, or to change it
/// mid-search).
pub fn tamper(file: &Path, sql: &str) {
    rusqlite::Connection::open(file)
        .expect("a writing connection")
        .execute_batch(sql)
        .expect("the statements");
}

/// The generator's `_Admission`: the table's answers, each record's home
/// read from its `homes` row when primed; every call logged.
pub struct Adm<'a> {
    pub table: &'a pool::Admission,
    pub conn: &'a rusqlite::Connection,
    pub homes: HashMap<String, Option<String>>,
    pub calls: Vec<String>,
    /// SQL run on the store's file (`tamper`) when the ranking primes
    /// the admission: a test's way to change the store after the pool
    /// was drawn.
    pub on_prime: Option<(&'a Path, &'a str)>,
}

impl<'a> Adm<'a> {
    pub fn new(table: &'a pool::Admission, conn: &'a rusqlite::Connection) -> Adm<'a> {
        Adm {
            table,
            conn,
            homes: HashMap::new(),
            calls: Vec::new(),
            on_prime: None,
        }
    }
}

impl Admission for Adm<'_> {
    fn prime(&mut self, record_ids: &[String]) -> Result<(), EffectError> {
        self.calls.push(format!("prime {}", record_ids.len()));
        if let Some((file, sql)) = self.on_prime.take() {
            tamper(file, sql);
        }
        for id in record_ids {
            let project: Option<String> = self
                .conn
                .query_row("SELECT project FROM homes WHERE record_id = ?", [id], |r| {
                    r.get(0)
                })
                .ok();
            self.homes.insert(id.clone(), project);
        }
        Ok(())
    }
    fn home(&mut self, record_id: &str) -> Result<Option<PyStr>, EffectError> {
        Ok(self
            .homes
            .get(record_id)
            .cloned()
            .flatten()
            .map(|p| cps(&p)))
    }
    fn admits_row(
        &mut self,
        scopes: &[PyStr],
        recorded: Option<&[u32]>,
    ) -> Result<bool, EffectError> {
        let scopes: Vec<String> = scopes
            .iter()
            .filter_map(|s| unicode::to_string(s))
            .collect();
        let recorded = recorded.and_then(unicode::to_string);
        Ok(self.table.admits_row(&scopes, recorded.as_deref()))
    }
}

/// The generator's `_Recorder`: rows kept, the request's session.
pub struct Rec {
    pub session: PyStr,
    pub rows: Vec<(String, Row)>,
}

impl UseLog for Rec {
    fn record(&mut self, kind: &str, fields: Row) -> Result<(), StoreException> {
        self.rows.push((kind.to_owned(), fields));
        Ok(())
    }
    fn session_for_request(&mut self) -> PyStr {
        self.session.clone()
    }
    fn events_backward(
        &mut self,
        _: &mut dyn FnMut(Result<Row, StoreException>) -> std::ops::ControlFlow<()>,
    ) {
    }
}

/// A fixed clock and token source for the session.
pub struct Fx;

impl session::Effects for Fx {
    fn time(&mut self) -> f64 {
        1_780_000_000.0
    }
    fn token_hex8(&mut self) -> String {
        "0123456789abcdef".to_owned()
    }
}

/// The drift read of a caller with no repository: no record anchored and
/// none with an origin root, so nothing is checked (the empty report).
/// Each call is counted.
#[derive(Default)]
pub struct Unrooted {
    pub calls: RefCell<usize>,
}

impl Drift for Unrooted {
    fn detect(
        &mut self,
        _body: &[u32],
        _verified: &Paths,
        _absent: &Paths,
        worktree_root: Option<&[u32]>,
        anchor: Option<&dyn ReadAnchor>,
    ) -> Result<PathDriftReport, DriftError> {
        assert!(
            worktree_root.is_none() && anchor.is_none(),
            "an unrooted read"
        );
        *self.calls.borrow_mut() += 1;
        Ok(PathDriftReport::default())
    }
}

/// Path checks no anchor asks.
pub struct NoPaths;

impl AnchorPaths for NoPaths {
    fn expected_home(&self, _: &str, _: &[PyStr]) -> bool {
        unreachable!("no anchor")
    }
    fn relative_under(&self, _: &str, _: Option<&str>) -> Option<String> {
        unreachable!("no anchor")
    }
    fn inside(&self, _: &str, _: &str) -> bool {
        unreachable!("no anchor")
    }
}

/// The generator's `compact`.
pub fn compact(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(t) => json!(t.parse::<i64>().expect("a small int")),
        PyValue::Float(f) => json!({"f": format!("{:016x}", f.to_bits())}),
        PyValue::Str(s) | PyValue::Path(s) => json!(unicode::to_string(s).expect("text")),
        PyValue::DateTime(d) => json!({"dt": d.isoformat()}),
        PyValue::List(items) | PyValue::Tuple(items) => {
            Value::Array(items.iter().map(compact).collect())
        }
        PyValue::Dict(items) => json!({"d": items
            .iter()
            .map(|(k, v)| json!([compact(k), compact(v)]))
            .collect::<Vec<_>>()}),
    }
}

/// A recorder's row as the generator writes it: `[kind, {"d": pairs}]`.
pub fn row_json(kind: &str, fields: &Row) -> Value {
    json!([kind, compact(&PyValue::Dict(fields.clone()))])
}

/// A JSON request value as Python reads it.
pub fn py(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => PyValue::int(i128::from(i)),
            None => PyValue::Float(n.as_f64().expect("a number")),
        },
        Value::String(s) => PyValue::str(s),
        Value::Array(items) => PyValue::List(items.iter().map(py).collect()),
        Value::Object(m) => {
            PyValue::Dict(m.iter().map(|(k, v)| (PyValue::str(k), py(v))).collect())
        }
    }
}

/// One front run's inputs, as a `front` row names them.
pub struct Case<'a> {
    pub opened: &'a Opened,
    pub who: &'a str,
    pub request: &'a Value,
    pub extra: &'a Value,
}

/// The front's answer and the recorder after it.
pub struct Ran {
    pub result: Result<Front, FrontError>,
    pub state: Arc<SessionState>,
    pub rec: Rec,
    pub drift_calls: usize,
    pub admission_calls: Vec<String>,
}

fn scopes(v: &Value) -> Option<Vec<PyStr>> {
    v.as_array()
        .map(|a| a.iter().map(|s| cps(s.as_str().expect("scope"))).collect())
}

/// The front over one case, the clock at `now`.
pub fn run(case: &Case<'_>, now: DateTime) -> Ran {
    run_with(case, &mut move || now, None)
}

/// The front over one case with its own clock, and `on_prime` run on the
/// store when the ranking primes the admission.
pub fn run_with(
    case: &Case<'_>,
    clock: &mut dyn FnMut() -> DateTime,
    on_prime: Option<&str>,
) -> Ran {
    let req = case.request;
    let extra = case.extra;
    let width = req.get("max_results").map_or(PyValue::None, py);
    let mode = req.get("mode").map_or(PyValue::None, py);
    let default_width = PyValue::int(i128::from(
        extra
            .get("default_max_results")
            .and_then(Value::as_i64)
            .unwrap_or(5),
    ));
    let default_mode = PyValue::str(
        extra
            .get("search_mode")
            .and_then(Value::as_str)
            .unwrap_or("hybrid"),
    );
    let scope_list = req.get("scopes").and_then(scopes);
    let exclude_list = req.get("exclude_scopes").and_then(scopes);
    let request = Request {
        query: req["query"].as_str().expect("query"),
        scopes: scope_list.as_deref(),
        exclude_scopes: exclude_list.as_deref(),
        max_results: Width::Value(&width),
        mode: &mode,
        auto_scope: req
            .get("auto_scope")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        since_prior_session: req
            .get("since_prior_session")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        client: req.get("client").and_then(Value::as_str),
        model: req.get("model").and_then(Value::as_str),
    };
    let mut fx = Fx;
    let state = Arc::new(SessionState::new(&mut fx));
    for scope in extra
        .get("disabled")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        state.lock().disable(cps(scope.as_str().expect("scope")));
    }
    let mut rec = Rec {
        session: cps(extra
            .get("session")
            .and_then(Value::as_str)
            .unwrap_or("s-request")),
        rows: Vec::new(),
    };
    let harness = extra.get("harness").and_then(Value::as_str).map(cps);
    let responses = ResponseBuilder {
        stale_after_days: 90,
    };
    let pools = PoolReader::new(&case.opened.store);
    let table = &case.opened.admissions[case.who];
    let mut adm = Adm::new(table, case.opened.store.connection());
    adm.on_prime = on_prime.map(|sql| (case.opened.file.as_path(), sql));
    let mut drift = Unrooted::default();
    let result = {
        let mut deps = Deps {
            store: &case.opened.store,
            pools: &pools,
            sessions: &state,
            session_key: None,
            session_fx: &mut fx,
            recorder: &mut rec,
            harness_session: harness.as_deref(),
            behavior: Behavior {
                default_max_results: Width::Value(&default_width),
                search_mode: &default_mode,
                recency_boost_half_life_days: 30.0,
                conversational: true,
            },
            responses: &responses,
            clock,
        };
        let host = Host {
            anchoring: None,
            paths: &NoPaths,
            drift: &mut drift,
        };
        begin_with(&mut deps, &request)
            .and_then(|begun| front(&mut deps, &request, begun, &mut adm, table, host))
    };
    let drift_calls = *drift.calls.borrow();
    Ran {
        result,
        state,
        rec,
        drift_calls,
        admission_calls: adm.calls,
    }
}

/// The error's class, as the generator writes it.
pub fn error_class(e: &FrontError) -> String {
    match e {
        FrontError::Request(r) => r.class.to_owned(),
        FrontError::Scope(_) | FrontError::Mode => "ValueError".to_owned(),
        FrontError::NaiveUpdated => "TypeError".to_owned(),
        other => format!("{other:?}"),
    }
}
