//! Cases a plausible wrong wire path fails: a reset skipped when the
//! handler fails or its future is dropped, roots primed on every method, a
//! table entry shared across connections, a failure asked again, a
//! cancelled ask recorded, an unkeyable session cached, a late answer
//! recorded for a forgotten connection, a tool call on a forgotten
//! connection that publishes the cwd or a later connection's workspace in
//! place of its own answer, a poisoned table refused, a future that is not
//! `Send`. Each expected value is the reference's (CPython
//! 3.13.13), read off `identity_wire.jsonl` or the reference.

use std::cell::Cell;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bettermemory_core::identity::wire::{
    self, RequestId, Roots, RootsChannel, Session, WireContext, ROOTS_TIMEOUT,
};
use bettermemory_core::identity::{self as id, Caller, Published, Request};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;

fn drive<F: Future>(fut: F) -> Option<F::Output> {
    let mut fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..16 {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return Some(v);
        }
    }
    None
}

/// What the fake session's `roots/list` does.
#[derive(Clone, Copy)]
enum Ask {
    Answer(&'static str),
    Fail,
    Hang,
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

struct Fake {
    method: &'static str,
    session: Session<u32>,
    headers: Option<Vec<(PyStr, PyStr)>>,
    declares: bool,
    ask: Ask,
    asks: Count,
}

impl Fake {
    fn call(key: u32, ask: Ask) -> Fake {
        Fake {
            method: "tools/call",
            session: Session::Keyed(key),
            headers: None,
            declares: true,
            ask,
            asks: Count::new(0),
        }
    }
}

impl WireContext for Fake {
    type Key = u32;
    fn method(&self) -> Option<PyStr> {
        Some(cps(self.method))
    }
    fn headers(&self) -> Option<Vec<(PyStr, PyStr)>> {
        self.headers.clone()
    }
    fn client_info(&self) -> Option<(Option<PyStr>, Option<PyStr>)> {
        None
    }
    fn request_id(&self) -> Option<RequestId> {
        Some(RequestId::Int("1".to_owned()))
    }
    fn session(&self) -> Session<u32> {
        self.session.clone()
    }
}

struct Hang;

/// Pending once: a round trip's wait.
struct Once(bool);

impl Future for Once {
    type Output = ();
    fn poll(mut self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        Poll::Pending
    }
}

impl Future for Hang {
    type Output = Option<Vec<Option<PyStr>>>;
    fn poll(self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Pending
    }
}

impl RootsChannel for Fake {
    fn declares_roots(&self) -> bool {
        self.declares
    }
    async fn list_roots(&self, timeout: Duration) -> Option<Vec<Option<PyStr>>> {
        assert_eq!(timeout, Duration::from_secs(2));
        self.asks.set(self.asks.get() + 1);
        Once(false).await;
        match self.ask {
            Ask::Answer(uri) => Some(vec![Some(cps(uri))]),
            Ask::Fail => None,
            Ask::Hang => Hang.await,
        }
    }
}

fn caller(client: &str) -> Caller {
    let request = Request {
        headers: Some(vec![(cps(id::HEADER_CLIENT), cps(client))]),
        ..Request::default()
    };
    id::resolve(Some(&request), &mut |_| None, &mut || None)
}

fn outer() -> Published {
    let mut p = Published::default();
    p.publish(caller("outer"));
    p
}

fn client_of(p: &Published) -> Option<PyStr> {
    p.current().and_then(|c| c.actor.client.clone())
}

fn run<T>(
    ctx: &Fake,
    roots: &Roots<u32>,
    published: &mut Published,
    handler: impl AsyncFnOnce(&mut Published) -> T,
) -> Option<T> {
    drive(wire::middleware(
        ctx,
        roots,
        published,
        &mut |_| None,
        &mut || Some(cps("/cwd")),
        handler,
    ))
}

fn workspace_seen(ctx: &Fake, roots: &Roots<u32>) -> Option<PyStr> {
    let mut published = Published::default();
    run(ctx, roots, &mut published, async |p: &mut Published| {
        p.current().expect("published").workspace.path.clone()
    })
    .expect("ends")
}

#[test]
fn the_timeout_is_two_seconds() {
    assert_eq!(ROOTS_TIMEOUT, Duration::from_secs(2));
}

#[test]
fn a_failing_handler_still_resets() {
    let roots = Roots::default();
    let mut published = outer();
    let ctx = Fake::call(1, Ask::Answer("file:///w"));
    let got = run(&ctx, &roots, &mut published, async |p: &mut Published| {
        assert_eq!(p.current().expect("inside").workspace.path, Some(cps("/w")));
        Err::<(), _>("handler failed")
    });
    assert_eq!(got, Some(Err("handler failed")));
    assert_eq!(client_of(&published), Some(cps("outer")));
}

#[test]
fn a_dropped_request_resets() {
    let roots = Roots::default();
    let mut published = outer();
    let ctx = Fake::call(1, Ask::Answer("file:///w"));
    let ended = drive(wire::middleware(
        &ctx,
        &roots,
        &mut published,
        &mut |_| None,
        &mut || None,
        async |_: &mut Published| Hang.await,
    ));
    assert!(ended.is_none(), "the handler never ends");
    assert_eq!(client_of(&published), Some(cps("outer")));
}

#[test]
fn a_panicking_handler_resets() {
    let roots = Roots::default();
    let mut published = outer();
    let ctx = Fake::call(1, Ask::Answer("file:///w"));
    let unwound = catch_unwind(AssertUnwindSafe(|| {
        run(&ctx, &roots, &mut published, async |_: &mut Published| {
            panic!("handler panicked")
        })
    }));
    assert!(unwound.is_err());
    assert_eq!(client_of(&published), Some(cps("outer")));
}

#[test]
fn only_a_tool_call_primes() {
    let roots = Roots::default();
    for method in [
        "tools/list",
        "initialize",
        "notifications/initialized",
        "TOOLS/CALL",
        "tools/call ",
    ] {
        let ctx = Fake {
            method,
            ..Fake::call(1, Ask::Answer("file:///w"))
        };
        assert_eq!(workspace_seen(&ctx, &roots), Some(cps("/cwd")), "{method}");
        assert_eq!(ctx.asks.get(), 0, "{method}");
        assert_eq!(roots.get(&1), None, "{method}");
    }
    let ctx = Fake::call(1, Ask::Answer("file:///w"));
    assert_eq!(workspace_seen(&ctx, &roots), Some(cps("/w")));
    // A later request of any method reads the entry.
    let list = Fake {
        method: "tools/list",
        ..Fake::call(1, Ask::Fail)
    };
    assert_eq!(workspace_seen(&list, &roots), Some(cps("/w")));
}

#[test]
fn each_connection_keeps_its_own_entry() {
    let roots = Roots::default();
    let a = Fake::call(1, Ask::Answer("file:///a"));
    let b = Fake::call(2, Ask::Answer("file:///b"));
    assert_eq!(workspace_seen(&a, &roots), Some(cps("/a")));
    assert_eq!(workspace_seen(&b, &roots), Some(cps("/b")));
    assert_eq!(workspace_seen(&a, &roots), Some(cps("/a")));
    assert_eq!((a.asks.get(), b.asks.get()), (1, 1));
    assert_eq!(roots.len(), 2);
}

#[test]
fn a_failure_is_no_roots_and_not_asked_again() {
    let roots = Roots::default();
    let ctx = Fake::call(1, Ask::Fail);
    assert_eq!(workspace_seen(&ctx, &roots), Some(cps("/cwd")));
    assert_eq!(workspace_seen(&ctx, &roots), Some(cps("/cwd")));
    assert_eq!(ctx.asks.get(), 1);
    assert_eq!(roots.get(&1), Some(None));
    let silent = Fake {
        declares: false,
        ..Fake::call(2, Ask::Answer("file:///x"))
    };
    assert_eq!(workspace_seen(&silent, &roots), Some(cps("/cwd")));
    assert_eq!(silent.asks.get(), 0);
    assert_eq!(roots.get(&2), Some(None));
}

#[test]
fn a_root_urlparse_refuses_is_no_roots() {
    let roots = Roots::default();
    let ctx = Fake::call(1, Ask::Answer("http://[x"));
    assert_eq!(drive(wire::prime_roots(&ctx, &roots)), Some(None));
    assert_eq!(roots.get(&1), Some(None));
}

#[test]
fn a_cancelled_ask_records_nothing_and_publishes_nothing() {
    let roots = Roots::default();
    let mut published = outer();
    let hang = Fake::call(1, Ask::Hang);
    let ran = Cell::new(false);
    let ended = drive(wire::middleware(
        &hang,
        &roots,
        &mut published,
        &mut |_| None,
        &mut || None,
        async |_: &mut Published| ran.set(true),
    ));
    assert!(ended.is_none());
    assert!(!ran.get());
    assert_eq!(roots.get(&1), None);
    assert_eq!(client_of(&published), Some(cps("outer")));
    let next = Fake::call(1, Ask::Answer("file:///after"));
    assert_eq!(workspace_seen(&next, &roots), Some(cps("/after")));
    assert_eq!(next.asks.get(), 1);
}

#[test]
fn an_unkeyable_session_is_asked_every_time_and_never_read() {
    let roots = Roots::default();
    let ctx = Fake {
        session: Session::Unkeyable,
        ..Fake::call(0, Ask::Answer("file:///u"))
    };
    for n in 1..=3 {
        assert_eq!(workspace_seen(&ctx, &roots), Some(cps("/cwd")));
        assert_eq!(ctx.asks.get(), n);
    }
    assert!(roots.is_empty());
    let absent = Fake {
        session: Session::Absent,
        ..Fake::call(0, Ask::Answer("file:///u"))
    };
    assert_eq!(workspace_seen(&absent, &roots), Some(cps("/cwd")));
    assert_eq!(absent.asks.get(), 0);
}

#[test]
fn a_closed_connection_is_asked_again_when_its_key_returns() {
    let roots = Roots::default();
    let ctx = Fake::call(7, Ask::Answer("file:///w"));
    assert_eq!(workspace_seen(&ctx, &roots), Some(cps("/w")));
    roots.forget(&7);
    assert!(roots.is_empty());
    assert_eq!(workspace_seen(&ctx, &roots), Some(cps("/w")));
    assert_eq!(ctx.asks.get(), 2);
}

#[test]
fn two_first_calls_on_one_connection_both_ask() {
    let roots = Roots::default();
    let a = Fake::call(1, Ask::Answer("file:///a"));
    let b = Fake::call(1, Ask::Answer("file:///b"));
    let mut cx = Context::from_waker(Waker::noop());
    let mut fa = pin!(wire::prime_roots(&a, &roots));
    let mut fb = pin!(wire::prime_roots(&b, &roots));
    assert!(fa.as_mut().poll(&mut cx).is_pending());
    assert!(fb.as_mut().poll(&mut cx).is_pending());
    assert_eq!(drive(fa), Some(Some(cps("/a"))));
    assert_eq!(drive(fb), Some(Some(cps("/b"))));
    assert_eq!((a.asks.get(), b.asks.get()), (1, 1));
    assert_eq!(roots.get(&1), Some(Some(cps("/b"))));
}

#[test]
fn each_task_sees_its_own_caller() {
    let roots = Roots::default();
    let mut first = Published::default();
    let mut second = Published::default();
    let a = Fake {
        headers: Some(vec![(cps(id::HEADER_CLIENT), cps("a"))]),
        ..Fake::call(1, Ask::Answer("file:///w"))
    };
    let b = Fake {
        headers: Some(vec![(cps(id::HEADER_CLIENT), cps("b"))]),
        ..Fake::call(1, Ask::Answer("file:///w"))
    };
    let seen = run(&a, &roots, &mut first, async |p: &mut Published| {
        let inner = run(&b, &roots, &mut second, async |q: &mut Published| {
            client_of(q)
        });
        (client_of(p), inner.expect("ends"))
    });
    assert_eq!(seen, Some((Some(cps("a")), Some(cps("b")))));
    assert_eq!((first.current(), second.current()), (None, None));
}

#[test]
fn latin1_text_reaches_the_caller_code_point_for_code_point() {
    let roots = Roots::default();
    let ctx = Fake {
        headers: Some(vec![
            (cps("X-BetterMemory-Client"), cps("caf\u{e9}")),
            (cps(id::HEADER_CLIENT_VERSION), cps("v\u{80}\u{ff}")),
            (cps(id::HEADER_MODEL), cps("m\u{a0}x")),
        ]),
        declares: false,
        ..Fake::call(1, Ask::Fail)
    };
    let mut published = Published::default();
    let actor = run(&ctx, &roots, &mut published, async |p: &mut Published| {
        p.current().expect("published").actor.clone()
    })
    .expect("ends");
    assert_eq!(actor.client, Some(cps("caf\u{e9}")));
    assert_eq!(actor.client_version, Some(cps("v\u{80}\u{ff}")));
    assert_eq!(actor.model, None);
    assert_eq!(wire::authenticated_principal(), None);
}

#[test]
fn a_late_answer_for_a_forgotten_connection_is_not_recorded() {
    // Connection A (key 7) closes while its first tool call waits on
    // roots/list; the answer arrives after the forget. The reference's weak
    // key is a new object for a new connection, so a later connection given
    // key 7 is asked afresh and never sees A's workspace.
    let roots = Roots::default();
    let old = Fake::call(7, Ask::Answer("file:///old"));
    let mut published = Published::default();
    let mut env = |_: &str| None;
    let mut cwd = || Some(cps("/cwd"));
    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut fut = pin!(wire::middleware(
            &old,
            &roots,
            &mut published,
            &mut env,
            &mut cwd,
            async |_: &mut Published| (),
        ));
        assert!(
            fut.as_mut().poll(&mut cx).is_pending(),
            "waits on roots/list"
        );
        roots.forget(&7);
        assert_eq!(drive(fut), Some(()), "the call ends");
    }
    assert_eq!(roots.get(&7), None);
    assert!(roots.is_empty());
    let new = Fake::call(7, Ask::Answer("file:///new"));
    assert_eq!(workspace_seen(&new, &roots), Some(cps("/new")));
    assert_eq!(new.asks.get(), 1);
    assert_eq!(roots.get(&7), Some(Some(cps("/new"))));
}

#[test]
fn a_late_answer_does_not_land_in_the_next_connections_slot() {
    // As above, but the new connection's first ask is out before the old
    // answer arrives, and answers after it.
    let roots = Roots::default();
    let old = Fake::call(7, Ask::Answer("file:///old"));
    let new = Fake::call(7, Ask::Answer("file:///new"));
    let mut cx = Context::from_waker(Waker::noop());
    let mut fa = pin!(wire::prime_roots(&old, &roots));
    assert!(fa.as_mut().poll(&mut cx).is_pending());
    roots.forget(&7);
    let mut fb = pin!(wire::prime_roots(&new, &roots));
    assert!(fb.as_mut().poll(&mut cx).is_pending());
    assert_eq!(drive(fa), Some(Some(cps("/old"))));
    assert_eq!(roots.get(&7), None, "the old answer is dropped");
    assert_eq!(drive(fb), Some(Some(cps("/new"))));
    assert_eq!(roots.get(&7), Some(Some(cps("/new"))));
    assert_eq!(workspace_seen(&new, &roots), Some(cps("/new")));
    assert_eq!((old.asks.get(), new.asks.get()), (1, 1));
}

/// A tool call on `ctx` with its own `Published`, answering the workspace
/// it saw published.
async fn tool_call(ctx: &Fake, roots: &Roots<u32>) -> Option<PyStr> {
    let mut published = Published::default();
    wire::middleware(
        ctx,
        roots,
        &mut published,
        &mut |_| None,
        &mut || Some(cps("/cwd")),
        async |p: &mut Published| p.current().expect("published").workspace.path.clone(),
    )
    .await
}

#[test]
fn a_call_on_a_forgotten_connection_publishes_its_own_answer() {
    // Connection A (key 7) closes while its tool call waits on roots/list,
    // then its answer /old arrives. The reference's resolve reads the
    // entry its own call just recorded: /old, not the process cwd.
    let roots = Roots::default();
    let a = Fake::call(7, Ask::Answer("file:///old"));
    let mut cx = Context::from_waker(Waker::noop());
    let mut fa = pin!(tool_call(&a, &roots));
    assert!(
        fa.as_mut().poll(&mut cx).is_pending(),
        "waits on roots/list"
    );
    roots.forget(&7);
    assert_eq!(drive(fa), Some(Some(cps("/old"))));
    assert_eq!(roots.get(&7), None, "the late answer is not recorded");
}

#[test]
fn a_call_on_a_forgotten_connection_never_publishes_the_next_ones_workspace() {
    // As above, but connection B, given key 7 after A closed, asks and
    // records /new before A's /old arrives. A publishes /old, B /new.
    let roots = Roots::default();
    let a = Fake::call(7, Ask::Answer("file:///old"));
    let b = Fake::call(7, Ask::Answer("file:///new"));
    let mut cx = Context::from_waker(Waker::noop());
    let mut fa = pin!(tool_call(&a, &roots));
    assert!(
        fa.as_mut().poll(&mut cx).is_pending(),
        "A waits on roots/list"
    );
    roots.forget(&7);
    let mut fb = pin!(tool_call(&b, &roots));
    assert!(
        fb.as_mut().poll(&mut cx).is_pending(),
        "B waits on roots/list"
    );
    assert_eq!(drive(fb), Some(Some(cps("/new"))));
    assert_eq!(roots.get(&7), Some(Some(cps("/new"))));
    assert_eq!(drive(fa), Some(Some(cps("/old"))));
    assert_eq!(roots.get(&7), Some(Some(cps("/new"))), "B's entry stays");
    assert_eq!((a.asks.get(), b.asks.get()), (1, 1));
}

#[test]
fn an_answer_asked_for_before_a_change_is_the_calls_own_and_not_kept() {
    let roots = Roots::default();
    let old = Fake::call(7, Ask::Answer("file:///old"));
    let new = Fake::call(7, Ask::Answer("file:///new"));
    let mut cx = Context::from_waker(Waker::noop());
    let mut first = pin!(tool_call(&old, &roots));
    assert!(first.as_mut().poll(&mut cx).is_pending());
    roots.changed(&7);
    assert_eq!(drive(first), Some(Some(cps("/old"))));
    assert_eq!(roots.get(&7), None);
    assert_eq!(workspace_seen(&new, &roots), Some(cps("/new")));
    assert_eq!(roots.get(&7), Some(Some(cps("/new"))));
}

#[test]
fn a_failed_ask_from_before_a_change_gives_way_to_the_answer_after_it() {
    // The reference reads the connection's entry whatever change it is of.
    let roots = Roots::default();
    let failing = Fake::call(7, Ask::Fail);
    let new = Fake::call(7, Ask::Answer("file:///new"));
    let mut cx = Context::from_waker(Waker::noop());
    let mut first = pin!(tool_call(&failing, &roots));
    assert!(first.as_mut().poll(&mut cx).is_pending());
    roots.changed(&7);
    assert_eq!(workspace_seen(&new, &roots), Some(cps("/new")));
    assert_eq!(drive(first), Some(Some(cps("/new"))));
    assert_eq!(roots.get(&7), Some(Some(cps("/new"))));
}

#[test]
fn of_two_first_asks_the_failed_one_keeps_the_others_answer() {
    for failed_ends_last in [true, false] {
        let roots = Roots::default();
        let failing = Fake::call(7, Ask::Fail);
        let one = Fake::call(7, Ask::Answer("file:///one"));
        let mut cx = Context::from_waker(Waker::noop());
        let mut fa = pin!(tool_call(&failing, &roots));
        let mut fb = pin!(tool_call(&one, &roots));
        assert!(fa.as_mut().poll(&mut cx).is_pending());
        assert!(fb.as_mut().poll(&mut cx).is_pending());
        if failed_ends_last {
            assert_eq!(drive(fb), Some(Some(cps("/one"))));
            assert_eq!(drive(fa), Some(Some(cps("/one"))));
        } else {
            assert_eq!(drive(fa), Some(Some(cps("/cwd"))));
            assert_eq!(drive(fb), Some(Some(cps("/one"))));
        }
        assert_eq!(roots.get(&7), Some(Some(cps("/one"))));
    }
}

/// A session key whose hash panics for 13: a lookup of it poisons the
/// table's lock.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Touchy(u32);

impl Hash for Touchy {
    fn hash<H: Hasher>(&self, state: &mut H) {
        assert_ne!(self.0, 13, "a key whose hash panics");
        self.0.hash(state);
    }
}

struct TouchyCtx(Fake, Touchy);

impl WireContext for TouchyCtx {
    type Key = Touchy;
    fn method(&self) -> Option<PyStr> {
        self.0.method()
    }
    fn headers(&self) -> Option<Vec<(PyStr, PyStr)>> {
        self.0.headers()
    }
    fn client_info(&self) -> Option<(Option<PyStr>, Option<PyStr>)> {
        self.0.client_info()
    }
    fn request_id(&self) -> Option<RequestId> {
        self.0.request_id()
    }
    fn session(&self) -> Session<Touchy> {
        Session::Keyed(self.1.clone())
    }
}

impl RootsChannel for TouchyCtx {
    fn declares_roots(&self) -> bool {
        self.0.declares_roots()
    }
    fn list_roots(
        &self,
        timeout: Duration,
    ) -> impl Future<Output = Option<Vec<Option<PyStr>>>> + Send {
        self.0.list_roots(timeout)
    }
}

fn touchy_workspace(roots: &Roots<Touchy>, key: u32, uri: &'static str) -> Option<Option<PyStr>> {
    let ctx = TouchyCtx(Fake::call(0, Ask::Answer(uri)), Touchy(key));
    let mut published = Published::default();
    drive(wire::middleware(
        &ctx,
        roots,
        &mut published,
        &mut |_| None,
        &mut || Some(cps("/cwd")),
        async |p: &mut Published| p.current().expect("published").workspace.path.clone(),
    ))
}

#[test]
fn a_poisoned_table_still_serves() {
    let roots: Roots<Touchy> = Roots::default();
    assert_eq!(
        touchy_workspace(&roots, 1, "file:///a"),
        Some(Some(cps("/a")))
    );
    // The table is not empty, so the lookup hashes the key, under the lock.
    let poisoned = catch_unwind(AssertUnwindSafe(|| roots.get(&Touchy(13))));
    assert!(poisoned.is_err(), "the lookup panicked under the lock");
    assert_eq!(
        touchy_workspace(&roots, 2, "file:///b"),
        Some(Some(cps("/b")))
    );
    assert_eq!(roots.get(&Touchy(1)), Some(Some(cps("/a"))));
    assert_eq!(roots.get(&Touchy(2)), Some(Some(cps("/b"))));
    assert_eq!(roots.len(), 2);
}

fn assert_send<T: Send>(_: &T) {}

/// `prime_roots` over any context whose round trip is the trait's: `Send`
/// because `list_roots`' future is.
fn prime_roots_is_send<C>(ctx: &C, roots: &Roots<C::Key>)
where
    C: WireContext + RootsChannel + Sync,
    C::Key: Send,
{
    assert_send(&wire::prime_roots(ctx, roots));
}

#[test]
fn the_wire_futures_are_send() {
    let roots = Roots::default();
    let ctx = Fake::call(1, Ask::Answer("file:///w"));
    prime_roots_is_send(&ctx, &roots);
    let mut published = Published::default();
    let mut env = |_: &str| None;
    let mut cwd = || Some(cps("/cwd"));
    let fut = wire::middleware(
        &ctx,
        &roots,
        &mut published,
        &mut env,
        &mut cwd,
        async |p: &mut Published| p.current().expect("published").workspace.path.clone(),
    );
    assert_send(&fut);
    assert_eq!(drive(fut), Some(Some(cps("/w"))));
}
