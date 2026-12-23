//! Every case of `rule_targets.jsonl` against `rule_targets`: the
//! `shlex` lexer `tokens`, `strip_heredoc_bodies` and
//! `bash_authored_targets`, over written commands and a seeded sweep of
//! the lexer's special characters.

mod common;

use bettermemory_core::rule_targets::{bash_authored_targets, strip_heredoc_bodies, tokens};
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "rule_targets.jsonl";

fn texts(list: &[Vec<u32>]) -> Value {
    json!(list
        .iter()
        .map(|t| to_string(t).expect("UTF-8"))
        .collect::<Vec<_>>())
}

#[test]
fn rule_targets_every_case() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    let cases = &rows[1..];
    assert_eq!(header["cases"].as_u64().unwrap() as usize, cases.len());
    let mut ledger = Ledger::new("golden_rule_targets", FILE);
    for (i, row) in cases.iter().enumerate() {
        let text = cps(row["text"].as_str().unwrap());
        let label = format!("row {i} {} {:?}", row["k"], row["text"]);
        ledger.case(&label, || {
            let got = match row["k"].as_str().unwrap() {
                "tokens" => tokens(&text).map_or(Value::Null, |t| texts(&t)),
                "strip" => {
                    let (stripped, found) = strip_heredoc_bodies(&text);
                    json!([to_string(&stripped).unwrap(), found])
                }
                "bash" => texts(&bash_authored_targets(&text)),
                other => panic!("unknown row kind {other}"),
            };
            assert_eq!(got, row["o"], "{label}");
        });
    }
    ledger.finish(cases.len());
}
