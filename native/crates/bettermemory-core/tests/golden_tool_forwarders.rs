//! Every case of `tool_forwarders.jsonl` (not gated) against
//! `tool_handlers::forwarders`, and the nine descriptions and every
//! argument's default against `tool_surface.json`. The spelling is the
//! generators' (`tests/contract/gen_tool_forwarders.py`,
//! `tests/contract/gen_mcp.py`).

mod common;

use std::any::Any;
use std::cell::RefCell;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::schema::Absent;
use bettermemory_core::tool_handlers::descriptions::*;
use bettermemory_core::tool_handlers::forwarders::*;
use bettermemory_core::tool_handlers::{Failure, Refusal, RefusalClass, SqliteFailure};
use bettermemory_core::unicode::cps;
use common::tool_handlers::{bundle, retryable, Bundle, TestStore};
use serde_json::{json, Map, Value};

fn py(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::String(s) => PyValue::str(s),
        Value::Number(n) if n.is_f64() => PyValue::Float(n.as_f64().unwrap()),
        Value::Number(n) => PyValue::Int(n.to_string()),
        Value::Array(a) => PyValue::List(a.iter().map(py).collect()),
        Value::Object(o) => {
            PyValue::Dict(o.iter().map(|(k, v)| (PyValue::str(k), py(v))).collect())
        }
    }
}

fn text(s: &[u32]) -> String {
    s.iter().map(|&c| char::from_u32(c).unwrap()).collect()
}

fn back(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Float(f) => json!(f),
        PyValue::Str(s) => json!(text(s)),
        PyValue::Int(n) => serde_json::from_str(n).unwrap(),
        PyValue::List(a) => Value::Array(a.iter().map(back).collect()),
        PyValue::Dict(d) => {
            let mut m = Map::new();
            for (k, v) in d {
                let PyValue::Str(k) = k else { panic!("a key") };
                m.insert(text(k), back(v));
            }
            Value::Object(m)
        }
        other => panic!("no spelling {other:?}"),
    }
}

/// What a body does, in `gen_tool_handlers`' spelling.
fn script(b: &Value) -> Result<PyValue, Failure> {
    let o = b.as_object().unwrap();
    let s = |v: &Value| cps(v.as_str().unwrap());
    if let Some(v) = o.get("ok") {
        return Ok(py(v));
    }
    if let Some(t) = o.get("value") {
        return Err(Failure::Value(s(t)));
    }
    if let Some(kind) = o.get("absent") {
        let kind = if kind == "NotFound" {
            Absent::NotFound
        } else {
            Absent::Message
        };
        let args = o["args"].as_array().unwrap().iter().map(py).collect();
        return Err(Failure::Absent(kind, args));
    }
    if let Some(t) = o.get("sqlite") {
        let code = o.get("code").and_then(Value::as_i64);
        return Err(Failure::Sqlite(SqliteFailure { code, text: s(t) }));
    }
    if let Some(t) = o.get("tool") {
        return Err(Failure::Tool(Refusal {
            class: RefusalClass::ToolError,
            text: s(t),
            code: None,
        }));
    }
    Err(Failure::Other(s(&o["other"])))
}

fn outcome(got: Result<PyValue, Failure>, b: Option<&Value>) -> Value {
    match got {
        Ok(v) => json!({"r": back(&v)}),
        Err(Failure::Tool(r)) => json!({
            "cls": r.class.name(),
            "text": text(&r.text),
            "code": r.code,
            "retryable": r.class.retryable(),
        }),
        Err(Failure::Sqlite(_)) => json!({"raised": "OperationalError"}),
        Err(Failure::Other(_)) => json!({"raised": "RuntimeError"}),
        Err(Failure::Value(_)) => json!({"raised": "ValueError"}),
        Err(Failure::Absent(..)) => {
            let name = b.unwrap()["absent"].as_str().unwrap();
            json!({"raised": format!("{name}Error")})
        }
        Err(other) => panic!("not raised by the reference: {other:?}"),
    }
}

/// The context object a call passes.
struct Marker;

/// The bodies: each records what it received, then runs the script (or
/// answers `"recorded"`), committing first when `moved`.
struct Bodies<'a> {
    deps: *const Bundle,
    script: Option<&'a Value>,
    moved: bool,
    seen: RefCell<Vec<Value>>,
}

