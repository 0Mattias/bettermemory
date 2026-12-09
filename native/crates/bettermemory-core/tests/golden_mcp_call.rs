//! Every row of `mcp_call.jsonl` against `mcp_call`: each step of each
//! `seq` connection (routing, the initialize gate and commit, ping's
//! exemption, the notifications), each `call` row's `tools/call` reply over
//! the real forwarders with the row's stub as the per-tool body, and the
//! eight `owner: mcp_call` rows of `mcp_surface_served.jsonl` (an
//! `initialize` refused before negotiation, nothing committed). The depth
//! rows are `mcp_call_platform.jsonl`'s, gated on the platform: where
//! pydantic-core's serializer stops is the platform's
//! (`content::MAX_DEPTH`).
//!
//! The params models (mcp_params) and the argument models (mcp_args) are
//! doubles: the params double knows the well-formed shapes and the eight
//! refused `initialize` params; the arguments double fills the
//! forwarders' defaults, and for an `owner: mcp_args` row answers the
//! validation text the row's reply holds after the prefix. A step marked
//! `owner: mcp_rest` is declined (`Reply::NotPorted`).

mod common;

use std::any::Any;
use std::cell::RefCell;
use std::future::Future;
use std::task::{Context, Poll, Waker};

use bettermemory_core::json::{dumps, loads, DumpOptions};
use bettermemory_core::mcp_call::{
    Arguments, Call, Connection, Forwarders, Invalid, Kernel, NoMiddleware, Params, Reply,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::schema::Absent;
use bettermemory_core::tool_handlers::forwarders::*;
use bettermemory_core::tool_handlers::{Failure, Refusal, RefusalClass};
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use common::tool_handlers::{bundle, retryable, Bundle, TestRecorder, TestStore};
use serde_json::Value;
use sha2::{Digest, Sha256};

const FILE: &str = "mcp_call.jsonl";
const PLATFORM: &str = "mcp_call_platform.jsonl";
const SURFACE: &str = "mcp_surface_served.jsonl";
const VERSION: &str = "0.0.0+fixture";
const MCP_CALL_ROWS: [&str; 8] = [
    "initialize.version_not_a_string",
    "initialize.version_null",
    "initialize.version_missing",
    "initialize.capabilities_missing",
    "initialize.capabilities_null",
    "initialize.client_info_missing",
    "initialize.client_info_without_version",
    "initialize.no_params",
];

fn ready<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("the kernel awaited"),
    }
}

/// The well-formed params of the handshake surface, and every refusal the
/// eight `initialize` rows pin.
struct ParamsDouble;

fn is_str(v: Option<&PyValue>) -> bool {
    matches!(v, Some(PyValue::Str(_)))
}

fn is_dict(v: Option<&PyValue>) -> bool {
    matches!(v, Some(PyValue::Dict(_)))
}

fn absent_or(v: Option<&PyValue>, ok: fn(Option<&PyValue>) -> bool) -> bool {
    matches!(v, None | Some(PyValue::None)) || ok(v)
}

impl Params for ParamsDouble {
    fn validate(&self, method: &str, params: Option<&PyValue>) -> Result<(), Invalid> {
        let needs = [
            "initialize",
            "tools/call",
            "completion/complete",
            "logging/setLevel",
            "resources/subscribe",
            "resources/unsubscribe",
            "resources/read",
            "prompts/get",
        ];
        let Some(p) = params else {
            return if needs.contains(&method) {
                Err(Invalid)
            } else {
                Ok(())
            };
        };
        let g = |k: &str| p.get(k);
        let ok = is_dict(Some(p))
            && absent_or(g("_meta"), is_dict)
            && match method {
                "initialize" => {
                    is_str(g("protocolVersion"))
                        && is_dict(g("capabilities"))
                        && is_dict(g("clientInfo"))
                        && is_str(g("clientInfo").and_then(|c| c.get("name")))
                        && is_str(g("clientInfo").and_then(|c| c.get("version")))
                }
                "tools/list" | "prompts/list" | "resources/list" | "resources/templates/list" => {
                    absent_or(g("cursor"), is_str)
                }
                "tools/call" => is_str(g("name")) && absent_or(g("arguments"), is_dict),
                "completion/complete" => is_dict(g("ref")) && is_dict(g("argument")),
                "logging/setLevel" => is_str(g("level")),
                "prompts/get" => is_str(g("name")),
                "resources/subscribe" | "resources/unsubscribe" | "resources/read" => {
                    is_str(g("uri"))
                }
                _ => true,
            };
        if ok {
            Ok(())
        } else {
            Err(Invalid)
        }
    }
}

/// The arguments double: the forwarders' defaults filled, or the primed
/// validation text.
#[derive(Default)]
struct ArgsDouble {
    refusal: RefCell<Option<PyStr>>,
}

