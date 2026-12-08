//! Cases a plausible wrong store tail fails: the writer check run under
//! the readback flag, a rolled-back block whose writes are kept (after a
//! failure or a panic), `query_only` left off, a savepoint kept, the flag
//! left set, batches of another size, strict equality where Python's `==`
//! merges, and `Store.status`'s stated difference answered as the
//! reference.

mod common;

use std::path::Path;

use bettermemory_core::store::tables::{list_imports, verifications_for};
use common::store_tail as tail;
use common::stores::scratch;
use rusqlite::Connection;

/// The rolled-back block over stores bound to their resolved POSIX path.
#[cfg(unix)]
mod rolled {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use bettermemory_core::membership::{Error, MembershipStore};
    use bettermemory_core::request_caller::RolledBack;
    use bettermemory_core::store::membership_binding::MembershipBinding;
    use bettermemory_core::store::write::WriteError;
    use bettermemory_core::unicode::cps;
    use serde_json::{json, Value};

    use super::common::rows::py;
    use super::common::store_tail::{self as tail, provider};
    use super::scratch;

    const RAISE_WRITER: &str =
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('min_writer_revision', '99')";

    fn machine(id: &str) -> Value {
        json!({"id": id, "facts_json": {}, "predecessor": null, "minted": "2001-02-03T04:05:06Z"})
    }

    fn put(binding: &MembershipBinding, id: &str) -> Result<(), WriteError> {
        binding
            .put_membership(&cps("machine"), &py(&machine(id)), None)
            .map(|_| ())
    }

    fn rows(binding: &MembershipBinding, id: &str) -> i64 {
        binding.with_connection(|c| {
            c.query_row("SELECT COUNT(*) FROM machines WHERE id = ?", [id], |r| {
                r.get(0)
            })
            .expect("count")
        })
    }

    fn query_only(binding: &MembershipBinding) -> i64 {
        binding.with_connection(|c| {
            c.query_row("PRAGMA query_only", [], |r| r.get(0))
                .expect("pragma")
        })
    }

    /// With `query_only` lifted by hand, a batch meets the writer check
    /// again: refused, unless the readback flag was left set.
    fn refuses_a_batch(binding: &MembershipBinding) -> bool {
        binding
            .with_connection(|c| c.execute_batch("PRAGMA query_only = OFF"))
            .expect("pragma");
        matches!(
            binding.batch(&mut || Ok::<(), Error<WriteError>>(())),
            Err(Error::Store(WriteError::LaterWriter { .. }))
        )
    }

    /// A store open by its owner whose minimum writer was raised after the
    /// open (`raised`), or not.
    fn binding(raised: bool) -> (super::common::stores::Scratch, MembershipBinding) {
        let dir = scratch("store_tail_kills");
        let case = dir.0.join("c");
        let store = tail::open_case(
            &case,
            &json!([{"bind": "memory.sqlite"}]),
            "0123456789abcdef0123456789abcdef",
        );
        if raised {
            tail::second_connection(&case, RAISE_WRITER);
        }
        (dir, MembershipBinding::new(store, Box::new(provider())))
    }

    #[test]
    fn the_flag_lets_the_block_write_and_join_batches() {
        let (_dir, b) = binding(true);
        let mut handle = b.clone();
        let inner = handle
            .writes_rolled_back(|rb| {
                assert!(rb);
                // A batch inside the block joins it: no second writer check.
                let joined = b.batch(&mut || put(&b, "m-joined").map_err(Error::Store));
                assert!(joined.is_ok(), "{joined:?}");
                rows(&b, "m-joined")
            })
            .expect("the context");
        assert_eq!(inner, 1);
        assert_eq!(rows(&b, "m-joined"), 0, "the block's rows are taken back");
        assert_eq!(query_only(&b), 1);
        assert!(
            refuses_a_batch(&b),
            "the flag is down again after the block"
        );
    }

    /// A nested block under the readback flag runs as it is: it neither
    /// reads the writer again nor sets `query_only`, so the outer block
    /// goes on writing (`store_versions.writes_rolled_back`'s first
    /// branch; the reference answers 0 and a put that succeeds).
    #[test]
    fn a_nested_block_leaves_the_outer_block_writing() {
        let (_dir, b) = binding(true);
        let mut handle = b.clone();
        let (inner, after, written) = handle
            .writes_rolled_back(|rb| {
                assert!(rb);
                let mut nested = b.clone();
                let inner = nested.writes_rolled_back(|rb| rb).expect("inner");
                let after = query_only(&b);
                (inner, after, put(&b, "m-after-nested"))
            })
            .expect("the context");
        assert!(inner, "the nested block yields True");
        assert_eq!(after, 0, "query_only stays off in the outer block");
        assert!(written.is_ok(), "{written:?}");
        assert_eq!(
            rows(&b, "m-after-nested"),
            0,
            "taken back with the outer block"
        );
        assert_eq!(query_only(&b), 1);
    }

