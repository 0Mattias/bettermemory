//! Hostile input for `digest_reads`: fifty thousand ids, megabyte token
//! columns, scopes nested 100,000 deep, every column type in every
//! column. No read panics, and the chunked reads grow linearly with the
//! ids asked over indexed tables, as the store's are.

mod timing;

use bettermemory_core::digest_reads::{
    bodies_of, digest_ambient_ids, digest_scope_groups, digest_tokens_of, digest_unanswered_ids,
    light_records, MarkError, MarkSource,
};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use rusqlite::{params, Connection};

struct Current;

impl MarkSource for Current {
    fn digest_mark(&mut self, _build: bool) -> Result<Option<String>, MarkError> {
        Ok(Some("1:m".into()))
    }
}

fn store(n: usize) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE digest_records (doc INTEGER PRIMARY KEY, removed, id, rid, \
         category, sha, scopes, cwd, tokens);
         CREATE UNIQUE INDEX digest_by_id ON digest_records(removed, id);
         CREATE TABLE memories (id PRIMARY KEY, scopes_json, confidence, body, created, updated);
         CREATE TABLE tombstones (id PRIMARY KEY, scopes_json, confidence, body, created, updated, \
         removed, removed_reason);
         CREATE TABLE standing (record_id PRIMARY KEY, body_sha256);
         BEGIN;",
    )
    .unwrap();
    for i in 0..n {
        let id = format!("m{i:06}");
        conn.execute(
            "INSERT INTO digest_records (removed, id, rid, category, sha, scopes, cwd, tokens) \
             VALUES (0, ?, ?, 'ambient', 'h', '[\"s\"]', '/w', ?)",
            params![id, i as i64, format!("t{} u{}", i % 7, i)],
        )
        .unwrap();
        for table in ["memories", "tombstones"] {
            conn.execute(
                &format!(
                    "INSERT INTO {table} (id, scopes_json, confidence, body, created, updated{}) \
                     VALUES (?, '[\"s\"]', 'high', ?, '2026-01-01T00:00:00Z', \
                     '2026-01-01T00:00:00Z'{})",
                    if table == "tombstones" {
                        ", removed"
                    } else {
                        ""
                    },
                    if table == "tombstones" {
                        ", '2026-02-01T00:00:00Z'"
                    } else {
                        ""
                    }
                ),
                params![id, format!("body {i}")],
            )
            .unwrap();
        }
    }
    conn.execute_batch("COMMIT").unwrap();
    conn
}

fn ids(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("m{i:06}")).collect()
}

#[test]
fn fifty_thousand_ids_read_whole() {
    let conn = store(50_000);
    let all = ids(50_000);
    let mut asked = all.clone();
    asked.extend(all.iter().take(1000).cloned());
    asked.push("absent".into());
    assert_eq!(
        digest_tokens_of(&conn, &asked, false).unwrap().len(),
        50_000
    );
    assert_eq!(bodies_of(&conn, &asked).unwrap().len(), 50_000);
    let light: Vec<PyStr> = asked.iter().map(|i| cps(i)).collect();
    assert_eq!(light_records(&conn, &light, false).unwrap().len(), 50_000);
    assert_eq!(light_records(&conn, &light, true).unwrap().len(), 50_000);
    let ambient = digest_ambient_ids(&conn, "S", &mut Current).unwrap();
    assert_eq!(ambient.rows.unwrap().len(), 50_000);
    assert_eq!(
        digest_unanswered_ids(&conn, &mut Current)
            .unwrap()
            .unwrap()
            .len(),
        50_000
    );
    let groups = digest_scope_groups(&conn, "S", &mut Current).unwrap();
    assert_eq!(groups.rows.unwrap()[0].2, 50_000);
}

#[test]
fn reads_grow_linearly_with_the_ids() {
    let conn = store(40_000);
    let all = ids(40_000);
    let light: Vec<PyStr> = all.iter().map(|i| cps(i)).collect();
    let run = |n: usize| {
        assert_eq!(digest_tokens_of(&conn, &all[..n], false).unwrap().len(), n);
        assert_eq!(bodies_of(&conn, &all[..n]).unwrap().len(), n);
        assert_eq!(light_records(&conn, &light[..n], true).unwrap().len(), n);
    };
    timing::grows_within(
        "reads: 4,000 and 40,000 ids",
        timing::TENFOLD,
        &mut || timing::once(|| run(4_000)),
        &mut || timing::once(|| run(40_000)),
    );
}

