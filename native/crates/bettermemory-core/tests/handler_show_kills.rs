//! Cases a plausible wrong `memory_show` fails, over the golden runner's
//! scripted effects: the clock's second read goes to the rejections, the
//! turn advances before the record is read, the caller is resolved and
//! its origin captured only once the record is loaded, the reads stop
//! where the reference raises (the legs before the links, the origin
//! after them, on POSIX, where `os.fsencode` refuses a lone surrogate),
//! a self link is left out of the reverse links, the standing question
//! rides only an unanswered record while the review is on, the held hint
//! is verbatim, and a keyless open never applies the trust rule.
//!
//! POSIX only: off Unix the commit legs' anchor scan declines
//! (`NotPorted`), so every show here whose legs run raises there;
//! `handler_show_not_posix.rs` records the gap.

#![cfg(unix)]

mod common;

use bettermemory_core::fsdata::Flavour;
use common::handler_show::run;
use serde_json::{json, Value};

const ID: &str = "01JF8ZQ0000000000000000001";
const OTHER: &str = "01JF8ZQ0000000000000000002";

fn header() -> Value {
    json!({
        "clock": ["2026-03-04T05:06:07+00:00", "2026-03-04T05:06:08+00:00"],
        "stale_days": 30,
        "sid": "sess_fixture"
    })
}

fn case(extra: Value) -> Value {
    let mut c = json!({
        "m": {
            "id": ID,
            "created": "2026-01-02T03:04:05Z",
            "updated": "2026-01-02T03:04:05Z",
            "scopes": ["global"],
            "confidence": "medium",
            "source": "explicit-statement",
            "body": "The deploy runs on Fridays.",
            "last_verified_at": "2026-03-01T00:00:00Z"
        },
        "shows": [ID],
        "trust": ["local", null]
    });
    for (k, v) in extra.as_object().unwrap() {
        c[k] = v.clone();
    }
    c
}

/// The first show's response as a key-to-value map, and the log.
fn shown(extra: Value) -> (Value, Vec<Value>, Vec<Value>) {
    let (o, w, log) = run(&header(), &case(extra), Flavour::Posix);
    (o[0].clone(), w, log)
}

fn field<'a>(response: &'a Value, key: &str) -> Option<&'a Value> {
    response["d"]
        .as_array()?
        .iter()
        .find(|p| p[0] == key)
        .map(|p| &p[1])
}

fn read(log: &[Value], name: &str) -> Option<usize> {
    log.iter().position(|e| e[0] == name)
}

#[test]
fn the_rejections_read_the_second_clock() {
    let (_, _, log) = shown(json!({}));
    let at = read(&log, "rejections").expect("the rejections are read");
    assert_eq!(log[at][2], "2026-03-04T05:06:08+00:00");
}

#[test]
fn the_turn_advances_before_the_record_is_read() {
    let (o, w, _) = run(
        &header(),
        &case(json!({"shows": [ID, OTHER, OTHER], "at": [1000.0, 1700.0, 2400.0]})),
        Flavour::Posix,
    );
    assert_eq!(o[2], json!({"raise": "MemoryNotFoundError"}));
    let kinds: Vec<&Value> = w.iter().map(|r| &r[0]).collect();
    assert_eq!(kinds, [&json!("show"), &json!("use")], "{w:?}");
}

#[test]
fn the_caller_is_resolved_once_the_record_is_loaded() {
    let (o, w, log) = run(&header(), &case(json!({"shows": [OTHER]})), Flavour::Posix);
    assert_eq!(o[0], json!({"raise": "MemoryNotFoundError"}));
    assert!(w.is_empty());
    assert_eq!(
        log,
        [json!(["load_one", OTHER])],
        "no caller for an unknown id"
    );
    let (_, _, log) = shown(json!({}));
    let order: Vec<&Value> = log.iter().take(4).map(|e| &e[0]).collect();
    assert_eq!(
        order,
        [
            "load_one",
            "caller_anchoring",
            "admission_of",
            "capture_origin"
        ]
    );
}

#[test]
fn a_legs_error_stops_before_the_links() {
    let (o, _, log) = shown(json!({
        "caller": {"cwd": "/w/a", "repo": "u"},
        "m": {
            "id": ID, "created": "2026-01-02T03:04:05Z", "updated": "2026-01-02T03:04:05Z",
            "scopes": ["global"], "confidence": "medium", "source": "explicit-statement",
            "body": "see src/a.py", "last_verified_at": "2026-03-01T00:00:00Z",
            "origin": {"repo": "u", "worktree_root": "/w/h"}
        },
        "passes": {"/w/a": {"raise": {"lookup": ["RuntimeError"]}}}
    }));
    if cfg!(unix) {
        assert_eq!(o, json!({"raise": "RuntimeError"}));
        assert_eq!(read(&log, "links_with_status"), None);
    }
}

