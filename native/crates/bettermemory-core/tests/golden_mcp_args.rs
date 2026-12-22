//! `mcp_args.jsonl` against `mcp_args`: each case's arguments through
//! `ToolArguments`, the validated values or the `ValidationError` text
//! (its URL lines put back after each `[type=` line) equal to the served
//! tool's; and the matrix, every parameter of every tool given every
//! palette value, by count, refusals and the SHA-256 of the answers in
//! order. Gated on pydantic-core, whose texts these are.

mod common;

use bettermemory_core::json::{dumps, loads, DumpOptions};
use bettermemory_core::mcp_args::ToolArguments;
use bettermemory_core::mcp_call::{Arguments, Call};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::tool_handlers::forwarders::*;
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use common::{hex, jsonl};
use serde_json::Value;
use sha2::{Digest, Sha256};

const FILE: &str = "mcp_args.jsonl";
const TOOLS: [&str; 9] = [
    SearchArgs::TOOL,
    ShowArgs::TOOL,
    WriteArgs::TOOL,
    UpdateArgs::TOOL,
    RemoveArgs::TOOL,
    VerifyArgs::TOOL,
    RecordUseArgs::TOOL,
    EpisodeArgs::TOOL,
    AdminArgs::TOOL,
];

fn fields(call: &Call) -> Vec<(&'static str, Option<&PyValue>)> {
    match call {
        Call::Search(a) => a.fields(),
        Call::Show(a) => a.fields(),
        Call::Write(a) => a.fields(),
        Call::Update(a) => a.fields(),
        Call::Remove(a) => a.fields(),
        Call::Verify(a) => a.fields(),
        Call::RecordUse(a) => a.fields(),
        Call::Episode(a) => a.fields(),
        Call::Admin(a) => a.fields(),
    }
}

fn answer(tool: &str, given: &PyValue) -> Result<String, PyStr> {
    let tool = TOOLS.into_iter().find(|t| *t == tool).expect("a tool");
    let call = ToolArguments.validate(tool, given)?;
    let kept = fields(&call)
        .into_iter()
        .filter_map(|(name, value)| Some((PyValue::str(name), value?.clone())))
        .collect();
    let text = dumps(&PyValue::Dict(kept), DumpOptions::DEFAULT).expect("dumps");
    Ok(to_string(&text).expect("ascii"))
}

fn value_of(spelled: &str) -> PyValue {
    loads(&cps(spelled)).expect("the row's value reads back")
}

fn restore(short: &str, url: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in short.split('\n') {
        out.push(line.to_owned());
        if let Some(at) = line.rfind("[type=") {
            let kind = line[at + "[type=".len()..].split(',').next().unwrap_or("");
            out.push(format!("    For further information visit {url}{kind}"));
        }
    }
    out.join("\n")
}

fn check_case(row: &Value, url: &str) {
    let given = value_of(row["arguments"].as_str().unwrap());
    match answer(row["tool"].as_str().unwrap(), &given) {
        Ok(values) => assert_eq!(Some(values.as_str()), row["values"].as_str()),
        Err(text) => {
            let want = restore(row["error"].as_str().expect("a refusal"), url);
            assert_eq!(to_string(&text).expect("UTF-8"), want);
        }
    }
}

fn check_matrix(row: &Value) {
    let palette: Vec<PyValue> = row["palette_hex"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            let h = h.as_str().unwrap();
            let bytes: Vec<u8> = (0..h.len() / 2)
                .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
                .collect();
            value_of(std::str::from_utf8(&bytes).unwrap())
        })
        .collect();
    let (mut digest, mut count, mut refused) = (Sha256::new(), 0u64, 0u64);
    for pair in row["base"].as_array().unwrap() {
        let tool = pair[0].as_str().unwrap();
        let base = value_of(pair[1].as_str().unwrap());
        let known = TOOLS.into_iter().find(|t| *t == tool).unwrap();
        let call = ToolArguments.validate(known, &base).expect("the base");
        for (name, _) in fields(&call) {
            for value in &palette {
                let PyValue::Dict(pairs) = &base else {
                    panic!("a base that is no dict");
                };
                let mut pairs = pairs.clone();
                let key = PyValue::str(name);
                match pairs.iter_mut().find(|(k, _)| *k == key) {
                    Some(pair) => pair.1 = value.clone(),
                    None => pairs.push((key, value.clone())),
                }
                let text = answer(tool, &PyValue::Dict(pairs)).unwrap_or_else(|text| {
                    refused += 1;
                    to_string(&text).expect("UTF-8")
                });
                digest.update(text.as_bytes());
                digest.update(b"\n");
                count += 1;
            }
        }
    }
    assert_eq!(Some(count), row["count"].as_u64());
    assert_eq!(Some(refused), row["refused"].as_u64());
    assert_eq!(
        Some(hex(&digest.finalize()).as_str()),
        row["sha256"].as_str()
    );
}

#[test]
fn every_tool_validates_its_arguments_as_the_served_model_does() {
    let rows = jsonl(FILE);
    let header = &rows[0];
    assert_eq!(header["fixture"], "mcp_args");
    let url = header["url"].as_str().expect("url");
    let test = "every_tool_validates_its_arguments_as_the_served_model_does";
    let mut ledger = Ledger::new(test, FILE);
    let mut cases = 0;
    for (i, row) in rows[1..].iter().enumerate() {
        if row["kind"] == "matrix" {
            ledger.case("matrix", || check_matrix(row));
        } else {
            cases += 1;
            ledger.case(format!("case {i}"), || check_case(row, url));
        }
    }
    assert_eq!(serde_json::json!(cases), header["rows"]);
    ledger.finish(cases + 1);
}