impl Bodies<'_> {
    fn hit(
        &self,
        d: &Bundle,
        fields: Vec<(&str, Option<&PyValue>)>,
        required: usize,
        ctx: Option<&dyn Any>,
    ) -> Result<PyValue, Failure> {
        let value = |v: Option<&PyValue>| back(v.expect("the forwarder fills every argument"));
        let pos: Vec<Value> = fields[..required].iter().map(|f| value(f.1)).collect();
        let kw: Vec<Value> = fields[required..]
            .iter()
            .map(|(n, v)| json!([n, value(*v)]))
            .collect();
        self.seen.borrow_mut().push(json!({
            "pos": pos,
            "kw": kw,
            "ctx": ctx.is_some_and(|c| c.downcast_ref::<Marker>().is_some()),
            "deps": std::ptr::eq(d, self.deps),
        }));
        if self.moved {
            d.store.commit();
        }
        match self.script {
            Some(b) => script(b),
            None => Ok(PyValue::str("recorded")),
        }
    }
}

macro_rules! bodies {
    ($($m:ident: $ty:ident),*) => {
        impl ToolBodies<TestStore, common::tool_handlers::TestRecorder, ()> for Bodies<'_> {
            $(fn $m(&self, d: &Bundle, a: &$ty, ctx: Option<&dyn Any>) -> Result<PyValue, Failure> {
                self.hit(d, a.fields(), $ty::REQUIRED.len(), ctx)
            })*
        }
    };
}

bodies!(
    memory_search: SearchArgs, memory_show: ShowArgs, memory_write: WriteArgs,
    memory_update: UpdateArgs, memory_remove: RemoveArgs, memory_verify: VerifyArgs,
    memory_record_use: RecordUseArgs, episode: EpisodeArgs, memory_admin: AdminArgs
);

/// Calls the forwarder `tool` over `deps`: the required arguments from
/// `pos`, then each of `kw` by name.
fn call(
    deps: &Bundle,
    bodies: &Bodies,
    tool: &str,
    pos: &[PyValue],
    kw: &[(String, PyValue)],
    ctx: Option<&dyn Any>,
) -> Result<PyValue, Failure> {
    macro_rules! go {
        ($ty:ident, $m:ident, $($n:ident),+) => {{
            $(let $n = PyValue::None;)+
            let mut a = $ty::new($($n),+);
            for (name, v) in $ty::REQUIRED.iter().zip(pos) {
                assert!(a.set(name, v.clone()));
            }
            for (name, v) in kw {
                assert!(a.set(name, v.clone()), "{tool} has no {name}");
            }
            deps.$m(bodies, a, ctx, &retryable)
        }};
    }
    match tool {
        "memory_search" => go!(SearchArgs, memory_search, a),
        "memory_show" => go!(ShowArgs, memory_show, a),
        "memory_write" => go!(WriteArgs, memory_write, a, b),
        "memory_update" => go!(UpdateArgs, memory_update, a),
        "memory_remove" => go!(RemoveArgs, memory_remove, a, b),
        "memory_verify" => go!(VerifyArgs, memory_verify, a),
        "memory_record_use" => go!(RecordUseArgs, memory_record_use, a, b),
        "episode" => go!(EpisodeArgs, episode, a),
        "memory_admin" => go!(AdminArgs, memory_admin, a),
        other => panic!("no tool {other}"),
    }
}

/// Each tool's parameters at their defaults (the required ones None),
/// and its required names.
fn defaults(
    tool: &str,
) -> (
    Vec<(&'static str, Option<PyValue>)>,
    &'static [&'static str],
) {
    let n = || PyValue::None;
    macro_rules! of {
        ($a:expr, $ty:ident) => {{
            let a = $a;
            let f = a
                .fields()
                .into_iter()
                .map(|(k, v)| (k, v.cloned()))
                .collect();
            (f, $ty::REQUIRED)
        }};
    }
    match tool {
        "memory_search" => of!(SearchArgs::new(n()), SearchArgs),
        "memory_show" => of!(ShowArgs::new(n()), ShowArgs),
        "memory_write" => of!(WriteArgs::new(n(), n()), WriteArgs),
        "memory_update" => of!(UpdateArgs::new(n()), UpdateArgs),
        "memory_remove" => of!(RemoveArgs::new(n(), n()), RemoveArgs),
        "memory_verify" => of!(VerifyArgs::new(n()), VerifyArgs),
        "memory_record_use" => of!(RecordUseArgs::new(n(), n()), RecordUseArgs),
        "episode" => of!(EpisodeArgs::new(n()), EpisodeArgs),
        "memory_admin" => of!(AdminArgs::new(n()), AdminArgs),
        other => panic!("no tool {other}"),
    }
}

/// The served order with each tool's description.
const SERVED: [(&str, &str); 9] = [
    ("memory_search", DESC_MEMORY_SEARCH),
    ("memory_show", DESC_MEMORY_SHOW),
    ("memory_write", DESC_MEMORY_WRITE),
    ("memory_update", DESC_MEMORY_UPDATE),
    ("memory_remove", DESC_MEMORY_REMOVE),
    ("memory_verify", DESC_MEMORY_VERIFY),
    ("memory_record_use", DESC_MEMORY_RECORD_USE),
    ("episode", DESC_EPISODE),
    ("memory_admin", DESC_MEMORY_ADMIN),
];

