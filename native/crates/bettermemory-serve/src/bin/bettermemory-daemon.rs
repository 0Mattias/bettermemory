//! `bettermemory-daemon [--port N]`: the daemon in this process, as
//! `bettermemory up --foreground [--port N]` runs it (`cli/daemon_cmd.py`
//! `_run_foreground`). The CLI binary lives in the core crate, which the
//! serve crate depends on, so `up --foreground` reaches this through its
//! own binary until the two are one. Declined on Windows, as the CLI's
//! other unported commands are.

use std::process::ExitCode;

const USAGE: &str = "usage: bettermemory-daemon [--port PORT]";

/// `--port` as argparse's `type=int` reads it, or None for the default.
fn port() -> Result<Option<i64>, String> {
    let given: Vec<String> = std::env::args().skip(1).collect();
    match given.as_slice() {
        [] => Ok(None),
        [flag, value] if flag == "--port" => value
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| format!("argument --port: invalid int value: '{value}'")),
        _ => Err(USAGE.to_owned()),
    }
}

#[cfg(unix)]
fn main() -> ExitCode {
    // Before any thread starts, so every thread inherits the mask and the
    // daemon's own thread takes the signal.
    if let Err(e) = bettermemory_sys::block_sigterm() {
        eprintln!("bettermemory: SIGTERM cannot be blocked: {e}");
        return ExitCode::FAILURE;
    }
    let port = match port() {
        Ok(port) => port,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    };
    let options = bettermemory_serve::daemon::Options {
        port,
        host: bettermemory_core::daemon_proof::HOST.to_owned(),
        version: bettermemory_core::daemon_loop::VERSION.to_owned(),
    };
    let code = bettermemory_serve::daemon::run(&options, |_| None);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

#[cfg(not(unix))]
fn main() -> ExitCode {
    let _ = port;
    eprintln!("bettermemory: the daemon is unavailable in this native build");
    ExitCode::from(2)
}
