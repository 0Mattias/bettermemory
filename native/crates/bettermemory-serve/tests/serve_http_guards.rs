//! The axum app against `daemon_guards.jsonl` and `daemon_framing.jsonl`
//! (both ungated): every row that is a whole request goes through the
//! app with `tower::ServiceExt::oneshot`, its body played as the row's
//! scripted receive channel; the request targets go through the http
//! crate's `Uri` and back; every head of `daemon_framing.jsonl` through
//! `h11_framing`.

mod support;

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use axum::body::Body;
use bettermemory_core::daemon_guards::{
    asgi_target, guard, health_reply, internal_error, shutdown_reply, Gate, Header, Health, Scope,
};
use bettermemory_serve::http::{h11_framing, h11_refusal, target_of, ROUTES};
use http::{Uri, Version};
use serde_json::{json, Value};
use support::{
    assert_count, cps, got_json, harness, jsonl, latin1, script, send, spelled, text_field,
    FixedHealth, Got, ScriptBody, PORT, TOKEN,
};

const GUARDS: &str = "daemon_guards.jsonl";
const FRAMING: &str = "daemon_framing.jsonl";

fn headers_of(h: &Value) -> Vec<Header> {
    h.as_array()
        .unwrap()
        .iter()
        .map(|p| (latin1(p[0].as_str().unwrap()), latin1(&spelled(&p[1]))))
        .collect()
}

/// The reply h11 sent, as the shell answers it: header names lowercased.
fn h11_json(r: &Value) -> Value {
    let headers: Vec<Value> = r["h"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| json!([p[0].as_str().unwrap().to_ascii_lowercase(), p[1]]))
        .collect();
    json!({"s": r["s"], "h": headers, "b": r["b"]})
}

/// What the shell answers for a request h11 refuses: h11's reply (the
/// server frames its body; h11 closes the connection after it).
fn refused_json() -> Value {
    let reply = h11_refusal();
    let headers: Vec<Value> = reply.headers.iter().map(|(k, v)| json!([k, v])).collect();
    json!({"s": reply.status, "h": headers, "b": String::from_utf8(reply.body).unwrap()})
}

#[test]
fn the_route_table_is_the_real_apps() {
    let header = &jsonl(GUARDS)[0];
    let table: Vec<Value> = ROUTES.iter().map(|r| json!([r.path, r.methods])).collect();
    assert_eq!(Value::from(table), header["routes"]);
    assert_eq!(header["token"], TOKEN);
    assert_eq!(header["port"], PORT);
}

#[test]
fn every_head_of_daemon_framing() {
    let lines = jsonl(FRAMING);
    assert_eq!(lines[0]["fixture"], "daemon_framing");
    let (mut checked, mut apps) = (0, 0);
    for r in &lines[1..] {
        if r["k"] == "app" {
            apps += 1;
            continue;
        }
        assert_eq!(r["k"], "fr");
        let version = match r["v"].as_str().unwrap() {
            "1.1" => Version::HTTP_11,
            "1.0" => Version::HTTP_10,
            other => panic!("no version {other}"),
        };
        match h11_framing(version, &headers_of(&r["h"])) {
            Ok(seen) => {
                assert!(r["r"].is_null(), "{r}");
                assert_eq!(seen, headers_of(&r["seen"]), "{r}");
            }
            Err(reply) => {
                let mut want = h11_json(&r["r"]);
                want["h"]
                    .as_array_mut()
                    .unwrap()
                    .sort_by_key(Value::to_string);
                let mut got = json!({
                    "s": reply.status,
                    "h": reply.headers.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
                    "b": String::from_utf8(reply.body).unwrap(),
                });
                got["h"]
                    .as_array_mut()
                    .unwrap()
                    .sort_by_key(Value::to_string);
                assert_eq!(got, want, "{r}");
            }
        }
        checked += 1;
    }
    assert_count(
        "serve_http_guards::every_head_of_daemon_framing",
        FRAMING,
        checked,
        lines[0]["count"].as_u64().unwrap() as usize - apps,
    );
}

