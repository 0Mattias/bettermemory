//! Every case of `daemon_hooks.jsonl` (not gated) against `daemon_hooks`
//! and `outside_input`: each request through the route over the bodies
//! the generator's stand-ins script (`common::daemon_hooks::Scripted`),
//! checked for its reply's status, content type and bytes, the bodies'
//! calls with their arguments in order, and the outside notes it left;
//! `is_outside_tool` and `OutsideSeen` sequences.

mod common;

use std::sync::{Arc, Mutex};

use bettermemory_core::daemon_guards::Reply;
use bettermemory_core::daemon_hooks::HookRoutes;
use bettermemory_core::daemon_workers::WorkersLog;
use bettermemory_core::json::loads;
use bettermemory_core::outside_input::{is_outside_tool, OutsideSeen};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use common::daemon_hooks::{body_of, now, Pool, Scripted, STORE};
use serde_json::Value;

const FILE: &str = "daemon_hooks.jsonl";

/// The warnings the routes log.
#[derive(Default)]
struct Lines(Mutex<Vec<String>>);
impl WorkersLog for Lines {
    fn warning(&self, text: &str) {
        self.0.lock().unwrap().push(text.to_owned());
    }
}

/// A JSON value of the file as the reference's value.
fn py(v: &Value) -> bettermemory_core::pyvalue::PyValue {
    loads(&cps(&v.to_string())).unwrap()
}

fn texts(v: &Value) -> Vec<PyStr> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|t| cps(t.as_str().unwrap()))
        .collect()
}

fn answer(row: &Value) -> (Reply, Arc<Scripted>, Arc<Lines>) {
    let bodies = Arc::new(Scripted::new(row["s"].as_str().unwrap()));
    let lines = Arc::new(Lines::default());
    let routes = HookRoutes::new(Arc::clone(&bodies), lines.clone());
    let pool = Pool::new(row["stopped"].as_bool().unwrap());
    let body = body_of(row);
    let reply = now(async {
        match row["r"].as_str().unwrap() {
            "/api/v1/hook/session-start" => routes.session_start(&pool, &body).await,
            "/api/v1/hook/prompt" => routes.prompt(&pool, &body).await,
            "/api/v1/hook/pre-tool" => routes.pre_tool(&pool, &body).await,
            "/api/v1/hook/stop" => routes.stop(&pool, &body).await,
            other => panic!("no route {other}"),
        }
    });
    (reply, bodies, lines)
}

fn check_request(row: &Value) {
    let case = row["case"].as_str().unwrap();
    let (reply, bodies, lines) = answer(row);
    let want = &row["reply"];
    assert_eq!(
        reply.status,
        want["status"].as_u64().unwrap() as u16,
        "{case}: status"
    );
    let kind = reply
        .headers
        .iter()
        .find(|(n, _)| *n == "content-type")
        .map(|(_, v)| v.as_str());
    assert_eq!(kind, want["type"].as_str(), "{case}: content-type");
    assert_eq!(
        String::from_utf8(reply.body.clone()).unwrap(),
        want["text"].as_str().unwrap(),
        "{case}: body"
    );
    let length = reply
        .headers
        .iter()
        .find(|(n, _)| *n == "content-length")
        .unwrap();
    assert_eq!(length.1, reply.body.len().to_string(), "{case}: length");
    let calls: Vec<&str> = row["calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert_eq!(*bodies.calls.lock().unwrap(), calls, "{case}: calls");
    // A line holding a surrogate is the reference's text; the log takes
    // UTF-8, so only its count is compared.
    let logs = row["logs"].as_array().unwrap();
    let got = lines.0.lock().unwrap();
    assert_eq!(got.len(), logs.len(), "{case}: logs {got:?}");
    for (line, want) in got.iter().zip(logs) {
        if let Some(want) = want.as_str() {
            assert_eq!(line, want, "{case}: log");
        }
    }
    drop(got);
    if let Some(outside) = row.get("outside").and_then(Value::as_object) {
        for (session, tools) in outside {
            let got = bodies.heard.outside.tools(&cps(STORE), Some(&cps(session)));
            assert_eq!(got, texts(tools), "{case}: outside {session}");
        }
    }
}

fn check_iot(row: &Value) {
    let name = py(&row["n"]);
    let input = row.get("i").map(py);
    let got = is_outside_tool(&name, input.as_ref());
    assert_eq!(got, row["r"].as_bool().unwrap(), "is_outside_tool({row})");
}

fn check_seen(row: &Value) {
    let seen = OutsideSeen::new();
    for op in row["ops"].as_array().unwrap() {
        let t: Vec<PyStr> = texts(op);
        seen.note(&t[0], &t[1], &t[2]);
    }
    for (ask, want) in row["ask"]
        .as_array()
        .unwrap()
        .iter()
        .zip(row["r"].as_array().unwrap())
    {
        let session = ask[1].as_str().map(cps);
        let got = seen.tools(&cps(ask[0].as_str().unwrap()), session.as_deref());
        assert_eq!(got, texts(want), "{}: {ask}", row["case"]);
    }
}

#[test]
fn every_case() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    assert_eq!(header["fixture"], "daemon_hooks");
    let rows = &rows[1..];
    assert_eq!(
        rows.len() as u64,
        header["count"].as_u64().unwrap(),
        "count"
    );
    let mut seen = [0usize; 3];
    for row in rows {
        match row["k"].as_str().unwrap() {
            "req" => {
                check_request(row);
                seen[0] += 1;
            }
            "iot" => {
                check_iot(row);
                seen[1] += 1;
            }
            "seen" => {
                check_seen(row);
                seen[2] += 1;
            }
            other => panic!("unknown kind {other}"),
        }
    }
    assert!(seen.iter().all(|&n| n > 0), "a kind with no rows: {seen:?}");
}
