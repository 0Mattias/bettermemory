//! Every case of `identity_wire.jsonl` (not gated) against
//! `identity::wire`: `prime_roots` and `middleware` over the generator's
//! stand-in contexts and sessions (`tests/contract/gen_identity_wire.py`),
//! driven by a polling loop over `Waker::noop`.

mod common;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bettermemory_core::config::{self, Flavour};
use bettermemory_core::identity::wire::{
    self, RequestId, Roots, RootsChannel, Session, WireContext, ROOTS_TIMEOUT,
};
use bettermemory_core::identity::{self as id, Caller, Published, Request};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode;
use common::parity::Ledger;
use serde_json::{json, Value};

fn text(v: &Value) -> PyStr {
    unicode::cps(v.as_str().expect("a text"))
}

fn out(t: &Option<PyStr>) -> Value {
    match t {
        None => Value::Null,
        Some(t) => Value::from(unicode::to_string(t).expect("no surrogate")),
    }
}

/// A `str` in the file, or None for `{"int": n}` (not a `str`).
fn str_or_none(v: &Value) -> Option<PyStr> {
    v.as_str().map(unicode::cps)
}

/// Polls `fut` until it is ready, at most `limit` times.
fn drive<F: Future>(fut: F, limit: usize) -> Option<F::Output> {
    let mut fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..limit {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return Some(v);
        }
    }
    None
}

/// Pending once, then `value`: the stand-in's `await asyncio.sleep(0)`.
struct YieldOnce<T>(Option<T>, bool);

impl<T: Unpin> Future for YieldOnce<T> {
    type Output = T;
    fn poll(mut self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<T> {
        if !self.1 {
            self.1 = true;
            return Poll::Pending;
        }
        Poll::Ready(self.0.take().expect("polled after ready"))
    }
}

/// A future that never answers: the cancelled `roots/list`.
struct Never;

impl Future for Never {
    type Output = Option<Vec<Option<PyStr>>>;
    fn poll(self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Pending
    }
}

enum Answer {
    Now(YieldOnce<Option<Vec<Option<PyStr>>>>),
    Never(Never),
}

impl Future for Answer {
    type Output = Option<Vec<Option<PyStr>>>;
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.get_mut() {
            Answer::Now(f) => std::pin::Pin::new(f).poll(cx),
            Answer::Never(f) => std::pin::Pin::new(f).poll(cx),
        }
    }
}

struct Sess {
    spec: Value,
    asks: Cell<usize>,
    checks: Cell<usize>,
}

struct Ctx<'a> {
    step: &'a Value,
    sessions: &'a [Sess],
}

impl Ctx<'_> {
    fn sess(&self) -> Option<(usize, &Sess)> {
        let i = self.step.get("sess")?.as_u64()? as usize;
        Some((i, &self.sessions[i]))
    }
}

impl WireContext for Ctx<'_> {
    type Key = usize;
    fn method(&self) -> Option<PyStr> {
        self.step.get("m").map(text)
    }
    fn headers(&self) -> Option<Vec<(PyStr, PyStr)>> {
        if self.step.get("http") != Some(&Value::Bool(true)) {
            return None;
        }
        if self.step.get("noitems").is_some() {
            return Some(Vec::new());
        }
        let pairs = self.step.get("h").and_then(Value::as_array);
        Some(
            pairs
                .into_iter()
                .flatten()
                .filter_map(|p| Some((text(&p[0]), str_or_none(&p[1])?)))
                .collect(),
        )
    }
    fn client_info(&self) -> Option<(Option<PyStr>, Option<PyStr>)> {
        let ci = self.sess()?.1.spec["ci"].as_array()?;
        Some((str_or_none(&ci[0]), str_or_none(&ci[1])))
    }
    /// The id as the message gives it: `{"int": "n"}` is the integer whose
    /// decimal text is n, which `request_of` spells through
    /// `wire::request_id_text`.
    fn request_id(&self) -> Option<RequestId> {
        match self.step.get("rid")? {
            Value::Null => None,
            Value::Object(o) => Some(RequestId::Int(
                o["int"].as_str().expect("decimal text").to_owned(),
            )),
            s => Some(RequestId::Str(text(s))),
        }
    }
    fn session(&self) -> Session<usize> {
        match self.sess() {
            None => Session::Absent,
            Some((i, s)) => match s.spec["kind"].as_str() {
                Some("keyed") => Session::Keyed(i),
                Some("unkeyable") => Session::Unkeyable,
                Some("unhashable") => Session::Absent,
                other => panic!("kind {other:?}"),
            },
        }
    }
}

