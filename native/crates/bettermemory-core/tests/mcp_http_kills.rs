//! Cases a plausible wrong `/mcp` reply fails: the checks in another
//! order, the body cap after a security check or read off the header
//! only, the daemon's Host rule (a bare loopback name) taken for the
//! SDK's, the initialize gate closed on a stateless request, the request
//! id dropped from an error, a 202 with a body, the first header of a
//! name not the one read, `int`'s and `str.strip`'s whitespace confused,
//! `null` params passed on as a value, and the compact writer's floats,
//! escapes and depth.

mod common;

use std::cell::Cell;

use bettermemory_core::builder::surface::HANDSHAKE_PROTOCOL_VERSIONS;
use bettermemory_core::daemon_guards::{named_here, Header, Reply};
use bettermemory_core::mcp_call::content::{to_json_compact, MAX_DEPTH};
use bettermemory_core::mcp_call::{Chain, Invalid, Kernel, NoMiddleware, Params, RpcError};
use bettermemory_core::mcp_http::{
    accepts, declared_too_large, era, now, reply, security, Answer, Incoming, Messages,
    DEFAULT_NEGOTIATED_VERSION,
};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::{cps, to_string};
use common::mcp_http::{
    latin1, run, run_with, ArgsDouble, Doubles, NoTools, ParamsDouble, Request, Step,
};

const PING: &[u8] = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
const CAP: usize = 4 * 1024 * 1024;

/// Header pairs, each value a latin-1 text.
fn h(pairs: &[(&str, &str)]) -> Vec<Header> {
    pairs
        .iter()
        .map(|(n, v)| (n.as_bytes().to_vec(), latin1(v)))
        .collect()
}

/// A request that passes every check, with `changes` applied: a pair
/// replaces the header of its name (put last), or is added.
fn post(changes: &[(&str, &str)], body: &[u8]) -> Request {
    let mut headers = h(&[
        ("host", "127.0.0.1:7397"),
        ("content-type", "application/json"),
        ("accept", "application/json, text/event-stream"),
    ]);
    for (name, value) in changes {
        headers.retain(|(n, _)| n != name.as_bytes());
        headers.push((name.as_bytes().to_vec(), latin1(value)));
    }
    Request {
        method: b"POST".to_vec(),
        headers,
        steps: vec![Step::Chunk(body.to_vec(), false)],
    }
}

fn reply_of(answer: Answer) -> Reply {
    match answer {
        Answer::Reply(r) => r,
        other => panic!("declined: {other:?}"),
    }
}

fn status(request: &Request) -> u16 {
    reply_of(run(request, &Doubles::default())).status
}

fn body_text(request: &Request) -> String {
    String::from_utf8(reply_of(run(request, &Doubles::default())).body).unwrap()
}

#[test]
fn the_checks_run_in_the_reference_order() {
    // Content-Type before Host, Host before Origin.
    let mut both = post(
        &[("content-type", "text/plain"), ("host", "localhost")],
        PING,
    );
    assert_eq!(status(&both), 400);
    both = post(&[("host", "localhost"), ("origin", "http://evil")], PING);
    assert_eq!(status(&both), 421);
    // Accept before the transport's own Content-Type check (415).
    let accept_first = post(
        &[
            ("content-type", "Application/JSON"),
            ("accept", "text/html"),
        ],
        PING,
    );
    assert_eq!(status(&accept_first), 406);
    // The era before the security checks: declined, not 421.
    let modern = post(
        &[
            ("host", "localhost"),
            ("mcp-protocol-version", "2026-07-28"),
        ],
        PING,
    );
    assert!(matches!(
        run(&modern, &Doubles::default()),
        Answer::NotPorted(_)
    ));
    // Every check after the method: a PUT with no Content-Type is 405.
    let mut put = post(&[("content-type", "")], PING);
    put.method = b"PUT".to_vec();
    assert_eq!(status(&put), 405);
}

