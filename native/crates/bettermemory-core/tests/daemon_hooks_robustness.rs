//! Hostile bodies through the four hook routes, no panic and linear time:
//! megabyte bodies of nesting, of keys, of a repeated key, of text; bytes
//! that are no encoding; a payload whose session is nested past `str`'s
//! limit; a result of 100,000 keys; 50,000 outside calls of distinct
//! sessions and tools.

mod common;
mod timing;

use std::sync::Arc;

use bettermemory_core::daemon_hooks::{json_body, HookRoutes};
use bettermemory_core::daemon_workers::WorkersLog;
use bettermemory_core::outside_input::{OutsideSeen, MAX_SESSIONS, MAX_TOOLS};
use bettermemory_core::unicode::cps;
use common::daemon_hooks::{now, Pool, Scripted};

struct Quiet;
impl WorkersLog for Quiet {
    fn warning(&self, _: &str) {}
}

fn routes(script: &str) -> HookRoutes<Scripted> {
    HookRoutes::new(Arc::new(Scripted::new(script)), Arc::new(Quiet))
}

const SCRIPT: &str = r#"{"session_brief": {"ret": {}}, "prompt_recall": {"ret": {}}, "rule_check": "none", "audit": {"ret": null}}"#;

fn hostile() -> Vec<Vec<u8>> {
    let mut out = vec![
        b"[".repeat(1 << 20),
        b"{\"a\":".repeat(1 << 18),
        [
            b"{".as_slice(),
            &b"\"k\": 1, ".repeat(1 << 17),
            b"\"session_id\": \"s\"}",
        ]
        .concat(),
        [
            b"{\"prompt\": \"".as_slice(),
            &b"x".repeat(1 << 21),
            b"\", \"session_id\": \"s\"}",
        ]
        .concat(),
        vec![0xff; 1 << 16],
        vec![0; 1 << 16],
        b"\xfe\xff\x00{".to_vec(),
        b"{\"session_id\": \"\\ud800\\udfff\\udc00\", \"prompt\": \"\\u0000\"}".to_vec(),
    ];
    // A session nested deeper than `str()` reaches: a raise, not a panic.
    let deep = 2000;
    out.push(
        format!(
            "{{\"prompt\": \"p\", \"transcript_path\": \"t\", \"session_id\": {}1{}}}",
            "[".repeat(deep),
            "]".repeat(deep)
        )
        .into_bytes(),
    );
    out
}

#[test]
fn hostile_bodies_answer_every_route() {
    let r = routes(SCRIPT);
    let pool = Pool::new(false);
    for body in hostile() {
        for reply in [
            now(r.session_start(&pool, &body)),
            now(r.prompt(&pool, &body)),
            now(r.pre_tool(&pool, &body)),
            now(r.stop(&pool, &body)),
        ] {
            assert!(reply.status == 200 || reply.status == 500);
            assert_eq!(
                reply
                    .headers
                    .iter()
                    .find(|(n, _)| *n == "content-length")
                    .unwrap()
                    .1,
                reply.body.len().to_string()
            );
        }
    }
}

#[test]
fn a_wide_result_is_answered() {
    let keys: Vec<String> = (0..100_000).map(|i| format!("\"k{i}\": {i}")).collect();
    let script = format!(r#"{{"audit": {{"ret": {{{}}}}}}}"#, keys.join(", "));
    let r = routes(&script);
    let loud = br#"{"transcript_path": "/t", "session_id": "s", "quiet": false}"#;
    let reply = now(r.stop(&Pool::new(false), loud));
    assert_eq!(reply.status, 200);
    assert!(reply.body.len() > 2_000_000);
}

#[test]
fn notes_stay_bounded_under_many_sessions() {
    let seen = OutsideSeen::new();
    for i in 0..50_000 {
        seen.note(
            &cps("p"),
            &cps(&format!("s{}", i % 700)),
            &cps(&format!("t{i}")),
        );
    }
    let held: usize = (0..700)
        .map(|i| seen.tools(&cps("p"), Some(&cps(&format!("s{i}")))).len())
        .filter(|&n| n > 0)
        .count();
    assert_eq!(held, MAX_SESSIONS);
    // Each session was dropped before it came round again.
    assert_eq!(seen.tools(&cps("p"), Some(&cps("s699"))).len(), 1);
    for i in 0..50 {
        seen.note(&cps("p"), &cps("s699"), &cps(&format!("u{i}")));
    }
    assert_eq!(seen.tools(&cps("p"), Some(&cps("s699"))).len(), MAX_TOOLS);
}

fn text_body(n: usize) -> Vec<u8> {
    [
        b"{\"session_id\": \"s\", \"prompt\": \"".as_slice(),
        &b"ab ".repeat(n),
        b"\"}",
    ]
    .concat()
}

#[test]
fn routes_grow_linearly() {
    let r = routes(SCRIPT);
    let pool = Pool::new(false);
    let (small, large) = (text_body(20_000), text_body(200_000));
    timing::grows_within(
        "prompt route over its body",
        timing::TENFOLD,
        &mut || timing::once(|| now(r.prompt(&pool, &small))),
        &mut || timing::once(|| now(r.prompt(&pool, &large))),
    );
    let (small, large) = (b"[".repeat(50_000), b"[".repeat(500_000));
    timing::grows_within(
        "the body read over nesting",
        timing::TENFOLD,
        &mut || timing::once(|| json_body(&small)),
        &mut || timing::once(|| json_body(&large)),
    );
    let seen = OutsideSeen::new();
    timing::grows_within(
        "notes over sessions",
        timing::TENFOLD,
        &mut || {
            timing::once(|| {
                for i in 0..2_000 {
                    seen.note(&cps("p"), &cps(&format!("s{i}")), &cps("t"));
                }
            })
        },
        &mut || {
            timing::once(|| {
                for i in 0..20_000 {
                    seen.note(&cps("p"), &cps(&format!("s{i}")), &cps("t"));
                }
            })
        },
    );
}
