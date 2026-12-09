//! Hostile input for the bound reads: `links_for_many` over 10,000 ids in
//! time linear in the ids (against 1,000), notes and ids of 1 MiB, ids
//! holding NUL and lone surrogates, and a link table of 100,000 rows read
//! for one id.

mod common;

mod timing;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::handlers::show::ShowStore;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::response_objections::{ObjectionStore, ReadError as Family};
use bettermemory_core::store::index_reads::links_for_many;
use bettermemory_core::store_bind::StoreReads;
use bettermemory_core::unicode::cps;
use bettermemory_core::use_reads::UseReads;
use common::store_record_reads::schema_store;
use rusqlite::Connection;

fn no_zone(_: &DateTime) -> Option<i32> {
    None
}

/// `n` ids `i0` .. and a link from each to the next.
fn chain(n: usize) -> (Connection, Vec<PyStr>) {
    let conn = schema_store(true);
    conn.execute_batch(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < {}) \
         INSERT INTO memory_links SELECT 'i' || i, 'extends', 'i' || (i + 1), NULL FROM n",
        n - 1
    ))
    .unwrap();
    let ids = (0..n).map(|i| cps(&format!("i{i}"))).collect();
    (conn, ids)
}

#[test]
fn ten_thousand_ids_in_linear_time() {
    let (small, small_ids) = chain(1_000);
    let (large, large_ids) = chain(10_000);
    let run = |conn: &Connection, ids: &[PyStr]| {
        let map = links_for_many(conn, ids).unwrap();
        assert_eq!(map.len(), ids.len());
        assert_eq!(map[1].1 .1.len(), 1);
    };
    timing::grows_within(
        "links_for_many: 1,000 and 10,000 ids",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small, &small_ids)),
        &mut || timing::once(|| run(&large, &large_ids)),
    );
    let mut uses = UseReads::new();
    let mut reads = StoreReads::new(&large, true, &mut uses, None, &no_zone);
    let mut twice = large_ids.clone();
    twice.extend(large_ids.iter().cloned());
    assert_eq!(reads.links_for_many(&twice).unwrap().len(), 10_000);
}

#[test]
fn notes_and_ids_of_a_mebibyte() {
    let conn = schema_store(true);
    let big = "n".repeat(1 << 20);
    let id = "x".repeat(1 << 20);
    conn.execute(
        "INSERT INTO memory_links VALUES (?1, 'contradicts', 'b', ?2)",
        [&id, &big],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memory_links VALUES ('b', 'extends', ?1, ?2)",
        [&id, &big],
    )
    .unwrap();
    let mut uses = UseReads::new();
    let mut reads = StoreReads::new(&conn, true, &mut uses, None, &no_zone);
    let map = reads.links_for_many(&[cps(&id)]).unwrap();
    let (outbound, inbound) = &map[0].1;
    assert_eq!(outbound[0].2.as_ref().map(Vec::len), Some(1 << 20));
    assert_eq!(inbound[0].1, cps("b"));
    let shown = reads.links_with_status(&id).unwrap();
    assert_eq!(shown.inbound[0].2, PyValue::Str(cps(&big)));
}

#[test]
fn nul_and_surrogate_ids() {
    let conn = schema_store(true);
    conn.execute(
        "INSERT INTO memory_links VALUES (?1, 'extends', 'c', NULL)",
        ["a\0b"],
    )
    .unwrap();
    let mut uses = UseReads::new();
    let mut reads = StoreReads::new(&conn, true, &mut uses, None, &no_zone);
    let map = reads.links_for_many(&[cps("a\0b"), cps("a")]).unwrap();
    assert_eq!((map[0].1 .0.len(), map[1].1 .0.len()), (1, 0));
    let lone: PyStr = vec![0x61, 0xD800];
    assert_eq!(
        reads.links_for_many(std::slice::from_ref(&lone)),
        Err(Family::Other("UnicodeEncodeError".into()))
    );
    assert_eq!(
        reads.scopes_for(std::slice::from_ref(&lone)),
        Err(Family::Other("UnicodeEncodeError".into()))
    );
    assert!(matches!(
        ObjectionStore::load_one(&mut reads, &lone),
        Err(Family::MemoryNotFound)
    ));
    assert!(ShowStore::load_one(&mut reads, &[0x10FFFF + 1]).is_err());
    assert_eq!(reads.take_declined(), None);
}

#[test]
fn one_id_among_a_hundred_thousand_rows() {
    let (conn, ids) = chain(100_000);
    let mut uses = UseReads::new();
    let mut reads = StoreReads::new(&conn, true, &mut uses, None, &no_zone);
    let map = reads.links_for_many(&ids[50_000..50_001]).unwrap();
    assert_eq!((map[0].1 .0.len(), map[0].1 .1.len()), (1, 1));
}