fn args_of<T>(
    pairs: &[(PyValue, PyValue)],
    required: &[&str],
    new: impl Fn(&dyn Fn(&str) -> PyValue) -> T,
    set: impl Fn(&mut T, &str, PyValue) -> bool,
) -> T {
    let get = |name: &str| {
        pairs
            .iter()
            .find(|(k, _)| *k == PyValue::str(name))
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| panic!("{name} is required ({required:?})"))
    };
    let mut args = new(&get);
    for (k, v) in pairs {
        let PyValue::Str(k) = k else { panic!("a key") };
        set(&mut args, &to_string(k).unwrap(), v.clone());
    }
    args
}

macro_rules! build {
    ($pairs:expr, $variant:ident, $ty:ident, $($req:literal),+) => {
        Call::$variant(args_of(
            $pairs,
            $ty::REQUIRED,
            |g| $ty::new($(g($req)),+),
            |a, k, v| a.set(k, v),
        ))
    };
}

impl Arguments for ArgsDouble {
    fn validate(&self, tool: &'static str, arguments: &PyValue) -> Result<Call, PyStr> {
        if let Some(text) = self.refusal.borrow_mut().take() {
            return Err(text);
        }
        let PyValue::Dict(p) = arguments else {
            panic!("arguments are a dict")
        };
        Ok(match tool {
            "memory_search" => build!(p, Search, SearchArgs, "query"),
            "memory_show" => build!(p, Show, ShowArgs, "id"),
            "memory_write" => build!(p, Write, WriteArgs, "content", "scopes"),
            "memory_update" => build!(p, Update, UpdateArgs, "id"),
            "memory_remove" => build!(p, Remove, RemoveArgs, "id", "reason"),
            "memory_verify" => build!(p, Verify, VerifyArgs, "id"),
            "memory_record_use" => build!(p, RecordUse, RecordUseArgs, "memory_ids", "outcome"),
            "episode" => build!(p, Episode, EpisodeArgs, "action"),
            "memory_admin" => build!(p, Admin, AdminArgs, "action"),
            other => panic!("no tool {other}"),
        })
    }
}

/// Every body answers the stub.
#[derive(Default)]
struct Stub(RefCell<Option<Result<PyValue, Failure>>>);

macro_rules! stub_bodies {
    ($($m:ident: $ty:ident),*) => {
        impl ToolBodies<TestStore, TestRecorder, ()> for Stub {
            $(fn $m(&self, _: &Bundle, _: &$ty, _: Option<&dyn Any>) -> Result<PyValue, Failure> {
                self.0.borrow_mut().take().expect("a stub for this call")
            })*
        }
    };
}

stub_bodies!(memory_search: SearchArgs, memory_show: ShowArgs, memory_write: WriteArgs,
    memory_update: UpdateArgs, memory_remove: RemoveArgs, memory_verify: VerifyArgs,
    memory_record_use: RecordUseArgs, episode: EpisodeArgs, memory_admin: AdminArgs);

/// `gen_mcp_call._deep(depth)`.
pub fn deep(depth: usize) -> PyValue {
    deep_with(depth, PyValue::int(0))
}

/// `gen_mcp_call._deep(depth, leaf)`.
fn deep_with(depth: usize, leaf: PyValue) -> PyValue {
    let mut v = leaf;
    for _ in 0..depth - 2 {
        v = PyValue::List(vec![v]);
    }
    PyValue::Dict(vec![(PyValue::str("a"), v)])
}

fn stub_of(stub: &Value) -> Result<PyValue, Failure> {
    if let Some(v) = stub.get("return") {
        return Ok(common::neutral(v));
    }
    if let Some(n) = stub.get("deep") {
        return Ok(deep(n.as_u64().unwrap() as usize));
    }
    if let Some(n) = stub.get("deep_search") {
        return Ok(PyValue::List(vec![deep(n.as_u64().unwrap() as usize)]));
    }
    let empty = || PyValue::List(vec![]);
    if let Some(n) = stub.get("deep_empty") {
        return Ok(deep_with(n.as_u64().unwrap() as usize, empty()));
    }
    if let Some(n) = stub.get("deep_search_empty") {
        let record = deep_with(n.as_u64().unwrap() as usize, empty());
        return Ok(PyValue::List(vec![record]));
    }
    if let Some(bits) = stub.get("float_bits") {
        let floats = bits
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                let bits = u64::from_str_radix(b.as_str().unwrap(), 16).unwrap();
                PyValue::Float(f64::from_bits(bits))
            })
            .collect();
        return Ok(PyValue::Dict(vec![(
            PyValue::str("f"),
            PyValue::List(floats),
        )]));
    }
    let text = common::text_field(stub, "text");
    let refusal = |class| {
        Failure::Tool(Refusal {
            class,
            text: text.clone(),
            code: None,
        })
    };
    Err(match stub["raise"].as_str().unwrap() {
        "ToolError" => refusal(RefusalClass::ToolError),
        "RefusedError" => refusal(RefusalClass::Refused),
        "ValueError" => Failure::Value(text),
        "MemoryNotFoundError" => Failure::Absent(Absent::Message, vec![PyValue::Str(text)]),
        "NotFoundError" => Failure::Absent(Absent::NotFound, vec![PyValue::Str(text)]),
        "RuntimeError" | "KeyError" => Failure::Other(text),
        other => panic!("no stub class {other}"),
    })
}

