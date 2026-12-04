//! Hostile input to `memory_show` over the golden runner's scripted
//! effects: a huge body, ids no store holds (the empty id, an unknown
//! one, one of the last code point and a NUL), many inbound links, many
//! drifted paths and many contradicting ids. No panic, and the time
//! grows linearly in the inbound links.

mod common;
mod timing;

use bettermemory_core::fsdata::Flavour;
use common::handler_show::run;
use serde_json::{json, Value};

const ID: &str = "01JF8ZQ0000000000000000001";

fn header() -> Value {
    json!({
        "clock": ["2026-03-04T05:06:07+00:00", "2026-03-04T05:06:08+00:00"],
        "stale_days": 30,
        "sid": "sess_fixture"
    })
}

fn case(body: &str, extra: Value) -> Value {
    let mut c = json!({
        "m": {
            "id": ID,
            "created": "2026-01-02T03:04:05Z",
            "updated": "2026-01-02T03:04:05Z",
            "scopes": ["global"],
            "confidence": "medium",
            "source": "explicit-statement",
            "body": body
        },
        "shows": [ID],
        "trust": ["local", null]
    });
    for (k, v) in extra.as_object().unwrap() {
        c[k] = v.clone();
    }
    c
}

fn shown(c: &Value) -> Value {
    run(&header(), c, Flavour::Posix).0[0].clone()
}

fn answered(v: &Value) -> bool {
    v.get("d").is_some()
}

#[test]
fn a_huge_body_and_odd_ids_do_not_panic() {
    let body = "x/y.py ".repeat(200_000);
    assert!(answered(&shown(&case(&body, json!({})))));
    let missing = case("b", json!({"shows": ["no-such-id"]}));
    assert_eq!(shown(&missing), json!({"raise": "MemoryNotFoundError"}));
    let empty = case("b", json!({"shows": [""]}));
    assert_eq!(shown(&empty), json!({"raise": "MemoryNotFoundError"}));
    let odd = case("b", json!({"shows": ["\u{10FFFF}\u{0}"]}));
    assert_eq!(shown(&odd), json!({"raise": "MemoryNotFoundError"}));
}

#[test]
fn many_paths_and_contradictions_do_not_panic() {
    let paths: Vec<String> = (0..20_000).map(|i| format!("src/p{i}.py")).collect();
    let contra: Vec<String> = (0..20_000).map(|i| format!("01JF8ZQ{i:019}")).collect();
    let c = case(
        "b",
        json!({
            "drift": {"checked": paths, "missing": paths[..10_000]},
            "contra": contra
        }),
    );
    assert!(answered(&shown(&c)));
}

#[test]
fn the_links_grow_linearly_in_the_inbound_rows() {
    let make = |n: usize| {
        let inbound: Vec<Value> = (0..n)
            .map(|i| json!(["extends", format!("01JF8ZQ{i:019}"), null]))
            .collect();
        case("b", json!({"inbound": inbound}))
    };
    let (small, large) = (make(2_000), make(20_000));
    let once = |c: &Value| assert!(answered(&shown(c)));
    timing::grows_within(
        "inbound links",
        timing::TENFOLD,
        &mut || timing::once(|| once(&small)),
        &mut || timing::once(|| once(&large)),
    );
}