#[test]
fn descriptions_and_defaults_as_served() {
    let surface: Value =
        serde_json::from_slice(&std::fs::read(common::golden_path("tool_surface.json")).unwrap())
            .unwrap();
    let tools = surface["tools"].as_array().unwrap();
    assert_eq!(tools.len(), SERVED.len());
    let mut checked = 0;
    for (t, (name, desc)) in tools.iter().zip(SERVED) {
        assert_eq!(t["name"], name);
        assert_eq!(t["description"].as_str(), Some(desc), "{name}");
        let schema = &t["inputSchema"];
        let props = schema["properties"].as_object().unwrap();
        let (fields, required) = defaults(name);
        let served: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(served, required, "{name}");
        assert_eq!(fields.len(), props.len(), "{name}");
        for (field, value) in &fields[required.len()..] {
            let prop = &props[*field];
            match (prop.get("default"), value) {
                (Some(d), Some(v)) => assert_eq!(&back(v), d, "{name}.{field}"),
                (None, Some(PyValue::None)) => {
                    assert!(prop["type"].as_array().unwrap().contains(&json!("null")))
                }
                (None, None) => {
                    assert_eq!(prop["type"], "object", "{name}.{field}");
                    assert_eq!(prop["additionalProperties"], true);
                }
                other => panic!("{name}.{field}: {other:?} against {prop}"),
            }
            checked += 1;
        }
    }
    assert_eq!(checked, 66);
}

#[test]
fn tool_forwarders_every_case() {
    let lines = common::jsonl("tool_forwarders.jsonl");
    let header = &lines[0];
    assert_eq!(header["fixture"], "tool_forwarders");
    let served: Vec<&str> = SERVED.iter().map(|s| s.0).collect();
    assert_eq!(header["tools"], json!(served));
    let marker = Marker;
    let mut checked = 0;
    for r in &lines[1..] {
        let tool = r["tool"].as_str().unwrap();
        let deps = bundle(TestStore::new(1), None, None);
        match r["k"].as_str().unwrap() {
            "sig" => {
                let (fields, required) = defaults(tool);
                let params = r["params"].as_array().unwrap();
                assert_eq!(params.len(), fields.len(), "{tool}");
                for (i, (p, (name, value))) in params.iter().zip(&fields).enumerate() {
                    assert_eq!(p[0], *name, "{tool}");
                    match p[1].as_str().unwrap() {
                        "required" => assert!(i < required.len() && required[i] == *name),
                        "default" => assert_eq!(back(value.as_ref().unwrap()), p[2], "{name}"),
                        "factory" => assert!(value.is_none(), "{name}"),
                        other => panic!("no kind {other}"),
                    }
                }
            }
            "call" => {
                let g = &r["given"];
                let pos: Vec<PyValue> = g["pos"].as_array().unwrap().iter().map(py).collect();
                // Required arguments given by keyword are set by name.
                let kw: Vec<(String, PyValue)> = g["kw"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), py(v)))
                    .collect();
                // A FieldInfo given is the omitted argument: nothing to set.
                let bodies = Bodies {
                    deps: &deps,
                    script: None,
                    moved: false,
                    seen: RefCell::new(Vec::new()),
                };
                let ctx: Option<&dyn Any> = if g["ctx"] == true {
                    Some(&marker)
                } else {
                    None
                };
                let got = call(&deps, &bodies, tool, &pos, &kw, ctx);
                assert_eq!(outcome(got, None), r["o"], "{r}");
                assert_eq!(bodies.seen.into_inner(), vec![r["received"].clone()], "{r}");
            }
            "fail" => {
                let bodies = Bodies {
                    deps: &deps,
                    script: Some(&r["b"]),
                    moved: r["moved"].as_bool().unwrap(),
                    seen: RefCell::new(Vec::new()),
                };
                let n = defaults(tool).1.len();
                let got = call(&deps, &bodies, tool, &vec![PyValue::None; n], &[], None);
                assert_eq!(outcome(got, Some(&r["b"])), r["o"], "{r}");
                assert_eq!(bodies.seen.borrow().len(), 1);
            }
            other => panic!("unknown row kind {other}"),
        }
        checked += 1;
    }
    let in_file = header["count"].as_u64().unwrap() as usize;
    assert_eq!(in_file, lines.len() - 1);
    common::assert_count("tool_forwarders.jsonl", checked, in_file);
}
