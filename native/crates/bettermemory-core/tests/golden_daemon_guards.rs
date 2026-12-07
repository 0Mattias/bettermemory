//! Every case of `daemon_guards.jsonl` (not gated) against `daemon_guards`
//! and `daemon_proof`: uvicorn's target decoding, `_host_port`, the Host
//! and Origin names, `int` of a Content-Length, the nonce and the proof,
//! scripted ASGI requests through the three checks and the router in
//! `_wire_app`'s order, the real app's routing answers and the `/health`
//! endpoint. The spelling is the generator's
//! (`tests/contract/gen_daemon_guards.py`).

mod common;

use bettermemory_core::daemon_guards::{
    asgi_target, capped, guard, health_reply, host_port, int_of_bytes, internal_error, named_here,
    origin_named_here, plain, query_get, route, shutdown_reply, too_large, BodyCount, Gate, Header,
    Health, Origin, Reply, Route, Routed, Scope, MAX_BODY_BYTES,
};
use bettermemory_core::daemon_proof::{health_proof, valid_nonce};
use bettermemory_core::pyvalue::PyStr;
use serde_json::{json, Value};

const FILE: &str = "daemon_guards.jsonl";
const PORT: u16 = 7397;

/// A text the generator spelled whole or as `[unit, count]` pieces.
fn spelled(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(pieces) => pieces
            .iter()
            .map(|p| {
                p[0].as_str()
                    .unwrap()
                    .repeat(p[1].as_u64().unwrap() as usize)
            })
            .collect(),
        other => panic!("no spelling {other}"),
    }
}

/// A latin-1 decoded text back to its bytes.
fn bytes(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).expect("a latin-1 character"))
        .collect()
}

fn headers(r: &Value) -> Vec<Header> {
    r["h"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                bytes(h[0].as_str().unwrap()).to_ascii_lowercase(),
                bytes(&spelled(&h[1])),
            )
        })
        .collect()
}

fn port_of(r: &Value) -> Option<u16> {
    r["port"].as_u64().map(|p| p as u16)
}

/// A reply as the generator records it, the Allow value sorted.
fn reply_json(reply: &Reply) -> Value {
    let headers: Vec<Value> = reply
        .headers
        .iter()
        .map(|(k, v)| {
            let v = if *k == "allow" {
                let mut parts: Vec<&str> = v.split(", ").collect();
                parts.sort();
                parts.join(", ")
            } else {
                v.clone()
            };
            json!([k, v])
        })
        .collect();
    json!({"s": reply.status, "h": headers, "b": String::from_utf8(reply.body.clone()).unwrap()})
}

/// A receive channel over a row's script, counting what was taken.
struct Script<'a> {
    steps: &'a [Value],
    taken: usize,
}

enum Msg {
    Chunk(u64, bool),
    Disconnect,
}

impl Script<'_> {
    fn next(&mut self) -> Msg {
        let Some(step) = self.steps.get(self.taken) else {
            return Msg::Disconnect;
        };
        self.taken += 1;
        match step {
            Value::String(_) => Msg::Disconnect,
            step => Msg::Chunk(step[0].as_u64().unwrap(), step[1].as_bool().unwrap()),
        }
    }
}

fn seen(path: &str, msg: Msg) -> String {
    match msg {
        Msg::Chunk(n, more) => format!("{path} http.request {n} {}", u8::from(more)),
        Msg::Disconnect => format!("{path} http.disconnect 0 0"),
    }
}

/// A route table as the generator writes it (the header's `routes`, or a
/// `tb` row's).
fn table(header: &Value) -> Vec<(String, Option<Vec<String>>)> {
    header["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let methods = r[1]
                .as_array()
                .map(|m| m.iter().map(|x| x.as_str().unwrap().to_owned()).collect());
            (r[0].as_str().unwrap().to_owned(), methods)
        })
        .collect()
}

/// The owned table as routes.
fn with_routes<T>(owned: &[(String, Option<Vec<String>>)], f: impl FnOnce(&[Route]) -> T) -> T {
    let methods: Vec<Option<Vec<&str>>> = owned
        .iter()
        .map(|(_, m)| m.as_ref().map(|m| m.iter().map(String::as_str).collect()))
        .collect();
    let routes: Vec<Route> = owned
        .iter()
        .zip(&methods)
        .map(|((path, _), m)| Route {
            path,
            methods: m.as_deref(),
        })
        .collect();
    f(&routes)
}

