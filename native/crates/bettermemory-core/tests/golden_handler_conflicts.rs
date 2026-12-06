//! Every case of `handler_conflicts.jsonl` against `handler_conflicts`:
//! `memory_conflicts` over the scripted store (each answer, the recorder's
//! rows, the store's calls in order, the turn, the links and the table
//! after, the warnings), `_sides`, `_pending_hint`, and the seeded sweep
//! of `_sides` by count and SHA-256. A row carrying `difference` holds
//! this build's answer where it differs from the reference (the header's
//! `stated_differences`).

mod common;

use bettermemory_core::handler_conflicts::{pending_hint, sides, SHARED_LEAD_CHARS};
use bettermemory_core::pyvalue::PyValue;
use common::conflicts_queue::{enc, tv};
use common::handler_conflicts::run_case;
use common::parity::Ledger;
use common::{cps_of, hex, jsonl};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const A: &str = "01JF8ZQ0000000000000000001";
const B: &str = "01JF8ZQ0000000000000000002";

fn text(v: &Value) -> Vec<u32> {
    match v {
        Value::String(s) => s.chars().map(u32::from).collect(),
        other => cps_of(&other["cps"]),
    }
}

fn sides_of(a: &[u32], b: &[u32]) -> PyValue {
    let (ia, ib): (Vec<u32>, Vec<u32>) = (
        A.chars().map(u32::from).collect(),
        B.chars().map(u32::from).collect(),
    );
    sides((&ia, a), (&ib, b))
}

/// `gen_pyre_tree.Lcg`.
struct Lcg(u64);

impl Lcg {
    fn draw(&mut self) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize
    }
}

fn sweep_text(lcg: &mut Lcg, alphabet: &[Vec<u32>]) -> Vec<u32> {
    let len = lcg.draw() % 90;
    let mut out = Vec::new();
    for _ in 0..len {
        out.extend_from_slice(&alphabet[lcg.draw() % alphabet.len()]);
    }
    out
}

fn summaries(v: &PyValue) -> Vec<Vec<u32>> {
    let PyValue::Dict(pair) = v else {
        panic!("sides answers a dict")
    };
    pair.iter()
        .map(|(_, side)| {
            let PyValue::Dict(fields) = side else {
                panic!("a side is a dict")
            };
            match &fields[1].1 {
                PyValue::Str(t) => t.clone(),
                other => panic!("a summary that is no str: {other:?}"),
            }
        })
        .collect()
}

fn sweep(case: &Value) -> Value {
    let alphabet: Vec<Vec<u32>> = case["alphabet"]
        .as_array()
        .expect("alphabet")
        .iter()
        .map(text)
        .collect();
    let mut lcg = Lcg(case["seed"].as_u64().expect("seed"));
    let count = case["count"].as_u64().expect("count");
    let mut digest = Sha256::new();
    for _ in 0..count {
        let stem = sweep_text(&mut lcg, &alphabet);
        let mut a = stem.clone();
        a.extend(sweep_text(&mut lcg, &alphabet));
        let mut b = stem;
        b.extend(sweep_text(&mut lcg, &alphabet));
        let line = serde_json::to_string(&summaries(&sides_of(&a, &b))).expect("json");
        digest.update(line.as_bytes());
        digest.update(b"\n");
    }
    let mut out = case.clone();
    out["sha256"] = json!(hex(&digest.finalize()));
    out
}

fn answer(case: &Value, header: &Value) -> Value {
    let mut out = case.clone();
    match case["q"].as_str().expect("q") {
        "h" => return run_case(case, header),
        "sides" => out["r"] = enc(&sides_of(&text(&case["a"]), &text(&case["b"]))),
        "hint" => {
            let omitted = case["omitted"].as_u64().expect("omitted") as usize;
            let listed = case["listed"].as_bool().expect("listed");
            let gc = case["gc"].as_u64().map(|n| n as usize);
            out["r"] = match pending_hint(omitted, listed, gc) {
                Some(t) => tv(&t),
                None => Value::Null,
            };
        }
        "sweep" => return sweep(case),
        other => panic!("an unknown case kind {other}"),
    }
    out
}

#[test]
fn handler_conflicts_every_case() {
    let name = "handler_conflicts.jsonl";
    let lines = jsonl(name);
    let header = &lines[0];
    assert_eq!(header["shared_lead_chars"], json!(SHARED_LEAD_CHARS));
    let in_file = header["cases"].as_u64().expect("cases") as usize;
    assert_eq!(in_file, lines.len() - 1, "{name}: header count");
    let stated = header["stated_differences"]
        .as_object()
        .expect("stated_differences");
    let mut differing = 0;
    let mut ledger = Ledger::new("handler_conflicts_every_case", name);
    for (i, case) in lines[1..].iter().enumerate() {
        if let Some(id) = case.get("difference") {
            let id = id.as_str().expect("a difference id");
            assert!(stated.contains_key(id), "{name} case {i}: {id} unstated");
            differing += 1;
        }
        let label = case
            .get("n")
            .map_or_else(|| case["q"].to_string(), Value::to_string);
        ledger.case(format!("case {i} ({label})"), || {
            assert_eq!(answer(case, header), *case, "{name} case {i}");
        });
    }
    ledger.finish(in_file);
    assert!(
        stated.is_empty() || differing > 0,
        "{name}: the header states differences no row carries"
    );
}