/// POSIX only: `os.fsencode` on Windows encodes a lone surrogate
/// (surrogatepass), so there the reference answers the show.
#[test]
#[cfg(unix)]
fn the_origin_raises_after_the_links_and_before_the_objections() {
    let (o, _, log) = shown(json!({
        "m": {
            "id": ID, "created": "2026-01-02T03:04:05Z", "updated": "2026-01-02T03:04:05Z",
            "scopes": ["global"], "confidence": "medium", "source": "explicit-statement",
            "body": "b", "origin": {"repo_cps": [117, 0xD800]}
        }
    }));
    assert_eq!(o, json!({"raise": "UnicodeEncodeError"}));
    assert!(read(&log, "has_key").is_some());
    assert_eq!(read(&log, "contradicting"), None);
}

#[test]
fn a_self_link_is_not_a_reverse_link() {
    let (o, _, _) = shown(json!({"inbound": [["extends", ID, null]]}));
    assert_eq!(field(&o, "reverse_links"), None);
    let (o, _, _) = shown(json!({"inbound": [["extends", OTHER, null]]}));
    assert!(field(&o, "reverse_links").is_some());
}

#[test]
fn the_standing_question_rides_an_unanswered_record_while_asked() {
    let row = json!({"id": ID, "category": null, "updated": "2026-01-02T03:04:05+00:00",
        "scopes": ["global"], "recorded": null, "log_mac": null,
        "probability": null, "body_sha256": null});
    let (o, _, _) = shown(json!({"tau": true, "standing": [row]}));
    assert!(field(&o, "standing_question").is_some());
    let (o, _, log) = shown(json!({"tau": false, "standing": [row]}));
    assert_eq!(field(&o, "standing_question"), None);
    assert!(
        read(&log, "standing_rows") > read(&log, "contradicting"),
        "read for where it holds alone while not asked"
    );
}

#[test]
fn a_record_that_holds_in_every_project_says_so() {
    let row = |recorded: Value, scopes: Value| {
        json!({"id": ID, "category": null, "updated": "2026-01-02T03:04:05+00:00",
            "scopes": scopes, "recorded": recorded, "log_mac": null,
            "probability": null, "body_sha256": null})
    };
    let held = |row: Value| {
        let (o, _, _) = shown(json!({"standing": [row]}));
        field(&o, "holds_in").cloned()
    };
    assert_eq!(
        held(row(json!("global"), json!(["tools"]))),
        Some(json!("every project"))
    );
    assert_eq!(
        held(row(json!("global"), json!(["tools", "projects:a"]))),
        None
    );
    assert_eq!(held(row(json!("P001"), json!(["tools"]))), None);
    assert_eq!(held(row(json!(null), json!(["tools"]))), None);
}

#[test]
fn the_held_hint_is_verbatim() {
    let row = json!({"id": ID, "category": "ambient", "updated": "2026-01-02T03:04:05+00:00",
        "scopes": ["global"], "recorded": null, "log_mac": null,
        "probability": null, "body_sha256": null});
    let (o, _, _) = shown(json!({"tau": true, "standing": [row], "returned": [ID]}));
    assert_eq!(field(&o, "held"), Some(&json!(true)));
    let hint = format!(
        "This standing memory came back when what replaced it was removed or \
         unlinked, or by a restore. That does not make it a rule again: it is out \
         of force and not delivered. Do not state it as current. If the user wants \
         it gone: memory_remove(id=\"{ID}\", said=<the user's words>). If the user \
         says it holds: memory_update(id=\"{ID}\", standing=<0 to 1>), which reads \
         it against the rules in force."
    );
    assert_eq!(field(&o, "held_hint"), Some(&json!(hint)));
}

#[test]
fn a_keyless_open_never_applies_the_trust_rule() {
    let (o, _, _) = shown(json!({"key": false, "trust": ["synced", null]}));
    assert_eq!(field(&o, "trust_unavailable"), Some(&json!(true)));
    let status = field(&o, "verification").and_then(|v| field(v, "status"));
    assert_ne!(status, Some(&json!("remote")));
    let (o, _, _) = shown(json!({"trust": ["synced", null]}));
    let status = field(&o, "verification").and_then(|v| field(v, "status"));
    assert_eq!(status, Some(&json!("remote")));
}