/// `json.dumps(value, ensure_ascii=True, separators=(",", ":"))`.
fn wire_text(value: &PyValue) -> String {
    let options = DumpOptions {
        sort_keys: false,
        item_separator: ",",
        key_separator: ":",
        ..DumpOptions::DEFAULT
    };
    to_string(&dumps(value, options).unwrap()).unwrap()
}

/// The generator's `{"result": ...}` or `{"error": ...}`.
fn reply_text(reply: &Reply) -> Option<String> {
    let (key, body) = match reply {
        Reply::Result(v) => ("result", v.clone()),
        Reply::Error(e) => ("error", e.value()),
        Reply::NotPorted(_) => return None,
    };
    Some(wire_text(&PyValue::Dict(vec![(PyValue::str(key), body)])))
}

fn check_reply(row: &Value, reply: &Reply, what: &str) {
    if row.get("owner").and_then(Value::as_str) == Some("mcp_rest") {
        assert!(matches!(reply, Reply::NotPorted(_)), "{what}: {reply:?}");
        return;
    }
    let text = reply_text(reply).unwrap_or_else(|| panic!("{what}: declined"));
    if let Some(want) = row.get("reply_hex") {
        assert_eq!(
            common::hex(text.as_bytes()),
            want.as_str().unwrap(),
            "{what}"
        );
        return;
    }
    match row.get("reply_text") {
        Some(want) => assert_eq!(text, want.as_str().unwrap(), "{what}"),
        None => {
            assert_eq!(
                text.len() as u64,
                row["reply_len"].as_u64().unwrap(),
                "{what}"
            );
            let digest = common::hex(&Sha256::digest(text.as_bytes()));
            assert_eq!(digest, row["reply_sha256"].as_str().unwrap(), "{what}");
        }
    }
}

fn params_of(step: &Value) -> Option<PyValue> {
    if step.get("params_text").is_none() && step.get("params_text_cps").is_none() {
        return None;
    }
    Some(loads(&common::text_field(step, "params_text")).unwrap())
}

struct World {
    deps: Bundle,
    stub: Stub,
    args: ArgsDouble,
}

impl World {
    fn new() -> Self {
        World {
            deps: bundle(TestStore::new(1), None, None),
            stub: Stub::default(),
            args: ArgsDouble::default(),
        }
    }

    fn request(&self, conn: &mut Connection, method: &[u32], params: Option<&PyValue>) -> Reply {
        let tools = Forwarders {
            handlers: &self.deps,
            bodies: &self.stub,
            ctx: None,
            retryable: &retryable,
        };
        let kernel = Kernel {
            params: &ParamsDouble,
            arguments: &self.args,
            tools: &tools,
            version: VERSION,
        };
        ready(kernel.request(conn, &mut NoMiddleware, method, params))
    }

    fn notify(&self, conn: &mut Connection, method: &[u32], params: Option<&PyValue>) {
        let tools = Forwarders {
            handlers: &self.deps,
            bodies: &self.stub,
            ctx: None,
            retryable: &retryable,
        };
        let kernel = Kernel {
            params: &ParamsDouble,
            arguments: &self.args,
            tools: &tools,
            version: VERSION,
        };
        ready(kernel.notify(conn, &mut NoMiddleware, method, params));
    }
}

/// The validation text an `owner: mcp_args` row's reply holds.
fn refusal_text(row: &Value) -> PyStr {
    let reply: Value = serde_json::from_str(row["reply_text"].as_str().unwrap()).unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let (_, detail) = text.split_once(": ").unwrap();
    cps(detail)
}

/// The rows of `file` after its header, which names `fixture`.
fn rows_of(file: &str, fixture: &str) -> Vec<Value> {
    let mut lines = common::jsonl(file);
    let header = lines.remove(0);
    assert_eq!(header["fixture"], fixture);
    assert_eq!(header["server_version"], VERSION);
    assert_eq!(header["rows"].as_u64().unwrap() as usize, lines.len());
    lines
}

/// The connection the `call` rows share, initialized at 2025-11-25.
fn call_connection(world: &World) -> Connection {
    let mut calls = Connection::default();
    let init = loads(&cps(
        r#"{"capabilities":{},"clientInfo":{"name":"fixture","version":"0"},"protocolVersion":"2025-11-25"}"#,
    ))
    .unwrap();
    assert!(matches!(
        world.request(&mut calls, &cps("initialize"), Some(&init)),
        Reply::Result(_)
    ));
    world.notify(&mut calls, &cps("notifications/initialized"), None);
    calls
}