impl RootsChannel for Ctx<'_> {
    fn declares_roots(&self) -> bool {
        let s = self.sess().expect("a session").1;
        s.checks.set(s.checks.get() + 1);
        s.spec["cap"] == Value::Bool(true)
    }
    fn list_roots(
        &self,
        timeout: Duration,
    ) -> impl Future<Output = Option<Vec<Option<PyStr>>>> + Send {
        assert_eq!(timeout, ROOTS_TIMEOUT);
        let s = self.sess().expect("a session").1;
        s.asks.set(s.asks.get() + 1);
        let answers = s.spec["a"].as_array().expect("answers");
        let answer = &answers[s.asks.get().min(answers.len()) - 1];
        let got = match answer.as_str() {
            Some("cancel") => return Answer::Never(Never),
            Some("raise" | "sleep") => None,
            Some("noroots") => Some(Vec::new()),
            Some(other) => panic!("answer {other}"),
            None => Some(
                answer
                    .as_array()
                    .expect("uris")
                    .iter()
                    .map(|u| u.as_str().map(unicode::cps))
                    .collect(),
            ),
        };
        Answer::Now(YieldOnce(Some(got), false))
    }
}

fn caller_json(c: Option<&Caller>) -> Value {
    let Some(c) = c else { return Value::Null };
    let a = &c.actor;
    json!([
        [
            out(&a.client),
            out(&a.client_version),
            out(&a.model),
            out(&a.principal),
            out(&a.session)
        ],
        a.sources
            .iter()
            .map(|(k, v)| json!([out(&Some(k.clone())), out(&Some(v.clone()))]))
            .collect::<Vec<_>>(),
        [
            out(&c.workspace.path),
            out(&Some(c.workspace.source.clone()))
        ],
        out(&c.request_id),
        out(&c.harness_session),
    ])
}

/// The readers over the request `request_of` builds: `_carries_http`,
/// `_headers_of` (keys lowered, a later pair replacing an earlier one in
/// its place), `_client_info_of` (each part through `clean`),
/// `_principal_of`, `_request_id_of`, `_roots_of`.
fn req_json(r: &Request) -> Value {
    let mut headers: Vec<(PyStr, PyStr)> = Vec::new();
    for (k, v) in r.headers.iter().flatten() {
        let k = unicode::lower(k);
        match headers.iter_mut().find(|(have, _)| *have == k) {
            Some(slot) => slot.1 = v.clone(),
            None => headers.push((k, v.clone())),
        }
    }
    let (name, version) = match &r.client_info {
        Some((n, v)) => (id::clean(n.as_deref(), true), id::clean(v.as_deref(), true)),
        None => (None, None),
    };
    json!([
        r.headers.is_some(),
        headers
            .iter()
            .map(|(k, v)| json!([out(&Some(k.clone())), out(&Some(v.clone()))]))
            .collect::<Vec<_>>(),
        [out(&name), out(&version)],
        out(&r.principal),
        out(&r.request_id),
        out(&r.root),
    ])
}

fn state(sessions: &[Sess], roots: &Roots<usize>) -> (Value, Value, Value) {
    let asks = sessions.iter().map(|s| s.asks.get()).collect::<Vec<_>>();
    let checks = sessions.iter().map(|s| s.checks.get()).collect::<Vec<_>>();
    let ent = (0..sessions.len())
        .map(|i| match roots.get(&i) {
            None => json!({"o": "absent"}),
            Some(p) => out(&p),
        })
        .collect::<Vec<_>>();
    (json!(asks), json!(checks), json!(ent))
}

fn outer(pre: &Value) -> Published {
    let mut published = Published::default();
    if let Some(p) = pre.as_str() {
        let request = Request {
            headers: Some(vec![(unicode::cps(id::HEADER_CLIENT), unicode::cps(p))]),
            ..Request::default()
        };
        published.publish(id::resolve(Some(&request), &mut |_| None, &mut || {
            Some(unicode::cps("/outer"))
        }));
    }
    published
}

/// One step's world: the environment it reads, its working directory.
struct World {
    env: Vec<(String, PyStr)>,
    asked: Mutex<Vec<String>>,
    cwd: Option<PyStr>,
    ncwd: AtomicUsize,
}

impl World {
    fn of(step: &Value) -> World {
        let env = step
            .get("e")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|p| (p[0].as_str().expect("key").to_owned(), text(&p[1])))
            .collect();
        let cwd = match step.get("cwd") {
            None => Some("/cwd".to_owned()),
            Some(Value::Null) => None,
            Some(v) => Some(v.as_str().expect("cwd").to_owned()),
        };
        World {
            env,
            asked: Mutex::new(Vec::new()),
            cwd: cwd.map(|c| unicode::cps(&config::pure_path(&c, Flavour::Posix))),
            ncwd: AtomicUsize::new(0),
        }
    }
}

