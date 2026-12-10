//! What the serve crate's tests share: the golden files (the directory
//! `BM_GOLDEN_DIR` names, else the committed one, as the core's
//! `tests/common` reads them; that module is not included here, since it
//! brings the core's whole test support with it), a request body that
//! plays a scripted receive channel, stub services for the routes the
//! caller supplies and a fixed `/health` source.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::{Body, HttpBody};
use axum::Router;
use bettermemory_core::daemon_guards::plain;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_serve::http::{
    app, respond, HealthSource, Hooks, Inner, RawHead, Shell, StoreError,
};
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Request, Version};
use http_body_util::BodyExt;
use hyper::body::Frame;
use serde_json::{json, Value};
use tower::util::BoxCloneSyncService;
use tower::ServiceExt;

pub const TOKEN: &str = "fixture-token-not-a-secret";
pub const PORT: u16 = 7397;

pub fn committed_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/contract/golden")
}

/// `BM_GOLDEN_DIR`, else the committed directory.
pub fn golden_dir() -> PathBuf {
    match std::env::var_os("BM_GOLDEN_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => committed_dir(),
    }
}

/// Every line of a `.jsonl` golden file, parsed: the header first.
pub fn jsonl(name: &str) -> Vec<Value> {
    let path = golden_dir().join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read golden file {name}: {e}"));
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect();
    assert!(!lines.is_empty(), "{name} is empty");
    lines
}

/// Fails unless every case was checked, and records the count as the
/// core's tests do (`BM_PARITY_LOG`, class i: the files read here are
/// not gated).
pub fn assert_count(test: &str, file: &str, checked: usize, in_file: usize) {
    assert!(checked > 0, "{test}: no case checked");
    assert_eq!(
        checked, in_file,
        "{test}: checked {checked} of {in_file} cases"
    );
    eprintln!("PARITY {test} [{file}, class i]: {checked} compared, 0 set aside");
    if let Some(path) = std::env::var_os("BM_PARITY_LOG") {
        use std::io::Write;
        static LOG: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _held = LOG.lock().unwrap_or_else(|e| e.into_inner());
        let line = json!({
            "test": test, "file": file, "class": "i", "compared": checked,
            "set_aside": 0, "set_aside_cases": [], "why": null, "gates_open": [],
            "files": null,
        });
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .expect("the parity log opens");
        f.write_all(format!("{line}\n").as_bytes())
            .expect("the parity log takes a line");
    }
}

/// A text the generator spelled whole or as `[unit, count]` pieces.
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

/// A latin-1 decoded text back to its bytes.
pub fn latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).expect("a latin-1 character"))
        .collect()
}

/// `_common.text_field`'s value: the text, or its code points.
pub fn text_field(record: &Value, name: &str) -> PyStr {
    if let Some(text) = record.get(name) {
        return text.as_str().unwrap().chars().map(u32::from).collect();
    }
    record[format!("{name}_cps")]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_u64().unwrap() as u32)
        .collect()
}

pub fn cps(text: &str) -> PyStr {
    text.chars().map(u32::from).collect()
}

/// One message of a scripted receive channel.
#[derive(Clone, Copy, Debug)]
pub enum Step {
    /// An `http.request` of this many bytes, with `more_body`.
    Chunk(usize, bool),
    /// `http.disconnect`.
    Disconnect,
}

/// A body that plays a script as the generator's receive channel does:
/// each chunk a data frame, a disconnect an error; a chunk without
/// `more_body` ends the body, and a script that runs out ends it with a
/// disconnect that is not counted as taken.
pub struct ScriptBody {
    steps: VecDeque<Step>,
    taken: Arc<AtomicUsize>,
    done: bool,
}

impl ScriptBody {
    pub fn new(steps: Vec<Step>) -> (Self, Arc<AtomicUsize>) {
        let taken = Arc::new(AtomicUsize::new(0));
        let body = ScriptBody {
            steps: steps.into(),
            taken: Arc::clone(&taken),
            done: false,
        };
        (body, taken)
    }
}

fn disconnect() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::ConnectionReset, "http.disconnect")
}

impl hyper::body::Body for ScriptBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        let next = this.steps.pop_front();
        Poll::Ready(Some(match next {
            None => {
                this.done = true;
                Err(disconnect())
            }
            Some(Step::Disconnect) => {
                this.taken.fetch_add(1, Ordering::SeqCst);
                this.done = true;
                Err(disconnect())
            }
            Some(Step::Chunk(n, more)) => {
                this.taken.fetch_add(1, Ordering::SeqCst);
                this.done = !more;
                Ok(Frame::data(Bytes::from(vec![b'x'; n])))
            }
        }))
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }
}

/// A row's script (`[n, more]` a chunk, a string a disconnect).
pub fn script(steps: &Value) -> Vec<Step> {
    steps
        .as_array()
        .unwrap()
        .iter()
        .map(|s| match s {
            Value::String(_) => Step::Disconnect,
            s => Step::Chunk(s[0].as_u64().unwrap() as usize, s[1].as_bool().unwrap()),
        })
        .collect()
}

