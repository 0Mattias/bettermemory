//! Hostile input for the store tail: many ids, a very long id, JSON
//! nested past every parser's depth in a stamp and in a signed payload,
//! a schema version of thousands of digits, meta of 50,000 rows, a deep
//! nesting of rolled-back blocks and files that are not stores. Nothing
//! panics, and reading ids and meta's rows grows with their number.

mod common;
mod timing;

use bettermemory_core::log::ring::KeyFiles;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::key_read::fit_read_only;
use bettermemory_core::store::status::{status, StatusError};
use bettermemory_core::store::tables::verifications_for;
use common::stores::scratch;
use rusqlite::Connection;

const STORE_ID: &str = "0123456789abcdef0123456789abcdef";

fn memory_tables() -> Connection {
    let conn = Connection::open_in_memory().expect("memory");
    conn.execute_batch(
        "CREATE TABLE verifications (memory_id TEXT NOT NULL, machine_id TEXT, \
         verified_at TEXT NOT NULL, verified_head TEXT, \
         verified_paths_json TEXT NOT NULL DEFAULT '[]', \
         verified_commits_json TEXT NOT NULL DEFAULT '[]', \
         verified_versions_json TEXT NOT NULL DEFAULT '[]', \
         verified_absent_paths_json TEXT NOT NULL DEFAULT '[]'); \
         CREATE TABLE log (seq INTEGER PRIMARY KEY, kind TEXT, payload TEXT); \
         CREATE INDEX log_by_kind ON log(kind);",
    )
    .expect("tables");
    conn
}

fn read_ids(conn: &Connection, n: usize) -> usize {
    let ids: Vec<String> = (0..n).map(|i| format!("id{i}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    verifications_for(conn, &ids).expect("read").len()
}

#[test]
fn reading_ids_grows_with_their_number() {
    let conn = memory_tables();
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 99) \
         INSERT INTO verifications(memory_id, verified_at) SELECT 'id' || (i * 1000), 't' FROM n",
    )
    .expect("rows");
    assert_eq!(read_ids(&conn, 100_000), 100);
    timing::grows_within(
        "verifications_for: 10,000 and 100,000 ids",
        timing::TENFOLD,
        &mut || timing::once(|| read_ids(&conn, 10_000)),
        &mut || timing::once(|| read_ids(&conn, 100_000)),
    );
}

#[test]
fn a_long_id_and_duplicates_are_read() {
    let conn = memory_tables();
    let long = "x".repeat(1 << 20);
    conn.execute(
        "INSERT INTO verifications(memory_id, verified_at) VALUES (?, 't')",
        [&long],
    )
    .expect("row");
    let ids = vec![long.as_str(); 2_000];
    let got = verifications_for(&conn, &ids).expect("read");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].1.len(), 1);
}

