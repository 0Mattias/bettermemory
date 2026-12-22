//! Every case of `daemon_serve.jsonl` against `daemon_serve`: `bind` over
//! the machine's loopback sockets (`StdListen`), with the reference's
//! `_listen_socket` calls, and `_uvicorn_config`'s settings, the same on
//! every platform.

mod common;

use bettermemory_core::daemon_proof::HOST;
use bettermemory_core::daemon_serve::{
    listen_socket, uvicorn_config, StdListen, FORWARDED_ALLOW_IPS, GRACEFUL_SHUTDOWN_SECONDS,
    H11_MAX_INCOMPLETE_EVENT_SIZE,
};
use common::daemon_serve::{bind_row, reference_binder};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "daemon_serve.jsonl";

fn uvicorn_row(row: &Value) -> Value {
    let win32 = row["platform"] == "win32";
    let port = row["r"]["port"].as_u64().expect("port") as u16;
    let c = uvicorn_config(win32, HOST, port, row["forwarded_env"].as_str());
    json!({
        "k": "uvicorn",
        "platform": row["platform"],
        "forwarded_env": row["forwarded_env"],
        "h11_default_max_incomplete_event_size": H11_MAX_INCOMPLETE_EVENT_SIZE,
        "r": {
            "host": c.host,
            "port": c.port,
            "loop": c.event_loop,
            "http": c.http,
            "ws": c.ws,
            "lifespan": c.lifespan,
            "log_level": c.log_level,
            "access_log": c.access_log,
            "interface": c.interface,
            "proxy_headers": c.proxy_headers,
            "forwarded_allow_ips": c.forwarded_allow_ips,
            "server_header": c.server_header,
            "date_header": c.date_header,
            "root_path": c.root_path,
            "limit_concurrency": c.limit_concurrency,
            "limit_max_requests": c.limit_max_requests,
            "backlog": c.backlog,
            "timeout_keep_alive": c.timeout_keep_alive,
            "timeout_notify": c.timeout_notify,
            "timeout_graceful_shutdown": c.timeout_graceful_shutdown,
            "h11_max_incomplete_event_size": c.h11_max_incomplete_event_size,
            "headers": [],
            "workers": c.workers,
        },
    })
}

#[test]
fn daemon_serve_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["host"], json!(HOST));
    assert_eq!(
        header["graceful_shutdown_seconds"],
        json!(GRACEFUL_SHUTDOWN_SECONDS)
    );
    let rows = &lines[1..];
    assert!(!rows.is_empty());
    let mut ledger = Ledger::new("daemon_serve_every_case", FILE);
    let mut defaulted = false;
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || {
            let got = match row["k"].as_str().expect("k") {
                "bind" => bind_row(row, &reference_binder, &mut |h, p| {
                    listen_socket(&mut StdListen, h, p)
                }),
                "uvicorn" => uvicorn_row(row),
                other => panic!("no kind {other}"),
            };
            assert_eq!(&got, row, "case {i}");
        });
        if row["k"] == "uvicorn" && row["forwarded_env"].is_null() {
            defaulted = true;
            assert_eq!(row["r"]["forwarded_allow_ips"], json!(FORWARDED_ALLOW_IPS));
        }
    }
    assert!(defaulted, "a row with FORWARDED_ALLOW_IPS unset");
    common::assert_count(
        FILE,
        rows.len(),
        header["count"].as_u64().expect("count") as usize,
    );
    ledger.finish(rows.len());
}
