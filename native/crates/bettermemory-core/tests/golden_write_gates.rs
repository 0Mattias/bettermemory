//! Every case of `write_gates.jsonl` and `write_gates_unicode.jsonl`
//! against `write_gates`: the credential, control-token and transient
//! gates over a fresh context each, their result (the refusal's response
//! and event as ordered pairs) and the context's lists afterwards; and the
//! hints the header records.

mod common;

use bettermemory_core::write_gates::{CONTROL_TOKEN_HINT, CREDENTIAL_HINT, TRANSIENT_HINT};
use common::write_gates::check;

fn every_case(name: &str) {
    let lines = common::jsonl(name);
    let (header, rows) = lines.split_first().expect("a header");
    let mut checked = 0;
    let mut bad = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        for b in check(row) {
            bad.push(format!("row {i} ({}): {b}", row["body"]));
        }
        checked += 1;
    }
    assert!(bad.is_empty(), "{name}:\n{}", bad.join("\n"));
    let cases = usize::try_from(header["cases"].as_u64().expect("cases")).expect("usize");
    common::assert_count(name, checked, cases);
}

#[test]
fn write_gates_every_case() {
    every_case("write_gates.jsonl");
}

#[test]
fn write_gates_unicode_every_case() {
    every_case("write_gates_unicode.jsonl");
}

#[test]
fn the_hints_are_the_reference_s() {
    let lines = common::jsonl("write_gates.jsonl");
    let hints = &lines[0]["hints"];
    assert_eq!(hints["credential"], CREDENTIAL_HINT);
    assert_eq!(hints["control"], CONTROL_TOKEN_HINT);
    assert_eq!(hints["transient"], TRANSIENT_HINT);
}
