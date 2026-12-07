//! The pure decisions of the daemon's HTTP app (`daemon.py` 132-359,
//! 716-744, 952-957, 1032-1035): the request target as uvicorn's h11
//! protocol decodes it, the three checks `_wire_app` puts in front of
//! every route (the Host and Origin check, the bearer check, the 4 MiB
//! body cap), Starlette's routing answers over a route table, and the
//! bodies of `/health` and the shutdown route.
//!
//! Everything takes plain request parts (method, target bytes, header
//! byte pairs, chunk lengths) and answers a [`Reply`] or a decision; the
//! HTTP server that carries them is the shell's. Every check and the
//! router read the decoded path, never the raw one, as the reference's
//! middlewares read `scope["path"]`.

use subtle::ConstantTimeEq;

use crate::daemon_proof::{health_proof, valid_nonce, HEALTH_NONCE_PARAM};
use crate::json::{dumps, DumpOptions};
use crate::pyvalue::{PyStr, PyValue};

/// `OPEN_PATHS`: the paths the bearer check lets through without a token.
pub const OPEN_PATHS: &[&str] = &["/health"];
/// `LOCAL_HOSTS`: the host names a Host or an Origin header may name.
pub const LOCAL_HOSTS: &[&str] = &["127.0.0.1", "localhost", "[::1]"];
/// `MAX_BODY_BYTES`: the largest body the capped routes read.
pub const MAX_BODY_BYTES: u64 = 4 * 1024 * 1024;
/// `CAPPED_PREFIX`: the decoded paths the body cap covers.
pub const CAPPED_PREFIX: &str = "/api/v1/";

/// A header as the ASGI scope carries it: name and value bytes.
pub type Header = (Vec<u8>, Vec<u8>);

/// `bytes.decode("latin-1")`.
pub fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// The path and query uvicorn's h11 protocol puts in the scope for a
/// request target (h11_impl.py 204-205): the target split at the first
/// `?`, the path [`unquote`]d. `None` for a target h11 refuses with 400
/// before any app runs: empty, or a byte outside `[\x21-\x7e]`.
pub fn asgi_target(target: &[u8]) -> Option<(String, Vec<u8>)> {
    if target.is_empty() || !target.iter().all(|b| (0x21..=0x7e).contains(b)) {
        return None;
    }
    let (raw, query) = match target.iter().position(|&b| b == b'?') {
        Some(i) => (&target[..i], &target[i + 1..]),
        None => (target, &[][..]),
    };
    Some((unquote(&latin1(raw)), query.to_vec()))
}

