//! Cases a plausible wrong `use_reads` fails: a memo kept past a MAC
//! change, `memory_ids` not read when `ids` is empty, the older stamp kept,
//! a repeated key read as SQLite reads it, a zero offset with a fraction read other than
//! the datetime reader reads it.

use bettermemory_core::conflicts::body_hash;
use bettermemory_core::unicode;
use bettermemory_core::use_reads::{
    open_conflict_pairs, pending_conflict_pairs, ReadSpan, UseReads,
};
use rusqlite::Connection;

fn store() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE log (seq INTEGER PRIMARY KEY, ts TEXT NOT NULL, session TEXT, \
         kind TEXT NOT NULL, payload TEXT NOT NULL, prev_mac TEXT NOT NULL, \
         mac TEXT NOT NULL); CREATE INDEX log_by_kind ON log(kind, seq); \
         CREATE INDEX log_by_ts ON log(ts); \
         CREATE TABLE conflicts (id TEXT PRIMARY KEY, a_id, b_id, status TEXT)",
    )
    .unwrap();
    conn
}

fn add(conn: &Connection, seq: i64, ts: &str, payload: &str) {
    conn.execute(
        "INSERT INTO log VALUES (?, ?, 's', 'use', ?, 'p', ?)",
        rusqlite::params![seq, ts, payload, format!("m{seq}")],
    )
    .unwrap();
}

fn ids(list: &[&str]) -> Vec<Vec<u32>> {
    list.iter().map(|s| unicode::cps(s)).collect()
}

fn stamps(memo: &mut UseReads, conn: &Connection, asked: &[&str]) -> Vec<(String, String)> {
    memo.contradicted_at(conn, &ids(asked))
        .unwrap()
        .into_iter()
        .map(|(id, at)| (unicode::to_string(&id).unwrap(), at.isoformat()))
        .collect()
}

#[test]
fn a_replaced_head_mac_reads_the_log_again() {
    let conn = store();
    add(
        &conn,
        1,
        "2026-01-01T00:00:00Z",
        r#"{"outcome":"contradicted","ids":["a"]}"#,
    );
    let mut memo = UseReads::new();
    assert_eq!(stamps(&mut memo, &conn, &["a", "b"]).len(), 1);
    conn.execute_batch(
        r#"UPDATE log SET mac = 'other', payload = '{"outcome":"contradicted","ids":["b"]}' WHERE seq = 1"#,
    )
    .unwrap();
    let got = stamps(&mut memo, &conn, &["a", "b"]);
    assert_eq!(
        got,
        vec![("b".to_owned(), "2026-01-01T00:00:00+00:00".to_owned())]
    );
    assert_eq!(memo.last_read(), Some(ReadSpan { after: 0, rows: 1 }));
}

#[test]
fn an_unchanged_head_answers_from_the_memo() {
    let conn = store();
    add(
        &conn,
        1,
        "2026-01-01T00:00:00Z",
        r#"{"outcome":"contradicted","ids":["a"]}"#,
    );
    let mut memo = UseReads::new();
    stamps(&mut memo, &conn, &["a"]);
    assert_eq!(memo.last_read(), Some(ReadSpan { after: 0, rows: 1 }));
    stamps(&mut memo, &conn, &["a"]);
    assert_eq!(memo.last_read(), None);
    add(
        &conn,
        2,
        "2026-01-02T00:00:00Z",
        r#"{"outcome":"contradicted","ids":["a"]}"#,
    );
    let got = stamps(&mut memo, &conn, &["a"]);
    assert_eq!(got[0].1, "2026-01-02T00:00:00+00:00");
    assert_eq!(memo.last_read(), Some(ReadSpan { after: 1, rows: 1 }));
}

#[test]
fn an_empty_ids_list_falls_through_to_memory_ids() {
    let conn = store();
    add(
        &conn,
        1,
        "2026-01-01T00:00:00Z",
        r#"{"outcome":"contradicted","ids":[],"memory_ids":["c"]}"#,
    );
    add(
        &conn,
        2,
        "2026-01-01T00:00:00Z",
        r#"{"outcome":"contradicted","ids":"x","memory_ids":["d"]}"#,
    );
    let got = stamps(&mut UseReads::new(), &conn, &["c", "d", "x"]);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "c");
}

#[test]
fn the_newest_stamp_is_kept_and_an_equal_one_does_not_replace_it() {
    let conn = store();
    add(
        &conn,
        1,
        "2026-01-02T00:00:00Z",
        r#"{"outcome":"contradicted","ids":["a"]}"#,
    );
    add(
        &conn,
        2,
        "2026-01-01T00:00:00Z",
        r#"{"outcome":"contradicted","ids":["a"]}"#,
    );
    add(
        &conn,
        3,
        "2026-01-02T01:00:00+01:00",
        r#"{"outcome":"contradicted","ids":["a"]}"#,
    );
    let got = stamps(&mut UseReads::new(), &conn, &["a"]);
    assert_eq!(got[0].1, "2026-01-02T00:00:00+00:00");
}

