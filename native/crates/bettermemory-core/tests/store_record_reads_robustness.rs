//! The remaining record reads over hostile input: lone surrogates and a
//! 1 MiB id, `i64` and `f64` bounds in the columns `int()` and `float()`
//! read, JSON nested deep, many ids and many rows. No call panics, in debug
//! or release, and the reads grow linearly: ten times the rows or ids cost
//! under `timing::TENFOLD` times the time.

mod common;
mod timing;

use bettermemory_core::json::utf8_text;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::store::record_reads::{self as rr, AdmitIds, ReadError};
use bettermemory_core::store::tombstone_reads as tr;
use bettermemory_core::unicode;
use common::store_reads::ulid;
use common::store_record_reads::{schema_store, Mark};
use rusqlite::Connection;
use serde_json::json;

/// `n` memories, each linking to the next, a `standing` row for each, and
/// `n` tombstones.
fn store(n: u64) -> Connection {
    let conn = schema_store(true);
    let tx = conn.unchecked_transaction().unwrap();
    for i in 1..=n {
        let links = format!(
            "[{{\"note\": null, \"target_id\": \"{}\", \"type\": \"supersedes\"}}]",
            ulid(i + 1)
        );
        tx.execute(
            "INSERT INTO memories (rowid, id, created, updated, confidence, body, body_fts, \
             scopes_text, scopes_json, provenance, source, links_json) VALUES (?, ?, \
             '2001-02-03T04:05:06+00:00', ?, 'high', 'b', 'b', ' global ', '[\"global\"]', \
             'local', 'explicit-statement', ?)",
            rusqlite::params![
                i as i64,
                ulid(i),
                format!("2001-02-03T04:05:{:02}+00:00", i % 60),
                links
            ],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO standing VALUES (?, ?, 's', 'model', 'm', 'x')",
            rusqlite::params![ulid(i), (i % 10) as f64 / 10.0],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO tombstones (id, created, updated, confidence, body, scopes_json, \
             provenance, source, removed, removed_reason, links_json) VALUES (?, \
             '2001-02-03T04:05:06+00:00', '2001-02-03T04:05:06+00:00', 'high', 'b', \
             '[\"global\"]', 'local', 'explicit-statement', ?, 'r', ?)",
            rusqlite::params![
                ulid(100_000 + i),
                format!("2001-03-01T00:00:{:02}+00:00", i % 60),
                links
            ],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    conn
}

fn none() -> Option<AdmitIds<'static, ReadError>> {
    None
}

#[test]
fn hostile_ids_do_not_panic() {
    let conn = store(30);
    let lone: Vec<PyStr> = vec![vec![0xD800], unicode::cps(&ulid(1))];
    let err = rr::records_linking_to::<ReadError, ReadError>(&conn, &lone, none()).unwrap_err();
    assert_eq!(err.class(), "UnicodeEncodeError");
    let huge = vec![unicode::cps(&"Z".repeat(1 << 20))];
    assert!(
        rr::records_linking_to::<ReadError, ReadError>(&conn, &huge, none())
            .unwrap()
            .is_empty()
    );
    let wild = vec![
        unicode::cps("%"),
        unicode::cps("_"),
        unicode::cps("'\")--"),
        Vec::new(),
    ];
    // instr("", "") is 1: an empty id matches every row with links.
    let got = rr::records_linking_to::<ReadError, ReadError>(&conn, &wild, none()).unwrap();
    assert_eq!(got.len(), 30);
    assert!(rr::standing_rows(&conn, Some(&["Z".repeat(1 << 20)]))
        .unwrap()
        .is_empty());
    assert!(tr::get_tombstone(&conn, &"Z".repeat(1 << 20)).is_err());
    assert!(tr::load_tombstone(&conn, &[0xD800, 0x10FFFF]).is_err());
    assert!(tr::tombstone_links(&conn, "").is_err());
    for tau in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MIN, -0.0] {
        rr::standing_candidate_ids(&conn, "/s", &mut Mark(json!("m")), Some(tau)).unwrap();
    }
}

/// What `float()` of the probability and `int()` of the corroborations
/// answer: the number, or the class and text raised.
type Answer<T> = Result<T, (String, String)>;

