//! `verify_spelling_layout.jsonl`: `git_bool`, `literal_pathspecs`,
//! `spelled` and `literal_floor` over git, the root, the pairs reader and
//! the discovery refusal scripted as the generator scripts them (every
//! call compared in order, with the failures counted), and
//! `_single_line_assignments` over each source; and
//! `verify_spelling_layout_python.jsonl`: `git_bool` over every code point
//! in five templates (a count and a digest) and the sources whose parse
//! follows the release.

mod common;

use bettermemory_core::origin_patch::MAX_PATCH_STREAM_BYTES;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::symbols::MAX_MODULE_BYTES;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_layout::{single_line_assignments, LayoutError};
use bettermemory_core::verify_spelling::{git_bool, literal_pathspecs};
use common::parity::Ledger;
use common::verify_spelling_layout::{bytes_of, run_row, text, text_list, texts};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const FILE: &str = "verify_spelling_layout.jsonl";
const PYTHON: &str = "verify_spelling_layout_python.jsonl";

/// A `bool` row's input: null, text, or a run of one character.
fn bool_input(value: &Value) -> Option<PyStr> {
    if value.is_null() {
        return None;
    }
    if let Some(c) = value.get("repeat") {
        let n = value["count"].as_u64().unwrap() as usize;
        return Some(text(c).repeat(n));
    }
    Some(text(value))
}

fn assign(row: &Value) -> Value {
    match single_line_assignments(&bytes_of(&row["src"])) {
        Ok(found) => texts(&found),
        Err(LayoutError::MemoryError) => json!({"raise": "MemoryError"}),
        Err(other) => panic!("not an answer: {other:?}"),
    }
}

fn check(row: &Value) {
    match row["k"].as_str().unwrap() {
        "bool" => {
            let x = bool_input(&row["x"]);
            assert_eq!(json!(git_bool(x.as_deref())), row["r"], "{row}");
        }
        "literal" => {
            let env = row["env"].as_str().map(cps);
            let answer = literal_pathspecs(&text_list(&row["names"]), env.as_deref());
            assert_eq!(texts(&answer), row["r"], "{row}");
        }
        "spelled" | "floor" => {
            let (answer, calls, failed) = run_row(row);
            assert_eq!(answer, row["r"], "answer: {row}");
            assert_eq!(calls, row["c"], "calls: {row}");
            assert_eq!(json!(failed), row["failed"], "failed: {row}");
        }
        "assign" => assert_eq!(assign(row), row["r"], "{row}"),
        other => panic!("unknown kind {other}"),
    }
}

#[test]
fn every_row() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    assert_eq!(header["rows"].as_u64().unwrap() as usize, rows.len() - 1);
    assert_eq!(header["max_module_bytes"], json!(MAX_MODULE_BYTES));
    assert_eq!(
        header["max_patch_stream_bytes"],
        json!(MAX_PATCH_STREAM_BYTES as u64)
    );
    let mut ledger = Ledger::new("every_row", FILE);
    let mut kinds = std::collections::BTreeMap::new();
    for (at, row) in rows[1..].iter().enumerate() {
        let kind = row["k"].as_str().unwrap().to_owned();
        *kinds.entry(kind.clone()).or_insert(0) += 1;
        ledger.case(format!("{kind}/{at}"), || check(row));
    }
    for kind in ["bool", "literal", "spelled", "floor", "assign"] {
        assert!(kinds.get(kind).copied().unwrap_or(0) > 0, "no {kind} row");
    }
    ledger.finish(rows.len() - 1);
}

/// `gen_verify_spelling_layout.TEMPLATES` filled with code point `cp`.
pub fn filled(template: &str, cp: u32) -> PyStr {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(at) = rest.find("{c}") {
        out.extend(cps(&rest[..at]));
        out.push(cp);
        rest = &rest[at + 3..];
    }
    out.extend(cps(rest));
    out
}

#[test]
fn the_rows_that_follow_the_release() {
    let rows = common::jsonl(PYTHON);
    let header = &rows[0];
    let mut ledger = Ledger::new("the_rows_that_follow_the_release", PYTHON);
    // The header is a case of its own, as in the other files that follow
    // the release: a file made under another Python is declined, and the
    // parity step sets that case aside instead of finding no case checked.
    ledger.case("header", || {
        assert!(header.get("declined").is_none(), "declined: {header}");
        assert_eq!(header["rows"].as_u64().unwrap() as usize, rows.len() - 1);
    });
    for (at, row) in rows[1..].iter().enumerate() {
        match row["k"].as_str().unwrap() {
            "bool_sweep" => ledger.case("bool_sweep", || {
                let templates: Vec<&str> = row["templates"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t.as_str().unwrap())
                    .collect();
                let mut answers = Vec::new();
                for cp in 0..0x110000u32 {
                    for template in &templates {
                        let input = filled(template, cp);
                        answers.push(if git_bool(Some(&input)) { b'1' } else { b'0' });
                    }
                }
                assert_eq!(json!(answers.len()), row["count"]);
                let digest = common::hex(&Sha256::digest(&answers));
                assert_eq!(digest, row["digest"].as_str().unwrap());
            }),
            "assign" => ledger.case(format!("assign/{at}"), || {
                assert_eq!(assign(row), row["r"], "{row}")
            }),
            other => panic!("unknown kind {other}"),
        }
    }
    ledger.finish(rows.len());
}