/// `urllib.parse.unquote(text)`: each maximal run of ASCII has its `%XX`
/// escapes decoded to bytes (a `%` without two hex digits after it is
/// kept) and is decoded as UTF-8 with `errors="replace"` (one U+FFFD per
/// maximal invalid subpart, as `from_utf8_lossy`); other characters pass.
pub fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    fn flush(run: &mut Vec<u8>, out: &mut String) {
        let mut bytes = Vec::with_capacity(run.len());
        let hex = |b: Option<&u8>| b.and_then(|&b| char::from(b).to_digit(16));
        let mut i = 0;
        while i < run.len() {
            if let (b'%', Some(h), Some(l)) = (run[i], hex(run.get(i + 1)), hex(run.get(i + 2))) {
                bytes.push((h * 16 + l) as u8);
                i += 3;
            } else {
                bytes.push(run[i]);
                i += 1;
            }
        }
        out.push_str(&String::from_utf8_lossy(&bytes));
        run.clear();
    }
    let (mut out, mut run) = (String::with_capacity(text.len()), Vec::new());
    for c in text.chars() {
        if c.is_ascii() {
            run.push(c as u8);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// `_host_port(text)`: `host[:port]` split into the host, lowercased, and
/// the port text; an IPv6 literal keeps its brackets. `None` where `text`
/// has no such shape.
pub fn host_port(text: &str) -> Option<(String, Option<String>)> {
    let text = text.to_lowercase();
    if text.starts_with('[') {
        let close = text.find(']')?;
        let (host, rest) = text.split_at(close + 1);
        return match rest.strip_prefix(':') {
            _ if rest.is_empty() => Some((host.to_owned(), None)),
            Some(port) => Some((host.to_owned(), Some(port.to_owned()))),
            None => None,
        };
    }
    Some(match text.rfind(':') {
        Some(i) => (text[..i].to_owned(), Some(text[i + 1..].to_owned())),
        None => (text, None),
    })
}

/// `LocalHostMiddleware._named_here`: a loopback name, bare or with the
/// daemon's `port` (with any ASCII digits where `port` is `None`).
pub fn named_here(text: &str, port: Option<u16>) -> bool {
    let Some((host, given)) = host_port(text) else {
        return false;
    };
    if !LOCAL_HOSTS.contains(&host.as_str()) {
        return false;
    }
    match (given, port) {
        (None, _) => true,
        (Some(given), Some(port)) => given == port.to_string(),
        (Some(given), None) => !given.is_empty() && given.bytes().all(|b| b.is_ascii_digit()),
    }
}

/// `LocalHostMiddleware._origin_named_here`: `http://` (in any case) and
/// a name [`named_here`] takes.
pub fn origin_named_here(text: &str, port: Option<u16>) -> bool {
    text.to_lowercase().starts_with("http://")
        && named_here(&text.chars().skip(7).collect::<String>(), port)
}

/// An answer as Starlette sends it: status, headers in order, body. The
/// shell sends no body for HEAD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

/// `PlainTextResponse(text, status, headers=allow)`.
pub fn plain(status: u16, text: &str, allow: Option<String>) -> Reply {
    let mut headers: Vec<(&'static str, String)> =
        allow.map(|a| ("allow", a)).into_iter().collect();
    headers.push(("content-length", text.len().to_string()));
    headers.push(("content-type", "text/plain; charset=utf-8".to_owned()));
    Reply {
        status,
        headers,
        body: text.as_bytes().to_vec(),
    }
}

/// What `ServerErrorMiddleware` answers when a route raises.
pub fn internal_error() -> Reply {
    plain(500, "Internal Server Error", None)
}

/// `JSONResponse(value, status)`: compact `json.dumps` with non-ASCII
/// kept, encoded as UTF-8; [`internal_error`] where the text holds a lone
/// surrogate, which the reference's encode raises on.
pub fn json_reply(status: u16, value: &PyValue) -> Reply {
    let options = DumpOptions {
        ensure_ascii: false,
        item_separator: ",",
        key_separator: ":",
        ..DumpOptions::DEFAULT
    };
    let Ok(text) = dumps(value, options) else {
        return internal_error();
    };
    let Some(text) = text
        .iter()
        .map(|&c| char::from_u32(c))
        .collect::<Option<String>>()
    else {
        return internal_error();
    };
    let headers = vec![
        ("content-length", text.len().to_string()),
        ("content-type", "application/json".to_owned()),
    ];
    Reply {
        status,
        headers,
        body: text.into_bytes(),
    }
}

/// The ASGI scope types the checks tell apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Http,
    Websocket,
    Lifespan,
    Other,
}

/// What the checks in front of the app decide for a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gate {
    /// On to the next check, or to the app.
    Pass,
    Reply(Reply),
    /// A websocket closed before it is accepted, with this code.
    Close(u16),
    /// Nothing sent and the app never called.
    Drop,
}

/// The values of every header named `name` (ASCII case ignored).
fn values<'h>(headers: &'h [Header], name: &'h [u8]) -> impl Iterator<Item = &'h [u8]> {
    headers
        .iter()
        .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_slice())
}

/// `LocalHostMiddleware`: on an HTTP scope, 421 unless there is a Host
/// header and every one names this daemon, then 403 unless every Origin
/// header does; other scope types pass.
pub fn local_host(scope: Scope, headers: &[Header], port: Option<u16>) -> Gate {
    if scope != Scope::Http {
        return Gate::Pass;
    }
    let mut hosts = values(headers, b"host").peekable();
    if hosts.peek().is_none() || !hosts.all(|h| named_here(&latin1(h), port)) {
        return Gate::Reply(plain(421, "Invalid Host header", None));
    }
    if !values(headers, b"origin").all(|o| origin_named_here(&latin1(o), port)) {
        return Gate::Reply(plain(403, "Invalid Origin header", None));
    }
    Gate::Pass
}