/// A stored value, `float()` of it, and `int()` of it as its digit count
/// and first digits.
type Hostile<'a> = (&'a str, Answer<f64>, Answer<(usize, &'a str)>);

fn raised(e: &ReadError) -> (String, String) {
    (e.class(), utf8_text(&e.text().unwrap_or_default()))
}

fn err(class: &str, text: &str) -> (String, String) {
    (class.to_owned(), text.to_owned())
}

#[test]
fn hostile_columns_do_not_panic() {
    let conn = store(3);
    let one = ulid(1);
    let dead = ulid(100_001);
    let inf = || err("OverflowError", "cannot convert float infinity to integer");
    // (value, float() of it as the REAL column holds it, int() of it as
    // the INTEGER column holds it: its digit count and first digits).
    let cases: Vec<Hostile<'_>> = vec![
        (
            "9223372036854775807",
            Ok(9.223_372_036_854_776e18),
            Ok((19, "9223372036854775807")),
        ),
        (
            "-9223372036854775808",
            Ok(-9.223_372_036_854_776e18),
            Ok((20, "-9223372036854775808")),
        ),
        // The double 1e308 is 100000000000000001097906362944... exactly.
        (
            "1e308",
            Ok(1e308),
            Ok((309, "100000000000000001097906362944")),
        ),
        (
            "-1e308",
            Ok(-1e308),
            Ok((310, "-10000000000000000109790636294")),
        ),
        ("9e999", Ok(f64::INFINITY), Err(inf())),
        ("'1e400'", Ok(f64::INFINITY), Err(inf())),
        ("'-0'", Ok(0.0), Ok((1, "0"))),
        (
            "'nan'",
            Ok(f64::NAN),
            Err(err(
                "ValueError",
                "invalid literal for int() with base 10: 'nan'",
            )),
        ),
        (
            "'  \u{3000}1.5\u{2028} '",
            Ok(1.5),
            Err(err(
                "ValueError",
                "invalid literal for int() with base 10: '  \\u30001.5\\u2028 '",
            )),
        ),
        // 100,000 digits: a REAL infinity in both columns (SQLite's affinity).
        (
            "replace(hex(zeroblob(50000)), '0', '1')",
            Ok(f64::INFINITY),
            Err(inf()),
        ),
        (
            "X'00'",
            Err(err(
                "ValueError",
                "could not convert string to float: b'\\x00'",
            )),
            Err(err(
                "ValueError",
                "invalid literal for int() with base 10: b'\\x00'",
            )),
        ),
        (
            "X''",
            Err(err("ValueError", "could not convert string to float: b''")),
            Err(err(
                "ValueError",
                "invalid literal for int() with base 10: b''",
            )),
        ),
    ];
    for (value, float, int) in cases {
        conn.execute_batch(&format!(
            "UPDATE standing SET probability = {value} WHERE record_id = '{one}'; \
             UPDATE tombstones SET corroborations = {value} WHERE id = '{dead}'"
        ))
        .unwrap();
        let got = rr::standing_rows(&conn, Some(std::slice::from_ref(&one)))
            .map(|rows| rows[0].probability.unwrap())
            .map_err(|e| raised(&e));
        match (&got, &float) {
            (Ok(g), Ok(w)) if w.is_nan() => assert!(g.is_nan(), "{value}: {g}"),
            (Ok(g), Ok(w)) => assert_eq!(g.to_bits(), w.to_bits(), "{value}: {g}"),
            _ => assert_eq!(got, float, "{value}"),
        }
        let rows = tr::iter_tombstone_rows(&conn).map_err(|e| raised(&e));
        let got = rows.as_ref().map(|rows| {
            let row = rows
                .iter()
                .find(|r| r.tombstone.fields.id == unicode::cps(&dead));
            row.unwrap().corroborations.clone()
        });
        let got = got
            .as_ref()
            .map(|c| (c.len(), &c[..c.len().min(30)]))
            .map_err(|e| (*e).clone());
        assert_eq!(got, int, "{value}");
    }
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    conn.execute(
        "UPDATE memories SET scopes_json = ?, links_json = ? WHERE id = ?",
        rusqlite::params![deep, deep, one],
    )
    .unwrap();
    conn.execute(
        "UPDATE tombstones SET links_json = ? WHERE id = ?",
        rusqlite::params![deep, dead],
    )
    .unwrap();
    let _ = rr::standing_rows(&conn, None);
    let _ = rr::load_all(&conn);
    let _ = tr::iter_tombstone_rows(&conn);
    let _ = tr::tombstone_links(&conn, &dead);
    let _ = rr::records_linking_to::<ReadError, ReadError>(&conn, &[unicode::cps("[")], none());
}

#[test]
fn reads_grow_linearly() {
    let small = store(400);
    let large = store(4_000);
    let run = |conn: &Connection, n: u64| {
        let ids: Vec<String> = (1..=n).map(ulid).collect();
        assert_eq!(rr::standing_rows(conn, Some(&ids)).unwrap().len() as u64, n);
        assert_eq!(rr::standing_rows(conn, None).unwrap().len() as u64, n);
        let cps: Vec<PyStr> = ids.iter().map(|i| unicode::cps(i)).collect();
        // Record 1 is the only one nothing links to.
        let got = rr::records_linking_to::<ReadError, ReadError>(conn, &cps, none()).unwrap();
        assert_eq!(got.len() as u64, n - 1);
        let got = rr::standing_candidate_ids(conn, "/s", &mut Mark(json!("m")), Some(0.5)).unwrap();
        assert_eq!(got.rows.unwrap().len() as u64, n / 2);
        assert_eq!(rr::iter_memory_rows(conn).unwrap().len() as u64, n);
        assert_eq!(tr::iter_tombstone_rows(conn).unwrap().len() as u64, n);
        assert_eq!(tr::list_tombstones(conn, None).unwrap().len() as u64, n);
    };
    timing::grows_within(
        "record reads: 400 and 4,000 rows",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small, 400)),
        &mut || timing::once(|| run(&large, 4_000)),
    );
}
