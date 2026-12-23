//! Cases a plausible wrong reading of the hook routes fails: a gate run on
//! the wrong side of the pool, the outside note's order and its session
//! rule, the Stop's `except` branches (a capture raise costing the audit,
//! an audit raise costing an opened capture's instruction, the close of a
//! batch whose reply failed), the reply's key order and `allow_nan`, the
//! default `quiet`, the log lines, the unbound bodies' answers, and the
//! notes' bounds.

mod common;

use std::sync::{Arc, Mutex};

use bettermemory_core::daemon_hooks::{
    cwd_of, failed, json_body, not_ported, posted, text, Heard, HeardReads, HookBodies, HookRoutes,
    PyException,
};
use bettermemory_core::daemon_workers::WorkersLog;
use bettermemory_core::json::loads;
use bettermemory_core::outside_input::{note_pre_tool, OutsideSeen, MAX_SESSIONS, MAX_TOOLS};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::daemon_hooks::{now, Conn, Pool, Scripted, STORE};

#[derive(Default)]
struct Lines(Mutex<Vec<String>>);
impl WorkersLog for Lines {
    fn warning(&self, text: &str) {
        self.0.lock().unwrap().push(text.to_owned());
    }
}

fn routes(script: &str) -> (HookRoutes<Scripted>, Arc<Scripted>, Arc<Lines>) {
    let bodies = Arc::new(Scripted::new(script));
    let lines = Arc::new(Lines::default());
    (
        HookRoutes::new(Arc::clone(&bodies), lines.clone()),
        bodies,
        lines,
    )
}

fn body(reply: &bettermemory_core::daemon_guards::Reply) -> String {
    String::from_utf8(reply.body.clone()).unwrap()
}

fn calls(b: &Scripted) -> Vec<String> {
    b.calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.split('"').nth(3).unwrap().to_owned())
        .collect()
}

const STOP: &[u8] = br#"{"transcript_path": "/t", "session_id": "s"}"#;
const AUDIT: &str = r#"{"audit": {"ret": {"threshold_rule": "r", "b": "\u00e9", "a": 1}}}"#;

#[test]
fn prompt_gate_is_off_the_pool_and_brief_gate_on_it() {
    let (r, _, _) = routes("{}");
    let pool = Pool::new(true);
    let reply = now(r.prompt(&pool, b"{}"));
    assert_eq!(reply.status, 200);
    assert_eq!(*pool.runs.lock().unwrap(), 0);
    let reply = now(r.session_start(&pool, b"{}"));
    assert_eq!(reply.status, 500, "the brief's gate runs on a worker");
    assert!(body(&reply).contains("RuntimeError: the daemon's hook workers are stopped"));
    let reply = now(r.stop(&pool, b"{}"));
    assert_eq!(reply.status, 200);
    assert_eq!(*pool.runs.lock().unwrap(), 1);
    // A pre-tool without a session is answered on a worker too.
    assert_eq!(now(r.pre_tool(&pool, b"{}")).status, 500);
}

