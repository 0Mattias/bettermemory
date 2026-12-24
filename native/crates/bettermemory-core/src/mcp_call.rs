//! The MCP server's request kernel for the handshake era and its tool
//! call, as mcp 2.3.0 serves `builder.build_server`: what a client
//! receives for each request (a result or a JSON-RPC error, as a value in
//! the wire's key order) and what a notification does to the connection
//! (see the README's "The MCP request kernel and tool call"). No runtime:
//! the transport polls the async fns, owns each [`Connection`] and writes
//! the bytes; the params and argument models, the middleware and the
//! tools are arguments.

pub mod content;

use std::any::Any;
use std::future::Future;

use crate::builder::surface::{
    initialize_result, ping_result, prompts_list_result, resource_templates_list_result,
    resources_list_result, tools_list_result, LATEST_HANDSHAKE_VERSION, TOOLS,
};
use crate::control_tokens::defang_control_tokens;
use crate::pyvalue::{PyStr, PyValue};
use crate::tool_handlers::forwarders::{
    AdminArgs, EpisodeArgs, RecordUseArgs, RemoveArgs, SearchArgs, ShowArgs, ToolBodies,
    UpdateArgs, VerifyArgs, WriteArgs,
};
use crate::tool_handlers::{BundleStore, Failure, RebindStore, Retryable, ToolHandlers};
use crate::unicode::{cps, to_string};
use content::{call_tool_result, error_result, Unconverted, DEPTH_EXCEEDED};

/// JSON-RPC's `INVALID_PARAMS`.
pub const INVALID_PARAMS: i64 = -32602;
/// JSON-RPC's `METHOD_NOT_FOUND`.
pub const METHOD_NOT_FOUND: i64 = -32601;

/// The request methods of the 2025 surface, the same for each handshake
/// version (`mcp_types.methods.CLIENT_REQUESTS`).
#[rustfmt::skip]
pub const HANDSHAKE_METHODS: [&str; 13] = [
    "completion/complete", "initialize", "logging/setLevel", "ping", "prompts/get",
    "prompts/list", "resources/list", "resources/read", "resources/subscribe",
    "resources/templates/list", "resources/unsubscribe", "tools/call", "tools/list",
];

/// Spec methods of 2026-07-28 only: their surface lookup fails on every
/// handshake version before any handler is sought.
const MODERN_ONLY: [&str; 2] = ["server/discover", "subscriptions/listen"];

/// The methods `build_server`'s server has a handler for (`initialize`
/// is answered inline).
#[rustfmt::skip]
const SERVED: [&str; 8] = [
    "ping", "prompts/get", "prompts/list", "resources/list", "resources/read",
    "resources/templates/list", "tools/call", "tools/list",
];

/// `runner._INIT_EXEMPT`: what a connection may ask before the gate opens.
const INIT_EXEMPT: &str = "ping";

/// A JSON-RPC error object (`ErrorData`).
#[derive(Clone, Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: PyStr,
    /// None: the object has no `data` key.
    pub data: Option<PyValue>,
}

impl RpcError {
    fn new(code: i64, message: PyStr, data: Option<PyValue>) -> Self {
        RpcError {
            code,
            message,
            data,
        }
    }

    /// The pinned shape of a refused params object or a closed gate.
    pub fn invalid_params() -> Self {
        let text = cps("Invalid request parameters");
        Self::new(INVALID_PARAMS, text, Some(PyValue::str("")))
    }

    /// A method no handler serves, the method as data.
    pub fn method_not_found(method: &[u32]) -> Self {
        let data = Some(PyValue::Str(method.to_vec()));
        Self::new(METHOD_NOT_FOUND, cps("Method not found"), data)
    }

    /// Any other exception: code 0 (the SDK's pinned compatibility) and
    /// the exception's `str()`.
    pub fn other(message: PyStr) -> Self {
        Self::new(0, message, None)
    }

    /// The error object in the wire's key order.
    pub fn value(&self) -> PyValue {
        let mut pairs = vec![
            (PyValue::str("code"), PyValue::int(i128::from(self.code))),
            (PyValue::str("message"), PyValue::Str(self.message.clone())),
        ];
        if let Some(data) = &self.data {
            pairs.push((PyValue::str("data"), data.clone()));
        }
        PyValue::Dict(pairs)
    }
}

