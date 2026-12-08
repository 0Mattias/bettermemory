//! The daemon's HTTP app of bettermemory 9's native build: the axum shell
//! that carries the core's decisions on the wire.
//!
//! - [`http`]: the app (`daemon.py`'s `_wire_app` and `build_app` as the
//!   wire sees them): h11's refusals before any app runs, the Host and
//!   Origin check, the bearer check and the body cap in that order over
//!   `daemon_guards`, the router, `/health` and the shutdown route, with
//!   the hook routes and `/mcp` as services the caller supplies.

#![forbid(unsafe_code)]

pub mod http;