    #[test]
    fn a_panicking_block_is_rolled_back_and_restored() {
        let (_dir, b) = binding(true);
        let mut handle = b.clone();
        let caught = catch_unwind(AssertUnwindSafe(|| {
            handle
                .writes_rolled_back(|_| {
                    put(&b, "m-panic").expect("put");
                    panic!("the block")
                })
                .expect("the context")
        }));
        assert!(caught.is_err());
        assert_eq!(rows(&b, "m-panic"), 0);
        assert_eq!(query_only(&b), 1);
        assert!(refuses_a_batch(&b));
        drop(handle);
        assert!(b.into_parts().is_ok(), "the store comes back");
    }

    #[test]
    fn a_failing_block_is_rolled_back() {
        let (_dir, b) = binding(true);
        let mut handle = b.clone();
        let out: Result<(), &str> = handle
            .writes_rolled_back(|_| {
                put(&b, "m-fail").expect("put");
                Err("the block")
            })
            .expect("the context");
        assert_eq!(out, Err("the block"));
        assert_eq!(rows(&b, "m-fail"), 0);
        assert_eq!(query_only(&b), 1);
    }

    #[test]
    fn the_savepoint_inside_a_held_batch_is_never_kept() {
        let (_dir, b) = binding(false);
        let held = b.batch(&mut || {
            put(&b, "m-outer").map_err(Error::Store)?;
            b.with_connection(|c| c.execute_batch("PRAGMA query_only = ON"))
                .expect("pragma");
            let mut inner = b.clone();
            let seen = inner
                .writes_rolled_back(|rb| {
                    assert!(rb);
                    put(&b, "m-inner").expect("put");
                    rows(&b, "m-inner")
                })
                .map_err(Error::Store)?;
            assert_eq!(seen, 1);
            assert_eq!(rows(&b, "m-inner"), 0, "taken back at once");
            Ok(())
        });
        assert!(held.is_ok(), "{held:?}");
        assert_eq!(rows(&b, "m-outer"), 1);
        assert_eq!(rows(&b, "m-inner"), 0);
    }

    #[test]
    fn a_writable_store_runs_the_block_as_it_is() {
        let (_dir, b) = binding(false);
        let mut handle = b.clone();
        let rb = handle
            .writes_rolled_back(|rb| {
                put(&b, "m-kept").expect("put");
                rb
            })
            .expect("the context");
        assert!(!rb);
        assert_eq!(rows(&b, "m-kept"), 1);
        assert_eq!(
            query_only(&b),
            0,
            "query_only is not set on a writable store"
        );
    }
}

fn memory_tables() -> Connection {
    let conn = Connection::open_in_memory().expect("memory");
    conn.execute_batch(
        "CREATE TABLE verifications (memory_id TEXT NOT NULL, machine_id TEXT, \
         verified_at TEXT NOT NULL, verified_head TEXT, \
         verified_paths_json TEXT NOT NULL DEFAULT '[]', \
         verified_commits_json TEXT NOT NULL DEFAULT '[]', \
         verified_versions_json TEXT NOT NULL DEFAULT '[]', \
         verified_absent_paths_json TEXT NOT NULL DEFAULT '[]'); \
         CREATE TABLE log (seq INTEGER PRIMARY KEY, kind TEXT, payload TEXT);",
    )
    .expect("tables");
    conn
}

fn signed(conn: &Connection, payload: &str) {
    conn.execute(
        "INSERT INTO log(kind, payload) VALUES ('verification_put', ?)",
        [payload],
    )
    .expect("log");
}

#[test]
fn batches_hold_five_hundred_ids_each_sorted() {
    let conn = memory_tables();
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 500) \
         INSERT INTO verifications(memory_id, verified_at) SELECT printf('b%03d', i), 't' FROM n",
    )
    .expect("rows");
    let ids: Vec<String> = (0..=500).rev().map(|i| format!("b{i:03}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let got = verifications_for(&conn, &ids).expect("read");
    assert_eq!(got.len(), 501);
    assert_eq!(got[0].0, "b001", "the first batch, sorted");
    assert_eq!(got[499].0, "b500");
    assert_eq!(got[500].0, "b000", "the second batch after it");
}

#[test]
fn targets_merge_by_pythons_equality_only() {
    let conn = memory_tables();
    conn.execute_batch(
        "INSERT INTO verifications(memory_id, verified_at, verified_head, verified_paths_json) \
         VALUES ('eq', 't', 'h', '[1.0, true]'), ('ne', 't', '1', '[]')",
    )
    .expect("rows");
    let fields = r#""verified_commits": [], "verified_versions": [], "verified_absent_paths": []"#;
    signed(
        &conn,
        &format!(
            r#"{{"memory_id": "eq", "machine_id": null, "verified_at": "t", "verified_head": "h",
                "verified_paths": [1, 1], {fields}, "verified_path_targets": {{"a": "b"}}}}"#
        ),
    );
    signed(
        &conn,
        &format!(
            r#"{{"memory_id": "ne", "machine_id": null, "verified_at": "t", "verified_head": 1,
                "verified_paths": [], {fields}, "verified_path_targets": {{"c": "d"}}}}"#
        ),
    );
    let got = verifications_for(&conn, &["ne", "eq"]).expect("read");
    let merged = |i: usize| {
        got[i].1[0]
            .iter()
            .any(|(k, _)| *k == "verified_path_targets")
    };
    assert_eq!(got[0].0, "eq");
    assert!(merged(0), "[1.0, True] == [1, 1]");
    assert!(!merged(1), "'1' != 1");
}

