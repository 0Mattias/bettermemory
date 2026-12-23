//! The axum app against `daemon_http.jsonl` (ungated): every row whose
//! reply is the shell's (`/health`, the three guards, the router, the
//! shutdown route) is replayed in file order through one app, as the
//! generator sent them to one `build_app` through Starlette's TestClient
//! (Host `127.0.0.1:7397`, a JSON body with its Content-Length). The
//! `/mcp` rows are checked whole through an app whose `/mcp` is the real
//! service (`mcp::service`, unit mcp_http) over doubles of its arguments.
//! The rows of the hook routes are checked whole in `serve_hook_routes`;
//! here each still goes through the app, which must hand it to the
//! service its route names.

mod support;

#[path = "support/mcp_doubles.rs"]
mod doubles;

use std::sync::atomic::Ordering;

use axum::body::Body;
use bettermemory_serve::http::{PROMPT_PATH, SESSION_START_PATH, STOP_PATH};
use doubles::{mcp_app, ArgsDouble, MessageDouble, Parser};
use serde_json::Value;
use support::{assert_count, cps, harness, jsonl, send, FixedHealth, Got, PORT, TOKEN};

const FILE: &str = "daemon_http.jsonl";

/// Rows whose reply is the shell's own.
const SHELL_ROWS: &[&str] = &[
    "health.plain",
    "health.nonce",
    "health.malformed_nonce",
    "health.with_wrong_token",
    "no_token /api/v1/hook/session-start",
    "no_token /api/v1/hook/prompt",
    "no_token /api/v1/hook/stop",
    "no_token /api/v1/admin/shutdown",
    "wrong_token",
    "not_bearer",
    "body_over_cap",
    "wrong_method",
    "unknown_route",
    "mcp.no_token",
    "foreign_host",
    "shutdown",
];

/// Rows `/mcp`'s service answers (mcp_http), checked whole.
const MCP_ROWS: &[&str] = &["mcp.initialize", "mcp.initialized", "mcp.tools_list"];

/// Rows the hook routes answer, checked whole in `serve_hook_routes`. Here
/// only the shell's dispatch to the supplied service is checked.
const HOOK_ROWS: &[&str] = &[
    "malformed_body",
    "body_not_object",
    "session_start.no_session",
    "prompt.missing_fields",
    "stop.missing_fields",
];

/// The `/health` source of the generator's run, its placeholders kept.
fn health() -> FixedHealth {
    FixedHealth {
        orphans: Some(Vec::new()),
        store: cps("<scratch>/mem/store/memory.sqlite"),
        pid: 4242,
        version: cps("0.0.0+fixture"),
    }
}

/// `json.dumps(value)` as the generator encodes a request body: `, ` and
/// `: ` separators, ASCII only (the rows' bodies are ASCII).
fn dumps(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let items: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}: {}", Value::from(k.as_str()), dumps(v)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(dumps).collect();
            format!("[{}]", items.join(", "))
        }
        other => other.to_string(),
    }
}

/// The request as TestClient sent it: its headers after the Host, the
/// body and its length; `<mcp_session>` stays as written.
fn request_of(r: &Value) -> http::Request<Body> {
    let req = &r["request"];
    let body: Option<Vec<u8>> = if let Some(b) = req.get("body") {
        // The generator's key order is json.dumps of the dict it built;
        // the rows store it sorted, which a later unit's body would need
        // kept. The shell's rows never read the body's text.
        Some(dumps(b).into_bytes())
    } else {
        req.get("body_bytes").map(|b| {
            let text = b.as_str().unwrap();
            match text
                .strip_prefix('<')
                .and_then(|t| t.strip_suffix(" bytes>"))
            {
                Some(n) => vec![b' '; n.parse().unwrap()],
                None => text.as_bytes().to_vec(),
            }
        })
    };
    let mut target = req["path"].as_str().unwrap().to_owned();
    if let Some(query) = req.get("query").and_then(Value::as_object) {
        let pairs: Vec<String> = query
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_str().unwrap()))
            .collect();
        target = format!("{target}?{}", pairs.join("&"));
    }
    let sent = req["headers"].as_object().unwrap();
    let mut headers: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    if !sent.keys().any(|k| k.eq_ignore_ascii_case("host")) {
        headers.push((b"host".to_vec(), format!("127.0.0.1:{PORT}").into_bytes()));
    }
    for (k, v) in sent {
        headers.push((
            k.as_bytes().to_vec(),
            v.as_str().unwrap().as_bytes().to_vec(),
        ));
    }
    if let Some(body) = &body {
        headers.push((
            b"content-length".to_vec(),
            body.len().to_string().into_bytes(),
        ));
    }
    let body = body.map_or_else(Body::empty, Body::from);
    support::request(
        req["method"].as_str().unwrap(),
        target.as_bytes(),
        &headers,
        body,
    )
}

