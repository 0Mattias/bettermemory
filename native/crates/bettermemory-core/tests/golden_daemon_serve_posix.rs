//! Every case of `daemon_serve_posix.jsonl` against `daemon_serve`:
//! `SO_REUSEADDR` on the listener and a TIME_WAIT port bound again (POSIX
//! sockets), the state file `_write_daemon_state` writes and the line it
//! logs, and `_stop_serving`'s order over scripted effects (rows whose
//! store paths are POSIX spellings).

#![cfg(unix)]

mod common;

use std::io::Read;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use bettermemory_core::daemon_proof::PROOF_STATE_KEY;
use bettermemory_core::daemon_serve::{bind, stop_serving, write_daemon_state, StdListen};
use common::daemon_serve::{state_row, stop_row};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "daemon_serve_posix.jsonl";

fn reuse_row() -> Value {
    let sock = bind(&mut StdListen, "127.0.0.1", 0).expect("bound");
    let flag = bettermemory_sys::reuse_address(&sock).expect("read");
    json!({"k": "reuse", "r": flag})
}

fn time_wait_row() -> Value {
    let first = bind(&mut StdListen, "127.0.0.1", 0).expect("bound");
    let addr = first.local_addr().expect("address");
    let mut client = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connected");
    let until = Instant::now() + Duration::from_secs(5);
    let conn = loop {
        match first.accept() {
            Ok((conn, _)) => break conn,
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            Err(e) => panic!("no client: {e}"),
        }
    };
    // This side closes first, so its end waits in TIME_WAIT on the port.
    drop(conn);
    let mut byte = [0u8; 1];
    let _ = client.read(&mut byte);
    drop(client);
    drop(first);
    let second = bind(&mut StdListen, "127.0.0.1", i64::from(addr.port())).expect("bound");
    let got = second.local_addr().expect("address").port();
    json!({"k": "time_wait", "r": if got == addr.port() { "requested" } else { "ephemeral" }})
}

#[test]
fn daemon_serve_posix_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["proof_state_key"], json!(PROOF_STATE_KEY));
    let rows = &lines[1..];
    assert!(!rows.is_empty());
    let mut ledger = Ledger::new("daemon_serve_posix_every_case", FILE);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || {
            let got = match row["k"].as_str().expect("k") {
                "reuse" => reuse_row(),
                "time_wait" => time_wait_row(),
                "state" => state_row(row, &mut |h, s, d, v| write_daemon_state(h, s, d, v)),
                "stop" => stop_row(row, &|s, store, log| stop_serving(s, store, log)),
                other => panic!("no kind {other}"),
            };
            assert_eq!(&got, row, "case {i}");
        });
    }
    common::assert_count(
        FILE,
        rows.len(),
        header["count"].as_u64().expect("count") as usize,
    );
    ledger.finish(rows.len());
}
