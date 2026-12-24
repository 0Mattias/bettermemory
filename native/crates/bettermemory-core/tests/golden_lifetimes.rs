//! Every case of `lifetimes.jsonl` against the native `lifetimes`: the day
//! counts, `key_of`, `lifetime_days` and `has_lapsed`
//! (`tests/contract/gen_lifetimes.py`).

mod common;

use bettermemory_core::lifetimes::{
    has_lapsed, key_of, lifetime_days, FACT_DAYS, HUNCH_DAYS, KEY_SCOPE, STATE_DAYS,
};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use common::jsonl;
use common::lifetimes::{at, memory};
use common::parity::Ledger;
use serde_json::{json, Value};

fn answer(case: &Value) -> Value {
    match case["k"].as_str().expect("k") {
        "key" => {
            let scopes: Vec<PyStr> = case["s"]
                .as_array()
                .expect("s")
                .iter()
                .map(|scope| cps(scope.as_str().expect("a scope")))
                .collect();
            json!(key_of(&scopes).map(|name| to_string(name).expect("text")))
        }
        "days" => json!(lifetime_days(&memory(&case["m"]))),
        "lapsed" => json!(has_lapsed(
            &memory(&case["m"]),
            case["a"].as_f64(),
            case["l"].as_str().map(at).as_ref(),
            &at(case["n"].as_str().expect("n")),
        )),
        other => panic!("unknown kind {other}"),
    }
}

#[test]
fn lifetimes_every_case() {
    let name = "lifetimes.jsonl";
    let lines = jsonl(name);
    let header = &lines[0];
    assert_eq!(
        header["days"],
        json!({"fact": FACT_DAYS, "hunch": HUNCH_DAYS, "state": STATE_DAYS})
    );
    assert_eq!(header["key_scope"], KEY_SCOPE);
    let in_file = header["cases"].as_u64().expect("cases") as usize;
    assert_eq!(in_file, lines.len() - 1);
    let mut ledger = Ledger::new("lifetimes_every_case", name);
    for (i, case) in lines[1..].iter().enumerate() {
        ledger.case(format!("case {i} ({})", case["k"]), || {
            assert_eq!(answer(case), case["r"], "{name} case {i}: {case}");
        });
    }
    ledger.finish(in_file);
}
