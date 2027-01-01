//! The SQLite version spike: `search.jsonl`'s `fts` field was recorded
//! under the reference's SQLite (3.50.4); the crate bundles its own. Every
//! query's FTS5 prefilter (`fts_sql` over a `memories_fts` table built as
//! the generator builds it) must match. The rows it finds are held on every
//! platform and under every SQLite. Their order and each `bm25()` score's
//! bits are held where the file was made on this platform under the SQLite
//! the fixtures name: another SQLite, or another build of one, can put the
//! last bit of a score otherwise (3.55.0 on macOS scores "cache policy" one
//! unit lower than 3.50.4 and this build do).

mod common;

use bettermemory_core::lexicon::{fts_index_text, fts_match_query};
use bettermemory_core::store::sqlite_version;
use bettermemory_core::unicode;
use common::jsonl;
use common::parity::{Gate, Ledger};

/// The rows of an answer, whatever their order.
fn found(rows: &[(i64, String)]) -> Vec<i64> {
    let mut ids: Vec<i64> = rows.iter().map(|(id, _)| *id).collect();
    ids.sort_unstable();
    ids
}

#[test]
fn fts5_prefilter_matches_the_reference_sqlite() {
    let records = jsonl("search.jsonl");
    let header = &records[0];
    let conn = rusqlite::Connection::open_in_memory().expect("memory");
    conn.execute_batch(
        "CREATE VIRTUAL TABLE memories_fts USING fts5(body_fts, scopes_fts, tokenize='unicode61')",
    )
    .expect("fts5");
    for m in header["memories"].as_array().expect("memories") {
        let body = m["body"].as_str().expect("body");
        let scopes: Vec<&str> = m["scopes"]
            .as_array()
            .expect("scopes")
            .iter()
            .map(|s| s.as_str().expect("scope"))
            .collect();
        let index_text = fts_index_text(&unicode::cps(body));
        assert_eq!(index_text, m["index_text"].as_str().expect("index_text"));
        conn.execute(
            "INSERT INTO memories_fts(rowid, body_fts, scopes_fts) VALUES (?, ?, ?)",
            rusqlite::params![
                m["rowid"].as_i64().expect("rowid"),
                index_text,
                fts_index_text(&unicode::cps(&scopes.join(" "))),
            ],
        )
        .expect("insert");
    }
    let sql = header["fts_sql"].as_str().expect("fts_sql");
    let mut checked = 0;
    let mut rows_compared = 0;
    // bm25 bits are one platform's (class iii) and one SQLite's: set aside,
    // named, where the file was made elsewhere.
    let mut ledger = Ledger::with_gates(
        "fts5_prefilter_matches_the_reference_sqlite",
        "search.jsonl",
        &[Gate::Unicode, Gate::Platform, Gate::Sqlite],
    );
    for record in &records[1..] {
        let query = record["query"].as_str().expect("query");
        let match_query = fts_match_query(&unicode::cps(query));
        assert_eq!(
            match_query,
            record["match_query"].as_str().expect("mq"),
            "{query}"
        );
        let got: Vec<(i64, String)> = if match_query.is_empty() {
            Vec::new()
        } else {
            let mut statement = conn.prepare(sql).expect("prepare");
            statement
                .query_map([&match_query], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        format!("{:016x}", r.get::<_, f64>(1)?.to_bits()),
                    ))
                })
                .expect("query")
                .map(|r| r.expect("row"))
                .collect()
        };
        let want: Vec<(i64, String)> = record["fts"]
            .as_array()
            .expect("fts")
            .iter()
            .map(|r| {
                (
                    r["rowid"].as_i64().expect("rowid"),
                    r["bits"].as_str().expect("bits").to_owned(),
                )
            })
            .collect();
        assert_eq!(found(&got), found(&want), "{query}: rows differ");
        rows_compared += want.len();
        ledger.case(query, || {
            assert_eq!(got, want, "{query}: order or score bits differ");
        });
        checked += 1;
    }
    eprintln!(
        "SQLite {}: {checked} queries, {rows_compared} rows, every rowid equal; order and bm25 \
         bits of {} queries set aside",
        sqlite_version(),
        ledger.set_aside_count()
    );
    assert_eq!(checked, records.len() - 1, "search.jsonl fts");
    ledger.finish(checked);
}
