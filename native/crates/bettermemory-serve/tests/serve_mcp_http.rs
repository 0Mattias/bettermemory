//! Every row of `mcp_http.jsonl` through the app with the real `/mcp`
//! service (`mcp::service` over doubles of its arguments), each request's
//! head as a `RawHead` at `/mcp`, the daemon bound to port 7397 as the
//! generator's `build_app` was. h11 sits in front on the wire, so a row
//! whose head h11 refuses (two Host headers, a Content-Length that is not
//! plain digits or two that differ) answers h11's 400 (status, headers
//! and body), and a row whose header values h11 trims (spaces at a
//! value's ends) is named in `TRIMMED` with the status the trimmed head
//! gets, and answers what the app answers a request sent with the
//! trimmed head. A HEAD row answers its recorded status and headers with
//! no body, as uvicorn sends none. Every other row answers the reply the
//! row records, status, headers in order and body; a row of another unit
//! is declined with this build's 501.

mod support;

#[path = "support/mcp_doubles.rs"]
mod doubles;

use axum::body::Body;
use bettermemory_core::daemon_guards::Header;
use bettermemory_core::unicode::cps;
use bettermemory_serve::http::{h11_headers, h11_refusal};
use doubles::{mcp_app, ArgsDouble, MessageDouble, Parser};
use serde_json::Value;
use support::{
    assert_count, jsonl, latin1, request, script, send, spelled, FixedHealth, ScriptBody, PORT,
};

const FILE: &str = "mcp_http.jsonl";

/// Rows whose header values h11 trims before the app sees them, with the
/// status the trimmed head is answered: the declared length still past
/// the cap; `2025-06-18` a handshake era, so a stateless ping; the
/// Content-Type and the Accept read whole.
const TRIMMED: &[(&str, u16)] = &[
    ("cap.declared_spaces", 413),
    ("era.spaced", 200),
    ("ct.leading_space", 200),
    ("accept.upper", 200),
];

fn headers_of(row: &Value) -> Vec<Header> {
    row["h"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                latin1(p[0].as_str().unwrap()),
                latin1(p[1].as_str().unwrap()),
            )
        })
        .collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn body_of(row: &Value) -> Body {
    if let Some(b) = row.get("b") {
        return Body::from(latin1(&spelled(b)));
    }
    if let Some(hex) = row.get("b_hex") {
        return Body::from(unhex(hex.as_str().unwrap()));
    }
    match row.get("chunks") {
        Some(chunks) => Body::new(ScriptBody::new(script(chunks)).0),
        None => Body::empty(),
    }
}

/// The recorded reply's body, spelled as text or as hex.
fn reply_text(row: &Value) -> Option<String> {
    let r = &row["r"];
    match (r.get("b"), r.get("b_hex")) {
        (Some(b), _) => Some(b.as_str().unwrap().to_owned()),
        (None, Some(hex)) => Some(String::from_utf8(unhex(hex.as_str().unwrap())).unwrap()),
        (None, None) => None,
    }
}

fn recorded_after(row: &Value, prefix: &str) -> Vec<u32> {
    let body: Value = serde_json::from_str(&reply_text(row).unwrap()).unwrap();
    cps(body["error"]["message"]
        .as_str()
        .unwrap()
        .strip_prefix(prefix)
        .unwrap())
}

fn app_for(row: &Value) -> axum::Router {
    let parser = Parser {
        refused: row.get("x_parse").map(|t| cps(t.as_str().unwrap())),
    };
    let messages = MessageDouble {
        refused: row
            .get("x_valid")
            .map(|_| Some(recorded_after(row, "Validation error: "))),
    };
    let mut args = ArgsDouble::default();
    if row.get("owner").and_then(Value::as_str) == Some("mcp_args") {
        let body: Value = serde_json::from_str(&reply_text(row).unwrap()).unwrap();
        let text = body["result"]["content"][0]["text"].as_str().unwrap();
        args.refusal = cps(text.split_once(": ").unwrap().1);
    }
    mcp_app(Some(PORT), parser, messages, args, FixedHealth::default())
}

fn want(row: &Value) -> Value {
    let r = &row["r"];
    serde_json::json!({"s": r["s"], "h": r["h"], "b": reply_text(row)})
}

#[tokio::test(flavor = "current_thread")]
async fn every_row_of_mcp_http_through_the_app() {
    let lines = jsonl(FILE);
    assert_eq!(lines[0]["port"], PORT);
    let (mut checked, mut refused, mut trimmed) = (0usize, 0usize, Vec::new());
    for row in &lines[1..] {
        let case = row["case"].as_str().unwrap();
        let headers = headers_of(row);
        let method = row["m"].as_str().unwrap();
        let got = send(
            &app_for(row),
            request(method, b"/mcp", &headers, body_of(row)),
        )
        .await;
        let got_json = serde_json::json!({
            "s": got.status,
            "h": got.headers.iter().map(|(k, v)| serde_json::json!([k, v])).collect::<Vec<_>>(),
            "b": String::from_utf8(got.body.clone()).unwrap(),
        });
        match h11_headers(true, &headers) {
            Err(_) => {
                let h11 = h11_refusal();
                let h11_headers: Vec<(String, String)> = h11
                    .headers
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), v.clone()))
                    .collect();
                assert_eq!(got.status, h11.status, "{case}");
                assert_eq!(got.headers, h11_headers, "{case}");
                assert_eq!(got.body, h11.body, "{case}");
                refused += 1;
            }
            Ok(seen) if seen != lowercased(&headers) => {
                let status = TRIMMED.iter().find(|(c, _)| *c == case).map(|(_, s)| *s);
                assert_eq!(Some(got.status), status, "{case}: h11 changes its head");
                let again =
                    send(&app_for(row), request(method, b"/mcp", &seen, body_of(row))).await;
                assert_eq!(
                    (got.status, &got.headers, &got.body),
                    (again.status, &again.headers, &again.body),
                    "{case}: the trimmed head"
                );
                trimmed.push(case);
            }
            Ok(_) => match row.get("owner").and_then(Value::as_str) {
                Some("mcp_rest" | "mcp_modern" | "mcp_http_sse") => {
                    assert_eq!(got.status, 501, "{case}: {got_json}");
                }
                _ => {
                    let mut want = want(row);
                    if method == "HEAD" {
                        want["b"] = serde_json::json!("");
                    }
                    assert_eq!(got_json, want, "{case}");
                }
            },
        }
        checked += 1;
    }
    let names: Vec<&str> = TRIMMED.iter().map(|(c, _)| *c).collect();
    assert_eq!(trimmed, names, "the trimmed rows");
    assert!(refused > 0);
    assert_count(
        "serve_mcp_http::every_row_of_mcp_http_through_the_app",
        FILE,
        checked,
        lines.len() - 1,
    );
}

fn lowercased(headers: &[Header]) -> Vec<Header> {
    headers
        .iter()
        .map(|(n, v)| (n.to_ascii_lowercase(), v.clone()))
        .collect()
}
