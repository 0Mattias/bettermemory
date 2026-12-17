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
        async move { Ok::<_, Infallible>(serve(&shared.0, &shared.1, request).await) }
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

async fn serve<C: Chain, F: Fn() -> C>(
    parts: &Parts,
    chain: &F,
    request: Request<Body>,
) -> Response<Body> {
    let headers = headers_of(&request);
    // No body for HEAD, as uvicorn sends none (`http::respond`).
    let head = request.method() == Method::HEAD;
    if declared_too_large(&headers) {
        return respond(too_large(), head);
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
                        return respond(too_large(), head);
                    }
                    read.extend_from_slice(&data);
                }
            }
        }
    };
    let body = complete.then_some(read.as_slice());
    match answer(parts, &mut chain(), &method, &headers, body) {
        Answer::Reply(reply) => respond(reply, head),
        Answer::NotPorted(reason) => {
            respond(plain(501, &format!("Not ported: {reason}"), None), head)
        }
    }
}

/// The synchronous step: the kernel built, the reply polled once.
fn answer<C: Chain>(
    parts: &Parts,
    chain: &mut C,
    method: &Method,
    headers: &[Header],
    body: Option<&[u8]>,
) -> Answer {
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
        method.as_str().as_bytes(),
        headers,
        body,
    );
    now(future).unwrap_or(Answer::NotPorted("mcp_http: a middleware that waits"))
}
