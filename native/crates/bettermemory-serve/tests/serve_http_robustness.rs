//! Hostile requests through the app: a body in many tiny chunks, a long
//! escaped target, many headers, bytes past ASCII, lengths at and past
//! the integer bounds. No panic, and time that grows with the input.
//! Each request carries its head as a `RawHead`, so these are cases of
//! the app over the head as given. Some never come off the wire whole:
//! h11 refuses a head over 16 KiB (uvicorn's default
//! `h11_max_incomplete_event_size`) before any app runs, so 20,000
//! headers and a 60 KB target are the app's robustness, not requests a
//! client can make; a 20-digit Content-Length past `u64::MAX` is one h11
//! passes to the app.

mod support;

#[path = "../../bettermemory-core/tests/timing/mod.rs"]
mod timing;

use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::Body;
use support::{harness, send, FixedHealth, Got, Harness, ScriptBody, Step, PORT, TOKEN};

fn app() -> Harness {
    harness(
        Some(PORT),
        Some(("127.0.0.1", PORT)),
        FixedHealth::default(),
    )
}

fn base() -> Vec<(Vec<u8>, Vec<u8>)> {
    vec![
        (b"host".to_vec(), format!("127.0.0.1:{PORT}").into_bytes()),
        (
            b"authorization".to_vec(),
            format!("Bearer {TOKEN}").into_bytes(),
        ),
    ]
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime")
}

fn exchange(
    rt: &tokio::runtime::Runtime,
    h: &Harness,
    method: &str,
    target: &[u8],
    headers: &[(Vec<u8>, Vec<u8>)],
    steps: Vec<Step>,
) -> (Got, usize) {
    let (body, taken) = ScriptBody::new(steps);
    let request = support::request(method, target, headers, Body::new(body));
    let got = rt.block_on(send(&h.router, request));
    (got, taken.load(Ordering::SeqCst))
}

fn chunks(n: usize) -> Vec<Step> {
    let mut steps = vec![Step::Chunk(1, true); n];
    steps.push(Step::Chunk(0, false));
    steps
}

#[test]
fn a_body_of_many_tiny_chunks_is_linear() {
    let (rt, h) = (runtime(), app());
    let (got, taken) = exchange(
        &rt,
        &h,
        "POST",
        b"/api/v1/hook/stop",
        &base(),
        chunks(100_000),
    );
    assert_eq!(
        String::from_utf8(got.body).unwrap(),
        "/api/v1/hook/stop http.request 100000 0"
    );
    assert_eq!(taken, 100_001);
    let run = |n: usize| {
        let steps = chunks(n);
        timing::once(|| exchange(&rt, &h, "POST", b"/api/v1/hook/stop", &base(), steps))
    };
    timing::grows_within(
        "100,000 one-byte chunks against 10,000",
        timing::TENFOLD,
        &mut || run(10_000),
        &mut || run(100_000),
    );
}

fn escaped(n: usize) -> Vec<u8> {
    let mut target = b"/".to_vec();
    target.extend(b"%41".repeat(n));
    target
}

#[test]
fn a_long_escaped_target_is_linear() {
    let (rt, h) = (runtime(), app());
    let (got, _) = exchange(&rt, &h, "GET", &escaped(20_000), &base(), vec![]);
    assert_eq!(got.status, 404);
    let run = |n: usize| {
        let target = escaped(n);
        timing::once(|| exchange(&rt, &h, "GET", &target, &base(), vec![]))
    };
    timing::grows_within(
        "20,000 escapes against 2,000 (in the app; h11 refuses a head over 16 KiB)",
        timing::TENFOLD,
        &mut || run(2_000),
        &mut || run(20_000),
    );
}

#[test]
fn many_headers_and_bytes_past_ascii() {
    let (rt, h) = (runtime(), app());
    let mut headers = base();
    for i in 0..20_000 {
        headers.push((format!("x-{i}").into_bytes(), (0x80..=0xffu8).collect()));
    }
    let (got, _) = exchange(&rt, &h, "GET", b"/health", &headers, vec![]);
    assert_eq!(got.status, 200);
    let mut origin = base();
    origin.push((b"origin".to_vec(), (0x80..=0xffu8).collect()));
    assert_eq!(
        exchange(&rt, &h, "GET", b"/health", &origin, vec![])
            .0
            .status,
        403
    );
    let host: Vec<u8> = (0x80..=0xffu8).collect();
    let foreign = vec![(b"host".to_vec(), host)];
    assert_eq!(
        exchange(&rt, &h, "GET", b"/health", &foreign, vec![])
            .0
            .status,
        421
    );
    let run = |n: usize| {
        let mut headers = base();
        headers.extend((0..n).map(|i| (format!("x-{i}").into_bytes(), b"v".to_vec())));
        timing::once(|| exchange(&rt, &h, "GET", b"/health", &headers, vec![]))
    };
    timing::grows_within(
        "20,000 headers against 2,000 (in the app; h11 refuses a head over 16 KiB)",
        timing::TENFOLD,
        &mut || run(2_000),
        &mut || run(20_000),
    );
}

#[test]
fn lengths_at_the_integer_bounds() {
    let (rt, h) = (runtime(), app());
    for (length, status) in [
        ("18446744073709551615", 413),
        ("18446744073709551616", 413),
        ("99999999999999999999", 413),
        ("00000000000000000000", 200),
        ("999999999999999999999", 400),
        ("4194304", 200),
    ] {
        let mut headers = base();
        headers.push((b"content-length".to_vec(), length.as_bytes().to_vec()));
        let (got, _) = exchange(
            &rt,
            &h,
            "POST",
            b"/api/v1/hook/stop",
            &headers,
            vec![Step::Chunk(0, false)],
        );
        assert_eq!(got.status, status, "content-length {length}");
    }
}

#[test]
fn a_request_answers_in_small_time() {
    let (rt, h) = (runtime(), app());
    timing::ends_within(
        "one /health request",
        Duration::from_millis(500),
        &mut || timing::wall(|| exchange(&rt, &h, "GET", b"/health", &base(), vec![])),
    );
}
