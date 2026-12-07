//! Plausible wrong implementations of the daemon's checks, each shown to
//! answer otherwise than the reference on at least one row of
//! `daemon_guards.jsonl` (and the port to answer as the reference on
//! every row the mutants are run over): a check that reads the raw path
//! where the reference reads the decoded one, the three checks in another
//! order, a cap off by one at either boundary or counted per chunk, the
//! token read off the last Authorization header, the Host read off the
//! first Host header only, a Content-Length that cannot be read ending the
//! check, a route matched without Python's `$` before a final newline,
//! the first nonce winning, a proof over a token encoded lossily, a body
//! cap that skips the scope type.

mod common;

use bettermemory_core::daemon_guards::{
    asgi_target, bearer, capped, declared, health_reply, int_of_bytes, latin1, local_host,
    named_here, plain, route, too_large, BodyCount, Gate, Header, Health, Origin, Reply, Route,
    Routed, Scope, MAX_BODY_BYTES,
};
use bettermemory_core::daemon_proof::health_proof;
use bettermemory_core::pyvalue::PyStr;
use serde_json::{json, Value};

const FILE: &str = "daemon_guards.jsonl";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum M {
    Port,
    BearerRaw,
    CapRaw,
    RouteRaw,
    BearerFirst,
    CapBeforeBearer,
    CapAtMax,
    DeclaredAtMax,
    CapPerChunk,
    BearerLast,
    HostFirstOnly,
    LengthStops,
    NoNewline,
}

fn spelled(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(p) => p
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

fn bytes(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap())
        .collect()
}

fn reply_json(reply: &Reply) -> Value {
    let headers: Vec<Value> = reply
        .headers
        .iter()
        .map(|(k, v)| {
            let mut parts: Vec<&str> = v.split(", ").collect();
            if *k == "allow" {
                parts.sort();
            }
            json!([k, parts.join(", ")])
        })
        .collect();
    json!({"s": reply.status, "h": headers, "b": String::from_utf8(reply.body.clone()).unwrap()})
}

fn values<'h>(headers: &'h [Header], name: &'h [u8]) -> impl Iterator<Item = &'h [u8]> {
    headers
        .iter()
        .filter(move |(n, _)| n == name)
        .map(|(_, v)| v.as_slice())
}

struct Script<'a> {
    steps: &'a [Value],
    taken: u64,
}

impl Script<'_> {
    /// The next message: a chunk's length and `more_body`, or `None` for
    /// a disconnect (also what an exhausted script gives).
    fn next(&mut self) -> Option<(u64, bool)> {
        let step = self.steps.get(self.taken as usize)?;
        self.taken += 1;
        (!step.is_string()).then(|| (step[0].as_u64().unwrap(), step[1].as_bool().unwrap()))
    }
}

