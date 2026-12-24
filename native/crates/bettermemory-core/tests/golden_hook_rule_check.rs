//! `hook_rule_check.jsonl` against `rule_check` and `outside_label`: the
//! rule lines of each body, each reason rendered, each line's sha, and
//! each ledger's file name and text, value for value.

mod common;

use bettermemory_core::outside_label::line_sha;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::rule_check::{
    ledger_name, ledger_text, render_reason, rule_lines, RuleLine,
};
use bettermemory_core::unicode::{cps, to_string};
use common::{assert_count, jsonl};
use serde_json::{json, Value};

const FILE: &str = "hook_rule_check.jsonl";

fn text(v: &Value) -> PyStr {
    cps(v.as_str().unwrap())
}

fn texts(v: &Value) -> Vec<PyStr> {
    v.as_array().unwrap().iter().map(text).collect()
}

fn shown(items: &[PyStr]) -> Value {
    json!(items
        .iter()
        .map(|t| to_string(t).unwrap())
        .collect::<Vec<_>>())
}

#[test]
fn every_row_answers_as_the_reference() {
    let rows = jsonl(FILE);
    let body: Vec<&Value> = rows.iter().skip(1).collect();
    assert_eq!(rows[0]["rows"].as_u64().unwrap() as usize, body.len());
    let mut wrong = Vec::new();
    let mut checked = 0;
    for row in &body {
        match row["kind"].as_str().unwrap() {
            "lines" => {
                let got = shown(&rule_lines(&text(&row["body"])).unwrap());
                if got != row["lines"] {
                    wrong.push(format!("lines {}: {got} != {}", row["body"], row["lines"]));
                }
            }
            "reason" => {
                let rules: Vec<RuleLine> = row["rules"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| RuleLine {
                        memory_id: text(&r[0]),
                        text: text(&r[1]),
                        provenance: text(&r[2]),
                    })
                    .collect();
                let got = to_string(&render_reason(&rules, &texts(&row["targets"]))).unwrap();
                if json!(got) != row["reason"] {
                    wrong.push(format!("reason {}: {got:?}", row["rules"]));
                }
            }
            "sha" => {
                let got = line_sha(&text(&row["line"])).map(|s| to_string(&s).unwrap());
                if json!(got) != row["sha"] {
                    wrong.push(format!("sha {}: {got:?}", row["line"]));
                }
            }
            "ledger" => {
                let name = ledger_name(&text(&row["root"]), &text(&row["session"])).unwrap();
                if json!(name) != row["name"] {
                    wrong.push(format!("name {}: {name}", row["root"]));
                }
                let ledger = row["ledger"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (cps(k), texts(v)))
                    .collect();
                let got = to_string(&ledger_text(&ledger)).unwrap();
                if json!(got) != row["text"] {
                    wrong.push(format!("ledger {}: {got}", row["ledger"]));
                }
            }
            other => panic!("a row of kind {other}"),
        }
        checked += 1;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_count(FILE, checked, body.len());
}
