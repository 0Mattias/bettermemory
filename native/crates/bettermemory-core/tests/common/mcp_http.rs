//! What the tests of `mcp_http` share: the rows of `mcp_http.jsonl` read
//! as requests, the doubles of the body parser, the message union, the
//! params and argument models and the tools, and one request run through
//! the cap and the reply as the route runs it.

use bettermemory_core::daemon_guards::{BodyCount, Header, Reply};
use bettermemory_core::identity::wire::RequestId;
use bettermemory_core::json::loads;
use bettermemory_core::mcp_call::{
    Arguments, Call, Chain, Invalid, Kernel, NoMiddleware, Params, Tools,
};
use bettermemory_core::mcp_http::{
    declared_too_large, now, reply, too_large, Answer, Incoming, JsonBody, Messages,
    MAX_REQUEST_BODY_SIZE,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::cps;
use serde_json::Value;

use super::unhex;

pub const FILE: &str = "mcp_http.jsonl";
pub const VERSION: &str = "0.0.0+fixture";

/// One message of the body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Chunk(Vec<u8>, bool),
    Disconnect,
}

/// A row as a request: method, headers, the body's messages.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: Vec<u8>,
    pub headers: Vec<Header>,
    pub steps: Vec<Step>,
}

pub fn latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).expect("a latin-1 character"))
        .collect()
}

/// A text spelled whole or as `[unit, count]` pieces.
pub fn spelled(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(pieces) => pieces
            .iter()
            .map(|p| {
                p[0].as_str()
                    .unwrap()
                    .repeat(p[1].as_u64().unwrap() as usize)
            })
            .collect(),
        other => panic!("no spelling {other}"),
    }
}

pub fn request_of(row: &Value) -> Request {
    let headers = row["h"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                latin1(p[0].as_str().unwrap()),
                latin1(p[1].as_str().unwrap()),
            )
        })
        .collect();
    let steps = if let Some(b) = row.get("b") {
        vec![Step::Chunk(latin1(&spelled(b)), false)]
    } else if let Some(hex) = row.get("b_hex") {
        vec![Step::Chunk(unhex(hex.as_str().unwrap()), false)]
    } else if let Some(chunks) = row.get("chunks") {
        chunks
            .as_array()
            .unwrap()
            .iter()
            .map(|s| match s {
                Value::String(_) => Step::Disconnect,
                s => Step::Chunk(
                    vec![b'x'; s[0].as_u64().unwrap() as usize],
                    s[1].as_bool().unwrap(),
                ),
            })
            .collect()
    } else {
        vec![Step::Chunk(Vec::new(), false)]
    };
    Request {
        method: row["m"].as_str().unwrap().as_bytes().to_vec(),
        headers,
        steps,
    }
}

/// The reply a row records: status, headers in order, body.
pub fn want_of(row: &Value) -> (u16, Vec<(String, String)>, Option<Vec<u8>>) {
    let r = &row["r"];
    let headers = r["h"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p[0].as_str().unwrap().into(), p[1].as_str().unwrap().into()))
        .collect();
    (r["s"].as_u64().unwrap() as u16, headers, reply_bytes(row))
}

/// The recorded body's bytes, spelled as text or as hex.
pub fn reply_bytes(row: &Value) -> Option<Vec<u8>> {
    let r = &row["r"];
    match (r.get("b"), r.get("b_hex")) {
        (Some(b), _) => Some(b.as_str().unwrap().as_bytes().to_vec()),
        (None, Some(hex)) => Some(unhex(hex.as_str().unwrap())),
        (None, None) => None,
    }
}

/// The recorded body as JSON.
pub fn reply_json(row: &Value) -> Value {
    serde_json::from_slice(&reply_bytes(row).expect("a body")).unwrap()
}

pub fn got_of(reply: &Reply) -> (u16, Vec<(String, String)>, Option<Vec<u8>>) {
    let headers = reply
        .headers
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect();
    (reply.status, headers, Some(reply.body.clone()))
}

/// The error message a recorded body holds after `prefix`.
pub fn recorded_after(row: &Value, prefix: &str) -> PyStr {
    let body = reply_json(row);
    let message = body["error"]["message"].as_str().unwrap();
    cps(message.strip_prefix(prefix).expect("the prefix"))
}

/// The parser: `json::loads` of the body's UTF-8, or the primed refusal.
#[derive(Default)]
pub struct Parser {
    pub refused: Option<PyStr>,
}

impl JsonBody for Parser {
    fn from_json(&self, body: &[u8]) -> Result<PyValue, PyStr> {
        if let Some(text) = &self.refused {
            return Err(text.clone());
        }
        let text = std::str::from_utf8(body).expect("a UTF-8 body the double reads");
        Ok(loads(&cps(text)).expect("a body the double reads"))
    }
}

/// The message union over the fixture's bodies: a dict with a `str`
/// method and an `int` or `str` id is a request, with a method and no
/// such id a notification, else a response; or the primed refusal.
#[derive(Default)]
pub struct MessageDouble {
    pub refused: Option<Option<PyStr>>,
}

