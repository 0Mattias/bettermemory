//! Doubles for the `/mcp` service's arguments (the body parser, the
//! message union, the params and argument models, the tools) and the app
//! built around the real service, for the serve tests that send `/mcp`
//! requests. Included by path, beside `support`.

#![allow(dead_code)]

use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use axum::Router;
use bettermemory_core::identity::wire::RequestId;
use bettermemory_core::json::loads;
use bettermemory_core::mcp_call::{Arguments, Call, Invalid, NoMiddleware, Params, Tools};
use bettermemory_core::mcp_http::{Incoming, JsonBody, Messages};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::cps;
use bettermemory_serve::http::{app, Hooks, Shell};
use bettermemory_serve::mcp::{service, Parts};

use crate::support::{stub, FixedHealth, TOKEN};

pub const VERSION: &str = "0.0.0+fixture";

/// `json::loads` of the body's UTF-8, or the primed refusal.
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

/// A dict with a `str` method and an `int` or `str` id is a request, with
/// a method and no such id a notification, else a response; or the
/// primed refusal.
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
        let id = match raw.get("id") {
            Some(PyValue::Int(d)) => Some(RequestId::Int(d.clone())),
            Some(PyValue::Str(s)) => Some(RequestId::Str(s.clone())),
            _ => None,
        };
        match (raw.get("method"), id) {
            (Some(PyValue::Str(m)), Some(id)) => Incoming::Request {
                id,
                method: m.clone(),
                params,
            },
            (Some(PyValue::Str(m)), None) => Incoming::Notification {
                method: m.clone(),
                params,
            },
            _ => Incoming::Answer,
        }
    }
}

/// The params shapes the fixtures' requests need.
pub struct ParamsDouble;

impl Params for ParamsDouble {
    fn validate(&self, method: &str, params: Option<&PyValue>) -> Result<(), Invalid> {
        let is_str = |v: Option<&PyValue>| matches!(v, Some(PyValue::Str(_)));
        let is_dict = |v: Option<&PyValue>| matches!(v, Some(PyValue::Dict(_)));
        let Some(p) = params else {
            let needs = [
                "initialize",
                "tools/call",
                "logging/setLevel",
                "prompts/get",
            ];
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
                "tools/call" | "prompts/get" => is_str(g("name")),
                "logging/setLevel" => is_str(g("level")),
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

pub struct NoTools;

impl Tools for NoTools {
    fn call(&self, _call: Call) -> Result<PyValue, Failure> {
        panic!("no fixture row runs a tool")
    }
}

/// The app with the real `/mcp` service over these doubles, the daemon
/// bound to `port`.
pub fn mcp_app(
    port: Option<u16>,
    parser: Parser,
    messages: MessageDouble,
    args: ArgsDouble,
    health: FixedHealth,
) -> Router {
    let parts = Parts {
        params: Arc::new(ParamsDouble),
        arguments: Arc::new(args),
        tools: Arc::new(NoTools),
        parser: Arc::new(parser),
        messages: Arc::new(messages),
        version: VERSION.to_owned(),
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let shell = Shell {
        token: TOKEN.to_owned(),
        port,
        server: Some(("127.0.0.1".to_owned(), 7397)),
        health: Arc::new(health),
        shutdown: Arc::new(move || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }),
        hooks: Hooks {
            session_start: stub("/api/v1/hook/session-start"),
            prompt: stub("/api/v1/hook/prompt"),
            stop: stub("/api/v1/hook/stop"),
            pre_tool: stub("/api/v1/hook/pre-tool"),
        },
        mcp: service(parts, || NoMiddleware),
    };
    app(shell)
}
