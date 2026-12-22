//! The `/mcp` route on the wire: the service the shell hands `/mcp`
//! requests to (`Shell::mcp`), carrying `mcp_http`'s reply. It reads the
//! head as h11 handed it to the app (the [`RawHead`]'s headers through
//! [`h11_headers`], else the `HeaderMap`), answers the SDK's 413 on a
//! declared length past the cap, reads the body counting it, and then
//! builds the kernel over its own implementations and runs the reply in a
//! synchronous step; a HEAD request's reply goes with no body, as uvicorn
//! sends none. The kernel holds trait objects that are not `Send`,
//! so it is never held across an await, and its future is polled with a
//! waker that does nothing (no runtime; a middleware that waits is
//! declined).

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ::http::{Method, Request, Response, Version};
use axum::body::Body;
use bettermemory_core::daemon_guards::{plain, BodyCount, Header};
use bettermemory_core::mcp_call::{Arguments, Chain, Kernel, Params, Tools};
use bettermemory_core::mcp_http::{
    declared_too_large, now, reply, too_large, Answer, JsonBody, Messages, MAX_REQUEST_BODY_SIZE,
};
use http_body_util::BodyExt;
use tower::util::BoxCloneSyncService;

use crate::http::{h11_headers, respond, Inner, RawHead};

/// What the route answers with: the kernel's models and tools, the body
/// parser, the message union and the product version.
pub struct Parts {
    pub params: Arc<dyn Params + Send + Sync>,
    pub arguments: Arc<dyn Arguments + Send + Sync>,
    pub tools: Arc<dyn Tools + Send + Sync>,
    pub parser: Arc<dyn JsonBody + Send + Sync>,
    pub messages: Arc<dyn Messages + Send + Sync>,
    pub version: String,
}

/// The `/mcp` service; `chain` makes each request's middleware.
pub fn service<C, F>(parts: Parts, chain: F) -> Inner
where
    C: Chain,
    F: Fn() -> C + Send + Sync + 'static,
{
    let shared = Arc::new((parts, chain));
    BoxCloneSyncService::new(tower::service_fn(move |request: Request<Body>| {
        let shared = Arc::clone(&shared);
        async move {
            let read = match read(request).await {
                Ok(read) => read,
                Err(refused) => return Ok::<_, Infallible>(refused),
            };
            let answered = answer(&shared.0, &mut (shared.1)(), &read);
            Ok(read.respond(answered))
        }
    }))
}

/// A request's synchronous step, sent off its task.
pub type Step = Box<dyn FnOnce() -> Answer + Send>;

/// Runs a step where the reply is built (the daemon's tool workers) and
/// answers its answer.
pub type Offload = Arc<dyn Fn(Step) -> Pin<Box<dyn Future<Output = Answer> + Send>> + Send + Sync>;

/// [`service`] with each request's step run through `offload`, its
/// middleware made there from the request's headers and body (`chain`), so the
/// middleware's publication and the tool call share the thread the step
/// runs on.
pub fn service_on<C, F>(parts: Parts, chain: F, offload: Offload) -> Inner
where
    C: Chain,
    F: Fn(&[Header], Option<&[u8]>) -> C + Send + Sync + 'static,
{
    let shared = Arc::new((parts, chain));
    BoxCloneSyncService::new(tower::service_fn(move |request: Request<Body>| {
        let (shared, offload) = (Arc::clone(&shared), Arc::clone(&offload));
        async move {
            let read = match read(request).await {
                Ok(read) => read,
                Err(refused) => return Ok::<_, Infallible>(refused),
            };
            let read = Arc::new(read);
            let given = Arc::clone(&read);
            let answered = offload(Box::new(move || {
                answer(
                    &shared.0,
                    &mut (shared.1)(&given.headers, given.body.as_deref()),
                    &given,
                )
            }))
            .await;
            Ok(read.respond(answered))
        }
    }))
}

/// The header list the app's scope holds.
fn headers_of(request: &Request<Body>) -> Vec<Header> {
    match request.extensions().get::<RawHead>() {
        Some(raw) => {
            let http_11 = match raw.version.as_slice() {
                [] => request.version() == Version::HTTP_11,
                v => v == b"1.1",
            };
            h11_headers(http_11, &raw.headers).unwrap_or_else(|_| raw.headers.clone())
        }
        None => request
            .headers()
            .iter()
            .map(|(n, v)| (n.as_str().as_bytes().to_vec(), v.as_bytes().to_vec()))
            .collect(),
    }
}

/// A request as the route has read it.
struct Read {
    method: Method,
    headers: Vec<Header>,
    /// None where the client went away before the body's end.
    body: Option<Vec<u8>>,
    head: bool,
}

impl Read {
    fn respond(&self, answered: Answer) -> Response<Body> {
        match answered {
            Answer::Reply(reply) => respond(reply, self.head),
            Answer::NotPorted(reason) => respond(
                plain(501, &format!("Not ported: {reason}"), None),
                self.head,
            ),
        }
    }
}

/// The SDK's body cap and the body read, or the 413.
async fn read(request: Request<Body>) -> Result<Read, Response<Body>> {
    let headers = headers_of(&request);
    // No body for HEAD, as uvicorn sends none (`http::respond`).
    let head = request.method() == Method::HEAD;
    if declared_too_large(&headers) {
        return Err(respond(too_large(), head));
    }
    let method = request.method().clone();
    let (mut count, mut read) = (BodyCount::default(), Vec::new());
    let mut body = request.into_body();
    let complete = loop {
        match body.frame().await {
            None => break true,
            Some(Err(_)) => break false,
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    if !count.take(data.len() as u64, MAX_REQUEST_BODY_SIZE) {
                        return Err(respond(too_large(), head));
                    }
                    read.extend_from_slice(&data);
                }
            }
        }
    };
    Ok(Read {
        method,
        headers,
        body: complete.then_some(read),
        head,
    })
}

/// The synchronous step: the kernel built, the reply polled once.
fn answer<C: Chain>(parts: &Parts, chain: &mut C, read: &Read) -> Answer {
    let kernel = Kernel {
        params: &*parts.params,
        arguments: &*parts.arguments,
        tools: &*parts.tools,
        version: &parts.version,
    };
    let future = reply(
        &kernel,
        chain,
        &*parts.parser,
        &*parts.messages,
        read.method.as_str().as_bytes(),
        &read.headers,
        read.body.as_deref(),
    );
    now(future).unwrap_or(Answer::NotPorted("mcp_http: a middleware that waits"))
}