impl Messages for MessageDouble {
    fn message(&self, raw: &PyValue) -> Incoming {
        if let Some(text) = &self.refused {
            return Incoming::Refused(text.clone());
        }
        let params = raw.get("params").cloned();
        match (raw.get("method"), raw.get("id")) {
            (Some(PyValue::Str(m)), Some(PyValue::Int(d))) => Incoming::Request {
                id: RequestId::Int(d.clone()),
                method: m.clone(),
                params,
            },
            (Some(PyValue::Str(m)), Some(PyValue::Str(s))) => Incoming::Request {
                id: RequestId::Str(s.clone()),
                method: m.clone(),
                params,
            },
            (Some(PyValue::Str(m)), _) => Incoming::Notification {
                method: m.clone(),
                params,
            },
            _ => Incoming::Answer,
        }
    }
}

/// The well-formed params of the handshake surface (`golden_mcp_call`'s
/// double, as the fixture's requests need it).
pub struct ParamsDouble;

fn is_str(v: Option<&PyValue>) -> bool {
    matches!(v, Some(PyValue::Str(_)))
}

fn is_dict(v: Option<&PyValue>) -> bool {
    matches!(v, Some(PyValue::Dict(_)))
}

impl Params for ParamsDouble {
    fn validate(&self, method: &str, params: Option<&PyValue>) -> Result<(), Invalid> {
        let needs = [
            "initialize",
            "tools/call",
            "logging/setLevel",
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
            && match method {
                "initialize" => {
                    is_str(g("protocolVersion"))
                        && is_dict(g("capabilities"))
                        && is_str(g("clientInfo").and_then(|c| c.get("version")))
                }
                "tools/list" | "prompts/list" | "resources/list" | "resources/templates/list" => {
                    g("cursor").is_none() || is_str(g("cursor"))
                }
                "tools/call" => is_str(g("name")),
                "logging/setLevel" => is_str(g("level")),
                "prompts/get" => is_str(g("name")),
                _ => true,
            };
        if ok {
            Ok(())
        } else {
            Err(Invalid)
        }
    }
}

/// The argument models, refusing with the primed text.
#[derive(Default)]
pub struct ArgsDouble {
    pub refusal: PyStr,
}

impl Arguments for ArgsDouble {
    fn validate(&self, _tool: &'static str, _arguments: &PyValue) -> Result<Call, PyStr> {
        Err(self.refusal.clone())
    }
}

/// Tools no fixture row reaches.
pub struct NoTools;

impl Tools for NoTools {
    fn call(&self, _call: Call) -> Result<PyValue, Failure> {
        panic!("no row of mcp_http.jsonl runs a tool")
    }
}

/// The doubles a run takes.
#[derive(Default)]
pub struct Doubles {
    pub parser: Parser,
    pub messages: MessageDouble,
    pub args: ArgsDouble,
}

/// One request through the route: the declared length, the body counted
/// (a disconnect before its end is `None`), then the reply.
pub fn run(request: &Request, d: &Doubles) -> Answer {
    run_with(request, d, &mut NoMiddleware)
}

pub fn run_with<C: Chain>(request: &Request, d: &Doubles, chain: &mut C) -> Answer {
    if declared_too_large(&request.headers) {
        return Answer::Reply(too_large());
    }
    let (mut count, mut body, mut complete) = (BodyCount::default(), Vec::new(), false);
    for step in &request.steps {
        match step {
            Step::Disconnect => break,
            Step::Chunk(data, more) => {
                if !count.take(data.len() as u64, MAX_REQUEST_BODY_SIZE) {
                    return Answer::Reply(too_large());
                }
                body.extend_from_slice(data);
                if !more {
                    complete = true;
                    break;
                }
            }
        }
    }
    let kernel = Kernel {
        params: &ParamsDouble,
        arguments: &d.args,
        tools: &NoTools,
        version: VERSION,
    };
    let body = complete.then_some(body.as_slice());
    let future = reply(
        &kernel,
        chain,
        &d.parser,
        &d.messages,
        &request.method,
        &request.headers,
        body,
    );
    now(future).expect("the reply waits on nothing")
}

/// The doubles a row primes: its parse refusal, its validation text.
pub fn doubles_of(row: &Value) -> Doubles {
    let mut d = Doubles::default();
    if let Some(text) = row.get("x_parse") {
        d.parser.refused = Some(cps(text.as_str().unwrap()));
    }
    if row.get("x_valid").is_some() {
        d.messages.refused = Some(Some(recorded_after(row, "Validation error: ")));
    }
    if row.get("owner").and_then(Value::as_str) == Some("mcp_args") {
        let body = reply_json(row);
        let text = body["result"]["content"][0]["text"].as_str().unwrap();
        let (_, detail) = text.split_once(": ").expect("a detail");
        d.args.refusal = cps(detail);
    }
    d
}
