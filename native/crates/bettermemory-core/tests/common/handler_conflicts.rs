//! What the conflicts handler's tests share: `gen_handler_conflicts`'
//! scripted store (`_Store`), its recorder, and one case run as
//! `_handler` runs it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use bettermemory_core::conflicts::{ConflictRows, ConflictWrites, QueueError, QueueStore, RawRow};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::handler_conflicts::{
    memory_conflicts, Args, ConflictStore, Deps, LoadError, MemberReads, MemberWrites, UpdateError,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{LinkType, Memory, MemoryLink};
use bettermemory_core::session::{Effects, SessionState};
use bettermemory_core::store::exception::StoreException;
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode;
use bettermemory_core::use_tokens::{Row, UseLog};
use serde_json::{json, Value};

use super::conflicts_queue::{dec, dt, enc, memory, tv};
use super::text_field;

fn get<'r>(row: &'r RawRow, key: &str) -> Option<&'r PyValue> {
    let key = PyValue::str(key);
    row.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
}

fn link_of(entry: &Value) -> MemoryLink {
    let kind = entry[0].as_str().expect("a link type");
    MemoryLink {
        link_type: LinkType::MEMBERS
            .iter()
            .find(|(v, _)| *v == kind)
            .expect("a link type")
            .1,
        target_id: match &dec(&entry[1]) {
            PyValue::Str(t) => t.clone(),
            other => panic!("a target that is no str: {other:?}"),
        },
        note: match &dec(&entry[2]) {
            PyValue::Str(t) => Some(t.clone()),
            _ => None,
        },
    }
}

/// A case's memory `{"i", "b", "l"}`.
pub fn member(m: &Value, u: &str) -> Memory {
    let mut out = memory(text_field(m, "i"), text_field(m, "b"), u);
    if let Some(links) = m.get("l") {
        out.links = links
            .as_array()
            .expect("links")
            .iter()
            .map(link_of)
            .collect();
    }
    out
}

/// A memory's links as the fixture spells them.
pub fn links_value(m: &Memory) -> Value {
    Value::Array(
        m.links
            .iter()
            .map(|l| {
                json!([
                    l.link_type.value(),
                    tv(&l.target_id),
                    l.note.as_ref().map_or(Value::Null, |n| tv(n))
                ])
            })
            .collect(),
    )
}

fn strs(v: Option<&Value>) -> Vec<PyStr> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|x| unicode::cps(x.as_str().expect("an id")))
                .collect()
        })
        .unwrap_or_default()
}

/// `gen_handler_conflicts._Store`.
#[derive(Debug, Default, Clone)]
pub struct Stub {
    pub mem: Vec<Memory>,
    pub dead: HashMap<PyStr, String>,
    pub ghost: Vec<PyStr>,
    pub table: Vec<RawRow>,
    pub count: Option<i64>,
    pub stale: Vec<PyStr>,
    pub boom: Option<(String, usize)>,
    pub race: Option<(usize, PyValue, Value)>,
    pub calls: Vec<Value>,
    pub n: HashMap<String, usize>,
    /// The writes in order, shared with a test's clock: `update` and
    /// `put` push their name here, so a clock that pushes its own shows
    /// where it was read among them.
    pub order: Rc<RefCell<Vec<&'static str>>>,
}

impl Stub {
    pub fn of(spec: &Value, u: &str) -> Stub {
        let mut stub = Stub {
            mem: spec
                .get("m")
                .and_then(Value::as_array)
                .map(|ms| ms.iter().map(|m| member(m, u)).collect())
                .unwrap_or_default(),
            ghost: strs(spec.get("ghost")),
            stale: strs(spec.get("stale")),
            count: spec.get("count").and_then(Value::as_i64),
            ..Stub::default()
        };
        if let Some(dead) = spec.get("dead").and_then(Value::as_object) {
            for (id, kind) in dead {
                stub.dead
                    .insert(unicode::cps(id), kind.as_str().expect("kind").to_owned());
            }
        }
        if let Some(rows) = spec.get("rows").and_then(Value::as_array) {
            stub.table = rows
                .iter()
                .map(|r| match &dec(r) {
                    PyValue::Dict(items) => items.clone(),
                    other => panic!("a row that is no dict: {other:?}"),
                })
                .collect();
        }
        if let Some(b) = spec.get("boom") {
            stub.boom = Some((
                b[0].as_str().expect("op").to_owned(),
                b[1].as_u64().expect("n") as usize,
            ));
        }
        if let Some(r) = spec.get("race") {
            stub.race = Some((r[0].as_u64().expect("n") as usize, dec(&r[1]), r[2].clone()));
        }
        stub
    }

    pub fn table_value(&self) -> Value {
        Value::Array(
            self.table
                .iter()
                .map(|r| enc(&PyValue::Dict(r.clone())))
                .collect(),
        )
    }