/// `BearerAuthMiddleware`: lifespan passes, a websocket is closed (1008),
/// another scope type is dropped; an HTTP request passes on an open path
/// or where its first Authorization header is `Bearer <token>` (compared
/// in constant time), else 401.
pub fn bearer(scope: Scope, path: &str, headers: &[Header], token: &str) -> Gate {
    match scope {
        Scope::Lifespan => return Gate::Pass,
        Scope::Websocket => return Gate::Close(1008),
        Scope::Other => return Gate::Drop,
        Scope::Http => {}
    }
    if OPEN_PATHS.contains(&path) {
        return Gate::Pass;
    }
    let supplied = values(headers, b"authorization").next().unwrap_or_default();
    let expected = format!("Bearer {token}");
    if supplied.len() == expected.len() && bool::from(supplied.ct_eq(expected.as_bytes())) {
        return Gate::Pass;
    }
    let refusal = PyValue::Dict(vec![(PyValue::str("error"), PyValue::str("unauthorized"))]);
    Gate::Reply(json_reply(401, &refusal))
}

/// `int(value)` of a header's bytes as its decimal text: ASCII whitespace
/// around, an optional sign, digits with single underscores between them,
/// at most 4,300 digits (`sys.int_info.default_max_str_digits`); `None`
/// where `int` raises ValueError.
pub fn int_of_bytes(value: &[u8]) -> Option<String> {
    let space = |b: &u8| b" \t\n\r\x0b\x0c".contains(b);
    let start = value.iter().position(|b| !space(b))?;
    let end = value.iter().rposition(|b| !space(b))? + 1;
    let mut text = &value[start..end];
    let negative = text.first() == Some(&b'-');
    if matches!(text.first(), Some(b'-' | b'+')) {
        text = &text[1..];
    }
    let parts: Vec<&[u8]> = text.split(|&b| b == b'_').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || !p.iter().all(u8::is_ascii_digit))
    {
        return None;
    }
    let digits: Vec<u8> = parts.concat();
    if digits.len() > 4300 {
        return None;
    }
    let trimmed = String::from_utf8_lossy(&digits)
        .trim_start_matches('0')
        .to_owned();
    Some(match (trimmed.is_empty(), negative) {
        (true, _) => "0".to_owned(),
        (false, true) => format!("-{trimmed}"),
        (false, false) => trimmed,
    })
}

/// Whether an `int`'s decimal text is over `max`.
fn over(decimal: &str, max: u64) -> bool {
    !decimal.starts_with('-')
        && (decimal.len() > 20 || decimal.parse::<u128>().is_ok_and(|v| v > u128::from(max)))
}

/// Whether `BodyLimitMiddleware` covers the request: HTTP, decoded path
/// under [`CAPPED_PREFIX`].
pub fn capped(scope: Scope, path: &str) -> bool {
    scope == Scope::Http && path.starts_with(CAPPED_PREFIX)
}

/// `BodyLimitMiddleware._too_large`'s answer.
pub fn too_large() -> Reply {
    plain(413, "Request body too large", None)
}

/// `BodyLimitMiddleware`'s check before a byte is read: 413 where any
/// Content-Length header `int` reads is over `max` (one it cannot read is
/// skipped).
pub fn declared(scope: Scope, path: &str, headers: &[Header], max: u64) -> Gate {
    if capped(scope, path)
        && values(headers, b"content-length")
            .any(|v| int_of_bytes(v).is_some_and(|d| over(&d, max)))
    {
        return Gate::Reply(too_large());
    }
    Gate::Pass
}

/// The body read so far on a capped route.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BodyCount {
    pub read: u64,
}