/// One request through the checks, the body cap and the router, as the
/// stub app of the generator answers: the reply (or close, or null), the
/// messages taken and whether a non-HTTP scope reached the app. The
/// socket's address is the row's `server`, else the daemon's.
fn request(r: &Value, routes: &[Route], token: &str) -> (Value, usize, bool) {
    let scope = match r["st"].as_str().unwrap_or("http") {
        "http" => Scope::Http,
        "websocket" => Scope::Websocket,
        "lifespan" => Scope::Lifespan,
        _ => Scope::Other,
    };
    let (path, query) = asgi_target(&bytes(r["t"].as_str().unwrap())).expect("a target h11 takes");
    let headers = headers(r);
    let mut script = Script {
        steps: r["b"].as_array().unwrap(),
        taken: 0,
    };
    match guard(scope, &path, &headers, token, port_of(r)) {
        Gate::Reply(reply) => return (reply_json(&reply), script.taken, false),
        Gate::Close(code) => return (json!({"close": code, "reason": ""}), 0, false),
        Gate::Drop => return (Value::Null, 0, false),
        Gate::Pass if scope != Scope::Http => return (Value::Null, 0, true),
        Gate::Pass => {}
    }
    let mut replay: Vec<Msg> = Vec::new();
    if capped(scope, &path) {
        let (mut count, mut received, mut complete, mut trailing) =
            (BodyCount::default(), false, false, false);
        loop {
            match script.next() {
                Msg::Disconnect => {
                    trailing = true;
                    break;
                }
                Msg::Chunk(n, more) => {
                    received = true;
                    if !count.take(n, MAX_BODY_BYTES) {
                        return (reply_json(&too_large()), script.taken, false);
                    }
                    if !more {
                        complete = true;
                        break;
                    }
                }
            }
        }
        if received {
            replay.push(Msg::Chunk(count.read, !complete));
        }
        if trailing {
            replay.push(Msg::Disconnect);
        }
    }
    let host = headers
        .iter()
        .find(|(n, _)| n == b"host")
        .map(|(_, v)| v.as_slice());
    let server = match r.get("server") {
        Some(s) => (s[0].as_str().unwrap(), s[1].as_u64().unwrap() as u16),
        None => ("127.0.0.1", PORT),
    };
    let origin = Origin {
        scheme: "http",
        host,
        server: Some(server),
        query: &query,
    };
    let method = r["m"].as_str().unwrap();
    let reply = match route(routes, method, &path, &origin) {
        Routed::Reply(reply) => reply,
        Routed::Endpoint(i) => {
            let msg = if replay.is_empty() {
                script.next()
            } else {
                replay.remove(0)
            };
            plain(200, &seen(routes[i].path, msg), None)
        }
    };
    (reply_json(&reply), script.taken, false)
}

fn health_of(r: &Value, token: &[u32]) -> Reply {
    let version: PyStr = r["version"]
        .as_str()
        .unwrap()
        .chars()
        .map(u32::from)
        .collect();
    let store = common::text_field(r, "store");
    let orphans: Option<Vec<PyStr>> = r["orphans"]
        .as_array()
        .map(|o| o.iter().map(|p| common::text_field(p, "p")).collect());
    let health = Health {
        version: &version,
        store: &store,
        pid: r["pid"].as_u64().unwrap() as u32,
        orphans: orphans.as_deref(),
        token,
    };
    health_reply(&health, &bytes(r["q"].as_str().unwrap()))
}

#[test]
fn every_case_of_daemon_guards() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["fixture"], "daemon_guards");
    assert_eq!(header["port"], PORT);
    assert_eq!(header["max_body_bytes"], MAX_BODY_BYTES);
    let token = header["token"].as_str().unwrap();
    let token_cps: PyStr = token.chars().map(u32::from).collect();
    let owned = table(header);
    with_routes(&owned, |routes| {
        every_row(&lines, routes, token, &token_cps);
    });
}