/// `_handle_get_prompt`: the server has no prompt, so a name is unknown,
/// a ValueError the dispatcher answers with code 0.
fn unknown_prompt(params: Option<&PyValue>) -> RpcError {
    let Some(PyValue::Str(name)) = params.and_then(|p| p.get("name")) else {
        return RpcError::invalid_params();
    };
    let mut text = cps("Unknown prompt: ");
    text.extend_from_slice(name);
    RpcError::other(text)
}

/// `_handle_read_resource`: the server has no resource and no template,
/// so every URI is a `ResourceNotFoundError`, the URI as data.
fn unknown_resource(params: Option<&PyValue>) -> RpcError {
    let Some(PyValue::Str(uri)) = params.and_then(|p| p.get("uri")) else {
        return RpcError::invalid_params();
    };
    let mut text = cps("Unknown resource: ");
    text.extend_from_slice(uri);
    let data = PyValue::Dict(vec![(PyValue::str("uri"), PyValue::Str(uri.clone()))]);
    RpcError::new(INVALID_PARAMS, text, Some(data))
}

/// What the kernel answers a request.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// The response's `result`.
    Result(PyValue),
    /// The response's `error`.
    Error(RpcError),
    /// A request this build does not serve yet; the reason names the unit.
    NotPorted(&'static str),
}

/// A params object the SDK's models refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid;

/// The params models of the handshake surface (unit mcp_params), for a
/// request or a notification: valid or refused.
pub trait Params {
    fn validate(&self, method: &str, params: Option<&PyValue>) -> Result<(), Invalid>;

    /// The same answer with the params the port cannot judge told apart
    /// (the reason names the unit); by default `validate`'s. The kernel
    /// reads this one.
    fn judge(&self, method: &str, params: Option<&PyValue>) -> Judged {
        match self.validate(method, params) {
            Ok(()) => Judged::Valid,
            Err(Invalid) => Judged::Invalid,
        }
    }
}

/// A `Params` answer: taken, refused (-32602), or declined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Judged {
    Valid,
    Invalid,
    NotPorted(&'static str),
}

/// A tool call's arguments, by tool, as the forwarders take them: held
/// inline, as each is made once and moved once.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Search(SearchArgs),
    Show(ShowArgs),
    Write(WriteArgs),
    Update(UpdateArgs),
    Remove(RemoveArgs),
    Verify(VerifyArgs),
    RecordUse(RecordUseArgs),
    Episode(EpisodeArgs),
    Admin(AdminArgs),
}

/// The tools' argument models (unit mcp_args): `validate_arguments` of
/// `tool` over the call's dict, or the `ValidationError`'s `str()`.
pub trait Arguments {
    fn validate(&self, tool: &'static str, arguments: &PyValue) -> Result<Call, PyStr>;
}

/// The tools: a validated call run to its value or its exception.
pub trait Tools {
    fn call(&self, call: Call) -> Result<PyValue, Failure>;
}

/// The nine forwarders of a [`ToolHandlers`] over its bodies, for one
/// request's context.
pub struct Forwarders<'a, S, R, B> {
    pub handlers: &'a ToolHandlers<S, R, B>,
    pub bodies: &'a dyn ToolBodies<S, R, B>,
    pub ctx: Option<&'a dyn Any>,
    pub retryable: Retryable<'a>,
}

impl<S, R, B> Tools for Forwarders<'_, S, R, B>
where
    S: BundleStore + 'static,
    R: Clone + RebindStore<S>,
    B: Clone,
{
    fn call(&self, call: Call) -> Result<PyValue, Failure> {
        let (h, b, ctx, r) = (self.handlers, self.bodies, self.ctx, self.retryable);
        match call {
            Call::Search(a) => h.memory_search(b, a, ctx, r),
            Call::Show(a) => h.memory_show(b, a, ctx, r),
            Call::Write(a) => h.memory_write(b, a, ctx, r),
            Call::Update(a) => h.memory_update(b, a, ctx, r),
            Call::Remove(a) => h.memory_remove(b, a, ctx, r),
            Call::Verify(a) => h.memory_verify(b, a, ctx, r),
            Call::RecordUse(a) => h.memory_record_use(b, a, ctx, r),
            Call::Episode(a) => h.episode(b, a, ctx, r),
            Call::Admin(a) => h.memory_admin(b, a, ctx, r),
        }
    }
}

