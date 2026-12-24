//! Every case of `rule_line.jsonl`: the rule lines of a body, the hash and
//! the spellings of each, and which of them the user typed.

mod common;

use bettermemory_core::daemon_hooks::Heard;
use bettermemory_core::outside_input::owner_lines;
use bettermemory_core::rule_line::{line_sha, rule_lines, spellings};
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "rule_line.jsonl";

fn texts(list: &[Vec<u32>]) -> Value {
    json!(list
        .iter()
        .map(|t| to_string(t).expect("UTF-8"))
        .collect::<Vec<_>>())
}

#[test]
fn rule_line_every_case() {
    let rows = common::jsonl(FILE);
    let (header, cases) = rows.split_first().unwrap();
    assert_eq!(header["cases"].as_u64().unwrap() as usize, cases.len());
    let (store, checkout) = (cps("/store/memory.sqlite"), cps("/w"));
    let mut ledger = Ledger::new("golden_rule_line", FILE);
    for (i, row) in cases.iter().enumerate() {
        let body = cps(row["body"].as_str().unwrap());
        let label = format!("row {i} {:?}", row["body"]);
        ledger.case(&label, || {
            let heard = Heard::new();
            for typed in row["typed"].as_array().unwrap() {
                let typed = cps(typed.as_str().unwrap());
                heard.words.remember(&store, &checkout, &typed);
            }
            let lines = rule_lines(&body);
            assert_eq!(texts(&lines), row["lines"], "{label}");
            let shas: Vec<_> = lines.iter().map(|l| line_sha(l).unwrap()).collect();
            assert_eq!(texts(&shas), row["shas"], "{label}");
            let spelled: Vec<Value> = lines.iter().map(|l| texts(&spellings(l))).collect();
            assert_eq!(json!(spelled), row["spellings"], "{label}");
            let owner = owner_lines(&heard, &store, Some(&checkout), &body);
            assert_eq!(texts(&owner), row["owner"], "{label}");
        });
    }
    ledger.finish(cases.len());
}