impl BodyCount {
    /// Takes a chunk of `len` bytes: false (answer [`too_large`]) where
    /// the body read with it would pass `max`.
    pub fn take(&mut self, len: u64, max: u64) -> bool {
        match self.read.checked_add(len) {
            Some(total) if total <= max => {
                self.read = total;
                true
            }
            _ => false,
        }
    }
}

/// The three checks in `_wire_app`'s order before any body is read: the
/// Host and Origin check, then the bearer check, then the declared
/// length. A capped request that passes is then read through [`BodyCount`].
pub fn guard(scope: Scope, path: &str, headers: &[Header], token: &str, port: Option<u16>) -> Gate {
    for gate in [
        local_host(scope, headers, port),
        bearer(scope, path, headers, token),
        declared(scope, path, headers, MAX_BODY_BYTES),
    ] {
        if gate != Gate::Pass {
            return gate;
        }
    }
    Gate::Pass
}

/// A route of the table: a literal path and its methods (`None`: every
/// method, as an ASGI endpoint takes).
#[derive(Clone, Copy, Debug)]
pub struct Route<'a> {
    pub path: &'a str,
    pub methods: Option<&'a [&'a str]>,
}

impl Route<'_> {
    /// `path_regex.match` of `^<escaped path>$`: the path itself, or the
    /// path and one final newline, which `$` also matches before (so a
    /// route whose own path ends in a newline takes both).
    fn matches(&self, path: &str) -> bool {
        path == self.path || path.strip_suffix('\n') == Some(self.path)
    }

    /// `Route.methods`: upper case, and HEAD where GET is there.
    fn allowed(&self) -> Option<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for m in self.methods? {
            let m = m.to_uppercase();
            if !out.contains(&m) {
                out.push(m);
            }
        }
        if out.iter().any(|m| m == "GET") && !out.iter().any(|m| m == "HEAD") {
            out.push("HEAD".to_owned());
        }
        // An empty set is falsy: the route takes every method.
        Some(out).filter(|out| !out.is_empty())
    }
}

/// Where the request came from, for the redirect's Location.
#[derive(Clone, Copy, Debug)]
pub struct Origin<'a> {
    pub scheme: &'a str,
    /// The first Host header's value, which the Host check accepted.
    pub host: Option<&'a [u8]>,
    /// The socket's address, the netloc where the Host gives none.
    pub server: Option<(&'a str, u16)>,
    pub query: &'a [u8],
}

/// The router's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Routed {
    /// The index of the route whose endpoint runs.
    Endpoint(usize),
    Reply(Reply),
}

/// `Router.app` with `redirect_slashes` inside a Starlette app: the first
/// route the path and method match; else 405 with the first route the
/// path matches; else a 307 to the path with its trailing slashes taken
/// off, or one added, where a route matches that; else 404.
pub fn route(routes: &[Route], method: &str, path: &str, origin: &Origin) -> Routed {
    let mut partial = None;
    for (i, r) in routes.iter().enumerate().filter(|(_, r)| r.matches(path)) {
        match r.allowed() {
            Some(allowed) if !allowed.iter().any(|m| m == method) => {
                partial = partial.or(Some(allowed));
            }
            _ => return Routed::Endpoint(i),
        }
    }
    if let Some(allowed) = partial {
        return Routed::Reply(plain(405, "Method Not Allowed", Some(allowed.join(", "))));
    }
    if path != "/" {
        let target = match path.strip_suffix('/') {
            Some(_) => path.trim_end_matches('/').to_owned(),
            None => format!("{path}/"),
        };
        if routes.iter().any(|r| r.matches(&target)) {
            let mut reply = Reply {
                status: 307,
                headers: vec![("content-length", "0".to_owned())],
                body: Vec::new(),
            };
            reply.headers.push(("location", location(&target, origin)));
            return Routed::Reply(reply);
        }
    }
    Routed::Reply(plain(404, "Not Found", None))
}

