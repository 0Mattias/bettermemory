//! Requests a plausible wrong shell answers otherwise than the reference:
//! one that routes, checks the token or caps the body on the raw path,
//! takes the path of an absolute target alone, runs the checks in another
//! order, reads a body before the token is checked, caps `/mcp`, hands
//! the route the chunks rather than the body, misses h11's refusals or
//! its Content-Length folding, sends a body for HEAD, calls shutdown
//! where the reference does not, or reads the http crate's `Uri` and
//! `HeaderMap` where the request carries the head h11 received.

mod support;

use std::sync::atomic::Ordering;

use axum::body::Body;
use bettermemory_serve::http::h11_refusal;
use http::Version;
use support::{harness, send, FixedHealth, Got, Harness, ScriptBody, Step, PORT, TOKEN};

const CAP: usize = 4 * 1024 * 1024;

fn host() -> (Vec<u8>, Vec<u8>) {
    (b"host".to_vec(), format!("127.0.0.1:{PORT}").into_bytes())
}

fn auth() -> (Vec<u8>, Vec<u8>) {
    (
        b"authorization".to_vec(),
        format!("Bearer {TOKEN}").into_bytes(),
    )
}

fn app() -> Harness {
    harness(
        Some(PORT),
        Some(("127.0.0.1", PORT)),
        FixedHealth::default(),
    )
}

/// Sends `method target` with `headers` and a scripted body; the reply
/// and the messages the body gave up.
async fn exchange(
    h: &Harness,
    method: &str,
    target: &str,
    headers: &[(Vec<u8>, Vec<u8>)],
    steps: Vec<Step>,
) -> (Got, usize) {
    let (body, taken) = ScriptBody::new(steps);
    let request = support::request(method, target.as_bytes(), headers, Body::new(body));
    let got = send(&h.router, request).await;
    (got, taken.load(Ordering::SeqCst))
}

fn text(got: &Got) -> String {
    String::from_utf8(got.body.clone()).unwrap()
}

const EMPTY: Step = Step::Chunk(0, false);

#[tokio::test(flavor = "current_thread")]
async fn the_decoded_path_is_routed() {
    let h = app();
    let (got, _) = exchange(&h, "GET", "/%68ealth", &[host()], vec![EMPTY]).await;
    assert_eq!(got.status, 200, "an encoded /health is open");
    assert!(text(&got).starts_with("{\"status\":\"ok\""));
    let (got, _) = exchange(
        &h,
        "POST",
        "/api/v1/hook/%73top",
        &[host(), auth()],
        vec![EMPTY],
    )
    .await;
    assert_eq!(text(&got), "/api/v1/hook/stop http.request 0 0");
}