#[test]
fn a_repeated_outcome_is_read_as_the_decoded_dict_keeps_it() {
    let conn = store();
    add(
        &conn,
        1,
        "2026-01-01T00:00:00Z",
        r#"{"outcome":"contradicted","ids":["a"],"outcome":"used"}"#,
    );
    add(
        &conn,
        2,
        "2026-01-01T00:00:00Z",
        r#"{"outcome":"used","ids":["b"],"outcome":"contradicted"}"#,
    );
    assert!(stamps(&mut UseReads::new(), &conn, &["a", "b"]).is_empty());
}

#[test]
fn an_empty_log_answers_nothing() {
    let conn = store();
    let mut memo = UseReads::new();
    assert!(memo
        .contradicted_at(&conn, &ids(&["a"]))
        .unwrap()
        .is_empty());
}

#[test]
fn pending_pairs_are_the_pending_rows_by_id() {
    let conn = store();
    conn.execute_batch(
        "INSERT INTO conflicts VALUES ('b', 'x', 'y', 'pending'), ('a', 1, NULL, 'pending'), \
         ('c', 'p', 'q', 'resolved'), ('d', 'r', 's', 'Pending')",
    )
    .unwrap();
    let got = pending_conflict_pairs(&conn).unwrap();
    assert_eq!(
        got,
        vec![
            ("1".to_owned(), "None".to_owned(), "a".to_owned()),
            ("x".to_owned(), "y".to_owned(), "b".to_owned()),
        ]
    );
}

#[test]
fn a_zero_offset_with_a_fraction_follows_the_datetime_reader() {
    // `datetime::parse_record_dt` keeps an offset of zero whole seconds
    // with a non-zero fraction (the datetime reader's D1, as CPython 3.14
    // reads it; 3.13.13 reads UTC with the fraction dropped).
    let conn = store();
    add(
        &conn,
        1,
        "2026-01-01T00:00:00+00:00:00.000001",
        r#"{"outcome":"contradicted","ids":["t21"]}"#,
    );
    add(
        &conn,
        2,
        "2026-01-01T00:00:00-00:00:00.5",
        r#"{"outcome":"contradicted","ids":["t22"]}"#,
    );
    let mut memo = UseReads::new();
    assert_eq!(
        stamps(&mut memo, &conn, &["t21", "t22"]),
        [
            (
                "t21".to_owned(),
                "2026-01-01T00:00:00+00:00:00.000001".to_owned()
            ),
            (
                "t22".to_owned(),
                "2026-01-01T00:00:00-00:00:00.500000".to_owned()
            ),
        ]
    );
}

/// A pair ruled a contradiction asks until one of the two is dealt with; a
/// pending one asks while neither is gone or replaced by the other.
#[test]
fn a_ruled_contradiction_is_open_until_a_side_changes() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE conflicts (id TEXT PRIMARY KEY, a_id TEXT, b_id TEXT, status TEXT, \
         verdict_hash_a TEXT, verdict_hash_b TEXT); \
         CREATE TABLE memories (id TEXT PRIMARY KEY, body TEXT); \
         CREATE TABLE memory_links (source_id TEXT, target_id TEXT, type TEXT); \
         INSERT INTO memories VALUES ('a', 'at four\n'), ('b', 'at five\n'), ('c', 'x\n'); \
         INSERT INTO conflicts VALUES ('cf-2', 'c', 'a', 'pending', NULL, NULL), \
         ('cf-3', 'a', 'gone', 'pending', NULL, NULL), ('cf-4', 'b', 'c', 'dismissed', NULL, NULL)",
    )
    .unwrap();
    let judged = |text: &str| body_hash(&unicode::cps(text)).unwrap();
    conn.execute(
        "INSERT INTO conflicts VALUES ('cf-1', 'a', 'b', 'confirmed', ?, ?)",
        [judged("at four\n"), judged("at five\n")],
    )
    .unwrap();
    let open = || -> Vec<String> {
        let pairs = open_conflict_pairs(&conn).unwrap();
        pairs.into_iter().map(|(_, _, id)| id).collect()
    };
    // Its link is what marks it: without one it was settled.
    assert_eq!(open(), ["cf-2"]);
    let run = |sql: &str| conn.execute(sql, []).unwrap();
    run("INSERT INTO memory_links VALUES ('b', 'a', 'contradicts')");
    assert_eq!(open(), ["cf-1", "cf-2"]);
    run("UPDATE memories SET body = 'at five\n' WHERE id = 'a'");
    assert_eq!(open(), ["cf-2"]);
    // One judged before the hashes were kept has nothing to compare.
    run("UPDATE conflicts SET verdict_hash_a = NULL");
    assert_eq!(open(), ["cf-1", "cf-2"]);
    run("INSERT INTO memory_links VALUES ('a', 'c', 'supersedes')");
    assert_eq!(open(), ["cf-1"]);
}