/// Whether h11 takes each header list of the scripted requests, from
/// `daemon_framing.jsonl`.
fn framing_answers() -> HashMap<String, Value> {
    jsonl(FRAMING)[1..]
        .iter()
        .filter(|r| r["k"] == "fr" && r["v"] == "1.1")
        .map(|r| (r["h"].to_string(), r.clone()))
        .collect()
}

/// A `/health` source as a `hl` row gives it.
fn health_of(r: &Value) -> FixedHealth {
    FixedHealth {
        orphans: r["orphans"]
            .as_array()
            .map(|o| o.iter().map(|p| text_field(p, "p")).collect()),
        store: text_field(r, "store"),
        pid: r["pid"].as_u64().unwrap() as u32,
        version: cps(r["version"].as_str().unwrap()),
    }
}

fn health_bytes(health: &FixedHealth, query: &[u8]) -> Vec<u8> {
    let token = cps(TOKEN);
    let reply = health_reply(
        &Health {
            version: &health.version,
            store: &health.store,
            pid: health.pid,
            orphans: health.orphans.as_deref(),
            token: &token,
        },
        query,
    );
    reply.body
}

/// The requests of the file that are not this app's: rows over another
/// route table (`tb`) and scopes that are not HTTP, which no request
/// over hyper makes.
const NOT_THIS_APPS: usize = 22 + 6;

#[tokio::test(flavor = "current_thread")]
async fn every_request_of_daemon_guards() {
    let lines = jsonl(GUARDS);
    let framing = framing_answers();
    let (mut checked, mut other_apps, mut leaves) = (0usize, 0usize, 0usize);
    for r in &lines[1..] {
        match r["k"].as_str().unwrap() {
            "req" if r.get("st").is_some() => other_apps += 1,
            "tb" => other_apps += 1,
            "req" => {
                request_row(r, &framing).await;
                checked += 1;
            }
            "rt" => {
                routed_row(r).await;
                checked += 1;
            }
            "hl" => {
                health_row(r).await;
                checked += 1;
            }
            "tg" => {
                target_row(r);
                checked += 1;
            }
            "hp" | "nh" | "cl" | "nc" | "pf" | "qg" => leaves += 1,
            other => panic!("unknown row kind {other}"),
        }
    }
    assert_eq!(other_apps, NOT_THIS_APPS);
    let in_file = lines[0]["count"].as_u64().unwrap() as usize;
    assert_count(
        "serve_http_guards::every_request_of_daemon_guards",
        GUARDS,
        checked,
        in_file - other_apps - leaves,
    );
}

async fn request_row(r: &Value, framing: &HashMap<String, Value>) {
    let port = r["port"].as_u64().map(|p| p as u16);
    let health = FixedHealth::default();
    let h = harness(port, Some(("127.0.0.1", PORT)), health.clone());
    let (body, taken) = ScriptBody::new(script(&r["b"]));
    let method = r["m"].as_str().unwrap();
    let target = latin1(r["t"].as_str().unwrap());
    let request = support::request(method, &target, &headers_of(&r["h"]), Body::new(body));
    let got = send(&h.router, request).await;
    let taken = taken.load(Ordering::SeqCst) as u64;
    let framed = framing
        .get(&r["h"].to_string())
        .unwrap_or_else(|| panic!("no framing row for {r}"));
    if !framed["r"].is_null() {
        // h11 answers before the app: nothing read, nothing routed.
        assert_eq!(got_json(&got), refused_json(), "{r}");
        assert_eq!(taken, 0, "{r}");
        return;
    }
    let mut sent = headers_of(&r["h"]);
    sent.iter_mut().for_each(|(n, _)| n.make_ascii_lowercase());
    let seen = headers_of(&framed["seen"]);
    if seen != sent {
        // h11 takes the spaces off a value's ends: over the wire the app
        // sees `seen`, and the scripted row is not what the wire gives.
        let (path, _) = asgi_target(&target).unwrap();
        match guard(Scope::Http, &path, &seen, TOKEN, port) {
            Gate::Reply(reply) => assert_eq!(got.body, reply.body, "{r}"),
            _ => {
                assert_eq!(path, "/api/v1/admin/shutdown", "{r}");
                assert_eq!(got.body, shutdown_reply().body, "{r}");
                assert_eq!(h.shutdowns.load(Ordering::SeqCst), 1, "{r}");
            }
        }
        return;
    }
    let mut want = r["r"].clone();
    let text = want["b"].as_str().unwrap_or_default().to_owned();
    let query = target.splitn(2, |&b| b == b'?').nth(1).unwrap_or_default();
    if text.starts_with("/health ") {
        // The real endpoint, which reads no body, in place of the stub.
        assert_eq!(got.status, 200, "{r}");
        let body = if method == "HEAD" {
            Vec::new()
        } else {
            health_bytes(&health, query)
        };
        assert_eq!(got.body, body, "{r}");
        assert_eq!(taken, 0, "{r}");
        return;
    }
    if text.starts_with("/api/v1/admin/shutdown ") {
        let reply = shutdown_reply();
        assert_eq!(got.body, reply.body, "{r}");
        assert_eq!(h.shutdowns.load(Ordering::SeqCst), 1, "{r}");
    } else {
        if method == "HEAD" {
            want["b"] = json!("");
        }
        assert_eq!(got_json(&got), want, "{r}");
        assert_eq!(h.shutdowns.load(Ordering::SeqCst), 0, "{r}");
    }
    assert_eq!(taken, r["n"].as_u64().unwrap(), "{r}");
}

