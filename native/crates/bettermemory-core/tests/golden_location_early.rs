//! Every case of `location_early.jsonl` (class i): `_earlier_tree` and
//! `_machineless` with the generator's recording doubles, and the live
//! `view_path` over paths that do not encode or are spelled otherwise than
//! their bytes decode, against `location_early`. No row states a
//! difference: the port answers as the reference on every one.

mod common;
mod location_early_support;

use common::jsonl;
use common::parity::Ledger;
use location_early_support::{run_earlier, run_machineless, run_view_path};
use serde_json::Value;

fn run(c: &Value) -> Value {
    match c["k"].as_str().unwrap() {
        "earlier" => run_earlier(c),
        "machineless" => run_machineless(c),
        "view_path" => run_view_path(c),
        other => panic!("unknown kind {other}"),
    }
}

#[test]
fn location_early_every_case() {
    let file = "location_early.jsonl";
    let lines = jsonl(file);
    let header = &lines[0];
    let cases = &lines[1..];
    assert_eq!(header["cases"].as_u64(), Some(cases.len() as u64));
    assert!(!cases.is_empty(), "{file}: no case");
    assert!(header.get("stated_differences").is_none(), "{file}");
    let mut ledger = Ledger::new("location_early_every_case", file);
    for (i, c) in cases.iter().enumerate() {
        assert!(c.get("difference").is_none(), "#{i}");
        ledger.case(format!("#{i}"), || assert_eq!(run(c), c["r"], "#{i}: {c}"));
    }
    ledger.finish(cases.len());
}