fn check_reply(r: &Value, got: &Got) {
    let want = &r["reply"];
    assert_eq!(
        u64::from(got.status),
        want["status"].as_u64().unwrap(),
        "{r}"
    );
    let content_type = got
        .headers
        .iter()
        .find(|(k, _)| k == "content-type")
        .map(|(_, v)| v.as_str());
    assert_eq!(
        content_type,
        want["headers"]["content-type"].as_str(),
        "{r}"
    );
    for absent in ["www-authenticate", "mcp-session-id"] {
        assert!(want["headers"].get(absent).is_none(), "{r}");
        assert!(got.headers.iter().all(|(k, _)| k != absent), "{r}");
    }
    if let Some(body) = want.get("body") {
        let mut body = body.clone();
        if body.get("pid").is_some() {
            body["pid"] = Value::from(4242);
        }
        let parsed: Value = serde_json::from_slice(&got.body).expect("a JSON body");
        assert_eq!(parsed, body, "{r}");
    } else {
        assert_eq!(
            String::from_utf8(got.body.clone()).unwrap(),
            want["text"],
            "{r}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn every_shell_row_of_daemon_http() {
    let lines = jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["fixture"], "daemon_http");
    assert_eq!(header["max_body_bytes"], 4 * 1024 * 1024);
    let read = header["read"].as_str().unwrap();
    assert!(read.contains(&format!("token '{TOKEN}'")), "{read}");
    // No port is passed: the Host check takes any port on a loopback name.
    let h = harness(None, Some(("127.0.0.1", PORT)), health());
    let mcp = mcp_app(
        None,
        Parser::default(),
        MessageDouble::default(),
        ArgsDouble::default(),
        health(),
    );
    let (mut checked, mut hooked, mut served) = (0usize, 0usize, 0usize);
    for r in &lines[1..] {
        let case = r["case"].as_str().unwrap();
        if MCP_ROWS.contains(&case) {
            check_reply(r, &send(&mcp, request_of(r)).await);
            served += 1;
            continue;
        }
        let got = send(&h.router, request_of(r)).await;
        if SHELL_ROWS.contains(&case) {
            check_reply(r, &got);
            if let Some(called) = r.get("shutdown_called") {
                assert_eq!(
                    h.shutdowns.load(Ordering::SeqCst) as u64,
                    called.as_u64().unwrap()
                );
            }
            checked += 1;
        } else if HOOK_ROWS.contains(&case) {
            // The stub of the route the row names answered it.
            let path = r["request"]["path"].as_str().unwrap();
            let routed = [SESSION_START_PATH, PROMPT_PATH, STOP_PATH]
                .into_iter()
                .find(|p| *p == path)
                .unwrap_or_else(|| panic!("{case} names no supplied route"));
            assert_eq!(got.status, 200, "{r}");
            let text = String::from_utf8(got.body).unwrap();
            assert!(
                text.starts_with(&format!("{routed} http.request ")),
                "{case}: {text}"
            );
            hooked += 1;
        } else {
            panic!("daemon_http.jsonl row {case} is neither the shell's nor the hook routes'");
        }
    }
    assert_eq!(hooked, HOOK_ROWS.len());
    assert_count(
        "serve_daemon_http::every_shell_row_of_daemon_http (mcp)",
        FILE,
        served,
        MCP_ROWS.len(),
    );
    assert_eq!(h.shutdowns.load(Ordering::SeqCst), 1);
    assert_count(
        "serve_daemon_http::every_shell_row_of_daemon_http",
        FILE,
        checked,
        SHELL_ROWS.len(),
    );
}