async fn routed_row(r: &Value) {
    let h = harness(Some(PORT), Some(("testserver", 80)), FixedHealth::default());
    let headers: Vec<Header> = vec![
        (b"host".to_vec(), format!("127.0.0.1:{PORT}").into_bytes()),
        (
            b"authorization".to_vec(),
            format!("Bearer {TOKEN}").into_bytes(),
        ),
    ];
    let method = r["m"].as_str().unwrap();
    let target = latin1(r["t"].as_str().unwrap());
    let request = support::request(method, &target, &headers, Body::empty());
    let got = send(&h.router, request).await;
    let want = &r["r"];
    assert_eq!(u64::from(got.status), want["s"].as_u64().unwrap(), "{r}");
    for name in ["allow", "location", "content-type"] {
        let value = got.headers.iter().find(|(k, _)| k == name).map(|(_, v)| {
            let mut parts: Vec<&str> = v.split(", ").collect();
            parts.sort_unstable();
            parts.join(", ")
        });
        assert_eq!(
            value.as_deref(),
            want.get(name).and_then(Value::as_str),
            "{name} of {r}"
        );
    }
    if let Some(keys) = want.get("keys") {
        if method == "GET" {
            let body: Value = serde_json::from_slice(&got.body).unwrap();
            let got_keys: Vec<&String> = body.as_object().unwrap().keys().collect();
            let mut want_keys: Vec<&str> = keys
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_str().unwrap())
                .collect();
            let mut got_keys: Vec<&str> = got_keys.iter().map(|k| k.as_str()).collect();
            got_keys.sort_unstable();
            want_keys.sort_unstable();
            assert_eq!(got_keys, want_keys, "{r}");
        } else {
            assert!(got.body.is_empty(), "{r}");
        }
    } else {
        assert_eq!(String::from_utf8(got.body).unwrap(), want["b"], "{r}");
    }
    let shutdowns = h.shutdowns.load(Ordering::SeqCst);
    assert_eq!(shutdowns == 1, want.get("shutdown").is_some(), "{r}");
}

async fn health_row(r: &Value) {
    let h = harness(None, None, health_of(r));
    let q = r["q"].as_str().unwrap();
    let target = if q.is_empty() {
        b"/health".to_vec()
    } else {
        latin1(&format!("/health?{q}"))
    };
    let headers: Vec<Header> = vec![(b"host".to_vec(), b"127.0.0.1".to_vec())];
    let request = support::request("GET", &target, &headers, Body::empty());
    let got = send(&h.router, request).await;
    if r["r"].get("raises").is_some() {
        let internal = internal_error();
        assert_eq!(got.body, internal.body, "{r}");
        assert_eq!(got_json(&got), r["r"]["reply"], "{r}");
    } else {
        assert_eq!(got_json(&got), r["r"], "{r}");
    }
}