    pub fn links_value(&self) -> Vec<(PyStr, Value)> {
        self.mem
            .iter()
            .map(|m| (m.fields.id.clone(), links_value(m)))
            .collect()
    }

    /// Logs the call; true when it is the scripted failure.
    fn call(&mut self, op: &str, args: Vec<Value>) -> bool {
        let mut entry = vec![json!(op)];
        entry.extend(args);
        self.calls.push(Value::Array(entry));
        let n = self.n.entry(op.to_owned()).or_insert(0);
        *n += 1;
        matches!(&self.boom, Some((bop, at)) if bop == op && at == n)
    }

    fn boom() -> Failure {
        Failure::Other(unicode::cps("RuntimeError"))
    }
}

fn raised() -> QueueError {
    QueueError::Raised("RuntimeError".to_owned())
}

impl ConflictRows for Stub {
    fn list_conflicts(&mut self) -> Result<Vec<RawRow>, QueueError> {
        if self.call("list", Vec::new()) {
            return Err(raised());
        }
        if let Some((at, id, status)) = self.race.clone() {
            if at == self.n["list"] {
                if status.is_null() {
                    self.table.retain(|r| get(r, "id") != Some(&id));
                }
                for r in &mut self.table {
                    if get(r, "id") == Some(&id) {
                        let key = PyValue::str("status");
                        let slot = r.iter_mut().find(|(k, _)| *k == key).expect("a status");
                        slot.1 = dec(&status);
                    }
                }
            }
        }
        Ok(self.table.clone())
    }
    fn count_memories(&mut self) -> Result<i64, QueueError> {
        if self.call("count", Vec::new()) {
            return Err(raised());
        }
        Ok(self.count.unwrap_or(self.mem.len() as i64))
    }
}

impl ConflictWrites for Stub {
    fn put_conflict(&mut self, record: &PyValue, session: Option<&str>) -> Result<(), QueueError> {
        if self.call("put", vec![enc(record), json!(session)]) {
            return Err(raised());
        }
        self.order.borrow_mut().push("put");
        let PyValue::Dict(items) = record else {
            panic!("a record that is no dict")
        };
        let id = get(items, "id").expect("an id").clone();
        match self.table.iter_mut().find(|r| get(r, "id") == Some(&id)) {
            Some(slot) => *slot = items.clone(),
            None => self.table.push(items.clone()),
        }
        Ok(())
    }
    fn delete_conflict(&mut self, id: &[u32], session: Option<&str>) -> Result<(), QueueError> {
        if self.call("delete", vec![tv(id), json!(session)]) {
            return Err(raised());
        }
        let id = PyValue::Str(id.to_vec());
        self.table.retain(|r| get(r, "id") != Some(&id));
        Ok(())
    }
}

impl QueueStore for Stub {
    type Batch<'t> = Stub;
    fn batch<R>(
        &mut self,
        body: impl FnOnce(&mut Stub) -> Result<R, QueueError>,
    ) -> Result<R, QueueError> {
        self.calls.push(json!(["batch"]));
        let (table, mem) = (self.table.clone(), self.mem.clone());
        match body(self) {
            Ok(v) => {
                self.calls.push(json!(["commit"]));
                Ok(v)
            }
            Err(e) => {
                self.table = table;
                self.mem = mem;
                self.calls.push(json!(["rollback", e.class()]));
                Err(e)
            }
        }
    }
}

impl MemberReads for Stub {
    fn load_one(&mut self, id: &[u32]) -> Result<Memory, LoadError> {
        if self.call("load", vec![tv(id)]) {
            return Err(LoadError::Failed(Stub::boom()));
        }
        let name = unicode::to_string(id).unwrap_or_default();
        let kind = if self.ghost.iter().any(|g| g == id) {
            Some("tomb")
        } else {
            self.dead.get(id).map(String::as_str)
        };
        let gone = |text: String| Err(LoadError::Absent(vec![PyValue::str(&text)]));
        match kind {
            Some("nf") => return gone(format!("no memory with id {name}")),
            Some("tomb") => return gone(format!("memory {name} was removed: gone")),
            _ => {}
        }
        match self.mem.iter().find(|m| m.fields.id == id) {
            Some(m) => Ok(m.clone()),
            None => gone(format!("no memory with id {name}")),
        }
    }
}

