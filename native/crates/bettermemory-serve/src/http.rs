//! The daemon's app on the wire (`daemon.py` 173-350, 716-744, 952-957,
//! 1032-1035): one axum fallback service that takes every request, reads
//! it as uvicorn's h11 protocol would (`h11_framing`, then the target
//! through `daemon_guards::asgi_target`), runs the three checks of
//! `_wire_app` in their order (`daemon_guards::guard`), counts a capped
//! body chunk by chunk (`BodyCount`), routes the decoded path over the
//! daemon's table (`daemon_guards::route`) and answers `/health` and the
//! shutdown route itself; the hook routes and `/mcp` are services the
//! caller supplies. Every decision is the core's; this module adapts
//! requests to it and its replies to responses.
//!
//! The decisions read the head as h11 received it. A connection reader
//! that reads heads as h11 does puts that head on the request as a
//! [`RawHead`] extension; without one (a request built in process, or a
//! transport that cannot supply it) the shell reads the http crate's
//! `Uri` and `HeaderMap`, which is not the wire's head: hyper drops a
//! fragment and, under Transfer-Encoding, the Content-Length, and folds
//! or refuses Content-Length values h11 compares as text.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use ::http::{HeaderValue, Method, Request, Response, StatusCode, Uri, Version};
use axum::body::Body;
use axum::Router;
use bettermemory_core::daemon_guards::{
    asgi_target, capped, guard, health_reply, route, shutdown_reply, too_large, BodyCount, Gate,
    Header, Health, Origin, Reply, Route, Routed, Scope, MAX_BODY_BYTES,
};
use bettermemory_core::daemon_proof::HEALTH_PATH;
use bettermemory_core::pyvalue::PyStr;
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::Frame;
use tower::util::BoxCloneSyncService;
use tower::{Service, ServiceExt};

/// A route the caller supplies: the hook routes and `/mcp`.
pub type Inner = BoxCloneSyncService<Request<Body>, Response<Body>, Infallible>;

pub const MCP_PATH: &str = "/mcp";
pub const SESSION_START_PATH: &str = "/api/v1/hook/session-start";
pub const PROMPT_PATH: &str = "/api/v1/hook/prompt";
pub const STOP_PATH: &str = "/api/v1/hook/stop";
pub const PRE_TOOL_PATH: &str = "/api/v1/hook/pre-tool";
pub const SHUTDOWN_PATH: &str = "/api/v1/admin/shutdown";

/// The daemon's route table as `build_app` leaves it, in order: the
/// SDK's `/mcp` (every method), `/health`, the four hook routes and the
/// shutdown route.
pub const ROUTES: &[Route<'static>] = &[
    Route {
        path: MCP_PATH,
        methods: None,
    },
    Route {
        path: HEALTH_PATH,
        methods: Some(&["GET", "HEAD"]),
    },
    Route {
        path: SESSION_START_PATH,
        methods: Some(&["POST"]),
    },
    Route {
        path: PROMPT_PATH,
        methods: Some(&["POST"]),
    },
    Route {
        path: STOP_PATH,
        methods: Some(&["POST"]),
    },
    Route {
        path: PRE_TOOL_PATH,
        methods: Some(&["POST"]),
    },
    Route {
        path: SHUTDOWN_PATH,
        methods: Some(&["POST"]),
    },
];

/// `store_orphans` raised `sqlite3.Error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreError;

/// What `/health` reads, each time it answers.
pub trait HealthSource: Send + Sync {
    /// `[str(path) for path in store.store_orphans()]`.
    fn store_orphans(&self) -> Result<Vec<PyStr>, StoreError>;
    /// `str(store.path)`.
    fn store_path(&self) -> PyStr;
    /// `os.getpid()`.
    fn pid(&self) -> u32;
    /// The served version.
    fn served_version(&self) -> PyStr;
}

/// The hook routes' services.
#[derive(Clone)]
pub struct Hooks {
    pub session_start: Inner,
    pub prompt: Inner,
    pub stop: Inner,
    pub pre_tool: Inner,
}

/// What `build_app` takes, as the shell needs it.
#[derive(Clone)]
pub struct Shell {
    /// The bearer token.
    pub token: String,
    /// The port the daemon bound (`None`: any port on a loopback name).
    pub port: Option<u16>,
    /// The socket's address, the redirect's netloc where the Host gives
    /// none (the ASGI scope's `server`).
    pub server: Option<(String, u16)>,
    pub health: Arc<dyn HealthSource>,
    /// Called by `POST /api/v1/admin/shutdown`.
    pub shutdown: Arc<dyn Fn() + Send + Sync>,
    pub hooks: Hooks,
    pub mcp: Inner,
}

/// The app: every request goes to [`App`], whatever its path.
pub fn app(shell: Shell) -> Router {
    Router::new().fallback_service(App(Arc::new(shell)))
}

/// The fallback service that carries every request.
#[derive(Clone)]
pub struct App(pub Arc<Shell>);