/// The server's middleware as `_compose_server_middleware` composes it,
/// around every request and notification; `next` is the rest of the
/// chain, and an error is the request's (a notification's is dropped).
pub trait Chain {
    fn call<T>(
        &mut self,
        method: &[u32],
        next: impl AsyncFnOnce() -> Result<T, RpcError>,
    ) -> impl Future<Output = Result<T, RpcError>>;
}

/// A server with no middleware.
pub struct NoMiddleware;

impl Chain for NoMiddleware {
    async fn call<T>(
        &mut self,
        _method: &[u32],
        next: impl AsyncFnOnce() -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        next().await
    }
}

/// One connection's state: the protocol version (the latest handshake
/// version until `initialize` commits one), the client's `initialize`
/// params, and whether `notifications/initialized` arrived.
#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    pub protocol_version: &'static str,
    pub client_params: Option<PyValue>,
    pub initialized: bool,
}

impl Default for Connection {
    fn default() -> Self {
        Connection {
            protocol_version: LATEST_HANDSHAKE_VERSION,
            client_params: None,
            initialized: false,
        }
    }
}

impl Connection {
    /// `Connection.initialize_accepted`: the gate is open.
    pub fn initialize_accepted(&self) -> bool {
        self.client_params.is_some() || self.initialized
    }
}

/// `_negotiate_initialize`'s choice for params that validated: a
/// `protocolVersion` holding a lone surrogate is in no version set, so it
/// is answered with the latest handshake version.
pub fn negotiated(params: Option<&PyValue>) -> &'static str {
    let requested = match params.and_then(|p| p.get("protocolVersion")) {
        Some(PyValue::Str(text)) => to_string(text),
        _ => None,
    };
    crate::builder::surface::HANDSHAKE_PROTOCOL_VERSIONS
        .into_iter()
        .find(|v| requested.as_deref() == Some(*v))
        .unwrap_or(LATEST_HANDSHAKE_VERSION)
}

/// The kernel: everything a request is answered with besides the
/// connection and the chain.
pub struct Kernel<'a> {
    pub params: &'a dyn Params,
    pub arguments: &'a dyn Arguments,
    pub tools: &'a dyn Tools,
    /// The product's version (`bettermemory.__version__`).
    pub version: &'a str,
}