/// The answer and the messages taken for a `req` row of HTTP scope, the
/// port's pieces put together as `mutant` says.
fn run(r: &Value, routes: &[Route], token: &str, m: M) -> (Value, u64) {
    let target = bytes(r["t"].as_str().unwrap());
    let (decoded, query) = asgi_target(&target).unwrap();
    let raw = latin1(target.split(|&b| b == b'?').next().unwrap());
    let path_for = |raw_here: bool| {
        if raw_here {
            raw.clone()
        } else {
            decoded.clone()
        }
    };
    let port = r["port"].as_u64().map(|p| p as u16);
    let headers: Vec<Header> = r["h"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                bytes(h[0].as_str().unwrap()).to_ascii_lowercase(),
                bytes(&spelled(&h[1])),
            )
        })
        .collect();
    let host_gate = || {
        if m == M::HostFirstOnly {
            let first = values(&headers, b"host").next().map(latin1);
            if !first.as_ref().is_some_and(|h| named_here(h, port)) {
                return Gate::Reply(plain(421, "Invalid Host header", None));
            }
            let kept: Vec<Header> = headers
                .iter()
                .filter(|(n, _)| n != b"host")
                .cloned()
                .collect();
            let mut with_one = kept;
            with_one.push((b"host".to_vec(), first.map(|h| bytes(&h)).unwrap()));
            return local_host(Scope::Http, &with_one, port);
        }
        local_host(Scope::Http, &headers, port)
    };
    let bearer_gate = || {
        if m == M::BearerLast {
            let last: Vec<Header> = values(&headers, b"authorization")
                .last()
                .map(|v| (b"authorization".to_vec(), v.to_vec()))
                .into_iter()
                .collect();
            return bearer(Scope::Http, &decoded, &last, token);
        }
        bearer(Scope::Http, &path_for(m == M::BearerRaw), &headers, token)
    };
    let cap_path = path_for(m == M::CapRaw);
    let declared_gate = || {
        if !matches!(m, M::DeclaredAtMax | M::LengthStops) {
            return declared(Scope::Http, &cap_path, &headers, MAX_BODY_BYTES);
        }
        if !capped(Scope::Http, &cap_path) {
            return Gate::Pass;
        }
        for v in values(&headers, b"content-length") {
            match int_of_bytes(v) {
                None if m == M::LengthStops => return Gate::Pass,
                None => {}
                Some(d) => {
                    let n: u128 =
                        d.parse()
                            .unwrap_or(if d.starts_with('-') { 0 } else { u128::MAX });
                    let over = if m == M::DeclaredAtMax {
                        n >= u128::from(MAX_BODY_BYTES)
                    } else {
                        n > u128::from(MAX_BODY_BYTES)
                    };
                    if over && !d.starts_with('-') {
                        return Gate::Reply(too_large());
                    }
                }
            }
        }
        Gate::Pass
    };
    let order: [&dyn Fn() -> Gate; 3] = match m {
        M::BearerFirst => [&bearer_gate, &host_gate, &declared_gate],
        M::CapBeforeBearer => [&host_gate, &declared_gate, &bearer_gate],
        _ => [&host_gate, &bearer_gate, &declared_gate],
    };
    for gate in order {
        if let Gate::Reply(reply) = gate() {
            return (reply_json(&reply), 0);
        }
    }
    let mut script = Script {
        steps: r["b"].as_array().unwrap(),
        taken: 0,
    };
    let mut replay: Vec<Option<(u64, bool)>> = Vec::new();
    if capped(Scope::Http, &cap_path) {
        let (mut count, mut got, mut complete, mut trailing) =
            (BodyCount::default(), false, false, false);
        loop {
            let Some((n, more)) = script.next() else {
                trailing = true;
                break;
            };
            got = true;
            let fits = match m {
                M::CapAtMax => count.read + n < MAX_BODY_BYTES && count.take(n, MAX_BODY_BYTES),
                M::CapPerChunk => {
                    n <= MAX_BODY_BYTES && {
                        count.read += n;
                        true
                    }
                }
                _ => count.take(n, MAX_BODY_BYTES),
            };
            if !fits {
                return (reply_json(&too_large()), script.taken);
            }
            if !more {
                complete = true;
                break;
            }
        }
        if got {
            replay.push(Some((count.read, !complete)));
        }
        if trailing {
            replay.push(None);
        }
    }
    let route_path = path_for(m == M::RouteRaw);
    let host = values(&headers, b"host").next();
    let origin = Origin {
        scheme: "http",
        host,
        server: Some(("127.0.0.1", 7397)),
        query: &query,
    };
    let routed = if m == M::NoNewline && route_path.contains('\n') {
        Routed::Reply(plain(404, "Not Found", None))
    } else {
        route(routes, r["m"].as_str().unwrap(), &route_path, &origin)
    };
    let reply = match routed {
        Routed::Reply(reply) => reply,
        Routed::Endpoint(i) => {
            let msg = if replay.is_empty() {
                script.next()
            } else {
                replay.remove(0)
            };
            let text = match msg {
                Some((n, more)) => {
                    format!("{} http.request {n} {}", routes[i].path, u8::from(more))
                }
                None => format!("{} http.disconnect 0 0", routes[i].path),
            };
            plain(200, &text, None)
        }
    };
    (reply_json(&reply), script.taken)
}