impl Service<Request<Body>> for App {
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response<Body>, Infallible>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request<Body>) -> Self::Future {
        let shell = Arc::clone(&self.0);
        Box::pin(async move { Ok(serve(&shell, request).await) })
    }
}

/// h11's own answer to a request it cannot read (uvicorn's
/// `send_400_response`), sent before any app runs.
pub fn h11_refusal() -> Reply {
    Reply {
        status: 400,
        headers: vec![
            ("content-type", "text/plain; charset=utf-8".to_owned()),
            ("connection", "close".to_owned()),
        ],
        body: b"Invalid HTTP request received.".to_vec(),
    }
}

fn trim<'v>(value: &'v [u8], strip: &[u8]) -> &'v [u8] {
    let start = value.iter().position(|b| !strip.contains(b));
    let end = value.iter().rposition(|b| !strip.contains(b));
    match (start, end) {
        (Some(s), Some(e)) => &value[s..=e],
        _ => &[],
    }
}

/// The headers as h11 hands them to the app, or [`h11_refusal`] where h11
/// refuses the head: names lowercased and values without surrounding
/// spaces and tabs; a Content-Length list must fold to one value of 1 to
/// 20 ASCII digits, the same in every Content-Length header (the first
/// kept, folded); a Transfer-Encoding must be one header, `chunked` in
/// any case; HTTP/1.1 needs a Host header and no request takes two.
pub fn h11_framing(version: Version, headers: &[Header]) -> Result<Vec<Header>, Reply> {
    h11_headers(version == Version::HTTP_11, headers)
}

/// [`h11_framing`] with the Host rule's version given as h11 reads it:
/// `http_11` is `http_version == b"1.1"` (`h11/_events.py` 116), the
/// version bytes compared, so `1.2` and `2.0` need no Host.
pub fn h11_headers(http_11: bool, headers: &[Header]) -> Result<Vec<Header>, Reply> {
    let mut out = Vec::with_capacity(headers.len());
    let (mut hosts, mut length, mut chunked) = (0usize, None::<Vec<u8>>, false);
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        let mut value = trim(value, b" \t").to_vec();
        match name.as_slice() {
            b"host" => hosts += 1,
            b"content-length" => {
                let mut parts: Vec<&[u8]> = value
                    .split(|&b| b == b',')
                    .map(|p| trim(p, b" \t\n\r\x0b\x0c"))
                    .collect();
                parts.sort_unstable();
                parts.dedup();
                let [one] = parts[..] else {
                    return Err(h11_refusal());
                };
                if one.is_empty() || one.len() > 20 || !one.iter().all(u8::is_ascii_digit) {
                    return Err(h11_refusal());
                }
                match &length {
                    None => length = Some(one.to_vec()),
                    Some(seen) if seen == one => continue,
                    Some(_) => return Err(h11_refusal()),
                }
                value = one.to_vec();
            }
            b"transfer-encoding" => {
                if chunked || !value.eq_ignore_ascii_case(b"chunked") {
                    return Err(h11_refusal());
                }
                chunked = true;
                value.make_ascii_lowercase();
            }
            _ => {}
        }
        out.push((name, value));
    }
    if hosts > 1 || (hosts == 0 && http_11) {
        return Err(h11_refusal());
    }
    Ok(out)
}

/// The request head as h11 received it, carried on the request as an
/// extension by the connection reader: the request target's bytes as the
/// request line held them (a fragment included) and the header fields in
/// the order they came, each name and value as h11's reader passes them,
/// duplicates and both Content-Length and Transfer-Encoding kept, and the
/// version's bytes (`1.1`, `1.2`): empty where the reader gave none, and
/// then the request's `Version` is read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawHead {
    pub target: Vec<u8>,
    pub headers: Vec<Header>,
    pub version: Vec<u8>,
}

/// The scope's scheme where it is not `http`: uvicorn's
/// `ProxyHeadersMiddleware` sets it from a trusted client's
/// `X-Forwarded-Proto`; the connection reader carries it on the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scheme(pub String);

/// The request target as it came on the request line: the absolute form
/// whole, else the path and query.
pub fn target_of(uri: &Uri) -> String {
    match (uri.authority(), uri.path_and_query()) {
        (Some(_), _) => uri.to_string(),
        (None, Some(pq)) => pq.as_str().to_owned(),
        (None, None) => uri.path().to_owned(),
    }
}

/// A capped body, read whole, as the route reads it: what came as one
/// chunk (where any message came), then the disconnect where the client
/// went away before the end.
struct Replay {
    data: Option<Bytes>,
    trailing: Option<axum::Error>,
}

impl hyper::body::Body for Replay {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = self.get_mut();
        Poll::Ready(match (this.data.take(), this.trailing.take()) {
            (Some(data), trailing) => {
                this.trailing = trailing;
                Some(Ok(Frame::data(data)))
            }
            (None, Some(error)) => Some(Err(error)),
            (None, None) => None,
        })
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_none() && self.trailing.is_none()
    }
}