fn every_row(lines: &[Value], routes: &[Route], token: &str, token_cps: &[u32]) {
    let header = &lines[0];
    let mut checked = 0;
    for r in &lines[1..] {
        match r["k"].as_str().unwrap() {
            "tg" => {
                let got = asgi_target(&bytes(r["t"].as_str().unwrap()))
                    .map(|(p, q)| json!({"p": p, "q": String::from_utf8(q).unwrap()}));
                assert_eq!(got.unwrap_or(Value::Null), r["r"], "{r}");
            }
            "hp" => {
                let got = host_port(r["t"].as_str().unwrap()).map(|(h, p)| json!([h, p]));
                assert_eq!(got.unwrap_or(Value::Null), r["r"], "{r}");
            }
            "nh" => {
                let t = r["t"].as_str().unwrap();
                assert_eq!(named_here(t, port_of(r)), r["h"], "{r}");
                assert_eq!(origin_named_here(t, port_of(r)), r["o"], "{r}");
            }
            "cl" => {
                let got = int_of_bytes(&bytes(&spelled(&r["v"])));
                let want = (!r["r"].is_null()).then(|| spelled(&r["r"]));
                assert_eq!(got, want, "{r}");
            }
            "nc" => assert_eq!(valid_nonce(r["v"].as_str()), r["r"], "{r}"),
            "pf" => {
                let got = health_proof(
                    &common::text_field(r, "token"),
                    r["nonce"].as_str().unwrap(),
                );
                assert_eq!(got.map_or(Value::Null, Value::from), r["r"], "{r}");
            }
            "qg" => {
                let got = query_get(
                    &bytes(r["q"].as_str().unwrap()),
                    r["name"].as_str().unwrap(),
                );
                assert_eq!(got.map_or(Value::Null, Value::from), r["r"], "{r}");
            }
            "tb" => {
                let (got, taken, _) = with_routes(&table(r), |own| request(r, own, token));
                assert_eq!(got, r["r"], "{r}");
                assert_eq!(taken as u64, r["n"].as_u64().unwrap(), "{r}");
            }
            "req" => {
                let (got, taken, reached) = request(r, routes, token);
                assert_eq!(got, r["r"], "{r}");
                assert_eq!(taken as u64, r["n"].as_u64().unwrap(), "{r}");
                if let Some(want) = r.get("reached") {
                    assert_eq!(reached, want.as_bool().unwrap(), "{r}");
                }
            }
            "rt" => {
                let headers: Vec<Header> = vec![
                    (b"host".to_vec(), format!("127.0.0.1:{PORT}").into_bytes()),
                    (
                        b"authorization".to_vec(),
                        format!("Bearer {token}").into_bytes(),
                    ),
                ];
                let path = r["p"].as_str().unwrap();
                let query = bytes(r["q"].as_str().unwrap());
                assert_eq!(
                    guard(Scope::Http, path, &headers, token, Some(PORT)),
                    Gate::Pass,
                    "{r}"
                );
                let origin = Origin {
                    scheme: "http",
                    host: Some(&headers[0].1),
                    server: Some(("testserver", 80)),
                    query: &query,
                };
                let method = r["m"].as_str().unwrap();
                let want = &r["r"];
                let (reply, shutdown) = match route(routes, method, path, &origin) {
                    Routed::Reply(reply) => (reply, false),
                    Routed::Endpoint(i) if routes[i].path == "/health" => {
                        let orphans: Vec<PyStr> = Vec::new();
                        let health = Health {
                            version: &[],
                            store: &[],
                            pid: 1,
                            orphans: Some(&orphans),
                            token: token_cps,
                        };
                        (health_reply(&health, &query), false)
                    }
                    Routed::Endpoint(i) if routes[i].path == "/api/v1/admin/shutdown" => {
                        (shutdown_reply(), true)
                    }
                    Routed::Endpoint(i) => panic!("no endpoint {} in rt rows", routes[i].path),
                };
                assert_eq!(u64::from(reply.status), want["s"].as_u64().unwrap(), "{r}");
                for name in ["allow", "location", "content-type"] {
                    let got = reply
                        .headers
                        .iter()
                        .find(|(k, _)| *k == name)
                        .map(|(_, v)| v.clone());
                    assert_eq!(
                        got.as_deref(),
                        want.get(name).and_then(Value::as_str),
                        "{name} of {r}"
                    );
                }
                if let Some(keys) = want.get("keys") {
                    let body: Value = serde_json::from_slice(&reply.body).unwrap();
                    // The key order is pinned by the hl rows' bytes; here the
                    // set, since the real reply's values are the run's.
                    let mut got: Vec<&String> = body.as_object().unwrap().keys().collect();
                    let mut want_keys: Vec<&str> = keys
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|k| k.as_str().unwrap())
                        .collect();
                    got.sort();
                    want_keys.sort();
                    if method == "GET" {
                        assert_eq!(got, want_keys, "{r}");
                    }
                } else {
                    assert_eq!(
                        String::from_utf8(reply.body.clone()).unwrap(),
                        want["b"],
                        "{r}"
                    );
                }
                assert_eq!(shutdown, want.get("shutdown").is_some(), "{r}");
            }
            "hl" => {
                let got = health_of(r, token_cps);
                if r["r"].get("raises").is_some() {
                    // What ServerErrorMiddleware sent, byte for byte.
                    assert_eq!(got, internal_error(), "{r}");
                    assert_eq!(reply_json(&got), r["r"]["reply"], "{r}");
                } else {
                    assert_eq!(reply_json(&got), r["r"], "{r}");
                }
            }
            other => panic!("unknown row kind {other}"),
        }
        checked += 1;
    }
    let in_file = header["count"].as_u64().unwrap() as usize;
    assert_eq!(in_file, lines.len() - 1);
    common::assert_count(FILE, checked, in_file);
}
