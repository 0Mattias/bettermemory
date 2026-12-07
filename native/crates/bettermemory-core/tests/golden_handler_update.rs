//! Every case of `handler_update.jsonl` against `handler_update`: each
//! row's answer and every call it made to the scripted reads and the
//! recorder, in order.

mod common;

use common::handler_update::run;
use common::jsonl;
use common::parity::Ledger;
use serde_json::Value;

#[test]
fn handler_update_every_case() {
    let all = jsonl("handler_update.jsonl");
    let rows = &all[1..];
    assert_eq!(all[0]["cases"].as_u64(), Some(rows.len() as u64));
    let ledger = Ledger::new("golden_handler_update", "handler_update.jsonl");
    let mut failures = Vec::new();
    let mut kinds = std::collections::BTreeSet::new();
    for (i, r) in rows.iter().enumerate() {
        kinds.insert(r["k"].as_str().unwrap().to_owned());
        let (o, log) = run(r);
        let want_log = r.get("log").cloned().unwrap_or(Value::Array(Vec::new()));
        if o != r["o"] || Value::Array(log.clone()) != want_log {
            failures.push(format!(
                "#{i} {}: native {o} {log:?}\n reference {} {want_log}",
                r["k"], r["o"]
            ));
        }
    }
    assert!(!rows.is_empty());
    assert_eq!(kinds.len(), 9, "every kind of row is present: {kinds:?}");
    ledger.settle(rows.len(), &failures);
}
