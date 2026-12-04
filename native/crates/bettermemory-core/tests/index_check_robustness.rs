//! Hostile input for `index_check` and `doctor_model`: 50,000 memories
//! copied (and the copy's time growing with the rows), a definition of
//! 2 MB, texts the definition pattern and the statement scan read in
//! full, seconds at the float bounds, and a hundred thousand findings.
//! No panic. Runs everywhere: the stores are made by hand.

mod common;
mod timing;

use bettermemory_core::doctor_model::{from_findings, Finding, Status};
use bettermemory_core::index_check::{
    definition_match, doctor_decision, fts_integrity, make_again, quick_check, IndexReport,
};
use bettermemory_core::lexicon::python_tokenizer_fingerprint;
use rusqlite::Connection;

const DEFINITION: &str = "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, scopes_fts, \
content='memories', content_rowid='rowid', tokenize='unicode61'";

fn store(rows: usize, padding: usize) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, body_fts TEXT NOT NULL DEFAULT '', \
         scopes_fts TEXT NOT NULL DEFAULT ''); {DEFINITION}{})",
        " ".repeat(padding)
    ))
    .unwrap();
    conn.execute_batch("BEGIN").unwrap();
    {
        let mut insert = conn
            .prepare("INSERT INTO memories VALUES (?, ?, ?)")
            .unwrap();
        for i in 0..rows {
            insert
                .execute(rusqlite::params![
                    i as i64 + 1,
                    format!("word{} body{}", i % 97, i),
                    "scope"
                ])
                .unwrap();
        }
    }
    conn.execute_batch("COMMIT; INSERT INTO memories_fts(memories_fts) VALUES ('rebuild');")
        .unwrap();
    conn
}

#[test]
fn fifty_thousand_memories_are_copied_and_checked() {
    let conn = store(50_000, 0);
    assert_eq!(fts_integrity(&conn).unwrap(), (None, 50_000));
    assert!(quick_check(&conn).unwrap().is_empty());
}

#[test]
fn the_copy_grows_with_the_rows() {
    let small = store(5_000, 0);
    let large = store(50_000, 0);
    timing::grows_within(
        "fts_integrity: 5,000 and 50,000 memories",
        timing::TENFOLD,
        &mut || timing::once(|| fts_integrity(&small).unwrap()),
        &mut || timing::once(|| fts_integrity(&large).unwrap()),
    );
}

#[test]
fn a_definition_of_two_megabytes_is_made_again() {
    let conn = store(10, 2 << 20);
    assert_eq!(fts_integrity(&conn).unwrap(), (None, 10));
}

#[test]
fn the_pattern_and_the_scan_read_long_texts_whole() {
    let mb = 2 << 20;
    let texts = [
        format!("CREATE VIRTUAL TABLE{}x", " ".repeat(mb)),
        format!("{}CREATE", "\t".repeat(mb)),
        format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS{}memories_fts",
            " ".repeat(mb)
        ),
        "(".repeat(mb),
        "'".repeat(mb + 1),
        "/*".repeat(mb),
    ];
    // A line comment or empty statements only hold no statement, which
    // `sqlite3` runs as nothing.
    let nothing = ["--".repeat(mb), ";".repeat(mb)];
    let scratch = Connection::open_in_memory().unwrap();
    scratch
        .execute_batch(
            "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, body_fts TEXT, scopes_fts TEXT)",
        )
        .unwrap();
    for text in &texts {
        let cps: Vec<u32> = text.chars().map(u32::from).collect();
        assert_eq!(definition_match(&cps), None);
        assert!(make_again(&scratch, text).is_err());
    }
    for text in &nothing {
        let cps: Vec<u32> = text.chars().map(u32::from).collect();
        assert_eq!(definition_match(&cps), None);
        assert!(make_again(&scratch, text).is_ok());
    }
    let near = format!("{DEFINITION}){}", ";".repeat(mb));
    assert!(make_again(&scratch, &near).is_err());
}

#[test]
fn seconds_at_the_float_bounds_round_without_panic() {
    for seconds in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MAX,
        f64::MIN_POSITIVE,
        -0.0,
        5e-7,
    ] {
        let report = IndexReport {
            pages: vec!["p".repeat(1 << 16)],
            fts: Some(String::new()),
            tokenizer: Some((Some(vec![0xdc80; 40]), python_tokenizer_fingerprint())),
            memories: u64::MAX,
            seconds,
        };
        let check = doctor_decision(&[0xdcff, 0x2f], &report);
        assert_eq!(check.status, Status::Fail);
    }
}

#[test]
fn a_hundred_thousand_findings() {
    let findings: Vec<Finding> = (0..100_000)
        .map(|i| Finding {
            status: [Status::Ok, Status::Warn, Status::Fail][i % 3],
            summary: vec![u32::from(b'a'); 8],
            remedy: None,
        })
        .collect();
    let check = from_findings("x", &findings, vec![], &[]);
    assert_eq!(check.status, Status::Fail);
}
