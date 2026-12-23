//! The daemon's HTTP app of bettermemory 9's native build: the axum shell
//! that carries the core's decisions on the wire.
//!
//! - [`http`]: the app (`daemon.py`'s `_wire_app` and `build_app` as the
//!   wire sees them): h11's refusals before any app runs, the Host and
//!   Origin check, the bearer check and the body cap in that order over
//!   `daemon_guards`, the router, `/health` and the shutdown route, with
//!   the hook routes and `/mcp` as services the caller supplies.
//! - [`hooks`]: the four hook routes' services (unit d_hookroutes): the
//!   body read, `daemon_hooks`'s reply, and the hook pool awaited.
//! - [`hook_capture`]: the Stop's capture half bound to a worker's store
//!   (`capture_hook.on_stop` and `close_failed` over `capture_hook`).
//! - [`mcp`]: the `/mcp` service (unit mcp_http): the SDK's body cap, then
//!   `mcp_http`'s reply over the kernel, run in a synchronous step.
//! - [`conn`]: the connection reader on the daemon's listener (uvicorn's
//!   h11 cycle over [`h11`] and [`h11_write`]) and uvicorn's
//!   `ProxyHeadersMiddleware`'s scheme.
//! - [`daemon`]: the daemon in this process (`daemon.py`'s `serve` and
//!   `_serve_locked`): the store, the lock, the pools, the watch, the
//!   optimizer, the server and the ordered stop.
//! - [`h11`]: a server connection as h11 under uvicorn reads it (units
//!   h11head and h11body): a sans-IO reader that answers the request with
//!   its `RawHead`, framing, keep-alive, `100-continue` and switch facts,
//!   its Content-Length body, `PAUSED` until the next cycle, or h11's
//!   refusal and the ERROR state after it, over h11's joint state machine
//!   of both roles, which the server's events also drive.
//! - [`h11_write`]: the send side of h11 (unit h11write): the response
//!   events' validation with `normalize_and_validate` over the app's
//!   headers, `set_comma_header`, `write_headers`, `write_any_response`,
//!   the Content-Length, chunked and HTTP/1.0 body writers, and the reason
//!   phrase uvicorn sends for a status.

#![forbid(unsafe_code)]

pub mod conn;
pub mod daemon;
pub mod h11;
pub mod h11_write;
pub mod hook_capture;
pub mod hooks;
pub mod http;
pub mod mcp;