/// `RedirectResponse(URL(scope=...))`'s Location: the netloc from the
/// Host header where its port is valid, else from the server's address;
/// the path with `?`, `#` and `\` escaped; the query; the whole quoted
/// with Starlette's safe characters.
fn location(path: &str, origin: &Origin) -> String {
    let path = path
        .replace('?', "%3F")
        .replace('#', "%23")
        .replace('\\', "%5C");
    let host = origin.host.map(latin1).filter(|h| named_here(h, None));
    let netloc = match host {
        Some(host) if valid_port(&host) => Some(host),
        _ => origin.server.map(|(name, port)| {
            let name = if name.contains(':') && !name.starts_with('[') {
                format!("[{name}]")
            } else {
                name.to_owned()
            };
            let default = if matches!(origin.scheme, "https" | "wss") {
                443
            } else {
                80
            };
            if port == default {
                name
            } else {
                format!("{name}:{port}")
            }
        }),
    };
    let query = String::from_utf8_lossy(origin.query);
    let url = match netloc {
        Some(netloc) => format!("{}://{netloc}{path}", origin.scheme),
        None if path.starts_with("//") => format!("/%2F{}", &path[2..]),
        None => path,
    };
    let url = if query.is_empty() {
        url
    } else {
        format!("{url}?{query}")
    };
    let mut out = String::with_capacity(url.len());
    for b in url.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~:/%#?=@[]!$&'()*+,;".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `ParsedHost.is_valid_port` of a Host [`named_here`] takes (so its
/// port, where there is one, is ASCII digits after the last `:`).
fn valid_port(host: &str) -> bool {
    let port = match host_port(host) {
        Some((_, Some(port))) => port,
        _ => return true,
    };
    let port = port.trim_start_matches('0');
    port.len() <= 5 && port.parse::<u32>().unwrap_or(0) <= 65535
}

/// `request.query_params.get(name)`: `parse_qsl(query.decode("latin-1"),
/// keep_blank_values=True)`, each name and value with `+` as a space and
/// [`unquote`]d, the last value for `name` winning.
pub fn query_get(query: &[u8], name: &str) -> Option<String> {
    let text = latin1(query);
    let plus = |t: &str| unquote(&t.replace('+', " "));
    text.split('&')
        .filter(|field| !field.is_empty())
        .filter_map(|field| {
            let (n, v) = field.split_once('=').unwrap_or((field, ""));
            (plus(n) == name).then(|| plus(v))
        })
        .next_back()
}

/// What `/health` answers from: the served version, the store's path,
/// the process id, the saved stores it was created after (`None` where
/// `store_orphans` raised sqlite3.Error, answered as none), the token.
#[derive(Clone, Copy, Debug)]
pub struct Health<'a> {
    pub version: &'a [u32],
    pub store: &'a [u32],
    pub pid: u32,
    pub orphans: Option<&'a [PyStr]>,
    pub token: &'a [u32],
}

/// The `/health` endpoint for a request's query: status, version, store,
/// pid and store_orphans, and the proof where the last `nonce` is valid.
pub fn health_reply(health: &Health, query: &[u8]) -> Reply {
    let orphans = health.orphans.unwrap_or_default();
    let mut answer = vec![
        (PyValue::str("status"), PyValue::str("ok")),
        (
            PyValue::str("version"),
            PyValue::Str(health.version.to_vec()),
        ),
        (PyValue::str("store"), PyValue::Str(health.store.to_vec())),
        (PyValue::str("pid"), PyValue::Int(health.pid.to_string())),
        (
            PyValue::str("store_orphans"),
            PyValue::List(orphans.iter().map(|o| PyValue::Str(o.clone())).collect()),
        ),
    ];
    let nonce = query_get(query, HEALTH_NONCE_PARAM);
    if valid_nonce(nonce.as_deref()) {
        if let Some(proof) = nonce.and_then(|n| health_proof(health.token, &n)) {
            answer.push((PyValue::str("proof"), PyValue::str(&proof)));
        }
    }
    json_reply(200, &PyValue::Dict(answer))
}

/// `admin_shutdown`'s answer, once the shell has asked the daemon to stop.
pub fn shutdown_reply() -> Reply {
    json_reply(
        200,
        &PyValue::Dict(vec![(PyValue::str("status"), PyValue::str("stopping"))]),
    )
}
