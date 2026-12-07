//! Every case of `doctor_store_plain.jsonl` against `doctor_store`: a
//! store whose schema SQLite cannot read, refused by
//! `store::admission::admit` on a connection in memory made by the row's
//! script, classified by `OpenFailure::from` and answered with the store
//! check's summary and `open_remedy`. Runs everywhere: the path has no
//! separator. The file holds the unit's stated difference; each row that
//! carries it is also answered otherwise than the reference here.

mod common;

use std::path::Path;

use bettermemory_core::doctor_store::{open_remedy, OpenFailure, Said};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::store::admission::{self, AdmitError};
use bettermemory_core::store::StoreError;
use common::jsonl;
use common::parity::Ledger;
use rusqlite::Connection;
use serde_json::{json, Value};

const FILE: &str = "doctor_store_plain.jsonl";
const PATH: &str = "<p>";
const COPY: &str = "restore the store from a copy; doctor leaves the file as it is";

fn cps(s: &str) -> PyStr {
    s.chars().map(u32::from).collect()
}

fn text(p: &[u32]) -> String {
    p.iter()
        .map(|&c| char::from_u32(c).expect("no surrogate"))
        .collect()
}

/// What the open of a store made by `sql` fails with.
fn failure(sql: &str) -> OpenFailure {
    let mut conn = Connection::open_in_memory().expect("memory");
    conn.execute_batch(sql).expect("script");
    let deadline = admission::install(&mut conn).expect("install");
    let refusal = match admission::admit(&conn, &deadline) {
        Err(AdmitError::Refused(r)) => r,
        other => panic!("not refused: {other:?}"),
    };
    OpenFailure::from(
        StoreError::Admission(refusal),
        Path::new(PATH),
        "0.0.0+fixture",
        Said::default(),
    )
}

fn answer(sql: &str) -> Value {
    let failure = failure(sql);
    let path = cps(PATH);
    json!({
        "summary": text(&failure.summary(&path)),
        "remedy": text(&open_remedy(&path, &failure)),
    })
}

fn rows() -> (Value, Vec<Value>) {
    let mut lines = jsonl(FILE);
    let header = lines.remove(0);
    assert_eq!(header["cases"].as_u64(), Some(lines.len() as u64));
    assert_eq!(header["path"], PATH);
    (header, lines)
}

#[test]
fn doctor_store_plain_every_case() {
    let (header, lines) = rows();
    let named = header["stated_differences"]
        .as_object()
        .map_or(0, |m| m.len());
    let mut failures = Vec::new();
    let mut stated = 0;
    for (i, case) in lines.iter().enumerate() {
        assert_eq!(case["k"], "plain");
        if let Some(id) = case.get("difference") {
            assert!(
                header["stated_differences"]
                    .get(id.as_str().unwrap())
                    .is_some(),
                "difference {id} is not in the header"
            );
            stated += 1;
        }
        let got = answer(case["sql"].as_str().unwrap());
        let want = json!({"summary": case["summary"], "remedy": case["remedy"]});
        if got != want {
            failures.push(format!(
                "#{i} {}:\n native    {got}\n reference {want}",
                case["case"]
            ));
        }
    }
    assert!(
        named == 0 || stated > 0,
        "the header names differences no row carries"
    );
    Ledger::new("golden_doctor_store_plain", FILE).settle(lines.len(), &failures);
}

#[test]
fn every_stated_difference_answers_otherwise_than_the_reference() {
    let (_, lines) = rows();
    let mut seen = 0;
    for case in lines.iter().filter(|c| c.get("reference").is_some()) {
        let got = answer(case["sql"].as_str().unwrap());
        assert_ne!(got, case["reference"], "{}", case["case"]);
        seen += 1;
    }
    assert!(seen > 0, "no row states a difference");
}

/// D1: a damaged `sqlite_master` whose name is not UTF-8 makes SQLite
/// word its error in bytes that are not UTF-8; `sqlite3` raises
/// UnicodeDecodeError (the copy remedy), and this build keeps the refusal,
/// its message read with U+FFFD, and restores from a copy even when the
/// name holds the upgrade phrase.
#[test]
fn d1_an_unreadable_schema_worded_not_utf8_is_restored_from_a_copy() {
    let (_, lines) = rows();
    let case = lines
        .iter()
        .find(|c| c["case"] == "not_utf8_phrase")
        .expect("the phrase case");
    assert_eq!(case["difference"], "D1");
    let failure = failure(case["sql"].as_str().unwrap());
    match &failure {
        OpenFailure::Refused {
            why,
            schema_unreadable: true,
            timed_out: false,
        } => assert!(why.contains("this build reads up to\u{fffd}"), "{why}"),
        other => panic!("not an unreadable schema: {other:?}"),
    }
    assert_eq!(text(&open_remedy(&cps(PATH), &failure)), COPY);
    assert_eq!(
        case["reference"]["remedy"], COPY,
        "the reference restores it from a copy too"
    );
}