#[test]
fn prompt_needs_a_truthy_session_of_any_type() {
    let (r, b, _) = routes(r#"{"prompt_recall": {"ret": {}}}"#);
    let pool = Pool::new(false);
    for session in ["0", "[]", "{}", "\"\"", "false", "null", "0.0"] {
        let req = format!(r#"{{"prompt": "p", "session_id": {session}}}"#);
        now(r.prompt(&pool, req.as_bytes()));
    }
    assert!(b.calls.lock().unwrap().is_empty());
    now(r.prompt(&pool, br#"{"prompt": "p", "session_id": [0]}"#));
    assert!(b.calls.lock().unwrap()[0].contains(r#""session_id": "[0]""#));
}

#[test]
fn outside_call_is_noted_and_answered_before_the_rule_check() {
    let (r, b, _) = routes(r#"{"rule_check": "none"}"#);
    let pool = Pool::new(false);
    now(r.pre_tool(&pool, br#"{"session_id": "s", "tool_name": "WebFetch"}"#));
    now(r.pre_tool(&pool, br#"{"session_id": 3, "tool_name": "WebSearch"}"#));
    now(r.pre_tool(
        &pool,
        br#"{"session_id": "s", "tool_name": "mcp__bettermemory__x"}"#,
    ));
    now(r.pre_tool(
        &pool,
        br#"{"session_id": "s", "tool_name": "mcp__plugin_bettermemory___x"}"#,
    ));
    assert_eq!(calls(&b), ["rule_check"]);
    let tools = b.heard.outside_tools(&cps(STORE), Some(&cps("s")));
    assert_eq!(
        tools,
        [cps("WebFetch"), cps("mcp__plugin_bettermemory___x")]
    );
    assert!(b
        .heard
        .outside_tools(&cps(STORE), Some(&cps("3")))
        .is_empty());
}

#[test]
fn capture_raise_costs_the_audit_nothing() {
    let script = r#"{"on_stop": {"raise": ["ValueError", "cap"]}, "audit": {"ret": null}}"#;
    let (r, b, lines) = routes(script);
    let reply = now(r.stop(&Pool::new(false), STOP));
    assert_eq!(reply.status, 200);
    assert_eq!(calls(&b), ["on_stop", "audit_transcript"]);
    assert_eq!(
        *lines.0.lock().unwrap(),
        ["capture at stop failed: ValueError: cap"]
    );
    assert!(!body(&reply).contains("error"));
}

#[test]
fn settled_capture_skips_the_audit() {
    let (r, b, _) =
        routes(r#"{"on_stop": {"ret": ["settled", "b", null]}, "audit": {"ret": null}}"#);
    let reply = now(r.stop(&Pool::new(false), STOP));
    assert_eq!(calls(&b), ["on_stop"]);
    assert!(body(&reply).ends_with(r#""capture":{"action":"settled","batch":"b"}}"#));
    // Only the word settled settles.
    let (r, b, _) =
        routes(r#"{"on_stop": {"ret": ["Settled", "b", null]}, "audit": {"ret": null}}"#);
    now(r.stop(&Pool::new(false), STOP));
    assert_eq!(calls(&b), ["on_stop", "audit_transcript"]);
}

#[test]
fn audit_raise_keeps_an_opened_capture_instruction() {
    let raise = r#""audit": {"raise": ["RuntimeError", "x"]}"#;
    let (r, _, lines) = routes(&format!(
        r#"{{{raise}, "on_stop": {{"ret": ["opened", "b", "go"]}}}}"#
    ));
    let reply = now(r.stop(&Pool::new(false), STOP));
    assert_eq!(reply.status, 200);
    let text = body(&reply);
    assert!(text.contains(r#""hook_output":"{\"hookSpecificOutput\": {\"hookEventName\": \"Stop\", \"additionalContext\": \"go\"}}","error":"RuntimeError: x"}"#), "{text}");
    assert_eq!(
        *lines.0.lock().unwrap(),
        ["hook stop audit failed: RuntimeError: x"]
    );
    // Without an instruction the raise is the route's.
    let (r, _, lines) = routes(&format!(
        r#"{{{raise}, "on_stop": {{"ret": ["opened", "b", null]}}}}"#
    ));
    let reply = now(r.stop(&Pool::new(false), STOP));
    assert_eq!(reply.status, 500);
    assert!(!body(&reply).contains("capture"));
    assert_eq!(
        *lines.0.lock().unwrap(),
        ["hook stop failed: RuntimeError: x"]
    );
}

#[test]
fn failed_reply_closes_the_batch_and_a_base_raise_is_starlettes() {
    let script = r#"{"audit": {"ret": null}, "on_stop": {"ret": ["opened", "b7", "go"]}, "hook_output": {"raise": ["TypeError", "t"]}}"#;
    let (r, b, _) = routes(script);
    let reply = now(r.stop(&Pool::new(false), STOP));
    assert_eq!(reply.status, 500);
    assert_eq!(
        calls(&b),
        ["on_stop", "audit_transcript", "hook_output", "close_failed"]
    );
    assert!(body(&reply)
        .ends_with(r#""capture":{"action":"opened","batch":"b7"},"error":"TypeError: t"}"#));
    let mut pool = Pool::new(false);
    pool.base = true;
    for reply in [
        now(r.stop(&pool, STOP)),
        now(r.session_start(&pool, b"{}")),
        now(r.pre_tool(&pool, b"{}")),
        now(r.prompt(&pool, br#"{"prompt": "p", "session_id": "s"}"#)),
    ] {
        assert_eq!(
            (reply.status, body(&reply).as_str()),
            (500, "Internal Server Error")
        );
    }
}

#[test]
fn capture_hook_output_is_ascii_json() {
    let out = bettermemory_core::daemon_hooks::capture_hook_output(&cps("\u{e9}\"")).unwrap();
    let want =
        r#"{"hookSpecificOutput": {"hookEventName": "Stop", "additionalContext": "\u00e9\""}}"#;
    assert_eq!(out, cps(want));
}

#[test]
fn quiet_defaults_on_and_stdout_is_sorted_ascii() {
    let (r, _, _) = routes(AUDIT);
    let quiet = body(&now(r.stop(&Pool::new(false), STOP)));
    assert!(
        quiet.starts_with(r#"{"stdout":"","result":{"threshold_rule":"r","b":"é","a":1}"#),
        "{quiet}"
    );
    let loud = br#"{"transcript_path": "/t", "session_id": "s", "quiet": []}"#;
    let text = body(&now(r.stop(&Pool::new(false), loud)));
    let want = r#"{"stdout":"{\"a\": 1, \"b\": \"\\u00e9\", \"threshold_rule\": \"r\"}","#;
    assert!(text.starts_with(want), "{text}");
    assert!(text.contains(r#""chars":46,"rule":"r","#), "{text}");
}

#[test]
fn non_finite_floats_are_refused_as_json_response_refuses_them() {
    let (r, _, _) = routes(r#"{"audit": {"ret": {"x": NaN}}}"#);
    let reply = now(r.stop(&Pool::new(false), STOP));
    assert_eq!(
        (reply.status, body(&reply).as_str()),
        (500, "Internal Server Error")
    );
    let (r, _, _) = routes(r#"{"audit": {"ret": [1]}}"#);
    let reply = now(r.stop(&Pool::new(false), STOP));
    assert_eq!(reply.status, 500, "result.get on a list");
}

#[test]
fn helpers_read_the_payload_as_the_reference() {
    let p = json_body(
        br#"{"answers": {"a": 1}, "cwd": "", "location": {}, "machine": 1, "x": "y", "x": ""}"#,
    );
    assert_eq!(cwd_of(&p), None);
    assert_eq!(text(&p, "x"), None, "the last repeat wins");
    let posted = posted(&p);
    let PyValue::Dict(items) = &posted else {
        panic!()
    };
    let names: Vec<PyValue> = items.iter().map(|(k, _)| k.clone()).collect();
    assert_eq!(names, [PyValue::str("location"), PyValue::str("answers")]);
    assert_eq!(json_body(b"[]"), PyValue::Dict(Vec::new()));
    assert_eq!(
        json_body(
            &"{\"a\": 1}"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<u8>>()
        ),
        loads(&cps("{\"a\": 1}")).unwrap()
    );
    let exc = PyException {
        class: "KeyError".into(),
        message: cps("'k'"),
    };
    let reply = failed("rule_check", &exc);
    assert_eq!(
        body(&reply),
        r#"{"stdout":"","surface":"rule_check","ids":[],"chars":0,"rule":null,"event_id":null,"error":"KeyError: 'k'"}"#
    );
}

struct Bare(Heard);
impl HookBodies for Bare {
    type Conn = Conn;
    fn store_path(&self, _: &Conn) -> PyStr {
        cps(STORE)
    }
    fn heard(&self) -> &Heard {
        &self.0
    }
}

#[test]
fn unbound_bodies_answer_as_a_raising_body() {
    let lines = Arc::new(Lines::default());
    let r = HookRoutes::new(Arc::new(Bare(Heard::new())), lines.clone());
    let pool = Pool::new(false);
    let reply = now(r.session_start(&pool, br#"{"session_id": "s"}"#));
    assert_eq!(reply.status, 500);
    let e = not_ported("recall.session_brief");
    assert!(body(&reply).contains(&String::from_utf8(cps_bytes(&e.message)).unwrap()));
    assert_eq!(now(r.session_start(&pool, b"{}")).status, 200);
    let reply = now(r.stop(&pool, STOP));
    assert_eq!(reply.status, 500);
    assert!(body(&reply).contains("hook.audit_transcript"));
    assert_eq!(lines.0.lock().unwrap().len(), 3, "brief, capture, stop");
    assert_eq!(
        now(r.pre_tool(&pool, br#"{"session_id": "s", "tool_name": "WebFetch"}"#)).status,
        200
    );
    assert_eq!(
        now(r.pre_tool(&pool, br#"{"session_id": "s", "tool_name": "Write"}"#)).status,
        500
    );
}

fn cps_bytes(t: &[u32]) -> Vec<u8> {
    t.iter()
        .map(|&c| char::from_u32(c).unwrap())
        .collect::<String>()
        .into_bytes()
}

#[test]
fn notes_keep_their_bounds() {
    let seen = OutsideSeen::new();
    for i in 0..MAX_TOOLS + 3 {
        seen.note(&cps("p"), &cps("s"), &cps(&format!("t{i}")));
    }
    seen.note(&cps("p"), &cps("s"), &cps("t0"));
    assert_eq!(seen.tools(&cps("p"), Some(&cps("s"))).len(), MAX_TOOLS);
    for i in 0..MAX_SESSIONS {
        seen.note(&cps("p"), &cps(&format!("o{i}")), &cps("x"));
    }
    assert!(
        seen.tools(&cps("p"), Some(&cps("s"))).is_empty(),
        "the oldest dropped"
    );
    seen.note(&cps("p"), &cps("o0"), &cps("y"));
    seen.note(&cps("p"), &cps("new"), &cps("x"));
    assert_eq!(
        seen.tools(&cps("p"), Some(&cps("o0"))),
        [cps("x"), cps("y")],
        "refreshed"
    );
    assert!(seen.tools(&cps("p"), Some(&cps("o1"))).is_empty());
    assert!(
        seen.tools(&cps("q"), Some(&cps("o0"))).is_empty(),
        "per store"
    );
    let p = json_body(br#"{"tool_name": "WebFetch", "session_id": ""}"#);
    assert!(note_pre_tool(&seen, &cps("p"), &p));
    assert!(seen.tools(&cps("p"), Some(&cps(""))).is_empty());
    seen.clear();
    assert!(seen.tools(&cps("p"), Some(&cps("o0"))).is_empty());
}

#[test]
fn heard_reads_the_words_the_prompt_hook_kept() {
    let heard = Heard::new();
    assert!(!heard.words_seen(&cps("p"), &cps("/c")));
    heard
        .words
        .remember(&cps("p"), &cps("/c"), &cps("Keep docs in /tmp"));
    assert!(heard.words_seen(&cps("p"), &cps("/c")));
    assert!(heard.words_hold(&cps("p"), &cps("/c"), &cps("keep docs in /tmp")));
    assert!(!heard.words_hold(&cps("p"), &cps("/d"), &cps("keep docs in /tmp")));
}