impl Kernel<'_> {
    /// `ServerRunner._on_request` for a handshake-era connection.
    pub async fn request<C: Chain>(
        &self,
        conn: &mut Connection,
        chain: &mut C,
        method: &[u32],
        params: Option<&PyValue>,
    ) -> Reply {
        let name = to_string(method);
        let state = &*conn;
        let answer = chain
            .call(method, async || {
                self.inner(state, method, name.as_deref(), params)
            })
            .await;
        match answer {
            Err(e) => Reply::Error(e),
            Ok(Reply::Result(r)) if name.as_deref() == Some("initialize") => {
                match self.params.judge("initialize", params) {
                    Judged::Valid => {}
                    Judged::Invalid => return Reply::Error(RpcError::invalid_params()),
                    Judged::NotPorted(why) => return Reply::NotPorted(why),
                }
                conn.client_params = Some(params.cloned().unwrap_or(PyValue::Dict(vec![])));
                conn.protocol_version = negotiated(params);
                Reply::Result(r)
            }
            Ok(reply) => reply,
        }
    }

    /// `_on_request`'s `_inner`: the spec methods checked against the
    /// surface before lookup, `initialize` inline, lookup, the gate, the
    /// handler.
    fn inner(
        &self,
        conn: &Connection,
        method: &[u32],
        name: Option<&str>,
        params: Option<&PyValue>,
    ) -> Result<Reply, RpcError> {
        let Some(name) = name else {
            return Err(RpcError::method_not_found(method));
        };
        if MODERN_ONLY.contains(&name) {
            return Err(RpcError::method_not_found(method));
        }
        // A decline waits for the point where the reference's handler
        // validates: a refusal on the way (lookup, the gate) answers first.
        let mut declined = None;
        if HANDSHAKE_METHODS.contains(&name) {
            match self.params.judge(name, params) {
                Judged::Valid => {}
                Judged::Invalid => return Err(RpcError::invalid_params()),
                Judged::NotPorted(why) => declined = Some(why),
            }
        }
        if name == "initialize" {
            if let Some(why) = declined {
                return Ok(Reply::NotPorted(why));
            }
            return Ok(Reply::Result(initialize_result(
                negotiated(params),
                self.version,
            )));
        }
        if !SERVED.contains(&name) {
            return Err(RpcError::method_not_found(method));
        }
        if !conn.initialize_accepted() && name != INIT_EXEMPT {
            return Err(RpcError::invalid_params());
        }
        if let Some(why) = declined {
            return Ok(Reply::NotPorted(why));
        }
        Ok(Reply::Result(match name {
            "ping" => ping_result(),
            "tools/list" => tools_list_result(),
            "prompts/list" => prompts_list_result(),
            "resources/list" => resources_list_result(),
            "resources/templates/list" => resource_templates_list_result(),
            "tools/call" => return self.call_tool(params),
            "prompts/get" => return Err(unknown_prompt(params)),
            "resources/read" => return Err(unknown_resource(params)),
            _ => unreachable!("every method of SERVED is above"),
        }))
    }

    /// `_handle_call_tool` over `_Served.call_tool`: the tool looked up,
    /// its arguments validated, the call run and its value converted; a
    /// failure is a `CallToolResult` with `isError`, its text defanged.
    fn call_tool(&self, params: Option<&PyValue>) -> Result<Reply, RpcError> {
        let Some(PyValue::Str(name)) = params.and_then(|p| p.get("name")) else {
            return Err(RpcError::invalid_params());
        };
        let arguments = match params.and_then(|p| p.get("arguments")) {
            None | Some(PyValue::None) => PyValue::Dict(vec![]),
            Some(given) => given.clone(),
        };
        let failed = |text: PyStr| Ok(Reply::Result(error_result(defang_control_tokens(&text))));
        let Some(tool) = TOOLS.iter().find(|t| cps(t.name) == *name) else {
            let mut text = cps("Unknown tool: ");
            text.extend_from_slice(name);
            return failed(text);
        };
        let prefix = cps(&format!("Error executing tool {}", tool.name));
        let detailed = |detail: &[u32]| {
            let mut text = prefix.clone();
            text.extend(cps(": "));
            text.extend_from_slice(detail);
            text
        };
        let call = match self.arguments.validate(tool.name, &arguments) {
            Ok(call) => call,
            Err(error) => return failed(detailed(&error)),
        };
        match self.tools.call(call) {
            Err(Failure::Tool(refusal)) => failed(detailed(&refusal.text)),
            Err(_) => failed(prefix.clone()),
            Ok(value) => match call_tool_result(&value, tool.name == SearchArgs::TOOL) {
                Ok(result) => Ok(Reply::Result(result)),
                Err(Unconverted::Unexpected) => failed(prefix.clone()),
                Err(Unconverted::TooDeepForTheWire) => Err(RpcError::other(cps(DEPTH_EXCEEDED))),
                Err(Unconverted::NotPorted) => Ok(Reply::NotPorted(
                    "mcp_call: a datetime or a path in a tool's value",
                )),
            },
        }
    }

    /// `ServerRunner._on_notify`: `notifications/initialized` with params
    /// that validate opens the gate, inside the chain; every other
    /// notification is dropped (no handler of this server acts on one).
    /// No notification's model holds a field the port declines, so only
    /// `Judged::Valid` opens it.
    pub async fn notify<C: Chain>(
        &self,
        conn: &mut Connection,
        chain: &mut C,
        method: &[u32],
        params: Option<&PyValue>,
    ) {
        let opened = std::cell::Cell::new(false);
        let _ = chain
            .call(method, async || {
                if to_string(method).as_deref() == Some("notifications/initialized")
                    && self.params.judge("notifications/initialized", params) == Judged::Valid
                {
                    opened.set(true);
                }
                Ok(())
            })
            .await;
        if opened.get() {
            conn.initialized = true;
        }
    }
}
