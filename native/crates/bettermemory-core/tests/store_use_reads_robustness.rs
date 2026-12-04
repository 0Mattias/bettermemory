//! Hostile input to `use_reads`: 200,000 `use` rows, payloads nested to
//! SQLite's JSON depth and far past it, ids by the thousand, the seq's
//! integer bounds. No panic in debug or release; the memo's read past its
//! head costs the new rows, not the log, and its answer from the memo
//! shares the held events instead of copying them.

mod timing;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::unicode;
use bettermemory_core::use_reads::{ReadSpan, UseReads};
use rusqlite::Connection;

fn store(n: usize, payload: impl Fn(usize) -> String) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE log (seq INTEGER PRIMARY KEY, ts TEXT NOT NULL, session TEXT, \
         kind TEXT NOT NULL, payload TEXT NOT NULL, prev_mac TEXT NOT NULL, \
         mac TEXT NOT NULL); CREATE INDEX log_by_kind ON log(kind, seq); \
         CREATE INDEX log_by_ts ON log(ts); BEGIN",
    )
    .unwrap();
    {
        let mut insert = conn
            .prepare(
                "INSERT INTO log (ts, kind, payload, prev_mac, mac) VALUES (?, 'use', ?, 'p', ?)",
            )
            .unwrap();
        for i in 0..n {
            let ts = format!(
                "2026-01-{:02}T00:00:00.{:06}Z",
                1 + i / 100_000,
                i % 100_000
            );
            insert
                .execute(rusqlite::params![ts, payload(i), format!("m{i}")])
                .unwrap();
        }
    }
    conn.execute_batch("COMMIT").unwrap();
    conn
}

fn utc(_: &DateTime) -> Option<i32> {
    Some(0)
}

fn at(s: &str) -> DateTime {
    DateTime::from_isoformat(&unicode::cps(s)).unwrap()
}

fn outcome(i: usize) -> String {
    let o = match i % 3 {
        0 => "contradicted",
        1 => "ignored",
        _ => "used",
    };
    format!(
        "{{\"outcome\":\"{o}\",\"ids\":[\"m{}\"],\"id\":\"m{i}\"}}",
        i % 1_000
    )
}

#[test]
fn two_hundred_thousand_use_rows() {
    let conn = store(200_000, outcome);
    let mut memo = UseReads::new();
    let asked: Vec<Vec<u32>> = (0..5_000).map(|i| unicode::cps(&format!("m{i}"))).collect();
    let got = memo.contradicted_at(&conn, &asked).unwrap();
    assert_eq!(got.len(), 1_000);
    let negative = memo
        .negative_uses(&conn, &at("2026-01-02T00:00:00+00:00"), &utc)
        .unwrap();
    assert_eq!(negative.len(), 66_667);
    let negative = memo
        .negative_uses(&conn, &at("2026-01-01T00:00:00+00:00"), &utc)
        .unwrap();
    assert_eq!(negative.len(), 133_334);
    // An answer from the memo shares the held events: no event is copied,
    // as the reference's list copies only references.
    let again = memo
        .negative_uses(&conn, &at("2026-01-01T00:00:00+00:00"), &utc)
        .unwrap();
    assert_eq!(memo.last_read(), None);
    assert_eq!(again.len(), negative.len());
    assert!(again
        .iter()
        .zip(&negative)
        .all(|(a, b)| std::sync::Arc::ptr_eq(a, b)));
}

#[test]
fn the_memo_reads_only_the_new_rows() {
    let small = store(2_000, outcome);
    let large = store(20_000, outcome);
    let asked = vec![unicode::cps("m1")];
    let warm = |conn: &Connection| {
        let mut memo = UseReads::new();
        memo.contradicted_at(conn, &asked).unwrap();
        memo
    };
    let mut small_memo = warm(&small);
    let mut large_memo = warm(&large);
    timing::grows_within(
        "contradicted_at over a held head: 2,000 and 20,000 rows",
        timing::TENFOLD,
        &mut || timing::once(|| small_memo.contradicted_at(&small, &asked).unwrap().len()),
        &mut || timing::once(|| large_memo.contradicted_at(&large, &asked).unwrap().len()),
    );
    assert_eq!(large_memo.last_read(), None);
}

#[test]
fn deep_payloads_do_not_panic() {
    let at_limit = format!(
        "{{\"outcome\":\"contradicted\",\"ids\":[\"a\"],\"d\":{}{}}}",
        "[".repeat(998),
        "]".repeat(998)
    );
    let past = format!(
        "{{\"outcome\":\"ignored\",\"ids\":[\"b\"],\"d\":{}{}}}",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    let conn = store(4, |i| {
        if i % 2 == 0 {
            at_limit.clone()
        } else {
            past.clone()
        }
    });
    // SQLite's `json_valid` refuses the payloads past its depth of 1,000,
    // so only the two at the limit are parsed.
    let mut memo = UseReads::new();
    let got = memo.contradicted_at(&conn, &[unicode::cps("a"), unicode::cps("b")]);
    assert_eq!(memo.last_read(), Some(ReadSpan { after: 0, rows: 2 }));
    let got = got.unwrap();
    assert_eq!(got.len(), 1);
    assert!(got.contains_key(&unicode::cps("a")));
    let got = memo.negative_uses(&conn, &at("2000-01-01T00:00:00+00:00"), &utc);
    assert_eq!(memo.last_read(), Some(ReadSpan { after: 0, rows: 2 }));
    assert_eq!(got.unwrap().len(), 2);
}

#[test]
fn seq_bounds_and_a_wide_ask() {
    let conn = store(0, outcome);
    conn.execute_batch(
        "INSERT INTO log VALUES (-9223372036854775808, '2026-01-01T00:00:00Z', 's', 'use', \
         '{\"outcome\":\"contradicted\",\"ids\":[\"lo\"]}', 'p', 'a'); \
         INSERT INTO log VALUES (9223372036854775807, '2026-01-02T00:00:00Z', 's', 'use', \
         '{\"outcome\":\"contradicted\",\"ids\":[\"hi\"]}', 'p', 'b')",
    )
    .unwrap();
    let mut memo = UseReads::new();
    let asked = vec![unicode::cps("lo"), unicode::cps("hi")];
    let got = memo.contradicted_at(&conn, &asked).unwrap();
    // The read starts after seq 0, as the reference's does: the row at
    // the lowest seq is never read.
    assert_eq!(got.len(), 1);
    assert_eq!(memo.last_read(), Some(ReadSpan { after: 0, rows: 1 }));
    let wide: Vec<Vec<u32>> = (0..100_000)
        .map(|i| unicode::cps(&format!("x{i}")))
        .collect();
    assert!(memo.contradicted_at(&conn, &wide).unwrap().is_empty());
    // The window's floor is the lowest seq, and the seq before it is past
    // SQLite's integer: the reference's bind raises OverflowError.
    let refused = memo
        .negative_uses(&conn, &at("2000-01-01T00:00:00+00:00"), &utc)
        .unwrap_err();
    assert_eq!(refused.class(), "OverflowError");
    let negative = memo
        .negative_uses(&conn, &at("2026-01-02T00:00:00+00:00"), &utc)
        .unwrap();
    assert_eq!(negative.len(), 1);
}