#[test]
fn megabyte_tokens_and_bodies() {
    let conn = store(0);
    let words: String = (0..200_000).map(|i| format!("w{} ", i % 5000)).collect();
    let spaces = " \u{3000}\u{85}\t".repeat(250_000);
    conn.execute(
        "INSERT INTO digest_records (removed, id, tokens) VALUES (0, 'big', ?), (0, 'blank', ?)",
        params![words, spaces],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memories (id, body, scopes_json, created, updated) \
         VALUES ('big', ?, '[]', '2026-01-01', '2026-01-01')",
        params![words],
    )
    .unwrap();
    let t = digest_tokens_of(&conn, &["big".into(), "blank".into()], false).unwrap();
    assert_eq!(t["big"].len(), 5000);
    assert!(t["blank"].is_empty());
    assert_eq!(
        bodies_of(&conn, &["big".into()]).unwrap()["big"].len(),
        words.len()
    );
    let blob = vec![0xffu8; 1 << 20];
    conn.execute(
        "UPDATE digest_records SET tokens = ? WHERE id = 'big'",
        params![blob],
    )
    .unwrap();
    let t = digest_tokens_of(&conn, &["big".into()], false).unwrap();
    assert_eq!(t["big"].len(), 1);
}

#[test]
fn deeply_nested_scopes_do_not_panic() {
    let conn = store(0);
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let deep_dict = format!("{}1{}", "{\"a\":".repeat(100_000), "}".repeat(100_000));
    for (i, scopes) in [&deep, &deep_dict].iter().enumerate() {
        conn.execute("DELETE FROM digest_records", []).unwrap();
        conn.execute("DELETE FROM memories", []).unwrap();
        conn.execute(
            "INSERT INTO digest_records (removed, id, rid, scopes, cwd) VALUES (0, 'd', 1, ?, '')",
            params![scopes],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO memories (id, scopes_json, created, updated) \
             VALUES ('d', ?, '2026-01-01', '2026-01-01')",
            params![scopes],
        )
        .unwrap();
        // The reference raises RecursionError at a depth its release and
        // system decide; here an answer or an error, never a panic.
        let groups = digest_scope_groups(&conn, "S", &mut Current);
        let light = light_records(&conn, &[cps("d")], false);
        if let Err(e) = &groups {
            assert_eq!(e.class(), "RecursionError", "#{i}");
        }
        if let Err(e) = &light {
            assert_eq!(e.class(), "RecursionError", "#{i}");
        }
    }
}

#[test]
fn every_type_in_every_column() {
    let values = [
        "NULL",
        "0",
        "-9223372036854775808",
        "1e308",
        "'x'",
        "X''",
        "X'ff00'",
        "CAST(X'ff' AS TEXT)",
    ];
    for v in values {
        let conn = store(0);
        conn.execute_batch(&format!(
            "INSERT INTO digest_records (removed, id, rid, category, sha, scopes, cwd, tokens) \
             VALUES (0, {v}, {v}, 'ambient', {v}, {v}, {v}, {v});
             INSERT INTO digest_records (removed, id, rid, category) VALUES (0, 'k', 1, 'ambient');
             INSERT INTO memories (id, scopes_json, confidence, body, created, updated) \
             VALUES ('k', {v}, {v}, {v}, {v}, {v});
             INSERT INTO tombstones (id, scopes_json, confidence, body, created, updated, removed, removed_reason) \
             VALUES ('k', {v}, {v}, {v}, {v}, {v}, {v}, {v});
             INSERT INTO standing (record_id, body_sha256) VALUES ({v}, {v});"
        ))
        .unwrap();
        let _ = digest_scope_groups(&conn, "S", &mut Current);
        let _ = digest_ambient_ids(&conn, "S", &mut Current);
        let _ = digest_unanswered_ids(&conn, &mut Current);
        let _ = digest_tokens_of(&conn, &["k".into(), "x".into()], false);
        let _ = bodies_of(&conn, &["k".into()]);
        let _ = light_records(&conn, &[cps("k")], false);
        let _ = light_records(&conn, &[cps("k")], true);
    }
}