/// One `call` row's `tools/call` over `calls`, checked against its reply.
fn check_call(world: &World, calls: &mut Connection, row: &Value) {
    let case = row["case"].as_str().unwrap();
    // A case set aside under an open gate may have panicked before
    // clearing what it set.
    *world.stub.0.borrow_mut() = None;
    *world.args.refusal.borrow_mut() = None;
    let mut params = vec![(
        PyValue::str("name"),
        PyValue::Str(common::text_field(row, "tool")),
    )];
    if let Some(text) = row.get("arguments_text") {
        params.push((
            PyValue::str("arguments"),
            loads(&cps(text.as_str().unwrap())).unwrap(),
        ));
    }
    if let Some(stub) = row.get("stub") {
        *world.stub.0.borrow_mut() = Some(stub_of(stub));
    }
    if row.get("owner").and_then(Value::as_str) == Some("mcp_args") {
        *world.args.refusal.borrow_mut() = Some(refusal_text(row));
        *world.stub.0.borrow_mut() = None;
    }
    let reply = world.request(calls, &cps("tools/call"), Some(&PyValue::Dict(params)));
    check_reply(row, &reply, case);
    *world.stub.0.borrow_mut() = None;
    assert!(world.args.refusal.borrow().is_none(), "{case}");
}

#[test]
fn every_row_of_mcp_call() {
    let rows = &rows_of(FILE, "mcp_call");
    let world = World::new();
    let mut calls = call_connection(&world);
    let (mut checked, mut steps, mut owned) = (0, 0, 0);
    for row in rows {
        let case = row["case"].as_str().unwrap();
        match row["kind"].as_str().unwrap() {
            "seq" => {
                let mut conn = Connection::default();
                for (i, step) in row["steps"].as_array().unwrap().iter().enumerate() {
                    let method = cps(step["method"].as_str().unwrap());
                    let params = params_of(step);
                    if step.get("id").is_some() {
                        let reply = world.request(&mut conn, &method, params.as_ref());
                        check_reply(step, &reply, &format!("{case} step {i}"));
                    } else {
                        world.notify(&mut conn, &method, params.as_ref());
                        assert!(step.get("reply_text").is_none());
                    }
                    owned += usize::from(step.get("owner").is_some());
                    steps += 1;
                }
            }
            "call" => {
                owned += usize::from(row.get("owner").and_then(Value::as_str) == Some("mcp_args"));
                check_call(&world, &mut calls, row);
            }
            other => panic!("no kind {other}"),
        }
        checked += 1;
    }
    assert!(steps > 0 && owned > 0);
    eprintln!("{FILE}: {steps} steps, {owned} owned by other units");
    common::assert_count(FILE, checked, rows.len());
}

/// Every row of `mcp_call_platform.jsonl`: the depth rows, each a `call`
/// row over a connection of its file's own. Strict where the files were
/// made on this platform; elsewhere a differing case is set aside.
#[test]
fn every_row_of_mcp_call_platform() {
    let rows = rows_of(PLATFORM, "mcp_call_platform");
    let world = World::new();
    let mut calls = call_connection(&world);
    let mut ledger = Ledger::new("every_row_of_mcp_call_platform", PLATFORM);
    for row in &rows {
        assert_eq!(row["kind"], "call");
        assert!(row.get("stub").is_some() && row.get("owner").is_none());
        let case = row["case"].as_str().unwrap();
        ledger.case(case, || check_call(&world, &mut calls, row));
    }
    ledger.finish(rows.len());
}

#[test]
fn the_surface_rows_owned_here_are_refused_before_negotiation() {
    let world = World::new();
    let mut seen = Vec::new();
    for row in &common::jsonl(SURFACE)[1..] {
        if row.get("owner").and_then(Value::as_str) != Some("mcp_call") {
            continue;
        }
        let params = row
            .get("params")
            .map(|p| loads(&cps(&serde_json::to_string(p).unwrap())).unwrap());
        let mut conn = Connection::default();
        let reply = world.request(&mut conn, &cps("initialize"), params.as_ref());
        let want = format!(
            r#"{{"error":{}}}"#,
            serde_json::to_string(&row["error"]).unwrap()
        );
        let got: Value = serde_json::from_str(&reply_text(&reply).unwrap()).unwrap();
        assert_eq!(got, serde_json::from_str::<Value>(&want).unwrap());
        assert_eq!(conn, Connection::default(), "nothing committed");
        seen.push(row["case"].as_str().unwrap().to_owned());
    }
    assert_eq!(seen, MCP_CALL_ROWS);
}
