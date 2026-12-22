//! The reply the daemon's `/mcp` route gives: mcp 2.3.0's streamable HTTP
//! app as `daemon._wire_app` builds it (`streamable_http_app(
//! streamable_http_path="/mcp", stateless_http=True, json_response=True,
//! host="127.0.0.1")`), for a request that passed the daemon's own three
//! checks (see the README's "The MCP route over HTTP").
//!
//! In the reference's order: the body cap of `RequestBodyLimitMiddleware`
//! (4 MiB, before anything else: [`declared_too_large`], then the body
//! counted with `daemon_guards::BodyCount`); the era, read off the
//! `mcp-protocol-version` header ([`era`]); the transport's Content-Type,
//! Host and Origin checks; the method; the Accept check; the parse, the
//! message, and the answer: 202 for a notification or a response, the
//! kernel's JSON-RPC response for a request over a stateless connection
//! born ready. The body parser, the message union and the kernel are
//! arguments; the modern era and the GET event stream are declined.

use std::future::Future;
use std::task::{Context, Poll, Waker};

use crate::builder::surface::HANDSHAKE_PROTOCOL_VERSIONS;
use crate::daemon_guards::{int_of_bytes, Header, Reply};
use crate::identity::wire::{request_id_text, RequestId};
use crate::mcp_call::content::to_json_compact;
use crate::mcp_call::{Chain, Connection, Kernel, Reply as Answered, RpcError};
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

/// `DEFAULT_MAX_REQUEST_BODY_SIZE`.
pub const MAX_REQUEST_BODY_SIZE: u64 = 4 * 1024 * 1024;
/// `DEFAULT_NEGOTIATED_VERSION`: a stateless request's version where it
/// names none.
pub const DEFAULT_NEGOTIATED_VERSION: &str = "2025-03-26";
/// The security settings `streamable_http_app` makes for host 127.0.0.1.
pub const ALLOWED_HOSTS: [&str; 3] = ["127.0.0.1:*", "localhost:*", "[::1]:*"];
pub const ALLOWED_ORIGINS: [&str; 3] =
    ["http://127.0.0.1:*", "http://localhost:*", "http://[::1]:*"];
pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

/// `pydantic_core.from_json(body)`: the value, or the `ValueError`'s
/// `str()` (unit mcpjson's `jiter`).
pub trait JsonBody {
    // Named for the reference's function, which the implementer is.
    #[allow(clippy::wrong_self_convention)]
    fn from_json(&self, body: &[u8]) -> Result<PyValue, PyStr>;
}

/// What `jsonrpc_message_adapter.validate_python(value, by_name=False)`
/// makes of a parsed body (unit mcpmessage's `mcp_message`).
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    /// `params` None where absent or `null` (`JSONRPCRequest.params`).
    Request {
        id: RequestId,
        method: PyStr,
        params: Option<PyValue>,
    },
    Notification {
        method: PyStr,
        params: Option<PyValue>,
    },
    /// A `JSONRPCResponse` or a `JSONRPCError`.
    Answer,
    /// Refused: the `ValidationError`'s `str()`, or None where this build
    /// has no text for it yet (unit mcp_envelope_text).
    Refused(Option<PyStr>),
}

pub trait Messages {
    fn message(&self, raw: &PyValue) -> Incoming;
}

/// The route's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Reply(Reply),
    /// Not served by this build yet; the reason names the unit.
    NotPorted(&'static str),
}

/// The value of the first header named `name` (`Headers.get`, and the
/// manager's `k == b"mcp-protocol-version"`): names compare as bytes, so
/// a scope header named in upper case is not read, as in the reference
/// (the server hands the app lowercased names).
fn first<'h>(headers: &'h [Header], name: &[u8]) -> Option<&'h [u8]> {
    headers
        .iter()
        .find(|(n, _)| n.as_slice() == name)
        .map(|(_, v)| v.as_slice())
}

/// `str.strip()` of a latin-1 text: the ASCII whitespace, the separators
/// U+001C to U+001F, U+0085 and U+00A0.
fn strip(text: &[u8]) -> &[u8] {
    let space = |b: &u8| matches!(b, b'\t'..=b'\r' | 0x1c..=0x20 | 0x85 | 0xa0);
    let start = text.iter().position(|b| !space(b)).unwrap_or(text.len());
    let end = text
        .iter()
        .rposition(|b| !space(b))
        .map_or(start, |e| e + 1);
    &text[start..end]
}

/// `int(text)` of a latin-1 text: as `int` of its bytes, with U+0085 and
/// U+00A0 read as spaces (the only whitespace past ASCII latin-1 holds;
/// U+001C to U+001F are not stripped by `int`).
fn int_of_latin1(text: &[u8]) -> Option<String> {
    let spaced: Vec<u8> = text
        .iter()
        .map(|&b| if matches!(b, 0x85 | 0xa0) { b' ' } else { b })
        .collect();
    int_of_bytes(&spaced)
}