#[test]
fn the_cap_comes_first_and_counts_the_body() {
    let over = vec![b'x'; CAP + 1];
    for changes in [
        &[("host", "localhost")][..],
        &[("content-type", "")][..],
        &[("mcp-protocol-version", "2026-07-28")][..],
        &[("content-length", "10")][..],
    ] {
        assert_eq!(status(&post(changes, &over)), 413, "{changes:?}");
    }
    let mut get = post(&[("accept", "application/json")], &over);
    get.method = b"GET".to_vec();
    assert_eq!(status(&get), 413);
    // At the cap the body is read and parsed.
    let at = post(
        &[],
        &vec![b' '; CAP - PING.len()]
            .into_iter()
            .chain(PING.iter().copied())
            .collect::<Vec<u8>>(),
    );
    assert_eq!(status(&at), 200);
    // Streamed past it in chunks, with no length declared.
    let mut chunks = post(&[], b"");
    chunks.steps = vec![
        Step::Chunk(vec![b'x'; CAP], true),
        Step::Chunk(vec![b'x'], false),
    ];
    assert_eq!(status(&chunks), 413);
    // The declared length alone, before a byte is read.
    assert!(declared_too_large(&h(&[("content-length", "4194305")])));
    assert!(!declared_too_large(&h(&[("content-length", "4194304")])));
}

#[test]
fn the_declared_length_is_ints_reading_of_the_first_header() {
    let over = |v: &[u8]| declared_too_large(&[(b"content-length".to_vec(), v.to_vec())]);
    assert!(over(b"\xa04194305\x85"), "int strips U+00A0 and U+0085");
    assert!(!over(b"\x1c4194305"), "int does not strip U+001C");
    assert!(over(b" +4_194_305\t"));
    assert!(!over(b"4__194_305"));
    assert!(!over(b"-4194305"));
    assert!(over(&[b'9'; 4300]));
    assert!(
        !over(&[b'9'; 4301]),
        "past int's digit limit: ValueError, skipped"
    );
    let two = h(&[("content-length", "1"), ("content-length", "99999999")]);
    assert!(!declared_too_large(&two), "only the first is read");
    // A scope name in upper case is not the one `Headers.get` finds.
    let two = h(&[("Content-Length", "99999999"), ("content-length", "1")]);
    assert!(!declared_too_large(&two));
    let two = h(&[("Content-Length", "1"), ("content-length", "99999999")]);
    assert!(declared_too_large(&two));
}

#[test]
fn a_portless_or_upper_case_host_is_refused_though_the_daemon_passes_it() {
    for host in [
        "127.0.0.1",
        "localhost",
        "[::1]",
        "LOCALHOST:7397",
        "",
        "127.0.0.1x:1",
    ] {
        assert_eq!(status(&post(&[("host", host)], PING)), 421, "{host:?}");
    }
    assert!(named_here("127.0.0.1", Some(7397)));
    assert!(named_here("LOCALHOST:7397", Some(7397)));
    // The SDK takes any text after the colon; the daemon's check is first.
    for host in ["127.0.0.1:", "localhost:x", "[::1]:7397"] {
        assert_eq!(
            security(
                b"POST",
                &h(&[("host", host), ("content-type", "application/json")])
            ),
            None
        );
    }
    let no_host = h(&[("content-type", "application/json")]);
    assert_eq!(security(b"POST", &no_host).unwrap().status, 421);
    for origin in [
        "http://127.0.0.1",
        "HTTP://127.0.0.1:1",
        "http://LOCALHOST:1",
        "https://localhost:1",
    ] {
        assert_eq!(
            status(&post(&[("origin", origin)], PING)),
            403,
            "{origin:?}"
        );
    }
    assert_eq!(
        status(&post(&[("origin", "")], PING)),
        200,
        "an empty Origin passes"
    );
}

