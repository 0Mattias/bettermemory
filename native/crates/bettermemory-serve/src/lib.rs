//! The daemon's HTTP app of bettermemory 9's native build: the axum shell
//! that carries the core's decisions on the wire.
//!
//! - [`http`]: the app (`daemon.py`'s `_wire_app` and `build_app` as the
//!   wire sees them): h11's refusals before any app runs, the Host and
//!   Origin check, the bearer check and the body cap in that order over
//!   `daemon_guards`, the router, `/health` and the shutdown route, with
//!   the hook routes and `/mcp` as services the caller supplies.
//! - [`h11`]: a server connection as h11 under uvicorn reads it (units
//!   h11head and h11body): a sans-IO reader that answers the request with
//!   its `RawHead`, framing, keep-alive, `100-continue` and switch facts,
//!   its Content-Length body, `PAUSED` until the next cycle, or h11's
//!   refusal and the ERROR state after it, over h11's joint state machine
//!   of both roles, which the server's events also drive.

#![forbid(unsafe_code)]

pub mod h11;
pub mod http;