/// A request target as a `RawHead` carries it, decoded: the path and
/// query uvicorn puts in the scope, or a refusal where h11 refuses the
/// target. Without a `RawHead` the target goes through the http crate's
/// `Uri` (as hyper reads the request line) and back: a target the http
/// crate cannot hold never reaches the app, and the one target with a
/// fragment loses it, which is not the wire's head (`native/README.md`).
fn target_row(r: &Value) {
    let t = latin1(r["t"].as_str().unwrap());
    let raw = asgi_target(&t)
        .map(|(p, q)| json!({"p": p, "q": String::from_utf8(q).unwrap()}))
        .unwrap_or(Value::Null);
    assert_eq!(raw, r["r"], "{r}");
    let decoded = Uri::try_from(t.as_slice())
        .ok()
        .and_then(|uri| asgi_target(target_of(&uri).as_bytes()))
        .map(|(p, q)| json!({"p": p, "q": String::from_utf8(q).unwrap()}))
        .unwrap_or(Value::Null);
    match transport(&t) {
        Some(through_hyper) => assert_eq!(decoded, through_hyper, "the transport's answer to {r}"),
        None => assert_eq!(decoded, r["r"], "{r}"),
    }
}

/// The targets the http crate reads otherwise than h11, with what an app
/// without a `RawHead` sees: a target that is a query alone, which the
/// http crate does not hold, and a fragment, which it drops.
fn transport(target: &[u8]) -> Option<Value> {
    match target {
        b"?x" => Some(Value::Null),
        b"/health#frag" => Some(json!({"p": "/health", "q": ""})),
        _ => None,
    }
}

/// What the shell answers for an `app` row's request, in the row's form:
/// status, the `content-type`, `location` and `allow` headers where
/// present (`allow` sorted), and the body.
fn app_json(got: &Got) -> Value {
    let mut reply = json!({"s": got.status, "b": String::from_utf8(got.body.clone()).unwrap()});
    for name in ["content-type", "location", "allow"] {
        if let Some((_, v)) = got.headers.iter().find(|(k, _)| k == name) {
            let mut parts: Vec<&str> = v.split(", ").collect();
            if name == "allow" {
                parts.sort_unstable();
            }
            reply[name] = json!(parts.join(", "));
        }
    }
    reply
}

/// Every whole request of `daemon_framing.jsonl` (`app`: through
/// uvicorn's `H11Protocol` and the reference's middlewares) through the
/// app with the head h11 received as its `RawHead`: the same reply. The
/// stub at the shutdown route is the shell's own route here, which
/// answers `{"status":"stopping"}` and calls shutdown once.
#[tokio::test(flavor = "current_thread")]
async fn every_app_row_of_daemon_framing() {
    let lines = jsonl(FRAMING);
    let mut checked = 0;
    for r in &lines[1..] {
        if r["k"] != "app" {
            continue;
        }
        let h = harness(
            Some(PORT),
            Some(("127.0.0.1", PORT)),
            FixedHealth::default(),
        );
        let version = match r["v"].as_str().unwrap() {
            "1.1" => Version::HTTP_11,
            "1.0" => Version::HTTP_10,
            other => panic!("no version {other}"),
        };
        let body = latin1(r["body"].as_str().unwrap());
        let request = support::request_as(
            r["m"].as_str().unwrap(),
            version,
            &latin1(r["t"].as_str().unwrap()),
            &headers_of(&r["h"]),
            Body::from(body),
        );
        let got = send(&h.router, request).await;
        let want = &r["r"];
        let shutdown = want["b"]
            .as_str()
            .unwrap()
            .starts_with("/api/v1/admin/shutdown ");
        if shutdown {
            let reply = shutdown_reply();
            assert_eq!((got.status, &got.body), (200, &reply.body), "{r}");
        } else {
            assert_eq!(app_json(&got), *want, "{r}");
        }
        assert_eq!(
            h.shutdowns.load(Ordering::SeqCst),
            usize::from(shutdown),
            "{r}"
        );
        checked += 1;
    }
    let in_file = lines[1..].iter().filter(|r| r["k"] == "app").count();
    assert!(in_file >= 40, "the app rows of {FRAMING}");
    assert_count(
        "serve_http_guards::every_app_row_of_daemon_framing",
        FRAMING,
        checked,
        in_file,
    );
}