#[test]
fn the_first_header_of_each_name_is_read() {
    let mut r = post(&[], PING);
    r.headers
        .insert(0, (b"host".to_vec(), b"localhost".to_vec()));
    assert_eq!(status(&r), 421);
    let mut r = post(&[], PING);
    r.headers.push((b"host".to_vec(), b"localhost".to_vec()));
    assert_eq!(status(&r), 200);
    let mut r = post(&[], PING);
    r.headers
        .insert(0, (b"accept".to_vec(), b"text/html".to_vec()));
    assert_eq!(status(&r), 406);
    let mut r = post(&[], PING);
    r.headers
        .insert(0, (b"content-type".to_vec(), b"text/plain".to_vec()));
    assert_eq!(status(&r), 400);
    let two = h(&[
        ("mcp-protocol-version", "2025-06-18"),
        ("mcp-protocol-version", "x"),
    ]);
    assert_eq!(era(&two), Some("2025-06-18"));
    assert_eq!(era(&[]), Some(DEFAULT_NEGOTIATED_VERSION));
    assert_eq!(era(&h(&[("mcp-protocol-version", "2025-06-18 ")])), None);
}

#[test]
fn the_default_era_is_the_sdk_s_and_a_header_names_its_own() {
    // mcp 2.3.0's `DEFAULT_NEGOTIATED_VERSION`.
    assert_eq!(DEFAULT_NEGOTIATED_VERSION, "2025-03-26");
    assert_eq!(era(&[]), Some("2025-03-26"));
    for version in HANDSHAKE_PROTOCOL_VERSIONS {
        let headers = h(&[("mcp-protocol-version", version)]);
        assert_eq!(era(&headers), Some(version), "{version}");
    }
}

#[test]
fn header_names_compare_as_bytes_as_the_scope_s_do() {
    // `Headers.get` lowercases the name asked and compares raw bytes, so a
    // scope header named `Host` is not read: no Host, 421.
    let upper = h(&[("Host", "127.0.0.1:1")]);
    assert_eq!(security(b"GET", &upper).map(|r| r.status), Some(421));
    assert_eq!(security(b"GET", &h(&[("host", "127.0.0.1:1")])), None);
    // The manager compares `k == b"mcp-protocol-version"`.
    assert_eq!(
        era(&h(&[("MCP-Protocol-Version", "x")])),
        Some("2025-03-26")
    );
    assert!(!declared_too_large(&h(&[("Content-Length", "9999999")])));
    assert_eq!(accepts(&h(&[("Accept", "*/*")])), (false, false));
}

#[test]
fn accept_and_content_type_follow_the_reference_s_parsing() {
    let a = |v: &str| accepts(&h(&[("accept", v)]));
    assert_eq!(
        a("\u{1c}application/json\u{1f}"),
        (true, false),
        "str.strip takes U+001C"
    );
    assert_eq!(a("\u{a0}application/json\u{85}"), (true, false));
    assert_eq!(a(" APPLICATION/*;q=1"), (true, false));
    assert_eq!(a("text/*"), (false, true));
    assert_eq!(a("*/*"), (true, true));
    assert_eq!(a("application/json+x"), (false, false));
    assert_eq!(accepts(&[]), (false, false));
    // Security takes any case and suffix; the transport needs the exact
    // type in a part.
    assert_eq!(
        status(&post(&[("content-type", "application/JSONx")], PING)),
        415
    );
    assert_eq!(
        status(&post(&[("content-type", "x, application/json")], PING)),
        400
    );
    assert_eq!(
        status(&post(
            &[("content-type", "application/jsonx, application/json")],
            PING
        )),
        200
    );
    assert_eq!(
        status(&post(&[("content-type", "application/json\u{a0};q")], PING)),
        200
    );
}