/// `RequestBodyLimitMiddleware`'s check before a byte is read: the first
/// Content-Length header, where `int` reads it, over the cap.
pub fn declared_too_large(headers: &[Header]) -> bool {
    first(headers, b"content-length")
        .and_then(int_of_latin1)
        .is_some_and(|d| {
            !d.starts_with('-')
                && (d.len() > 20
                    || d.parse::<u128>()
                        .is_ok_and(|v| v > u128::from(MAX_REQUEST_BODY_SIZE)))
        })
}

/// A `Response(text, status)` with no media type: a length and no
/// content-type.
fn bare(status: u16, text: &str) -> Reply {
    Reply {
        status,
        headers: vec![("content-length", text.len().to_string())],
        body: text.as_bytes().to_vec(),
    }
}

/// The 413 of `RequestBodyLimitMiddleware`, declared or counted.
pub fn too_large() -> Reply {
    bare(413, "Request body too large")
}

/// The era: the version a stateless connection is born with, or None for
/// a first `mcp-protocol-version` header outside the handshake versions
/// (`handle_modern_request`, unit mcp_modern).
pub fn era(headers: &[Header]) -> Option<&'static str> {
    match first(headers, b"mcp-protocol-version") {
        None => Some(DEFAULT_NEGOTIATED_VERSION),
        Some(v) => HANDSHAKE_PROTOCOL_VERSIONS
            .into_iter()
            .find(|h| h.as_bytes() == v),
    }
}

/// `_validate_host` and `_validate_origin`: equal to an allowed value, or
/// starting with one's base and `:` where it ends `:*`, compared as given.
fn allowed(value: &[u8], patterns: &[&str]) -> bool {
    patterns.iter().any(|p| {
        value == p.as_bytes()
            || p.strip_suffix('*')
                .is_some_and(|b| value.starts_with(b.as_bytes()))
    })
}

/// `TransportSecurityMiddleware.validate_request`: for a POST the first
/// Content-Type must start `application/json` (ASCII case ignored), then
/// the first Host must be allowed, then the first Origin, where non-empty.
pub fn security(method: &[u8], headers: &[Header]) -> Option<Reply> {
    if method == b"POST"
        && !first(headers, b"content-type")
            .is_some_and(|v| v.len() >= 16 && v[..16].eq_ignore_ascii_case(b"application/json"))
    {
        return Some(bare(400, "Invalid Content-Type header"));
    }
    match first(headers, b"host") {
        Some(host) if !host.is_empty() && allowed(host, &ALLOWED_HOSTS) => {}
        _ => return Some(bare(421, "Invalid Host header")),
    }
    match first(headers, b"origin") {
        Some(o) if !o.is_empty() && !allowed(o, &ALLOWED_ORIGINS) => {
            Some(bare(403, "Invalid Origin header"))
        }
        _ => None,
    }
}

/// `check_accept_headers`: whether the first Accept names JSON and the
/// event stream, each media type stripped, cut at `;`, lowercased.
pub fn accepts(headers: &[Header]) -> (bool, bool) {
    let types: Vec<Vec<u8>> = first(headers, b"accept")
        .unwrap_or_default()
        .split(|&b| b == b',')
        .map(|t| {
            strip(strip(t).split(|&b| b == b';').next().unwrap_or_default()).to_ascii_lowercase()
        })
        .collect();
    let has = |names: [&[u8]; 3]| types.iter().any(|t| names.contains(&t.as_slice()));
    (
        has([b"*/*", b"application/json", b"application/*"]),
        has([b"*/*", b"text/event-stream", b"text/*"]),
    )
}

/// `_check_content_type`: a part of the first Content-Type before any
/// `;`, split at `,` and stripped, is `application/json` exactly.
fn json_content(headers: &[Header]) -> bool {
    let value = first(headers, b"content-type").unwrap_or_default();
    let head = value.split(|&b| b == b';').next().unwrap_or_default();
    head.split(|&b| b == b',')
        .any(|p| strip(p) == b"application/json")
}

/// A JSON-RPC message as `model_dump_json(by_alias=True,
/// exclude_unset=True)` writes it, `jsonrpc`, `id` (None: `null`) and the
/// one field; None where pydantic-core refuses (a lone surrogate, the
/// depth bound).
pub(crate) fn envelope(id: Option<&RequestId>, key: &str, value: &PyValue) -> Option<Vec<u8>> {
    let mut out = cps("{\"jsonrpc\":\"2.0\",\"id\":");
    match id {
        None => out.extend(cps("null")),
        Some(RequestId::Int(_)) => out.extend(request_id_text(id?)),
        Some(RequestId::Str(t)) => out.extend(to_json_compact(&PyValue::Str(t.clone()), 0).ok()?),
    }
    out.extend(cps(&format!(",\"{key}\":")));
    out.extend(to_json_compact(value, 0).ok()?);
    out.push(u32::from('}'));
    out.iter()
        .map(|&c| char::from_u32(c))
        .collect::<Option<String>>()
        .map(String::into_bytes)
}

