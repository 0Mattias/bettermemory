//! Hostile input for the standing reads: `standing_rows` over 10,000
//! records (in time linear against 1,000, and read back in batches by
//! id), and a tombstone whose `links_json` nests 100,000 deep, which is
//! carried as the reference's raise without a panic and stops the reads
//! after it.

mod common;

mod timing;

use bettermemory_core::standing::StandingStore;
use bettermemory_core::store_bind::{BindError, Marks, StandingReads};
use common::jsonl;
use common::store_record_reads::store;
use rusqlite::Connection;

const U5: &str = "01J00000000000000000000005";
const U10: &str = "01J0000000000000000000000A";

/// The golden store with `n` more records, copies of record 5 under ids
/// `B000001` .., each with a standing row.
fn grown(n: usize) -> Connection {
    let lines = jsonl("store_bind_standing.jsonl");
    let conn = store(&lines[0], "main");
    for sql in lines[0]["base_sql"].as_array().unwrap() {
        conn.execute_batch(sql.as_str().unwrap()).unwrap();
    }
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('memories')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<Vec<String>, _>>()
        .unwrap()
        .into_iter()
        .filter(|c| c != "rowid")
        .collect();
    let select: Vec<String> = columns
        .iter()
        .map(|c| match c.as_str() {
            "id" => "printf('B%06d', n.i)".to_owned(),
            "updated" => {
                "printf('2001-02-03T%02d:%02d:%02dZ', n.i / 3600, n.i / 60 % 60, n.i % 60)"
                    .to_owned()
            }
            other => format!("m.{other}"),
        })
        .collect();
    conn.execute_batch(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {n}) \
         INSERT INTO memories ({}) SELECT {} FROM n, memories m WHERE m.id = '{U5}'; \
         INSERT INTO standing (record_id, probability, body_sha256, source, answered_by, answered) \
         SELECT id, 0.5, 's', 'model', 'm', 't' FROM memories WHERE id LIKE 'B%'",
        columns.join(", "),
        select.join(", ")
    ))
    .unwrap();
    conn
}

#[test]
fn standing_rows_over_ten_thousand_records_in_linear_time() {
    let small = grown(1_000);
    let large = grown(10_000);
    let run = |conn: &Connection, n: usize| {
        let mut reads = StandingReads::new(conn, "/scratch/store.db", true, Marks::Absent);
        let rows = reads.standing_rows(None);
        assert_eq!(rows.len(), n + 7);
        assert!(reads.failed().is_none());
    };
    timing::grows_within(
        "standing_rows: 1,000 and 10,000 records",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small, 1_000)),
        &mut || timing::once(|| run(&large, 10_000)),
    );
    let ids: Vec<String> = (1..=10_000).rev().map(|i| format!("B{i:06}")).collect();
    let mut reads = StandingReads::new(&large, "/scratch/store.db", true, Marks::Absent);
    let rows = reads.standing_rows(Some(&ids));
    assert_eq!(rows.len(), 10_000);
    assert!(rows
        .windows(2)
        .all(|w| (&w[0].updated, &w[0].id) >= (&w[1].updated, &w[1].id)));
    assert_eq!(rows[0].scopes.len(), 1);
}

#[test]
fn a_links_json_nested_100000_deep_is_carried_without_a_panic() {
    let conn = grown(1);
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    conn.execute(
        "UPDATE tombstones SET links_json = ?1 WHERE id = ?2",
        [&deep, U10],
    )
    .unwrap();
    let mut reads = StandingReads::new(&conn, "/scratch/store.db", true, Marks::Absent);
    assert_eq!(
        reads.tombstone_links(U10).expect("carried, not raised"),
        vec![]
    );
    match reads.failed() {
        Some(BindError::Raised { .. } | BindError::NotPorted(_)) => {}
        None => panic!("the nesting was read as links"),
    }
    assert!(
        reads.standing_rows(None).is_empty(),
        "a read after the raise"
    );
}