#[test]
fn a_stateless_request_finds_the_gate_open() {
    let list = br#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#;
    let text = body_text(&post(&[], list));
    assert!(
        text.starts_with(r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[{"#),
        "{text}"
    );
}

#[test]
fn an_error_keeps_the_request_s_id_and_a_refusal_has_none() {
    let unknown = br#"{"jsonrpc":"2.0","id":"q","method":"nope"}"#;
    assert_eq!(
        body_text(&post(&[], unknown)),
        r#"{"jsonrpc":"2.0","id":"q","error":{"code":-32601,"message":"Method not found","data":"nope"}}"#
    );
    let refused = post(&[("accept", "text/html")], PING);
    assert_eq!(
        body_text(&refused),
        r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Not Acceptable: Client must accept application/json"}}"#
    );
    // An id of `-0` is written as Python's int.
    let zeros = br#"{"jsonrpc":"2.0","id":-0,"method":"ping"}"#;
    assert_eq!(
        String::from_utf8(reply_of(run(&post(&[], zeros), &Doubles::default())).body).unwrap(),
        r#"{"jsonrpc":"2.0","id":0,"result":{}}"#
    );
}

#[test]
fn a_notification_or_a_response_is_202_with_no_body() {
    for body in [
        &br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#[..],
        br#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
    ] {
        let r = reply_of(run(&post(&[], body), &Doubles::default()));
        assert_eq!(r.status, 202);
        assert!(r.body.is_empty());
        let names: Vec<&str> = r.headers.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, ["content-type", "content-length"]);
        assert_eq!(r.headers[1].1, "0");
    }
}

#[test]
fn the_sdk_s_plain_replies_carry_no_content_type() {
    for request in [
        post(&[("content-type", "")], PING),
        post(&[("host", "localhost")], PING),
    ] {
        let r = reply_of(run(&request, &Doubles::default()));
        let names: Vec<&str> = r.headers.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, ["content-length"]);
    }
    let mut put = post(&[], PING);
    put.method = b"post".to_vec();
    let r = reply_of(run(&put, &Doubles::default()));
    let names: Vec<&str> = r.headers.iter().map(|(n, _)| *n).collect();
    assert_eq!(
        (r.status, names),
        (405, vec!["content-type", "allow", "content-length"])
    );
    let mut delete = post(&[], PING);
    delete.method = b"DELETE".to_vec();
    let r = reply_of(run(&delete, &Doubles::default()));
    assert_eq!(r.headers.len(), 2);
}

#[test]
fn a_client_gone_before_the_end_is_the_post_handler_s_500() {
    let mut r = post(&[], b"");
    r.steps = vec![Step::Chunk(b"{".to_vec(), true), Step::Disconnect];
    assert_eq!(
        body_text(&r),
        r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"Error handling POST request"}}"#
    );
    // A GET never reads it.
    let mut get = post(&[("accept", "application/json")], b"");
    get.method = b"GET".to_vec();
    get.steps = r.steps.clone();
    assert_eq!(status(&get), 406);
}

/// Refuses a `null` params value: a request whose `null` params reached
/// the kernel as a value would be refused.
struct NoNull;

impl Params for NoNull {
    fn validate(&self, method: &str, params: Option<&PyValue>) -> Result<(), Invalid> {
        if params == Some(&PyValue::None) {
            return Err(Invalid);
        }
        ParamsDouble.validate(method, params)
    }
}

struct Fixed(Incoming);

impl Messages for Fixed {
    fn message(&self, _raw: &PyValue) -> Incoming {
        self.0.clone()
    }
}

fn kernel_reply(params: &dyn Params, messages: &dyn Messages, chain: &mut impl Chain) -> Reply {
    let kernel = Kernel {
        params,
        arguments: &ArgsDouble::default(),
        tools: &NoTools,
        version: "v",
    };
    let request = post(&[], PING);
    let d = Doubles::default();
    let body = Some(PING);
    reply_of(
        now(reply(
            &kernel,
            chain,
            &d.parser,
            messages,
            b"POST",
            &request.headers,
            body,
        ))
        .unwrap(),
    )
}