impl MemberWrites for Stub {
    fn update(&mut self, memory: Memory, preserve: bool) -> Result<(), UpdateError> {
        let id = memory.fields.id.clone();
        if self.call(
            "update",
            vec![tv(&id), links_value(&memory), json!(preserve)],
        ) {
            return Err(UpdateError::Failed(Stub::boom()));
        }
        self.order.borrow_mut().push("update");
        let slot = self
            .mem
            .iter_mut()
            .find(|m| m.fields.id == id)
            .expect("an update of a stored memory");
        if self.stale.contains(&id) {
            let text = format!(
                "memory {} was updated concurrently (your snapshot is stale; stored updated={})",
                unicode::to_string(&id).unwrap_or_default(),
                slot.fields.updated.isoformat()
            );
            return Err(UpdateError::Concurrent(unicode::cps(&text)));
        }
        *slot = memory;
        Ok(())
    }
}

impl ConflictStore for Stub {
    fn load_all(&mut self) -> Result<Vec<Memory>, Failure> {
        if self.call("load_all", Vec::new()) {
            return Err(Stub::boom());
        }
        Ok(self.mem.clone())
    }
}

/// `gen_handler_conflicts._Recorder`.
#[derive(Default)]
pub struct Recorder {
    pub w: Vec<Value>,
}

impl UseLog for Recorder {
    fn record(&mut self, kind: &str, fields: Row) -> Result<(), StoreException> {
        self.w.push(json!([kind, enc(&PyValue::Dict(fields))]));
        Ok(())
    }
    fn session_for_request(&mut self) -> PyStr {
        unicode::cps("sess_fixture")
    }
    fn events_backward(
        &mut self,
        _: &mut dyn FnMut(Result<Row, StoreException>) -> std::ops::ControlFlow<()>,
    ) {
    }
}

/// `gen_session._Fx(0)` at time 1000.
pub struct Fx {
    pub n: u64,
}

impl Effects for Fx {
    fn time(&mut self) -> f64 {
        1000.0
    }
    fn token_hex8(&mut self) -> String {
        self.n += 1;
        format!("{:016x}", self.n)
    }
}

/// A call's answer as the fixture spells it.
pub fn answer_value(r: Result<PyValue, Failure>) -> Value {
    match r {
        Ok(v) => enc(&v),
        Err(Failure::Value(text)) => json!({ "err": "ValueError", "text": tv(&text) }),
        Err(Failure::Other(name)) => json!({ "err": tv(&name) }),
        Err(other) => json!({ "err": format!("{other:?}") }),
    }
}

fn text_arg(v: Option<&Value>) -> Option<PyStr> {
    match &v.map(dec) {
        Some(PyValue::Str(t)) => Some(t.clone()),
        _ => None,
    }
}

/// One call of `do` over the stub, the session, the recorder and the
/// clock.
pub fn run_call(
    stub: &mut Stub,
    state: &SessionState,
    rec: &mut Recorder,
    now: &DateTime,
    warns: &mut Vec<String>,
    call: &Value,
) -> Value {
    let resolve = text_arg(call.get("resolve"));
    let verdict = text_arg(call.get("verdict"));
    let note = text_arg(call.get("note"));
    let max_results = match &call.get("max_results").map(dec) {
        Some(PyValue::Int(n)) => n.parse().expect("an i64"),
        _ => 10,
    };
    let args = Args {
        scan: call.get("scan").and_then(Value::as_bool).unwrap_or(false),
        resolve: resolve.as_deref(),
        verdict: verdict.as_deref(),
        note: note.as_deref(),
        max_results,
    };
    let mut fx = Fx { n: 0 };
    let mut clock = || *now;
    let mut warn = |w: &str| warns.push(w.to_owned());
    let deps = Deps {
        state,
        fx: &mut fx,
        log: rec,
        utcnow: &mut clock,
        warn: &mut warn,
    };
    answer_value(memory_conflicts(deps, stub, args))
}

/// `_handler(case)`: the case with its answers.
pub fn run_case(case: &Value, header: &Value) -> Value {
    let u = header["u"].as_str().expect("u");
    let now = dt(header["now"].as_str().expect("now"));
    let mut stub = Stub::of(&case["store"], u);
    let before_links = stub.links_value();
    let before_table = stub.table_value();
    let state = SessionState::new(&mut Fx { n: 0 });
    let mut rec = Recorder::default();
    let mut warns = Vec::new();
    let mut out = Vec::new();
    for call in case["do"].as_array().expect("do") {
        out.push(run_call(
            &mut stub, &state, &mut rec, &now, &mut warns, call,
        ));
    }
    let mut result = case.clone();
    result["o"] = Value::Array(out);
    result["w"] = Value::Array(rec.w);
    result["calls"] = Value::Array(stub.calls.clone());
    result["turn"] = json!(state.lock().turn_counter);
    let after = stub.links_value();
    if after != before_links {
        result["links"] = Value::Array(after.iter().map(|(id, ls)| json!([tv(id), ls])).collect());
    }
    let table = stub.table_value();
    if table != before_table {
        result["table"] = table;
    }
    if !warns.is_empty() {
        result["warn"] = json!(warns);
    }
    result
}