#[tokio::test(flavor = "current_thread")]
async fn the_token_and_the_cap_read_the_decoded_path() {
    let h = app();
    let (got, _) = exchange(
        &h,
        "POST",
        "/api%2Fv1/admin/shutdown",
        &[host()],
        vec![EMPTY],
    )
    .await;
    assert_eq!(got.status, 401);
    assert_eq!(h.shutdowns.load(Ordering::SeqCst), 0);
    let steps = vec![Step::Chunk(CAP, true), Step::Chunk(1, false)];
    let (got, taken) = exchange(&h, "POST", "/api%2Fv1/hook/stop", &[host(), auth()], steps).await;
    assert_eq!(
        (got.status, taken),
        (413, 2),
        "the cap covers the decoded prefix"
    );
    let (got, _) = exchange(
        &h,
        "POST",
        "/api%2Fv1/admin/shutdown",
        &[host(), auth()],
        vec![EMPTY],
    )
    .await;
    assert_eq!(text(&got), "{\"status\":\"stopping\"}");
    assert_eq!(h.shutdowns.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn an_absolute_target_is_the_whole_path() {
    // uvicorn puts the absolute form whole in the path: not /health, so
    // the token is asked for.
    let h = app();
    let target = format!("http://127.0.0.1:{PORT}/health");
    let (got, _) = exchange(&h, "GET", &target, &[host()], vec![EMPTY]).await;
    assert_eq!(got.status, 401);
    let (got, _) = exchange(&h, "GET", &target, &[host(), auth()], vec![EMPTY]).await;
    assert_eq!((got.status, text(&got)), (404, "Not Found".to_owned()));
}

#[tokio::test(flavor = "current_thread")]
async fn the_checks_run_in_the_references_order() {
    let h = app();
    let foreign = (b"host".to_vec(), b"evil.example".to_vec());
    let (got, _) = exchange(&h, "POST", "/api/v1/hook/stop", &[foreign], vec![EMPTY]).await;
    assert_eq!(got.status, 421, "the Host before the token");
    let over = (
        b"content-length".to_vec(),
        (CAP + 1).to_string().into_bytes(),
    );
    let (got, taken) = exchange(
        &h,
        "POST",
        "/api/v1/hook/stop",
        &[host(), over.clone()],
        vec![],
    )
    .await;
    assert_eq!(
        (got.status, taken),
        (401, 0),
        "the token before the declared length"
    );
    let (got, taken) = exchange(
        &h,
        "POST",
        "/api/v1/hook/stop",
        &[host(), auth(), over],
        vec![],
    )
    .await;
    assert_eq!(
        (got.status, taken),
        (413, 0),
        "a declared length over the cap reads nothing"
    );
    let steps = vec![Step::Chunk(10, true), Step::Chunk(10, false)];
    let (got, taken) = exchange(&h, "POST", "/api/v1/hook/stop", &[host()], steps).await;
    assert_eq!(
        (got.status, taken),
        (401, 0),
        "no body is read without the token"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_cap_and_its_bounds() {
    let h = app();
    let ok = [host(), auth()];
    let (got, taken) = exchange(
        &h,
        "POST",
        "/api/v1/hook/stop",
        &ok,
        vec![Step::Chunk(CAP, false)],
    )
    .await;
    assert_eq!(
        (text(&got), taken),
        (format!("/api/v1/hook/stop http.request {CAP} 0"), 1)
    );
    let (got, taken) = exchange(
        &h,
        "POST",
        "/api/v1/hook/stop",
        &ok,
        vec![Step::Chunk(CAP + 1, false)],
    )
    .await;
    assert_eq!(
        (got.status, text(&got), taken),
        (413, "Request body too large".to_owned(), 1)
    );
    let steps = vec![
        Step::Chunk(CAP - 1, true),
        Step::Chunk(2, true),
        Step::Chunk(5, false),
    ];
    let (got, taken) = exchange(&h, "POST", "/api/v1/hook/stop", &ok, steps).await;
    assert_eq!(
        (got.status, taken),
        (413, 2),
        "refused as the chunk that passes arrives"
    );
    // A 404 under the prefix reads the body first, as the cap is in front.
    let steps = vec![Step::Chunk(CAP, true), Step::Chunk(1, false)];
    let (got, _) = exchange(&h, "POST", "/api/v1/nothing", &ok, steps).await;
    assert_eq!(got.status, 413);
    // The shutdown route is capped and not called past the cap.
    let steps = vec![Step::Chunk(CAP + 1, false)];
    let (got, _) = exchange(&h, "POST", "/api/v1/admin/shutdown", &ok, steps).await;
    assert_eq!(got.status, 413);
    assert_eq!(h.shutdowns.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn the_route_reads_the_replayed_body() {
    let h = app();
    let ok = [host(), auth()];
    let steps = vec![
        Step::Chunk(3, true),
        Step::Chunk(0, true),
        Step::Chunk(4, false),
    ];
    let (got, taken) = exchange(&h, "POST", "/api/v1/hook/prompt", &ok, steps).await;
    assert_eq!(
        (text(&got), taken),
        ("/api/v1/hook/prompt http.request 7 0".to_owned(), 3)
    );
    let steps = vec![Step::Chunk(3, true), Step::Disconnect];
    let (got, _) = exchange(&h, "POST", "/api/v1/hook/prompt", &ok, steps).await;
    assert_eq!(
        text(&got),
        "/api/v1/hook/prompt http.request 3 1",
        "the body, then the disconnect"
    );
    let (got, _) = exchange(
        &h,
        "POST",
        "/api/v1/hook/prompt",
        &ok,
        vec![Step::Disconnect],
    )
    .await;
    assert_eq!(text(&got), "/api/v1/hook/prompt http.disconnect 0 0");
    let (got, _) = exchange(
        &h,
        "POST",
        "/api/v1/hook/prompt",
        &ok,
        vec![Step::Chunk(2, true)],
    )
    .await;
    assert_eq!(
        text(&got),
        "/api/v1/hook/prompt http.request 2 1",
        "a script that runs out"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_gets_its_body_unread() {
    let h = app();
    let steps = vec![Step::Chunk(1, true), Step::Chunk(CAP + 5, false)];
    let (got, taken) = exchange(&h, "POST", "/mcp", &[host(), auth()], steps).await;
    assert_eq!((text(&got), taken), ("/mcp http.request 1 1".to_owned(), 1));
}

#[tokio::test(flavor = "current_thread")]
async fn h11_answers_before_the_app() {
    let h = app();
    let refusal = String::from_utf8(h11_refusal().body).unwrap();
    // HTTP/1.1 without a Host: 400, not the Host check's 421.
    let (got, _) = exchange(&h, "GET", "/health", &[], vec![EMPTY]).await;
    assert_eq!((got.status, text(&got)), (400, refusal.clone()));
    assert!(got
        .headers
        .contains(&("connection".to_owned(), "close".to_owned())));
    // Two Host headers, both this daemon's.
    let (got, _) = exchange(&h, "GET", "/health", &[host(), host()], vec![EMPTY]).await;
    assert_eq!(got.status, 400);
    // A Content-Length int() reads but h11 does not, before the token.
    let plus = (b"content-length".to_vec(), b"+5".to_vec());
    let (got, taken) = exchange(
        &h,
        "POST",
        "/api/v1/hook/stop",
        &[host(), plus],
        vec![EMPTY],
    )
    .await;
    assert_eq!((got.status, taken), (400, 0));
    let differ = [
        host(),
        auth(),
        (b"content-length".to_vec(), b"5".to_vec()),
        (b"content-length".to_vec(), b"05".to_vec()),
    ];
    let (got, _) = exchange(&h, "POST", "/api/v1/hook/stop", &differ, vec![EMPTY]).await;
    assert_eq!(got.status, 400, "05 and 5 differ as h11 compares them");
    // The same head where the HeaderMap holds one value, as hyper leaves
    // it: the RawHead is what the checks read.
    let (body, _) = ScriptBody::new(vec![EMPTY]);
    let mut request = support::request("POST", b"/api/v1/hook/stop", &differ, Body::new(body));
    request.headers_mut().remove("content-length");
    request
        .headers_mut()
        .insert("content-length", http::HeaderValue::from_static("5"));
    assert_eq!(send(&h.router, request).await.status, 400);
    // A list h11 folds reaches the declared check as one value.
    let list = format!("{0}, {0}", CAP + 1);
    let folded = [
        host(),
        auth(),
        (b"content-length".to_vec(), list.into_bytes()),
    ];
    let (got, taken) = exchange(&h, "POST", "/api/v1/hook/stop", &folded, vec![]).await;
    assert_eq!((got.status, taken), (413, 0));
    // HTTP/1.0 needs no Host: the Host check answers.
    let (body, _) = ScriptBody::new(vec![EMPTY]);
    let mut request = support::request("GET", b"/health", &[], Body::new(body));
    *request.version_mut() = Version::HTTP_10;
    assert_eq!(send(&h.router, request).await.status, 421);
}

#[tokio::test(flavor = "current_thread")]
async fn head_has_no_body_and_its_length() {
    let h = app();
    let (get, _) = exchange(&h, "GET", "/health", &[host()], vec![EMPTY]).await;
    let (head, _) = exchange(&h, "HEAD", "/health", &[host()], vec![EMPTY]).await;
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    assert_eq!(head.headers, get.headers);
}

#[tokio::test(flavor = "current_thread")]
async fn health_answers_none_where_orphans_raise() {
    let health = FixedHealth {
        orphans: None,
        ..FixedHealth::default()
    };
    let h = harness(Some(PORT), None, health);
    let (got, _) = exchange(&h, "GET", "/health", &[host()], vec![EMPTY]).await;
    assert!(
        text(&got).ends_with("\"store_orphans\":[]}"),
        "{}",
        text(&got)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_redirect_takes_the_socket_where_the_host_port_is_invalid() {
    let h = harness(None, Some(("127.0.0.1", 9)), FixedHealth::default());
    let bad = (b"host".to_vec(), b"localhost:99999".to_vec());
    let (got, _) = exchange(&h, "GET", "/health/", &[bad, auth()], vec![EMPTY]).await;
    assert_eq!(got.status, 307);
    let location = got.headers.iter().find(|(k, _)| k == "location").unwrap();
    assert_eq!(location.1, "http://127.0.0.1:9/health");
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_is_called_once_per_accepted_request() {
    let h = app();
    let ok = [host(), auth()];
    let (got, _) = exchange(&h, "GET", "/api/v1/admin/shutdown", &ok, vec![EMPTY]).await;
    assert_eq!(got.status, 405);
    let (got, _) = exchange(&h, "POST", "/api/v1/admin/shutdown/", &ok, vec![EMPTY]).await;
    assert_eq!(got.status, 307);
    assert_eq!(h.shutdowns.load(Ordering::SeqCst), 0);
    let (got, _) = exchange(&h, "POST", "/api/v1/admin/shutdown", &ok, vec![EMPTY]).await;
    assert_eq!(got.status, 200);
    assert_eq!(h.shutdowns.load(Ordering::SeqCst), 1);
}

/// A request whose `Uri` and `HeaderMap` are what hyper makes of a head
/// and whose `RawHead` is the head itself: the target with its fragment,
/// Content-Length beside Transfer-Encoding.
fn as_hyper_leaves_it(
    method: &str,
    raw_target: &[u8],
    uri: &'static str,
    headers: &[(Vec<u8>, Vec<u8>)],
    body: &'static [u8],
) -> http::Request<Body> {
    let mut request = support::request(method, raw_target, headers, Body::from(body));
    *request.uri_mut() = http::Uri::from_static(uri);
    request.headers_mut().remove("content-length");
    request
}

#[tokio::test(flavor = "current_thread")]
async fn the_head_h11_received_is_what_the_checks_read() {
    let h = app();
    // A fragment stays in the path: /health#x is not open.
    let request = as_hyper_leaves_it("GET", b"/health#x", "/health", &[host()], b"");
    let got = send(&h.router, request).await;
    assert_eq!(
        (got.status, text(&got)),
        (401, "{\"error\":\"unauthorized\"}".to_owned())
    );
    // The shutdown route with a fragment is no route: 404, no call.
    let zero = (b"content-length".to_vec(), b"0".to_vec());
    let headers = [host(), auth(), zero];
    let request = as_hyper_leaves_it(
        "POST",
        b"/api/v1/admin/shutdown#x",
        "/api/v1/admin/shutdown",
        &headers,
        b"",
    );
    let got = send(&h.router, request).await;
    assert_eq!(got.status, 404);
    assert_eq!(h.shutdowns.load(Ordering::SeqCst), 0);
    // The query keeps its fragment: no proof over the nonce.
    let request = as_hyper_leaves_it(
        "GET",
        b"/health?nonce=00112233445566778899aabbccddeeff#zz",
        "/health?nonce=00112233445566778899aabbccddeeff",
        &[host()],
        b"",
    );
    let got = send(&h.router, request).await;
    assert_eq!(got.status, 200);
    assert!(!text(&got).contains("proof"), "{}", text(&got));
    // Transfer-Encoding beside a Content-Length over the cap, in either
    // order: the declared check answers before the route, which hyper's
    // HeaderMap (no Content-Length) would have reached.
    let te = (b"transfer-encoding".to_vec(), b"chunked".to_vec());
    let over = (b"content-length".to_vec(), b"99999999".to_vec());
    for (path, uri) in [
        (&b"/api/v1/hook/stop"[..], "/api/v1/hook/stop"),
        (&b"/api/v1/admin/shutdown"[..], "/api/v1/admin/shutdown"),
    ] {
        for headers in [
            [host(), auth(), te.clone(), over.clone()],
            [host(), auth(), over.clone(), te.clone()],
        ] {
            let request = as_hyper_leaves_it("POST", path, uri, &headers, b"hello");
            let got = send(&h.router, request).await;
            assert_eq!(
                (got.status, text(&got)),
                (413, "Request body too large".to_owned())
            );
        }
    }
    assert_eq!(h.shutdowns.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn a_target_h11_refuses_is_refused_before_the_checks() {
    let h = app();
    let refusal = String::from_utf8(h11_refusal().body).unwrap();
    // The Host check passes; the token check would answer 401 (and
    // `/health` 200) if the target were taken.
    for target in [
        &b""[..],
        b"/a b",
        b"/health?nonce=\x80",
        b"/a\x7fb",
        b"/a\x01b",
    ] {
        let request = support::request("GET", target, &[host()], Body::empty());
        let got = send(&h.router, request).await;
        assert_eq!(
            (got.status, text(&got)),
            (400, refusal.clone()),
            "{target:?}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn without_a_raw_head_the_uri_and_header_map_are_read() {
    let h = app();
    let request = support::bare_request("GET", b"/health#x", &[host()], Body::empty())
        .expect("the http crate holds it");
    assert_eq!(send(&h.router, request).await.status, 200);
    let (body, _) = ScriptBody::new(vec![EMPTY]);
    let request = support::bare_request(
        "POST",
        b"/api/v1/hook/%73top",
        &[host(), auth()],
        Body::new(body),
    )
    .expect("the http crate holds it");
    let got = send(&h.router, request).await;
    assert_eq!(text(&got), "/api/v1/hook/stop http.request 0 0");
}

/// The cap and the redirect read the `RawHead` too: a `Uri` and a
/// `HeaderMap` that say otherwise change nothing. Each answer is the
/// reference's through uvicorn's `H11Protocol`.
#[tokio::test(flavor = "current_thread")]
async fn the_cap_and_the_redirect_read_the_raw_head() {
    let h = app();
    // `%2Fapi/v1/hook/stop` is the hook route to uvicorn, so capped; the
    // http crate holds no such target, and the request's `Uri` is `/`.
    let steps = vec![Step::Chunk(CAP, true), Step::Chunk(1, false)];
    let (got, _) = exchange(&h, "POST", "%2Fapi/v1/hook/stop", &[host(), auth()], steps).await;
    assert_eq!(
        (got.status, text(&got)),
        (413, "Request body too large".to_owned())
    );
    // `/mcp` is not capped, whatever the `Uri` says.
    let (body, _) = ScriptBody::new(vec![Step::Chunk(CAP + 1, false)]);
    let mut request = support::request("POST", b"/mcp", &[host(), auth()], Body::new(body));
    *request.uri_mut() = http::Uri::from_static("/api/v1/hook/stop");
    let got = send(&h.router, request).await;
    assert_eq!(text(&got), format!("/mcp http.request {} 0", CAP + 1));
    // The redirect's netloc is the `RawHead`'s Host, and its query keeps
    // the fragment.
    let headers = [
        (b"host".to_vec(), b"localhost:7397".to_vec()),
        auth(),
        (b"content-length".to_vec(), b"0".to_vec()),
    ];
    let mut request =
        support::request("POST", b"/api/v1/hook/stop/?a=1#x", &headers, Body::empty());
    *request.uri_mut() = http::Uri::from_static("/api/v1/hook/stop/?a=1");
    request
        .headers_mut()
        .insert("host", http::HeaderValue::from_static("127.0.0.1:7397"));
    let got = send(&h.router, request).await;
    let location = got
        .headers
        .iter()
        .find(|(k, _)| k == "location")
        .map(|(_, v)| v.as_str());
    assert_eq!(
        (got.status, location),
        (307, Some("http://localhost:7397/api/v1/hook/stop?a=1#x"))
    );
}