#[test]
fn every_import_is_listed_in_source_order() {
    let conn = Connection::open_in_memory().expect("memory");
    conn.execute_batch(
        "CREATE TABLE imports (source TEXT PRIMARY KEY, content_hash TEXT NOT NULL, \
         imported_at TEXT NOT NULL, memory_id TEXT); \
         INSERT INTO imports VALUES ('b', 'h', 't', NULL), ('B', 'h', 't', 'm'), ('a', 'h', 't', NULL);",
    )
    .expect("rows");
    let got = list_imports(&conn).expect("imports");
    let sources: Vec<String> = got
        .iter()
        .map(|c| match &c[0] {
            bettermemory_core::store::SqlValue::Text(t) => t.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(sources, ["B", "a", "b"]);
}

#[test]
fn the_stated_difference_is_not_the_reference() {
    let rows = common::jsonl("store_tail.jsonl");
    let mut seen = 0;
    for row in rows.iter().skip(1).filter(|r| r.get("reference").is_some()) {
        seen += 1;
        assert_ne!(
            tail::status_answer(&rows[0], row),
            row["reference"],
            "{row}"
        );
    }
    assert!(seen > 0);
}

/// `Store.meta()` is a dict built in `ORDER BY key` order: of two rows
/// whose keys read as one, the later row's value is the one kept.
#[test]
fn of_two_meta_rows_with_one_key_the_later_is_kept() {
    let dir = scratch("store_tail_meta_twice");
    let path = dir.0.join("memory.sqlite");
    let conn = Connection::open(&path).expect("open");
    conn.execute_batch(
        "CREATE TABLE meta(key, value); CREATE TABLE memories(id); \
         CREATE TABLE tombstones(id); CREATE TABLE episodes(id); CREATE TABLE log(seq); \
         INSERT INTO meta VALUES ('engine_version', 'first'), ('key_fingerprint', 'kf'), \
         ('engine_version', 'second'), ('schema_version', '1'), ('schema_version', 2);",
    )
    .expect("tables");
    // The last value of `key` in the order meta's own read gives.
    let last = |key: &str| -> String {
        let mut st = conn
            .prepare("SELECT CAST(key AS TEXT), CAST(value AS TEXT) FROM meta ORDER BY key")
            .expect("prepare");
        let all: Vec<(String, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("query")
            .map(|v| v.expect("row"))
            .collect();
        all.into_iter()
            .rev()
            .find(|(k, _)| k == key)
            .expect("a row")
            .1
    };
    let ring = bettermemory_core::log::ring::KeyFiles::new(
        &dir.0,
        &bettermemory_core::pyvalue::PyValue::str("0123456789abcdef0123456789abcdef"),
    )
    .expect("ring");
    let s = bettermemory_core::store::status::status(
        &conn,
        &path,
        "0123456789abcdef0123456789abcdef",
        &ring,
        false,
    )
    .expect("status");
    assert_eq!(
        s.engine_version.as_deref(),
        Some(last("engine_version").as_str())
    );
    assert_eq!(s.key_fingerprint.as_deref(), Some("kf"));
    assert_eq!(
        common::rows::value(&s.schema_version),
        serde_json::json!(last("schema_version").parse::<i64>().expect("an int"))
    );
}

#[test]
fn a_store_name_without_a_suffix_counts_its_wal() {
    let dir = scratch("store_tail_wal");
    let path = dir.0.join("store");
    let conn = Connection::open(&path).expect("open");
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; \
         CREATE TABLE meta(key, value); CREATE TABLE memories(id); \
         CREATE TABLE tombstones(id); CREATE TABLE episodes(id); \
         CREATE TABLE log(seq); INSERT INTO memories VALUES (1);",
    )
    .expect("tables");
    let wal = Path::new(&format!("{}-wal", path.display())).to_path_buf();
    let wal_size = std::fs::metadata(&wal).expect("a -wal").len();
    assert!(wal_size > 0);
    let ring = bettermemory_core::log::ring::KeyFiles::new(
        &dir.0,
        &bettermemory_core::pyvalue::PyValue::str("0123456789abcdef0123456789abcdef"),
    )
    .expect("ring");
    let s = bettermemory_core::store::status::status(
        &conn,
        &path,
        "0123456789abcdef0123456789abcdef",
        &ring,
        false,
    )
    .expect("status");
    let file_size = std::fs::metadata(&path).expect("file").len();
    assert_eq!(s.size_bytes, file_size + wal_size);
}