/// `BodyLimitMiddleware`'s read: each data frame through
/// [`BodyCount::take`], `None` (answer 413) on the frame that passes the
/// cap; else the body to replay.
async fn read_capped(mut body: Body) -> Option<Body> {
    let (mut count, mut read) = (BodyCount::default(), Vec::new());
    let (mut received, mut trailing) = (false, None);
    loop {
        match body.frame().await {
            None => {
                received = true;
                break;
            }
            Some(Err(error)) => {
                trailing = Some(error);
                break;
            }
            Some(Ok(frame)) => {
                received = true;
                if let Ok(data) = frame.into_data() {
                    let len = u64::try_from(data.len()).unwrap_or(u64::MAX);
                    if !count.take(len, MAX_BODY_BYTES) {
                        return None;
                    }
                    read.extend_from_slice(&data);
                }
            }
        }
    }
    let data = received.then(|| Bytes::from(read));
    Some(Body::new(Replay { data, trailing }))
}

/// A core reply as a response; no body for HEAD, as uvicorn sends none.
pub fn respond(reply: Reply, head: bool) -> Response<Body> {
    let body = if head {
        Body::empty()
    } else {
        Body::from(reply.body)
    };
    let mut response = Response::new(body);
    *response.status_mut() =
        StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in reply.headers {
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().append(name, value);
        }
    }
    response
}

fn health(shell: &Shell, query: &[u8]) -> Reply {
    let source = &shell.health;
    let orphans = source.store_orphans().ok();
    let (version, store) = (source.served_version(), source.store_path());
    let token: PyStr = shell.token.chars().map(u32::from).collect();
    let health = Health {
        version: &version,
        store: &store,
        pid: source.pid(),
        orphans: orphans.as_deref(),
        token: &token,
    };
    health_reply(&health, query)
}

/// One request through the shell.
pub async fn serve(shell: &Shell, request: Request<Body>) -> Response<Body> {
    let head = request.method() == Method::HEAD;
    let http_11 = request.version() == Version::HTTP_11;
    let scheme = request
        .extensions()
        .get::<Scheme>()
        .map_or_else(|| "http".to_owned(), |s| s.0.clone());
    let (target, pairs, http_11) = match request.extensions().get::<RawHead>() {
        Some(raw) if !raw.version.is_empty() => (
            raw.target.clone(),
            raw.headers.clone(),
            raw.version == b"1.1",
        ),
        Some(raw) => (raw.target.clone(), raw.headers.clone(), http_11),
        None => {
            let pairs = request
                .headers()
                .iter()
                .map(|(n, v)| (n.as_str().as_bytes().to_vec(), v.as_bytes().to_vec()))
                .collect();
            (target_of(request.uri()).into_bytes(), pairs, http_11)
        }
    };
    let headers = match h11_headers(http_11, &pairs) {
        Ok(headers) => headers,
        Err(reply) => return respond(reply, head),
    };
    // An empty target or a byte outside `[\x21-\x7e]`: reachable through a
    // `RawHead` only, since an `http::Uri` holds neither.
    let Some((path, query)) = asgi_target(&target) else {
        return respond(h11_refusal(), head);
    };
    // An HTTP scope is passed or answered; it is never closed or dropped.
    if let Gate::Reply(reply) = guard(Scope::Http, &path, &headers, &shell.token, shell.port) {
        return respond(reply, head);
    }
    let (parts, mut body) = request.into_parts();
    if capped(Scope::Http, &path) {
        match read_capped(body).await {
            Some(replayed) => body = replayed,
            None => return respond(too_large(), head),
        }
    }
    let host = headers
        .iter()
        .find(|(n, _)| n == b"host")
        .map(|(_, v)| v.as_slice());
    let origin = Origin {
        scheme: &scheme,
        host,
        server: shell
            .server
            .as_ref()
            .map(|(name, port)| (name.as_str(), *port)),
        query: &query,
    };
    let inner = match route(ROUTES, parts.method.as_str(), &path, &origin) {
        Routed::Reply(reply) => return respond(reply, head),
        Routed::Endpoint(i) => match ROUTES[i].path {
            HEALTH_PATH => return respond(health(shell, &query), head),
            SHUTDOWN_PATH => {
                (shell.shutdown)();
                return respond(shutdown_reply(), head);
            }
            SESSION_START_PATH => &shell.hooks.session_start,
            PROMPT_PATH => &shell.hooks.prompt,
            STOP_PATH => &shell.hooks.stop,
            PRE_TOOL_PATH => &shell.hooks.pre_tool,
            _ => &shell.mcp,
        },
    };
    match inner
        .clone()
        .oneshot(Request::from_parts(parts, body))
        .await
    {
        Ok(response) => response,
        Err(never) => match never {},
    }
}
