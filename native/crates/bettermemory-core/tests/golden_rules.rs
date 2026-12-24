//! Every case of `rules.jsonl` against the native `rules`: the patterns'
//! texts, `first_paragraph`, `rule_text` and `reads_as_rule`
//! (`tests/contract/gen_rules.py`).

mod common;

use bettermemory_core::records::{Memory, Source};
use bettermemory_core::rules::{
    first_paragraph, reads_as_rule, rule_text, said_by_user, CLOSERS, DIRECTS_RE, LABELS_RE,
    LABEL_RE, LISTED_RE, PARAGRAPH_RE, STOPS,
};
use bettermemory_core::unicode::{cps, to_string};
use common::jsonl;
use common::lifetimes::memory;
use common::parity::Ledger;
use serde_json::{json, Value};

fn record(case: &Value) -> Memory {
    memory(&json!({
        "c": case["c"],
        "src": case["src"],
        "s": ["global"],
        "b": case["b"],
        "u": "2026-01-02T03:04:05+00:00",
    }))
}

fn answer(case: &Value) -> Value {
    match case["k"].as_str().expect("k") {
        "para" => {
            let body = cps(case["b"].as_str().expect("b"));
            json!(to_string(&first_paragraph(&body)).expect("text"))
        }
        "text" => {
            let body = cps(case["b"].as_str().expect("b"));
            json!(to_string(&rule_text(&body)).expect("text"))
        }
        "rule" => json!(reads_as_rule(&record(case))),
        other => panic!("unknown kind {other}"),
    }
}

#[test]
fn rules_every_case() {
    let name = "rules.jsonl";
    let lines = jsonl(name);
    let header = &lines[0];
    assert_eq!(header["paragraph"], PARAGRAPH_RE);
    assert_eq!(header["label"], LABEL_RE);
    assert_eq!(header["labels"], LABELS_RE);
    assert_eq!(header["listed"], LISTED_RE);
    assert_eq!(header["closers"], CLOSERS);
    assert_eq!(header["stops"], STOPS);
    assert_eq!(header["directs"], DIRECTS_RE);
    let mut user: Vec<&str> = Source::MEMBERS
        .iter()
        .map(|(value, _)| *value)
        .filter(|value| said_by_user(&record(&json!({"c": null, "src": value, "b": "b"}))))
        .collect();
    user.sort_unstable();
    assert_eq!(header["user"], json!(user));
    let in_file = header["cases"].as_u64().expect("cases") as usize;
    assert_eq!(in_file, lines.len() - 1);
    let mut ledger = Ledger::new("rules_every_case", name);
    for (i, case) in lines[1..].iter().enumerate() {
        ledger.case(format!("case {i} ({})", case["k"]), || {
            assert_eq!(answer(case), case["r"], "{name} case {i}: {case}");
        });
    }
    ledger.finish(in_file);
}
