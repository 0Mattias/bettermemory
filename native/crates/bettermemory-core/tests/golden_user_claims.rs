//! Every case of `user_claims.jsonl` (not gated) and
//! `user_claims_unicode.jsonl` (gated on the Unicode version) against the
//! native `user_claims`: each pattern's text and flags, `_sentence_spans`,
//! `_find_user_claims`, `UserClaimGate.evaluate` with the context's list
//! afterwards, the hostile bodies, and the seeded sweeps by count and
//! digest. The spelling of rows is the generator's
//! (`tests/contract/gen_user_claims.py`).

mod common;

use bettermemory_core::pyre::regex::Regex;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::Category;
use bettermemory_core::unicode;
use bettermemory_core::user_claims as uc;
use bettermemory_core::write_gates::UserClaimHit;
use common::parity::Ledger;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// A text of the fixture: a string or `{"cps": [...]}`.
fn s(v: &Value) -> PyStr {
    match v {
        Value::String(t) => unicode::cps(t),
        other => common::cps_of(&other["cps"]),
    }
}

/// The generator's `_s`.
fn text(t: &[u32]) -> Value {
    if t.iter().any(|c| (0xD800..=0xDFFF).contains(c)) {
        return json!({ "cps": t });
    }
    Value::String(unicode::to_string(t).expect("no surrogate"))
}

/// The generator's `_v`.
fn value(v: &PyValue) -> Value {
    match v {
        PyValue::Str(t) => text(t),
        PyValue::Bool(b) => Value::Bool(*b),
        PyValue::List(items) => Value::Array(items.iter().map(value).collect()),
        PyValue::Dict(pairs) => json!({
            "dict": pairs.iter().map(|(k, x)| json!([value(k), value(x)])).collect::<Vec<_>>()
        }),
        other => panic!("not a value the gate answers: {other:?}"),
    }
}

fn hits_value(hits: &[UserClaimHit]) -> Value {
    Value::Array(
        hits.iter()
            .map(|h| json!([text(&h.phrase), text(&h.sentence)]))
            .collect(),
    )
}

fn find(body: &[u32]) -> Value {
    hits_value(&uc::find_user_claims(body).expect("every pattern builds"))
}

fn category(name: &str) -> Category {
    Category::MEMBERS
        .iter()
        .find(|(v, _)| *v == name)
        .map(|(_, c)| *c)
        .unwrap_or_else(|| panic!("no category {name}"))
}

fn check_gate(r: &Value) {
    let pre = vec![UserClaimHit {
        phrase: unicode::cps("pre"),
        sentence: unicode::cps("pre"),
    }];
    let scopes = PyValue::List(
        r["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| PyValue::Str(s(x)))
            .collect(),
    );
    let verdict = uc::user_claim_gate(
        category(r["cat"].as_str().unwrap()),
        &common::text_field(r, "t"),
        &scopes,
        r["ack"].as_bool().unwrap(),
    )
    .expect("every pattern builds");
    let got = match &verdict.reject {
        None => json!("continue"),
        Some(reject) => json!({
            "response": value(&reject.response),
            "event": reject
                .event_kwargs
                .iter()
                .map(|(k, x)| json!([k, value(x)]))
                .collect::<Vec<_>>(),
        }),
    };
    assert_eq!(got, r["r"]);
    let after = verdict.hits.unwrap_or(pre);
    assert_eq!(hits_value(&after), r["hits"]);
}

fn lcg(state: u64) -> u64 {
    state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407)
}

fn pick(state: u64, len: usize) -> usize {
    ((state >> 33) % len as u64) as usize
}

/// The generator's `sweep_bodies`.
fn sweep_bodies(r: &Value) -> Vec<PyStr> {
    let list = |name: &str| -> Vec<PyStr> { r[name].as_array().unwrap().iter().map(s).collect() };
    let (words, seps) = (list("words"), list("seps"));
    let most = r["most"].as_u64().unwrap();
    let mut state = r["seed"].as_u64().unwrap();
    (0..r["count"].as_u64().unwrap())
        .map(|_| {
            state = lcg(state);
            let n = 1 + (state >> 33) % most;
            let mut body = Vec::new();
            for _ in 0..n {
                state = lcg(state);
                body.extend_from_slice(&words[pick(state, words.len())]);
                state = lcg(state);
                body.extend_from_slice(&seps[pick(state, seps.len())]);
            }
            body
        })
        .collect()
}

/// UTF-8 with surrogates passed through, as `surrogatepass` writes them.
fn utf8(t: &[u32], out: &mut Vec<u8>) {
    for &c in t {
        let mut buf = [0u8; 4];
        match char::from_u32(c) {
            Some(ch) => out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes()),
            None => out.extend_from_slice(&[
                0xE0 | (c >> 12) as u8,
                0x80 | ((c >> 6) & 0x3F) as u8,
                0x80 | (c & 0x3F) as u8,
            ]),
        }
    }
}