#[test]
fn null_params_reach_the_kernel_as_absent() {
    let m = Fixed(Incoming::Request {
        id: bettermemory_core::identity::wire::RequestId::Int("1".into()),
        method: cps("tools/list"),
        params: Some(PyValue::None),
    });
    let r = kernel_reply(&NoNull, &m, &mut NoMiddleware);
    assert!(String::from_utf8(r.body)
        .unwrap()
        .contains(r#""result":{"tools""#));
}

#[test]
fn a_text_the_writer_refuses_is_the_post_handler_s_500() {
    let m = Fixed(Incoming::Request {
        id: bettermemory_core::identity::wire::RequestId::Str(vec![0xD800]),
        method: cps("ping"),
        params: None,
    });
    let r = kernel_reply(&ParamsDouble, &m, &mut NoMiddleware);
    assert_eq!(r.status, 500);
    let m = Fixed(Incoming::Refused(Some(vec![0x61, 0xDC00])));
    assert_eq!(
        kernel_reply(&ParamsDouble, &m, &mut NoMiddleware).status,
        500
    );
}

/// A middleware that counts what it sees and refuses `ping`.
struct Counting<'c>(&'c Cell<usize>);

impl Chain for Counting<'_> {
    async fn call<T>(
        &mut self,
        method: &[u32],
        next: impl AsyncFnOnce() -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        self.0.set(self.0.get() + 1);
        if to_string(method).as_deref() == Some("ping") {
            return Err(RpcError::other(cps("vetoed")));
        }
        next().await
    }
}

#[test]
fn the_chain_sees_requests_and_notifications() {
    let seen = Cell::new(0);
    let r = reply_of(run_with(
        &post(&[], PING),
        &Doubles::default(),
        &mut Counting(&seen),
    ));
    assert_eq!(
        String::from_utf8(r.body).unwrap(),
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":0,"message":"vetoed"}}"#
    );
    let note = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    let r = reply_of(run_with(
        &post(&[], note),
        &Doubles::default(),
        &mut Counting(&seen),
    ));
    assert_eq!((r.status, seen.get()), (202, 2));
}

#[test]
fn the_compact_writer_is_pydantic_s() {
    let value = PyValue::Dict(vec![
        (PyValue::str("a"), PyValue::Float(f64::NAN)),
        (PyValue::str("b"), PyValue::Float(1e16)),
        (
            PyValue::str("c"),
            PyValue::Str(cps("\u{e9}\u{2028}\u{7f}\u{1}")),
        ),
        (PyValue::str("d"), PyValue::Float(1.0)),
        (
            PyValue::str("e"),
            PyValue::List(vec![PyValue::int(1), PyValue::Float(2.5e-7)]),
        ),
        (PyValue::str("f"), PyValue::Dict(vec![])),
        (PyValue::str("g"), PyValue::List(vec![])),
        (PyValue::str("h"), PyValue::Float(f64::NEG_INFINITY)),
    ]);
    let text: String = to_json_compact(&value, 0)
        .unwrap()
        .into_iter()
        .map(|c| char::from_u32(c).unwrap())
        .collect();
    assert_eq!(
        text,
        "{\"a\":null,\"b\":1e+16,\"c\":\"\u{e9}\u{2028}\u{7f}\\u0001\",\"d\":1.0,\"e\":[1,2.5e-7],\"f\":{},\"g\":[],\"h\":null}"
    );
    // A NaN or an infinity as a key is `None` in JSON mode, as
    // `JSONRPCResponse(id=1, result={"a": {nan: 1, inf: 2}})` dumps it
    // (`pydantic_core.to_json` writes `nan` there instead).
    let keys = PyValue::Dict(vec![(
        PyValue::str("a"),
        PyValue::Dict(vec![
            (PyValue::Float(f64::NAN), PyValue::int(1)),
            (PyValue::Float(f64::INFINITY), PyValue::int(2)),
        ]),
    )]);
    let text: String = to_json_compact(&keys, 0)
        .unwrap()
        .into_iter()
        .map(|c| char::from_u32(c).unwrap())
        .collect();
    assert_eq!(text, r#"{"a":{"None":1,"None":2}}"#);
    // A model's field: 255 dicts and an int inside are written, one more
    // is refused (read off pydantic-core 2.50.1 on macOS: `nest(255)`
    // dumps, `nest(256)` raises).
    let nest = |n: usize| {
        let mut v = PyValue::int(1);
        for _ in 0..n {
            v = PyValue::Dict(vec![(PyValue::str("k"), v)]);
        }
        v
    };
    assert!(to_json_compact(&nest(MAX_DEPTH), 0).is_ok());
    assert!(to_json_compact(&nest(MAX_DEPTH + 1), 0).is_err());
}