/// `Response(body, status, headers=...)`: the given headers, then the
/// length.
fn json_reply(status: u16, body: Vec<u8>, allow: bool) -> Reply {
    let mut headers = vec![("content-type", "application/json".to_owned())];
    if allow {
        headers.push(("allow", "GET, POST, DELETE".to_owned()));
    }
    headers.push(("content-length", body.len().to_string()));
    Reply {
        status,
        headers,
        body,
    }
}

/// The 500 the POST handler's catch-all answers (`Error handling POST
/// request`).
fn post_failed() -> Reply {
    error(
        500,
        INTERNAL_ERROR,
        &cps("Error handling POST request"),
        false,
    )
}

/// `_create_error_response`: `id` null, the error with no `data`.
fn error(status: u16, code: i64, message: &[u32], allow: bool) -> Reply {
    let error = RpcError {
        code,
        message: message.to_vec(),
        data: None,
    };
    // Only a text that holds a lone surrogate is refused, and the texts
    // that can (a parse or validation text) are the POST handler's, whose
    // catch-all answers.
    envelope(None, "error", &error.value())
        .map_or_else(post_failed, |b| json_reply(status, b, allow))
}

fn prefixed(prefix: &str, text: &[u32]) -> PyStr {
    let mut out = cps(prefix);
    out.extend_from_slice(text);
    out
}

/// What one request to `/mcp` is answered, once its body was read under
/// the cap: `body` None where the client went away before its end
/// (Starlette's `ClientDisconnect`, caught by the POST handler).
#[allow(clippy::too_many_arguments)]
pub async fn reply<C: Chain>(
    kernel: &Kernel<'_>,
    chain: &mut C,
    parser: &dyn JsonBody,
    messages: &dyn Messages,
    method: &[u8],
    headers: &[Header],
    body: Option<&[u8]>,
) -> Answer {
    let Some(version) = era(headers) else {
        return Answer::NotPorted("mcp_modern: the 2026-07-28 era");
    };
    if let Some(refused) = security(method, headers) {
        return Answer::Reply(refused);
    }
    let (json, sse) = accepts(headers);
    let refusal =
        |status, text: &str| Answer::Reply(error(status, INVALID_REQUEST, &cps(text), false));
    match method {
        b"POST" => {}
        b"GET" if sse => return Answer::NotPorted("mcp_http_sse: the standalone event stream"),
        b"GET" => return refusal(406, "Not Acceptable: Client must accept text/event-stream"),
        b"DELETE" => return refusal(405, "Method Not Allowed: Session termination not supported"),
        _ => {
            let text = cps("Method Not Allowed");
            return Answer::Reply(error(405, INVALID_REQUEST, &text, true));
        }
    }
    if !json {
        return refusal(406, "Not Acceptable: Client must accept application/json");
    }
    if !json_content(headers) {
        return refusal(
            415,
            "Unsupported Media Type: Content-Type must be application/json",
        );
    }
    let Some(body) = body else {
        return Answer::Reply(post_failed());
    };
    let raw = match parser.from_json(body) {
        Ok(raw) => raw,
        Err(text) => {
            let text = prefixed("Parse error: ", &text);
            return Answer::Reply(error(400, PARSE_ERROR, &text, false));
        }
    };
    let none_as_absent = |p: Option<PyValue>| p.filter(|p| *p != PyValue::None);
    // Born ready: `Connection.from_envelope(version, None, None)`.
    let mut conn = Connection {
        protocol_version: version,
        client_params: None,
        initialized: true,
    };
    let accepted = Answer::Reply(json_reply(202, Vec::new(), false));
    let (id, answered) = match messages.message(&raw) {
        Incoming::Refused(None) => {
            return Answer::NotPorted("mcp_envelope_text: the refusal's text")
        }
        Incoming::Refused(Some(text)) => {
            let text = prefixed("Validation error: ", &text);
            return Answer::Reply(error(400, INVALID_PARAMS, &text, false));
        }
        Incoming::Answer => return accepted,
        Incoming::Notification { method, params } => {
            let params = none_as_absent(params);
            kernel
                .notify(&mut conn, chain, &method, params.as_ref())
                .await;
            return accepted;
        }
        Incoming::Request { id, method, params } => {
            let params = none_as_absent(params);
            let answered = kernel
                .request(&mut conn, chain, &method, params.as_ref())
                .await;
            (id, answered)
        }
    };
    let body = match answered {
        Answered::Result(result) => envelope(Some(&id), "result", &result),
        Answered::Error(e) => envelope(Some(&id), "error", &e.value()),
        Answered::NotPorted(reason) => return Answer::NotPorted(reason),
    };
    Answer::Reply(body.map_or_else(post_failed, |b| json_reply(200, b, false)))
}

/// A future polled once with a waker that does nothing: its output where
/// it completed without waiting, None where it waits (no runtime here).
pub fn now<F: Future>(future: F) -> Option<F::Output> {
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(out) => Some(out),
        Poll::Pending => None,
    }
}