fn check_sweep(r: &Value) {
    let bodies = sweep_bodies(r);
    let mut h = Sha256::new();
    let (mut hits, mut with) = (0u64, 0u64);
    for body in &bodies {
        let found = uc::find_user_claims(body).expect("every pattern builds");
        hits += found.len() as u64;
        with += u64::from(!found.is_empty());
        for hit in &found {
            let mut line = Vec::new();
            utf8(&hit.phrase, &mut line);
            line.push(0x1F);
            utf8(&hit.sentence, &mut line);
            line.push(b'\n');
            h.update(&line);
        }
        h.update([0u8]);
    }
    assert_eq!(bodies.len() as u64, r["count"].as_u64().unwrap());
    assert_eq!(hits, r["hits"].as_u64().unwrap(), "hits");
    assert_eq!(with, r["bodies"].as_u64().unwrap(), "bodies with a hit");
    assert_eq!(common::hex(&h.finalize()), r["sha"].as_str().unwrap());
}

fn check_pattern(r: &Value) {
    let id = r["id"].as_str().unwrap();
    let &(_, pattern, flags) = uc::PATTERNS
        .iter()
        .find(|(name, _, _)| *name == id)
        .unwrap_or_else(|| panic!("no pattern {id}"));
    assert_eq!(pattern, r["p"].as_str().unwrap(), "{id}");
    let built = Regex::new_str(pattern, flags).expect("the engine builds it");
    assert_eq!(u64::from(built.flags()), r["f"].as_u64().unwrap(), "{id}");
}

fn check(r: &Value) {
    match r["k"].as_str().unwrap() {
        "pat" => check_pattern(r),
        "spans" => {
            let got = uc::sentence_spans(&common::text_field(r, "t")).expect("it builds");
            assert_eq!(json!(got), r["o"]);
        }
        "find" => assert_eq!(find(&common::text_field(r, "t")), r["o"]),
        "gate" => check_gate(r),
        "rep" => {
            let n = r["n"].as_u64().unwrap() as usize;
            let body = [s(&r["head"]), s(&r["unit"]).repeat(n), s(&r["tail"])].concat();
            assert_eq!(find(&body), r["o"]);
        }
        "sweep" => check_sweep(r),
        other => panic!("unknown row kind {other}"),
    }
}

fn run(test: &str, file: &str) -> Vec<Value> {
    let lines = common::jsonl(file);
    let rows = &lines[1..];
    assert_eq!(lines[0]["cases"].as_u64().unwrap() as usize, rows.len());
    assert!(!rows.is_empty());
    let mut ledger = Ledger::new(test, file);
    for (i, r) in rows.iter().enumerate() {
        let shown: String = r.to_string().chars().take(200).collect();
        ledger.case(format!("line {} {shown}", i + 2), || check(r));
    }
    ledger.finish(rows.len());
    rows.to_vec()
}

fn kinds(rows: &[Value], kind: &str) -> usize {
    rows.iter().filter(|r| r["k"] == kind).count()
}

#[test]
fn user_claims_every_case() {
    let rows = run("user_claims_every_case", "user_claims.jsonl");
    let ids: Vec<&str> = rows
        .iter()
        .filter(|r| r["k"] == "pat")
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    let mine: Vec<&str> = uc::PATTERNS.iter().map(|(id, _, _)| *id).collect();
    assert_eq!(ids, mine, "the file pins every pattern, in order");
    for kind in ["spans", "find", "gate", "rep", "sweep"] {
        assert!(kinds(&rows, kind) > 0, "no {kind} row");
    }
}

#[test]
fn user_claims_unicode_every_case() {
    let rows = run(
        "user_claims_unicode_every_case",
        "user_claims_unicode.jsonl",
    );
    for kind in ["spans", "find", "gate", "sweep"] {
        assert!(kinds(&rows, kind) > 0, "no {kind} row");
    }
}

/// The event's keys, in the reference's order, on every refusal the file
/// holds.
#[test]
fn the_event_keys_are_in_the_reference_s_order() {
    let rows = common::jsonl("user_claims.jsonl");
    let mut seen = 0;
    for r in rows
        .iter()
        .filter(|r| r["k"] == "gate" && r["r"] != "continue")
    {
        let keys: Vec<&str> = r["r"]["event"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p[0].as_str().unwrap())
            .collect();
        assert_eq!(
            keys,
            ["status", "scopes", "forced", "category", "claim_phrases"]
        );
        seen += 1;
    }
    assert!(seen > 0);
}
