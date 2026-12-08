//! Hostile load on the wire path: 200,000 requests on one connection ask
//! once, 100,000 connections keep their own entries, megabytes of header
//! text and 200,000 roots pass without a panic, and the cost of a request
//! does not grow with the number of requests before it.

mod timing;

use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bettermemory_core::identity::wire::{
    self, RequestId, Roots, RootsChannel, Session, WireContext,
};
use bettermemory_core::identity::{self as id, Published};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;

fn drive<F: Future>(fut: F) -> F::Output {
    let mut fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

/// A count the fake's round trip can bump from a `Send` future.
struct Count(AtomicUsize);

impl Count {
    fn new(n: usize) -> Count {
        Count(AtomicUsize::new(n))
    }
    fn get(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
    fn set(&self, n: usize) {
        self.0.store(n, Ordering::SeqCst);
    }
}

struct Conn {
    key: u64,
    method: &'static str,
    headers: Option<Vec<(PyStr, PyStr)>>,
    roots: Vec<Option<PyStr>>,
    asks: Count,
}

impl Conn {
    fn new(key: u64) -> Conn {
        Conn {
            key,
            method: "tools/call",
            headers: None,
            roots: vec![Some(cps("file:///work"))],
            asks: Count::new(0),
        }
    }
}

impl WireContext for Conn {
    type Key = u64;
    fn method(&self) -> Option<PyStr> {
        Some(cps(self.method))
    }
    fn headers(&self) -> Option<Vec<(PyStr, PyStr)>> {
        self.headers.clone()
    }
    fn client_info(&self) -> Option<(Option<PyStr>, Option<PyStr>)> {
        Some((Some(cps("client")), Some(cps("1"))))
    }
    fn request_id(&self) -> Option<RequestId> {
        Some(RequestId::Int("18446744073709551616".to_owned()))
    }
    fn session(&self) -> Session<u64> {
        Session::Keyed(self.key)
    }
}

impl RootsChannel for Conn {
    fn declares_roots(&self) -> bool {
        true
    }
    async fn list_roots(&self, _: Duration) -> Option<Vec<Option<PyStr>>> {
        self.asks.set(self.asks.get() + 1);
        Some(self.roots.clone())
    }
}

fn request(conn: &Conn, roots: &Roots<u64>, published: &mut Published) -> Option<PyStr> {
    drive(wire::middleware(
        conn,
        roots,
        published,
        &mut |_| None,
        &mut || Some(cps("/cwd")),
        async |p: &mut Published| p.current().and_then(|c| c.workspace.path.clone()),
    ))
}

#[test]
fn two_hundred_thousand_requests_on_one_connection_ask_once() {
    let roots = Roots::default();
    let conn = Conn::new(1);
    let mut published = Published::default();
    for _ in 0..200_000 {
        assert_eq!(request(&conn, &roots, &mut published), Some(cps("/work")));
    }
    assert_eq!(conn.asks.get(), 1);
    assert_eq!(roots.len(), 1);
    assert!(published.current().is_none());
}

#[test]
fn a_hundred_thousand_connections_keep_their_own_entries() {
    let roots = Roots::default();
    let mut published = Published::default();
    for key in 0..100_000u64 {
        let mut conn = Conn::new(key);
        conn.roots = vec![Some(cps(&format!("file:///w/{key}")))];
        assert_eq!(
            request(&conn, &roots, &mut published),
            Some(cps(&format!("/w/{key}")))
        );
    }
    assert_eq!(roots.len(), 100_000);
    for key in (0..100_000u64).step_by(9_973) {
        assert_eq!(roots.get(&key), Some(Some(cps(&format!("/w/{key}")))));
        roots.forget(&key);
    }
    assert_eq!(roots.len(), 100_000 - 11);
}

#[test]
fn megabytes_of_headers_and_many_roots_do_not_panic() {
    let roots = Roots::default();
    let mut published = Published::default();
    let big = "\u{e9}".repeat(4 << 20);
    let mut conn = Conn::new(1);
    conn.headers = Some(
        [
            id::HEADER_CLIENT,
            id::HEADER_MODEL,
            id::HEADER_WORKSPACE,
            id::HEADER_WORKSPACE_JSON,
            id::HEADER_MCP_SESSION,
        ]
        .iter()
        .map(|h| (cps(h), cps(&big)))
        .collect(),
    );
    let mut many: Vec<Option<PyStr>> = vec![Some(cps("http://x/")); 200_000];
    many.push(Some(cps("file:///end")));
    conn.roots = many;
    assert_eq!(request(&conn, &roots, &mut published), Some(cps("/end")));
    let mut pairs: Vec<(PyStr, PyStr)> = (0..200_000)
        .map(|i| (cps(&format!("x-h-{i}")), cps("v")))
        .collect();
    pairs.push((cps(id::HEADER_CLIENT), cps("last")));
    let mut conn = Conn::new(2);
    conn.headers = Some(pairs);
    let actor = drive(wire::middleware(
        &conn,
        &roots,
        &mut published,
        &mut |_| None,
        &mut || None,
        async |p: &mut Published| p.current().map(|c| c.actor.client.clone()),
    ));
    assert_eq!(actor, Some(Some(cps("last"))));
}

/// The time `n` requests on `conn` take.
fn burst(conn: &Conn, roots: &Roots<u64>, n: usize) -> Duration {
    let mut published = Published::default();
    timing::once(|| {
        for _ in 0..n {
            request(conn, roots, &mut published);
        }
    })
}

#[test]
fn a_request_costs_the_same_however_many_came_before() {
    let roots = Roots::default();
    let conn = Conn::new(1);
    timing::grows_within(
        "middleware",
        timing::TENFOLD,
        &mut || burst(&conn, &roots, 2_000),
        &mut || burst(&conn, &roots, 20_000),
    );
    assert_eq!(conn.asks.get(), 1);
}
