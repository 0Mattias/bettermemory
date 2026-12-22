//! The hook routes on the wire (`hooks`): the five rows of
//! `daemon_http.jsonl` the hook routes answer, checked whole through the
//! app with the route set over real hook workers and no body bound (each
//! is answered by a gate the port holds), and the pool's failures as a
//! route answers them: a stopped pool, a store that will not open, a body
//! that panics.

mod support;

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use axum::body::Body;
use bettermemory_core::daemon_hooks::{Heard, HookBodies, HookRoutes, PyException};
use bettermemory_core::daemon_workers::{
    Connection, Interrupter, Opener, Pool, Workers, WorkersLog,
};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::recall::choose::HookResult;
use bettermemory_serve::hooks::{hooks, WorkerPool};
use bettermemory_serve::http::{app, Shell};
use serde_json::Value;
use support::{cps, jsonl, request, send, stub, FixedHealth, Got, PORT, TOKEN};

const FILE: &str = "daemon_http.jsonl";

/// The rows the hook routes answer.
const HOOK_ROWS: &[&str] = &[
    "malformed_body",
    "body_not_object",
    "session_start.no_session",
    "prompt.missing_fields",
    "stop.missing_fields",
];

struct Quiet;
impl WorkersLog for Quiet {
    fn warning(&self, _: &str) {}
}

struct Conn;
impl Connection for Conn {
    fn in_transaction(&self) -> bool {
        false
    }
    fn path(&self) -> String {
        "/s/mem/store/memory.sqlite".into()
    }
    fn interrupter(&self) -> Interrupter {
        Arc::new(|| {})
    }
    fn close(self) {}
}

struct Open(bool);
impl Opener for Open {
    type Conn = Conn;
    type Error = String;
    fn reopen(&self, _: f64) -> Result<Conn, String> {
        if self.0 {
            Ok(Conn)
        } else {
            Err("unable to open database file".into())
        }
    }
}

/// No body bound; the session brief panics when `panics` is set.
struct Bodies {
    heard: Heard,
    panics: AtomicBool,
}
impl HookBodies for Bodies {
    type Conn = Conn;
    fn store_path(&self, conn: &Conn) -> PyStr {
        cps(&conn.path())
    }
    fn heard(&self) -> &Heard {
        &self.heard
    }
    fn session_brief(
        &self,
        _: &mut Conn,
        _: bettermemory_core::daemon_hooks::BriefArgs,
    ) -> Result<HookResult, PyException> {
        assert!(
            !self.panics.load(std::sync::atomic::Ordering::SeqCst),
            "a body's bug"
        );
        Err(bettermemory_core::daemon_hooks::not_ported(
            "recall.session_brief",
        ))
    }
}

fn app_over(opens: bool, panics: bool) -> (axum::Router, Arc<Workers<Open>>) {
    let workers = Arc::new(Workers::new(Open(opens), 4, "hook", 2.0, Arc::new(Quiet)));
    let pool = Arc::new(WorkerPool {
        workers: Arc::clone(&workers),
        open_failure: Arc::new(|e: &String| PyException {
            class: "OperationalError".into(),
            message: cps(e),
        }),
    });
    let bodies = Arc::new(Bodies {
        heard: Heard::new(),
        panics: AtomicBool::new(panics),
    });
    let shell = Shell {
        token: TOKEN.to_owned(),
        port: None,
        server: Some(("127.0.0.1".into(), PORT)),
        health: Arc::new(FixedHealth::default()),
        shutdown: Arc::new(|| {}),
        hooks: hooks(HookRoutes::new(bodies, Arc::new(Quiet)), pool),
        mcp: stub("/mcp"),
    };
    (app(shell), workers)
}

fn post(path: &str, body: &[u8]) -> http::Request<Body> {
    let headers = vec![
        (b"host".to_vec(), format!("127.0.0.1:{PORT}").into_bytes()),
        (
            b"authorization".to_vec(),
            format!("Bearer {TOKEN}").into_bytes(),
        ),
        (
            b"content-length".to_vec(),
            body.len().to_string().into_bytes(),
        ),
    ];
    request("POST", path.as_bytes(), &headers, Body::from(body.to_vec()))
}

fn json(got: &Got) -> Value {
    serde_json::from_slice(&got.body).expect("a JSON body")
}

#[tokio::test(flavor = "current_thread")]
async fn the_hook_rows_of_daemon_http() {
    let (router, workers) = app_over(true, false);
    let mut checked = 0;
    for r in &jsonl(FILE)[1..] {
        let case = r["case"].as_str().unwrap_or_default();
        if !HOOK_ROWS.contains(&case) {
            continue;
        }
        let req = &r["request"];
        let body = match (req.get("body"), req.get("body_bytes")) {
            (Some(b), _) => b.to_string().into_bytes(),
            (None, Some(b)) => b.as_str().unwrap().as_bytes().to_vec(),
            _ => Vec::new(),
        };
        let got = send(&router, post(req["path"].as_str().unwrap(), &body)).await;
        let want = &r["reply"];
        assert_eq!(
            u64::from(got.status),
            want["status"].as_u64().unwrap(),
            "{case}"
        );
        let kind = got.headers.iter().find(|(k, _)| k == "content-type");
        assert_eq!(
            kind.map(|(_, v)| v.as_str()),
            want["headers"]["content-type"].as_str()
        );
        assert_eq!(json(&got), want["body"], "{case}");
        checked += 1;
    }
    assert_eq!(checked, HOOK_ROWS.len());
    workers.close(1.0);
}

#[tokio::test(flavor = "current_thread")]
async fn the_pools_failures_as_the_routes_answer_them() {
    let (router, workers) = app_over(true, false);
    let got = send(
        &router,
        post("/api/v1/hook/session-start", br#"{"session_id": "s"}"#),
    )
    .await;
    assert_eq!(got.status, 500);
    assert!(json(&got)["error"]
        .as_str()
        .unwrap()
        .starts_with("NotImplementedError: recall.session_brief"));
    workers.stop();
    let got = send(&router, post("/api/v1/hook/pre-tool", b"{}")).await;
    assert_eq!(got.status, 500);
    assert_eq!(
        json(&got)["error"],
        "RuntimeError: the daemon's hook workers are stopped"
    );
    assert_eq!(json(&got)["surface"], "rule_check");
    workers.close(1.0);

    let (router, workers) = app_over(false, false);
    let got = send(
        &router,
        post(
            "/api/v1/hook/stop",
            br#"{"transcript_path": "t", "session_id": "s"}"#,
        ),
    )
    .await;
    assert_eq!(got.status, 500);
    assert_eq!(
        json(&got)["error"],
        "OperationalError: unable to open database file"
    );
    assert_eq!(json(&got)["surface"], "turn_audit");
    workers.close(1.0);

    let (router, workers) = app_over(true, true);
    let got = send(
        &router,
        post("/api/v1/hook/session-start", br#"{"session_id": "s"}"#),
    )
    .await;
    assert_eq!(got.status, 500);
    assert!(json(&got)["error"]
        .as_str()
        .unwrap()
        .starts_with("RuntimeError: a body's bug"));
    // The pool still answers after a body's panic.
    let got = send(&router, post("/api/v1/hook/session-start", b"{}")).await;
    assert_eq!(got.status, 200);
    workers.close(1.0);
}