/// The generator's stub endpoint: `<path> <message type> <body length>
/// <more_body>` of the first message it receives, as plain text.
pub fn stub(path: &'static str) -> Inner {
    BoxCloneSyncService::new(tower::service_fn(
        move |request: Request<Body>| async move {
            let mut body = request.into_body();
            let seen = match body.frame().await {
                None => format!("{path} http.request 0 0"),
                Some(Err(_)) => format!("{path} http.disconnect 0 0"),
                Some(Ok(frame)) => {
                    let n = frame.data_ref().map_or(0, Bytes::len);
                    let more = u8::from(!body.is_end_stream());
                    format!("{path} http.request {n} {more}")
                }
            };
            Ok::<_, Infallible>(respond(plain(200, &seen, None), false))
        },
    ))
}

/// A `/health` source with fixed answers.
#[derive(Clone, Debug)]
pub struct FixedHealth {
    pub orphans: Option<Vec<PyStr>>,
    pub store: PyStr,
    pub pid: u32,
    pub version: PyStr,
}

impl Default for FixedHealth {
    fn default() -> Self {
        FixedHealth {
            orphans: Some(Vec::new()),
            store: cps("/s/mem/store"),
            pid: 4242,
            version: cps("0.0.0+fixture"),
        }
    }
}

impl HealthSource for FixedHealth {
    fn store_orphans(&self) -> Result<Vec<PyStr>, StoreError> {
        self.orphans.clone().ok_or(StoreError)
    }
    fn store_path(&self) -> PyStr {
        self.store.clone()
    }
    fn pid(&self) -> u32 {
        self.pid
    }
    fn served_version(&self) -> PyStr {
        self.version.clone()
    }
}

/// The app over stub routes, and how many times shutdown was called.
pub struct Harness {
    pub router: Router,
    pub shutdowns: Arc<AtomicUsize>,
}

pub fn harness(port: Option<u16>, server: Option<(&str, u16)>, health: FixedHealth) -> Harness {
    let shutdowns = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&shutdowns);
    let shell = Shell {
        token: TOKEN.to_owned(),
        port,
        server: server.map(|(n, p)| (n.to_owned(), p)),
        health: Arc::new(health),
        shutdown: Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
        hooks: Hooks {
            session_start: stub("/api/v1/hook/session-start"),
            prompt: stub("/api/v1/hook/prompt"),
            stop: stub("/api/v1/hook/stop"),
            pre_tool: stub("/api/v1/hook/pre-tool"),
        },
        mcp: stub("/mcp"),
    };
    Harness {
        router: app(shell),
        shutdowns,
    }
}

/// A request as a connection reader that reads heads as h11 does hands
/// it to the app: the head as received in a [`RawHead`] (the target's
/// bytes and the header list in order, as given), over an HTTP/1.1
/// request whose `Uri` is the target where the http crate holds it, else
/// `/`, and whose `HeaderMap` holds the headers it can.
pub fn request(
    method: &str,
    target: &[u8],
    headers: &[(Vec<u8>, Vec<u8>)],
    body: Body,
) -> Request<Body> {
    request_as(method, Version::HTTP_11, target, headers, body)
}

/// [`request`] at an HTTP version.
pub fn request_as(
    method: &str,
    version: Version,
    target: &[u8],
    headers: &[(Vec<u8>, Vec<u8>)],
    body: Body,
) -> Request<Body> {
    let uri = http::Uri::try_from(target).unwrap_or_else(|_| http::Uri::from_static("/"));
    let mut builder = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).expect("a method"))
        .uri(uri)
        .version(version);
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) =
            (HeaderName::from_bytes(name), HeaderValue::from_bytes(value))
        {
            builder = builder.header(name, value);
        }
    }
    let mut request = builder.body(body).expect("a request");
    request.extensions_mut().insert(RawHead {
        target: target.to_vec(),
        headers: headers.to_vec(),
        ..RawHead::default()
    });
    request
}

/// A request with no [`RawHead`], as one built in process: the app reads
/// the http crate's `Uri` and `HeaderMap`. `None` where the http crate
/// cannot hold the method or the target.
pub fn bare_request(
    method: &str,
    target: &[u8],
    headers: &[(Vec<u8>, Vec<u8>)],
    body: Body,
) -> Option<Request<Body>> {
    let mut builder = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).ok()?)
        .uri(http::Uri::try_from(target).ok()?)
        .version(Version::HTTP_11);
    for (name, value) in headers {
        builder = builder.header(
            HeaderName::from_bytes(name).expect("a header name"),
            HeaderValue::from_bytes(value).expect("a header value"),
        );
    }
    Some(builder.body(body).expect("a request"))
}

/// What came back: status, headers in order, body.
#[derive(Debug, PartialEq, Eq)]
pub struct Got {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub async fn send(router: &Router, request: Request<Body>) -> Got {
    let response = router.clone().oneshot(request).await.expect("infallible");
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(n, v)| {
            (
                n.as_str().to_owned(),
                v.as_bytes().iter().map(|&b| char::from(b)).collect(),
            )
        })
        .collect();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("the reply's body")
        .to_bytes()
        .to_vec();
    Got {
        status,
        headers,
        body,
    }
}

/// A reply as the generator records it (`{"s", "h", "b"}`), the Allow
/// value sorted.
pub fn got_json(got: &Got) -> Value {
    let headers: Vec<Value> = got
        .headers
        .iter()
        .map(|(k, v)| {
            let v = if k == "allow" {
                let mut parts: Vec<&str> = v.split(", ").collect();
                parts.sort_unstable();
                parts.join(", ")
            } else {
                v.clone()
            };
            json!([k, v])
        })
        .collect();
    json!({"s": got.status, "h": headers, "b": String::from_utf8(got.body.clone()).unwrap()})
}
