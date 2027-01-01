//! Every row of `datetime_offsets.jsonl`, stated difference D1: texts whose
//! offset is zero hours, minutes and seconds with a non-zero fraction
//! after the seconds, read with the offset kept, as CPython 3.13.18 and
//! later read them (3.13.13 reads UTC and drops the fraction). Each row's text goes
//! through each reader as `datetime_edges.jsonl`'s rows do. The file is not gated: its
//! generator never asks the interpreter's parser, so it is the same under
//! every Python. Each row carries `"difference": "D1"` and none carries
//! `"reference"`: the reference's answer on these texts is not one value.

mod common;

use bettermemory_core::datetime::{self, DateError, DateTime};
use common::parity::Ledger;
use common::text_field;
use serde_json::{json, Map, Value};

const NAME: &str = "datetime_offsets.jsonl";

fn parsed(name: &str, text: &[u32]) -> Value {
    let iso = |d: Option<DateTime>| json!({ "v": d.map(|d| d.isoformat()) });
    let err = |e: DateError| json!({ "error": e.name() });
    match name {
        "parse_event_ts" => iso(datetime::parse_event_ts(text)),
        "store_rows_dt" | "v8_as_dt" => match datetime::parse_record_dt(text) {
            Ok(d) => iso(Some(d)),
            Err(e) => err(e),
        },
        "git_instant" => iso(datetime::git_instant(text)),
        "git_seconds" => json!({ "v": datetime::git_seconds(text) }),
        "ulid_time" => match datetime::ulid_time(text) {
            Ok(d) => iso(d),
            Err(e) => err(e),
        },
        other => panic!("parser {other} is not ported"),
    }
}

/// The port's answers to a row's text, in the row's own keys.
fn answers(row: &Value, n_parsers: usize) -> Value {
    let out = row["out"].as_object().expect("out");
    assert_eq!(out.len(), n_parsers);
    let text = text_field(row, "text");
    let got: Map<String, Value> = out
        .keys()
        .map(|name| (name.clone(), parsed(name, &text)))
        .collect();
    Value::Object(got)
}

#[test]
fn datetime_offsets_every_row() {
    let lines = common::jsonl(NAME);
    let header = &lines[0];
    assert_eq!(header["fixture"], "datetime_offsets");
    let rows = &lines[1..];
    assert_eq!(
        header["cases"].as_u64().expect("cases") as usize,
        rows.len()
    );
    let stated = header["stated_differences"]
        .as_object()
        .expect("stated_differences");
    assert!(stated.contains_key("D1"), "the header names D1");
    let n_parsers = header["parsers"].as_object().expect("parsers").len();
    let mut ledger = Ledger::new("golden_datetime_offsets", NAME);
    let mut failures = Vec::new();
    let mut differing = 0;
    for (i, row) in rows.iter().enumerate() {
        assert!(
            row.get("reference").is_none(),
            "row {i} carries a reference answer, which follows the release here"
        );
        if let Some(id) = row.get("difference") {
            let id = id.as_str().expect("an id");
            assert!(
                stated.contains_key(id),
                "row {i}: {id} is not in the header"
            );
            differing += 1;
        }
        let (got, want) = (answers(row, n_parsers), &row["out"]);
        if ledger.differs_fatally(format!("row {i}"), got == *want) {
            failures.push(format!("row {i} {row}\n native {got}\n file   {want}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{NAME}: {} rows differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(differing > 0, "the header names D1 and no row carries it");
    assert_eq!(differing, rows.len(), "every row is a D1 row");
    // Three texts from datetime_edges.jsonl, four more and four of the comma
    // and compact spellings.
    assert_eq!(rows.len(), 11);
    ledger.finish(rows.len());
}