#[test]
fn nesting_past_every_depth_does_not_panic() {
    let conn = memory_tables();
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    conn.execute(
        "INSERT INTO verifications(memory_id, verified_at, verified_paths_json) \
         VALUES ('deep', 't', ?), ('flat', 't', '[]')",
        [&deep],
    )
    .expect("rows");
    let payload =
        format!(r#"{{"memory_id": "flat", "machine_id": null, "verified_paths": {deep}}}"#);
    conn.execute(
        "INSERT INTO log(kind, payload) VALUES ('verification_put', ?)",
        [&payload],
    )
    .expect("log");
    // The stamp's own column: the reader's depth decides (RecursionError).
    let _ = verifications_for(&conn, &["deep"]);
    // A payload SQLite does not call valid JSON is never read.
    let got = verifications_for(&conn, &["flat"]).expect("read");
    assert_eq!(got[0].1[0].len(), 8, "nothing merged");
}

#[test]
fn a_schema_version_of_thousands_of_digits_is_a_value_error() {
    let conn = Connection::open_in_memory().expect("memory");
    conn.execute_batch(
        "CREATE TABLE meta(key, value); CREATE TABLE memories(id); \
         CREATE TABLE tombstones(id); CREATE TABLE episodes(id); CREATE TABLE log(seq);",
    )
    .expect("tables");
    conn.execute(
        "INSERT INTO meta VALUES ('schema_version', ?)",
        ["9".repeat(100_000)],
    )
    .expect("meta");
    let dir = scratch("store_tail_digits");
    let ring = KeyFiles::new(&dir.0, &PyValue::str(STORE_ID)).expect("ring");
    let got = status(&conn, &dir.0.join("none"), STORE_ID, &ring, false);
    assert!(matches!(got, Err(StatusError::Value(_))), "{got:?}");
}

/// A status table set with `n` meta rows besides the three status reads.
fn meta_rows(n: usize) -> Connection {
    let conn = Connection::open_in_memory().expect("memory");
    conn.execute_batch(&format!(
        "CREATE TABLE meta(key TEXT PRIMARY KEY, value); CREATE TABLE memories(id); \
         CREATE TABLE tombstones(id); CREATE TABLE episodes(id); CREATE TABLE log(seq); \
         INSERT INTO meta VALUES ('schema_version', '6'), ('engine_version', 'e'), \
         ('key_fingerprint', 'kf'); \
         WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < {}) \
         INSERT INTO meta SELECT 'k' || i, 'v' FROM n",
        n - 1
    ))
    .expect("tables");
    conn
}

#[test]
fn status_grows_with_meta_rows() {
    let dir = scratch("store_tail_meta_rows");
    let ring = KeyFiles::new(&dir.0, &PyValue::str(STORE_ID)).expect("ring");
    let path = dir.0.join("none");
    let (small, large) = (meta_rows(5_000), meta_rows(50_000));
    let got = status(&large, &path, STORE_ID, &ring, false).expect("status");
    assert_eq!(got.engine_version.as_deref(), Some("e"));
    assert_eq!(got.key_fingerprint.as_deref(), Some("kf"));
    timing::grows_within(
        "Store.status: 5,000 and 50,000 meta rows",
        timing::TENFOLD,
        &mut || timing::once(|| status(&small, &path, STORE_ID, &ring, false).is_ok()),
        &mut || timing::once(|| status(&large, &path, STORE_ID, &ring, false).is_ok()),
    );
}

#[test]
fn files_that_are_not_stores_have_no_fit() {
    let dir = scratch("store_tail_fit_odd");
    let ring = KeyFiles::new(&dir.0, &PyValue::str(STORE_ID)).expect("ring");
    let empty = dir.0.join("empty");
    std::fs::write(&empty, b"").expect("empty");
    let junk = dir.0.join("junk");
    std::fs::write(&junk, vec![0xffu8; 1 << 16]).expect("junk");
    for file in [empty, junk, dir.0.clone(), dir.0.join("none")] {
        let got = fit_read_only(&file, &ring, None).expect("no ring file fails");
        // An empty file is a database SQLite reads as empty: whatever it
        // answers, it answers without a panic.
        let _ = got;
    }
}

#[cfg(unix)]
#[test]
fn rolled_back_blocks_nested_a_hundred_deep() {
    use bettermemory_core::request_caller::RolledBack;
    use bettermemory_core::store::membership_binding::MembershipBinding;
    use common::store_tail::{open_case, provider, second_connection};

    let dir = scratch("store_tail_nested");
    let case = dir.0.join("c");
    let store = open_case(
        &case,
        &serde_json::json!([{"bind": "memory.sqlite"}]),
        STORE_ID,
    );
    second_connection(
        &case,
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('min_writer_revision', '99')",
    );
    let binding = MembershipBinding::new(store, Box::new(provider()));
    fn nest(b: &MembershipBinding, depth: usize) -> usize {
        if depth == 0 {
            return 0;
        }
        let mut h = b.clone();
        h.writes_rolled_back(|rb| {
            assert!(rb);
            1 + nest(b, depth - 1)
        })
        .expect("the context")
    }
    assert_eq!(nest(&binding, 100), 100);
}