#[test]
fn every_mutant_of_the_checks_is_killed() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    let token = header["token"].as_str().unwrap();
    let owned: Vec<(String, Option<Vec<String>>)> = header["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r[0].as_str().unwrap().to_owned(),
                r[1].as_array()
                    .map(|m| m.iter().map(|x| x.as_str().unwrap().to_owned()).collect()),
            )
        })
        .collect();
    let methods: Vec<Option<Vec<&str>>> = owned
        .iter()
        .map(|(_, m)| m.as_ref().map(|m| m.iter().map(String::as_str).collect()))
        .collect();
    let routes: Vec<Route> = owned
        .iter()
        .zip(&methods)
        .map(|((p, _), m)| Route {
            path: p,
            methods: m.as_deref(),
        })
        .collect();
    let rows: Vec<&Value> = lines[1..]
        .iter()
        .filter(|r| r["k"] == "req" && r.get("st").is_none())
        .collect();
    assert!(rows.len() > 100, "{} req rows", rows.len());
    for r in &rows {
        let (got, taken) = run(r, &routes, token, M::Port);
        assert_eq!(got, r["r"], "{r}");
        assert_eq!(taken, r["n"].as_u64().unwrap(), "{r}");
    }
    for m in [
        M::BearerRaw,
        M::CapRaw,
        M::RouteRaw,
        M::BearerFirst,
        M::CapBeforeBearer,
        M::CapAtMax,
        M::DeclaredAtMax,
        M::CapPerChunk,
        M::BearerLast,
        M::HostFirstOnly,
        M::LengthStops,
        M::NoNewline,
    ] {
        let differ = rows
            .iter()
            .filter(|r| {
                let (got, taken) = run(r, &routes, token, m);
                got != r["r"] || taken != r["n"].as_u64().unwrap()
            })
            .count();
        assert!(differ > 0, "{m:?} answers as the reference on every row");
    }
}

#[test]
fn the_first_nonce_winning_is_killed() {
    let lines = common::jsonl(FILE);
    let token: PyStr = lines[0]["token"]
        .as_str()
        .unwrap()
        .chars()
        .map(u32::from)
        .collect();
    let mut differ = 0;
    for r in lines[1..]
        .iter()
        .filter(|r| r["k"] == "hl" && r["r"].get("raises").is_none())
    {
        let q = bytes(r["q"].as_str().unwrap());
        let first: Vec<u8> = latin1(&q)
            .split('&')
            .find_map(|f| f.strip_prefix("nonce="))
            .map(|v| format!("nonce={v}").into_bytes())
            .unwrap_or_default();
        let store = common::text_field(r, "store");
        let version: PyStr = r["version"]
            .as_str()
            .unwrap()
            .chars()
            .map(u32::from)
            .collect();
        let orphans: Option<Vec<PyStr>> = r["orphans"]
            .as_array()
            .map(|o| o.iter().map(|p| common::text_field(p, "p")).collect());
        let health = Health {
            version: &version,
            store: &store,
            pid: r["pid"].as_u64().unwrap() as u32,
            orphans: orphans.as_deref(),
            token: &token,
        };
        assert_eq!(reply_json(&health_reply(&health, &q)), r["r"], "{r}");
        if reply_json(&health_reply(&health, &first)) != r["r"] {
            differ += 1;
        }
    }
    assert!(
        differ > 0,
        "the first nonce answers as the last on every row"
    );
}

#[test]
fn a_lossy_token_encoding_is_killed() {
    let lines = common::jsonl(FILE);
    let mut differ = 0;
    for r in lines[1..]
        .iter()
        .filter(|r| r["k"] == "pf" && !r["r"].is_null())
    {
        let token = common::text_field(r, "token");
        let nonce = r["nonce"].as_str().unwrap();
        assert_eq!(
            health_proof(&token, nonce).as_deref(),
            r["r"].as_str(),
            "{r}"
        );
        let lossy: PyStr = token
            .iter()
            .map(|&c| {
                if (0xD800..0xE000).contains(&c) {
                    0xFFFD
                } else {
                    c
                }
            })
            .collect();
        if health_proof(&lossy, nonce).as_deref() != r["r"].as_str() {
            differ += 1;
        }
    }
    assert!(
        differ > 0,
        "a lossy token answers as surrogatepass on every row"
    );
}

/// `BodyLimitMiddleware` reads `scope["type"] == "http"` before the path:
/// a cap that skips that test answers otherwise for a websocket or a
/// lifespan scope on a capped path, which the shell asks about directly
/// (inside `guard` the bearer check closes or drops those first).
#[test]
fn a_cap_without_the_scope_test_is_killed() {
    let path = "/api/v1/hook/stop";
    assert!(capped(Scope::Http, path));
    for scope in [Scope::Websocket, Scope::Lifespan, Scope::Other] {
        assert!(!capped(scope, path), "{scope:?}");
        let headers: Vec<Header> = vec![(b"content-length".to_vec(), b"4194305".to_vec())];
        assert_eq!(declared(scope, path, &headers, MAX_BODY_BYTES), Gate::Pass);
    }
}
