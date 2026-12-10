//! `mcp_message.jsonl` against `mcp_message`: each row's value (read back
//! with `json::loads`, as `json.dumps` wrote what `from_json` gave)
//! through `validate`, its member and `model_dump(exclude_unset=True)`
//! text, or its `ValidationError` text (whole, or by length and SHA-256),
//! equal to the reference's; the matrix row's cases rebuilt in its order
//! and compared by count, SHA-256 and the member of each. Gated on
//! pydantic-core, whose texts these are.

mod common;

use bettermemory_core::json::{dumps, loads, DumpOptions};
use bettermemory_core::mcp_message::{validate, Message, Refused};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use common::{hex, jsonl};
use serde_json::Value;
use sha2::{Digest, Sha256};

const FILE: &str = "mcp_message.jsonl";

fn text(value: &PyValue) -> String {
    to_string(&dumps(value, DumpOptions::DEFAULT).expect("dumps")).expect("ascii")
}

fn value_of(spelled: &str) -> PyValue {
    loads(&cps(spelled)).expect("the row's value reads back")
}

/// The answer as the generator spells it: the member and the dump, or the
/// error text.
fn answer(raw: &PyValue) -> Result<(String, String), PyStr> {
    match validate(raw) {
        Ok(m) => Ok((m.kind().to_owned(), text(&m.dump()))),
        Err(Refused::Invalid(t)) => Err(t),
        Err(Refused::NotPorted(why)) => panic!("declined a value from_json gives: {why}"),
    }
}

fn letter(m: &str) -> char {
    match m {
        "JSONRPCRequest" => 'R',
        "JSONRPCNotification" => 'N',
        "JSONRPCResponse" => 'S',
        "JSONRPCError" => 'E',
        other => panic!("{other}"),
    }
}

fn check_row(row: &Value) {
    let raw = value_of(row["value"].as_str().unwrap());
    match answer(&raw) {
        Ok((kind, dump)) => {
            assert_eq!(Some(kind.as_str()), row["kind"].as_str());
            assert_eq!(Some(dump.as_str()), row["dump"].as_str());
        }
        Err(t) => {
            assert!(row.get("kind").is_none(), "refused a valid message");
            let got = to_string(&t).expect("UTF-8");
            if let Some(want) = row.get("error") {
                assert_eq!(Some(got.as_str()), want.as_str());
            } else {
                assert_eq!(serde_json::json!(t.len()), row["error_len"]);
                let digest = hex(&Sha256::digest(got.as_bytes()));
                assert_eq!(Some(digest.as_str()), row["error_sha256"].as_str());
            }
        }
    }
}

/// The matrix's cases in the generator's order (`itertools.product`, the
/// first key slowest), each a dict of the keys not left out.
fn matrix_cases(matrix: &Value) -> Vec<PyValue> {
    let keys: Vec<(&str, Vec<Option<PyValue>>)> = matrix
        .as_array()
        .unwrap()
        .iter()
        .map(|k| {
            let values = k[1].as_array().unwrap();
            let values = values.iter().map(|v| v.as_str().map(value_of)).collect();
            (k[0].as_str().unwrap(), values)
        })
        .collect();
    let mut cases: Vec<Vec<(PyValue, PyValue)>> = vec![Vec::new()];
    for (key, values) in &keys {
        let mut next = Vec::with_capacity(cases.len() * values.len());
        for case in &cases {
            for v in values {
                let mut c = case.clone();
                if let Some(v) = v {
                    c.push((PyValue::str(key), v.clone()));
                }
                next.push(c);
            }
        }
        cases = next;
    }
    cases.into_iter().map(PyValue::Dict).collect()
}

fn check_matrix(row: &Value) {
    let cases = matrix_cases(&row["matrix"]);
    let mut hash = Sha256::new();
    let mut kinds = String::new();
    for raw in &cases {
        let line = match answer(raw) {
            Ok((kind, dump)) => {
                kinds.push(letter(&kind));
                format!("ok {kind} {dump}")
            }
            Err(t) => {
                kinds.push('x');
                format!("err {}", to_string(&t).expect("UTF-8"))
            }
        };
        hash.update(line.as_bytes());
        hash.update(b"\n");
    }
    assert_eq!(serde_json::json!(cases.len()), row["count"]);
    let want = row["kinds"].as_str().unwrap();
    let first = kinds.chars().zip(want.chars()).position(|(a, b)| a != b);
    assert_eq!(kinds, want, "first difference at case {first:?}");
    assert_eq!(Some(hex(&hash.finalize()).as_str()), row["sha256"].as_str());
}

#[test]
fn every_message_is_read_as_the_reference_reads_it() {
    let rows = jsonl(FILE);
    let header = &rows[0];
    assert_eq!(header["fixture"], "mcp_message");
    let mut ledger = Ledger::new("every_message_is_read_as_the_reference_reads_it", FILE);
    let mut checked = 0;
    for row in &rows[1..] {
        checked += 1;
        if row.get("matrix").is_some() {
            ledger.case("matrix", || check_matrix(row));
        } else {
            let name = row["name"].as_str().unwrap().to_owned();
            ledger.case(name, || check_row(row));
        }
    }
    assert_eq!(serde_json::json!(checked), header["cases"]);
    ledger.finish(checked);
}

#[test]
fn the_kinds_cover_every_member_and_the_error() {
    let rows = jsonl(FILE);
    let mut seen = [false; 5];
    for row in &rows[1..] {
        if row.get("matrix").is_some() {
            continue;
        }
        let i = match row["kind"].as_str() {
            Some("JSONRPCRequest") => 0,
            Some("JSONRPCNotification") => 1,
            Some("JSONRPCResponse") => 2,
            Some("JSONRPCError") => 3,
            _ => 4,
        };
        seen[i] = true;
    }
    assert_eq!(seen, [true; 5]);
    // A request's unset params is absent from its dump.
    let m = Message::Request {
        id: bettermemory_core::mcp_message::RequestId::Int("1".into()),
        method: cps("m"),
        params: None,
    };
    assert_eq!(
        text(&m.dump()),
        r#"{"jsonrpc": "2.0", "id": 1, "method": "m"}"#
    );
}
