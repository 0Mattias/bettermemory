//! Every case of `index_check_plain.jsonl` against `index_check`: a
//! connection in memory holding the memories' three columns and an FTS5
//! table over them, as each case's script makes them, checked by
//! `fts_integrity`, `index_report` and `index_problems`. The outcome
//! reduction (`gen_index_check._outcome`) is applied here the same way.
//! Runs everywhere: no path, no key ring. The file holds the stated
//! differences of the unit; each row that carries one is also answered
//! otherwise than the reference here.

mod common;

use bettermemory_core::index_check::{
    fts_integrity, index_problems, index_report, NOT_MADE, NOT_READ, NO_TABLE,
};
use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::pyvalue::PyValue;
use common::jsonl;
use common::parity::Ledger;
use rusqlite::Connection;
use serde_json::{json, Value};

const FILE: &str = "index_check_plain.jsonl";

fn py_json(v: &PyValue) -> Value {
    let out = dumps(v, DumpOptions::DEFAULT).expect("dumps");
    let text: String = out
        .iter()
        .map(|&c| char::from_u32(c).expect("no surrogate"))
        .collect();
    serde_json::from_str(&text).expect("json")
}

/// `gen_index_check._outcome`.
fn outcome(fts: Option<&str>) -> Value {
    match fts {
        None => Value::Null,
        Some(t) if t == NO_TABLE => json!(t),
        Some(t) => [NOT_READ, NOT_MADE]
            .iter()
            .find(|p| t.starts_with(**p))
            .map_or(json!("<check>"), |p| json!(format!("{p}<sqlite>"))),
    }
}

/// `gen_index_check._problems_outcome`.
fn problems_outcome(problems: &[PyValue]) -> Value {
    Value::Array(
        problems
            .iter()
            .map(|p| {
                let mut v = py_json(p);
                let detail = v["detail"].as_str().map(str::to_owned);
                v["detail"] = if v["problem"] == "snapshot_unreadable" {
                    json!("<sqlite>")
                } else {
                    outcome(detail.as_deref())
                };
                v
            })
            .collect(),
    )
}

fn ticker() -> impl FnMut() -> f64 {
    let mut now = 0.0;
    move || {
        now += 1.0;
        now
    }
}

/// The answers of a plain row, as `gen_index_check._plain_answers`.
fn answers(script: &str) -> Value {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(script).expect("the case's script");
    let (fts, copied) = fts_integrity(&conn).expect("fts_integrity");
    let report = index_report(&conn, &mut ticker()).expect("index_report");
    let problems = index_problems(&conn, &mut ticker()).expect("index_problems");
    json!({
        "fts": outcome(fts.as_deref()),
        "copied": copied,
        "report": {
            "pages": !report.pages.is_empty(),
            "fts": outcome(report.fts.as_deref()),
            "tokenizer": report.tokenizer.as_ref().map(|(stored, live)| {
                let stored = stored
                    .as_ref()
                    .map(|s| s.iter().map(|&c| char::from_u32(c).unwrap_or('?')).collect::<String>());
                json!([stored, live])
            }),
            "memories": report.memories,
        },
        "problems": problems_outcome(&problems),
    })
}

fn rows() -> (Value, Vec<Value>) {
    let mut lines = jsonl(FILE);
    let header = lines.remove(0);
    assert_eq!(header["cases"].as_u64(), Some(lines.len() as u64));
    assert_eq!(header["no_table"], NO_TABLE);
    assert_eq!(header["prefixes"], json!([NOT_READ, NOT_MADE]));
    (header, lines)
}

#[test]
fn index_check_plain_every_case() {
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
        let got = answers(case["sql"].as_str().unwrap());
        let want = json!({
            "fts": case["fts"], "copied": case["copied"], "report": case["report"],
            "problems": case["problems"],
        });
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
    Ledger::new("golden_index_check_plain", FILE).settle(lines.len(), &failures);
}

#[test]
fn every_stated_difference_answers_otherwise_than_the_reference() {
    let (_, lines) = rows();
    let mut seen = 0;
    for case in lines.iter().filter(|c| c.get("reference").is_some()) {
        let got = answers(case["sql"].as_str().unwrap());
        let theirs = &case["reference"];
        if theirs.get("raised").is_some() {
            // D2: the reference raises; this build answers.
            assert_eq!(theirs, &json!({"raised": "UnicodeDecodeError"}));
            assert!(got.get("raised").is_none(), "{}", case["case"]);
            assert_eq!(got["report"]["pages"], json!(true), "{}", case["case"]);
            seen += 1;
            continue;
        }
        assert!(
            theirs["fts"]
                .as_str()
                .is_some_and(|t| t.starts_with(NOT_READ)),
            "{theirs}"
        );
        assert_ne!(got["fts"], theirs["fts"], "{}", case["case"]);
        assert_ne!(got["report"], theirs["report"], "{}", case["case"]);
        assert_ne!(got["problems"], theirs["problems"], "{}", case["case"]);
        seen += 1;
    }
    assert!(seen > 0, "no row states a difference");
}

/// D2: a damaged `sqlite_master` whose name is not UTF-8 makes SQLite
/// word its error in bytes that are not UTF-8; `sqlite3` raises
/// UnicodeDecodeError past every check, and this build reads the error
/// as the damage it reports.
#[test]
fn d2_an_error_worded_in_bytes_not_utf8_reads_as_damage() {
    let (_, lines) = rows();
    let case = lines
        .iter()
        .find(|c| c["difference"] == "D2")
        .expect("a D2 row");
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(case["sql"].as_str().unwrap()).unwrap();
    let pages = bettermemory_core::index_check::quick_check(&conn).expect("no raise");
    assert_eq!(pages.len(), 1, "{pages:?}");
    assert!(pages[0].contains('\u{fffd}'), "{pages:?}");
    let (fts, copied) = fts_integrity(&conn).expect("no raise");
    let fts = fts.expect("an answer");
    assert!(
        fts.starts_with(NOT_READ) && fts.contains('\u{fffd}'),
        "{fts}"
    );
    assert_eq!(copied, 0);
    let problems = index_problems(&conn, &mut ticker()).expect("no raise");
    assert_eq!(problems.len(), 2);
}
