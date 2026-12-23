//! The four hook routes on the wire (`daemon.py` 747-936): the services
//! the shell hands `/api/v1/hook/*` requests to (`Shell::hooks`), each
//! reading the body the shell replays and answering `daemon_hooks`'s reply
//! for it, and the hook pool those routes wait on ([`WorkerPool`], a
//! `daemon_workers::Workers` whose answer is awaited, not blocked on).
//! The route set is optional: the shell takes any [`Hooks`].

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use ::http::{Method, Request, Response};
use axum::body::Body;
use bettermemory_core::daemon_guards::{internal_error, Reply};
use bettermemory_core::daemon_hooks::{
    HookBodies, HookPool, HookRoutes, Job, PyException, Unanswered,
};
use bettermemory_core::daemon_workers::{Claim, Failed, Opener, Refused, Workers};
use bettermemory_core::unicode::cps;
use http_body_util::BodyExt;
use tower::util::BoxCloneSyncService;

use crate::http::{respond, Hooks, Inner};

/// Which route a service answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    SessionStart,
    Prompt,
    PreTool,
    Stop,
}

/// The four services over one set of routes and one pool.
pub fn hooks<B, P>(routes: HookRoutes<B>, pool: Arc<P>) -> Hooks
where
    B: HookBodies,
    P: HookPool<B::Conn> + 'static,
{
    let one = |route| service(route, routes.clone(), Arc::clone(&pool));
    Hooks {
        session_start: one(Route::SessionStart),
        prompt: one(Route::Prompt),
        stop: one(Route::Stop),
        pre_tool: one(Route::PreTool),
    }
}

/// One route's service.
pub fn service<B, P>(route: Route, routes: HookRoutes<B>, pool: Arc<P>) -> Inner
where
    B: HookBodies,
    P: HookPool<B::Conn> + 'static,
{
    let shared = Arc::new((routes, pool));
    BoxCloneSyncService::new(tower::service_fn(move |request: Request<Body>| {
        let shared = Arc::clone(&shared);
        async move {
            let head = request.method() == Method::HEAD;
            let reply = answer(route, &shared.0, &*shared.1, request).await;
            Ok::<Response<Body>, Infallible>(respond(reply, head))
        }
    }))
}

async fn answer<B: HookBodies, P: HookPool<B::Conn>>(
    route: Route,
    routes: &HookRoutes<B>,
    pool: &P,
    request: Request<Body>,
) -> Reply {
    // A body the client broke off is Starlette's ClientDisconnect, which
    // no route catches.
    let Ok(body) = request.into_body().collect().await else {
        return internal_error();
    };
    let body = body.to_bytes();
    match route {
        Route::SessionStart => routes.session_start(pool, &body).await,
        Route::Prompt => routes.prompt(pool, &body).await,
        Route::PreTool => routes.pre_tool(pool, &body).await,
        Route::Stop => routes.stop(pool, &body).await,
    }
}

/// The exception a worker's store open raised, from the opener's error.
pub type OpenFailure<E> = Arc<dyn Fn(&E) -> PyException + Send + Sync>;

/// The hook pool: `workers.run(body)` awaited. `open_failure` is the
/// exception the worker's store open raised.
pub struct WorkerPool<O: Opener> {
    pub workers: Arc<Workers<O>>,
    pub open_failure: OpenFailure<O::Error>,
}

type Slot<T> = Arc<Mutex<(Option<T>, Option<Waker>)>>;

/// The answer a worker hands back, awaited; dropped unanswered, the job
/// is cancelled where no worker took it yet (`asyncio.wrap_future`).
struct Answer<T>(Slot<T>, Option<Arc<Claim>>);

impl<T> Drop for Answer<T> {
    fn drop(&mut self) {
        if let Some(claim) = &self.1 {
            claim.cancel();
        }
    }
}

impl<T> Future for Answer<T> {
    type Output = T;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let mut slot = self.0.lock().unwrap_or_else(|p| p.into_inner());
        match slot.0.take() {
            Some(value) => Poll::Ready(value),
            None => {
                slot.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

fn raised(class: &str, message: &str) -> Unanswered {
    Unanswered::Raised(PyException {
        class: class.to_owned(),
        message: cps(message),
    })
}

/// The text of a panic's payload.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_default()
}

impl<O: Opener> HookPool<O::Conn> for WorkerPool<O> {
    fn run<T: Send + 'static>(
        &self,
        job: Job<O::Conn, T>,
    ) -> impl Future<Output = Result<T, Unanswered>> + Send {
        let slot: Slot<Result<T, Unanswered>> = Arc::new(Mutex::new((None, None)));
        let filled = Arc::clone(&slot);
        let open_failure = Arc::clone(&self.open_failure);
        let done = move |outcome: Result<T, Failed<O::Error>>| {
            let answer = outcome.map_err(|failed| match failed {
                Failed::Open(e) => Unanswered::Raised(open_failure(&e)),
                // A body's panic is the reference's exception in that body.
                Failed::Raised(payload) => raised("RuntimeError", &panic_text(&*payload)),
                Failed::Cancelled | Failed::Dropped => Unanswered::Base,
            });
            let mut held = filled.lock().unwrap_or_else(|p| p.into_inner());
            held.0 = Some(answer);
            if let Some(waker) = held.1.take() {
                waker.wake();
            }
        };
        let refused = match self.workers.run_then(job, done) {
            Ok(claim) => return Answer(slot, Some(claim)),
            Err(Refused::Stopped(text)) => raised("RuntimeError", &text),
            Err(Refused::Spawn(_)) => raised("RuntimeError", "can't start new thread"),
        };
        slot.lock().unwrap_or_else(|p| p.into_inner()).0 = Some(Err(refused));
        Answer(slot, None)
    }
}