/// `middleware` over one step: the future, and where its handler records
/// the caller it saw.
async fn step_future(
    ctx: &Ctx<'_>,
    roots: &Roots<usize>,
    published: &mut Published,
    world: &World,
    inside: &RefCell<Option<Value>>,
) -> Result<(), &'static str> {
    let fail = ctx.step.get("fail") == Some(&Value::Bool(true));
    let mut env = |k: &str| {
        world.asked.lock().expect("env reads").push(k.to_owned());
        world
            .env
            .iter()
            .find(|(have, _)| have == k)
            .map(|(_, v)| v.clone())
    };
    let mut cwd = || {
        world.ncwd.fetch_add(1, Ordering::SeqCst);
        world.cwd.clone()
    };
    wire::middleware(
        ctx,
        roots,
        published,
        &mut env,
        &mut cwd,
        async |p: &mut Published| {
            *inside.borrow_mut() = Some(caller_json(p.current()));
            if fail {
                Err("RuntimeError")
            } else {
                Ok(())
            }
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
fn finish(
    ctx: &Ctx<'_>,
    roots: &Roots<usize>,
    published: &Published,
    world: &World,
    inside: &RefCell<Option<Value>>,
    raised: Option<&str>,
    req: Value,
    want: &Value,
) {
    let (asks, checks, ent) = state(ctx.sessions, roots);
    let got = json!({
        "in": inside.borrow().clone().unwrap_or(Value::Null),
        "after": caller_json(published.current()),
        "raised": raised,
        "env": *world.asked.lock().expect("env reads"),
        "ncwd": world.ncwd.load(Ordering::SeqCst),
        "req": req,
        "asks": asks,
        "checks": checks,
        "ent": ent,
    });
    assert_eq!(&got, want, "step {}", ctx.step);
}

fn new_sessions(case: &Value) -> Vec<Sess> {
    case["ss"]
        .as_array()
        .expect("sessions")
        .iter()
        .map(|spec| Sess {
            spec: spec.clone(),
            asks: Cell::new(0),
            checks: Cell::new(0),
        })
        .collect()
}

fn check_seq(case: &Value) {
    let sessions = new_sessions(case);
    let roots = Roots::default();
    let mut published = outer(&case["pre"]);
    let steps = case["s"].as_array().expect("steps");
    let outs = case["o"].as_array().expect("outputs");
    assert_eq!(steps.len(), outs.len());
    for (step, want) in steps.iter().zip(outs) {
        let ctx = Ctx {
            step,
            sessions: &sessions,
        };
        let world = World::of(step);
        let inside = RefCell::new(None);
        let got = drive(
            step_future(&ctx, &roots, &mut published, &world, &inside),
            8,
        );
        let raised = match got {
            Some(Ok(())) => None,
            Some(Err(class)) => Some(class),
            None => Some("CancelledError"),
        };
        let req = req_json(&wire::request_of(&ctx, &roots));
        finish(&ctx, &roots, &published, &world, &inside, raised, req, want);
    }
}

/// Two tasks, each with its own copy of the published caller: both are
/// polled until they wait on `roots/list`, then each is driven to its end
/// in turn, as `asyncio.gather` runs them. Each request is read as its
/// task ends; the sessions and the table once both have.
fn check_conc(case: &Value) {
    let sessions = new_sessions(case);
    let roots = Roots::default();
    let steps = case["s"].as_array().expect("steps");
    let outs = case["o"].as_array().expect("outputs");
    assert_eq!(steps.len(), 2);
    let ctxs: Vec<Ctx> = steps
        .iter()
        .map(|step| Ctx {
            step,
            sessions: &sessions,
        })
        .collect();
    let worlds: Vec<World> = steps.iter().map(World::of).collect();
    let insides = [RefCell::new(None), RefCell::new(None)];
    let mut published = [outer(&case["pre"]), outer(&case["pre"])];
    let reqs = {
        let [pa, pb] = &mut published;
        let mut cx = Context::from_waker(Waker::noop());
        let mut a = pin!(step_future(&ctxs[0], &roots, pa, &worlds[0], &insides[0]));
        let mut b = pin!(step_future(&ctxs[1], &roots, pb, &worlds[1], &insides[1]));
        assert!(a.as_mut().poll(&mut cx).is_pending(), "the first waits");
        assert!(b.as_mut().poll(&mut cx).is_pending(), "the second waits");
        assert_eq!(drive(a, 8), Some(Ok(())), "the first ends");
        let req_a = req_json(&wire::request_of(&ctxs[0], &roots));
        assert_eq!(drive(b, 8), Some(Ok(())), "the second ends");
        [req_a, req_json(&wire::request_of(&ctxs[1], &roots))]
    };
    for (i, req) in reqs.into_iter().enumerate() {
        finish(
            &ctxs[i],
            &roots,
            &published[i],
            &worlds[i],
            &insides[i],
            None,
            req,
            &outs[i],
        );
    }
}

#[test]
fn identity_wire_every_case() {
    let name = "identity_wire.jsonl";
    let lines = common::jsonl(name);
    let header = &lines[0];
    let rows = &lines[1..];
    assert_eq!(
        header["timeout"].as_f64(),
        Some(ROOTS_TIMEOUT.as_secs_f64())
    );
    assert_eq!(rows.len() as u64, header["cases"].as_u64().expect("count"));
    let mut ledger = Ledger::new("golden_identity_wire", name);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("case {i}"), || match row["f"].as_str() {
            Some("seq") => check_seq(row),
            Some("conc") => check_conc(row),
            other => panic!("unknown case kind {other:?}"),
        });
    }
    ledger.finish(rows.len());
}
