//! Cases a plausible wrong port of the remaining record reads fails, each
//! over the fixture's store: answers the reference gives and a natural
//! rewrite would not.

mod common;

use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::records::Memory;
use bettermemory_core::store::record_reads::{self as rr, ReadError};
use bettermemory_core::store::tombstone_reads as tr;
use bettermemory_core::unicode;
use common::jsonl;
use common::store_reads::ulid;
use common::store_record_reads::{store, Mark};
use rusqlite::Connection;
use serde_json::{json, Value};

fn header() -> Value {
    jsonl("store_record_reads.jsonl").remove(0)
}

fn main_store() -> Connection {
    store(&header(), "main")
}

fn ids_of(ms: &[Memory]) -> Vec<String> {
    ms.iter()
        .map(|m| unicode::to_string(&m.fields.id).unwrap())
        .collect()
}

fn cps(ids: &[String]) -> Vec<PyStr> {
    ids.iter().map(|s| unicode::cps(s)).collect()
}

/// Only what `admit` answers is loaded, and `admit` sees every matching
/// id in first-sight order: a port that skips the call loads record 2.
#[test]
fn admit_is_called_and_obeyed() {
    let conn = main_store();
    let mut saw = Vec::new();
    let mut admit = |ids: &[PyStr]| -> Result<Vec<PyStr>, ReadError> {
        saw.push(ids.to_vec());
        Ok(ids
            .iter()
            .filter(|i| **i != unicode::cps(&ulid(2)))
            .cloned()
            .collect())
    };
    let got =
        rr::records_linking_to::<ReadError, ReadError>(&conn, &cps(&[ulid(1)]), Some(&mut admit))
            .unwrap();
    assert_eq!(ids_of(&got), vec![ulid(4)]);
    assert_eq!(saw, vec![cps(&[ulid(2), ulid(4)])]);
    // An admit that refuses everything loads nothing.
    let mut none = |_: &[PyStr]| -> Result<Vec<PyStr>, ReadError> { Ok(Vec::new()) };
    let got =
        rr::records_linking_to::<ReadError, ReadError>(&conn, &cps(&[ulid(1)]), Some(&mut none))
            .unwrap();
    assert!(got.is_empty());
    // Its error escapes.
    let mut fail =
        |_: &[PyStr]| -> Result<Vec<PyStr>, ReadError> { Err(ReadError::NotPorted("admission")) };
    let err =
        rr::records_linking_to::<ReadError, ReadError>(&conn, &cps(&[ulid(1)]), Some(&mut fail))
            .unwrap_err();
    assert_eq!(err.class(), "native:not_ported");
}

/// The match is text in `links_json`, a note included, not the links
/// table's targets.
#[test]
fn a_note_naming_the_id_matches() {
    let conn = main_store();
    let got =
        rr::records_linking_to::<ReadError, ReadError>(&conn, &cps(&[ulid(5)]), None).unwrap();
    assert_eq!(ids_of(&got), vec![ulid(3)]);
}

/// `recorded` is the `homes` row's project, `log_mac` the record row's:
/// a port that swaps the two columns answers record 1 wrongly.
#[test]
fn recorded_is_the_home_and_not_the_mac() {
    let conn = main_store();
    let rows = rr::standing_rows(&conn, Some(&[ulid(1)])).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recorded.as_deref(), Some("alpha"));
    assert_eq!(rows[0].log_mac.as_deref(), Some("mac1"));
    assert_eq!(rows[0].probability, Some(0.9));
    assert_eq!(rows[0].body_sha256.as_deref(), Some("s1"));
    // Without the tables, NULL columns, not an error.
    let bare = store(&header(), "bare");
    let rows = rr::standing_rows(&bare, Some(&[ulid(1)])).unwrap();
    assert_eq!(
        (rows[0].recorded.clone(), rows[0].probability),
        (None, None)
    );
}

/// Newest `updated` first, then the greater id; asked ids deduplicated.
#[test]
fn standing_rows_order_and_dedup() {
    let conn = main_store();
    let got: Vec<String> = rr::standing_rows(&conn, Some(&[ulid(1), ulid(2), ulid(4), ulid(2)]))
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(got, vec![ulid(4), ulid(2), ulid(1)]);
}

/// The listings keep a record that shares one scope with the filter;
/// an empty filter keeps every record, as None does.
#[test]
fn listings_filter_by_scope() {
    let conn = main_store();
    let x = vec![unicode::cps("proj:x")];
    let got: Vec<PyStr> = tr::list_summaries(&conn, Some(&x))
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(got, cps(&[ulid(2), ulid(5)]));
    let dead: Vec<PyStr> = tr::list_tombstones(&conn, Some(&x))
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(dead, cps(&[ulid(10)]));
    assert_eq!(tr::list_summaries(&conn, Some(&[])).unwrap().len(), 5);
    assert_eq!(tr::list_tombstones(&conn, None).unwrap().len(), 3);
}

/// Two tombstones share a removal stamp: ascending reads take the earlier
/// row first, `load_tombstones` the later one.
#[test]
fn tombstone_orders() {
    let conn = main_store();
    let asc: Vec<PyStr> = tr::iter_tombstones(&conn)
        .unwrap()
        .into_iter()
        .map(|t| t.fields.id)
        .collect();
    assert_eq!(asc, cps(&[ulid(11), ulid(9), ulid(10)]));
    let desc: Vec<PyStr> = tr::load_tombstones(&conn)
        .unwrap()
        .into_iter()
        .map(|t| t.fields.id)
        .collect();
    assert_eq!(desc, cps(&[ulid(10), ulid(9), ulid(11)]));
}

/// A current digest with no ambient record still reads the `standing`
/// answers; a store without the table answers the ambient ids alone; no
/// mark answers None.
#[test]
fn candidates() {
    let conn = main_store();
    conn.execute_batch("DELETE FROM digest_records").unwrap();
    let got = rr::standing_candidate_ids(&conn, "/s", &mut Mark(json!("m")), Some(0.95)).unwrap();
    assert_eq!(got.rows, Some(vec![ulid(4), ulid(8)]));
    let got = rr::standing_candidate_ids(&conn, "/s", &mut Mark(json!("m")), None).unwrap();
    assert_eq!(got.rows, Some(vec![]));
    let got = rr::standing_candidate_ids(&conn, "/s", &mut Mark(Value::Null), Some(0.0)).unwrap();
    assert_eq!(got.rows, None);
    let bare = store(&header(), "bare");
    let got = rr::standing_candidate_ids(&bare, "/s", &mut Mark(json!("m")), Some(0.0)).unwrap();
    assert_eq!(got.rows, Some(vec![ulid(2), ulid(3), ulid(7)]));
    // A text that is not UTF-8 is OperationalError in `sqlite3` and is
    // swallowed too, where the read stopped.
    let conn = main_store();
    conn.execute_batch(
        "UPDATE standing SET record_id = CAST(X'ff' AS TEXT) WHERE probability = 1.0",
    )
    .unwrap();
    let got = rr::standing_candidate_ids(&conn, "/s", &mut Mark(json!("m")), Some(0.0)).unwrap();
    // The rows read before the failing one stay (records 1 and 2).
    assert_eq!(got.rows, Some(vec![ulid(2), ulid(3), ulid(7), ulid(1)]));
}

/// `int()` truncates a REAL toward zero and reads text as Python does.
#[test]
fn corroborations_read_by_int() {
    let conn = main_store();
    for (value, want) in [
        ("1.7", "1"),
        ("-1.7", "-1"),
        ("'1_000'", "1000"),
        ("' 12 '", "12"),
        ("X'3132'", "12"),
        ("1e300", ""),
    ] {
        conn.execute_batch(&format!(
            "UPDATE tombstones SET corroborations = {value} WHERE id = '{}'",
            ulid(9)
        ))
        .unwrap();
        let rows = tr::iter_tombstone_rows(&conn).unwrap();
        let got = &rows[1].corroborations;
        // 1e300 is a 301-digit int.
        if want.is_empty() {
            assert_eq!(got.len(), 301, "{value}");
        } else {
            assert_eq!(got, want, "{value}");
        }
    }
}

/// `load_tombstone` refuses an id that is no ULID before it reads, and
/// names a missing one otherwise; `get_tombstone` reads any id.
#[test]
fn tombstone_ids() {
    let conn = main_store();
    let e = tr::load_tombstone(&conn, &unicode::cps("x")).unwrap_err();
    assert_eq!(e.class(), "MemoryNotFoundError");
    assert_eq!(
        unicode::to_string(&e.text().unwrap()).unwrap(),
        "\"invalid id: 'x'\""
    );
    let e = tr::get_tombstone(&conn, "x").unwrap_err();
    assert_eq!(e.class(), "NotFoundError");
    assert_eq!(tr::count_tombstones(&conn).unwrap(), 3);
}

/// The standing read swallows OperationalError only: SQLITE_TOOBIG is
/// DataError in `sqlite3`, and it escapes with its class and text.
#[test]
fn candidates_let_other_errors_escape() {
    let bare = store(&header(), "bare");
    bare.execute_batch(
        "CREATE VIEW standing AS SELECT zeroblob(2000000000) AS record_id, \
         1.0 AS probability",
    )
    .unwrap();
    let err =
        rr::standing_candidate_ids(&bare, "/s", &mut Mark(json!("m")), Some(0.5)).unwrap_err();
    assert_eq!(err.class(), "DataError");
    assert_eq!(
        unicode::to_string(&err.text().unwrap()).unwrap(),
        "string or blob too big"
    );
    // Without `tau` the table is not read.
    let got = rr::standing_candidate_ids(&bare, "/s", &mut Mark(json!("m")), None).unwrap();
    assert_eq!(got.rows, Some(vec![ulid(2), ulid(3), ulid(7)]));
}

/// `float()` and `int()` strip ASCII's six spaces and the non-ASCII
/// ones, never U+001C to U+001F (which `str.isspace` counts).
#[test]
fn numbers_keep_the_information_separators() {
    let conn = main_store();
    let probability = |value: &str| {
        conn.execute_batch(&format!(
            "UPDATE standing SET probability = {value} WHERE record_id = '{}'",
            ulid(1)
        ))
        .unwrap();
        rr::standing_rows(&conn, Some(&[ulid(1)]))
            .map(|rows| rows[0].probability.unwrap())
            .map_err(|e| e.class())
    };
    for value in [
        "char(28) || '1.5'",
        "'1.5' || char(29)",
        "char(30) || '1.5'",
        "'1.5' || char(31)",
        "X'1c312e35'",
        "X'312e351f'",
    ] {
        assert_eq!(probability(value), Err("ValueError".to_owned()), "{value}");
    }
    for value in [
        "char(12288) || '1.5' || char(133)",
        "char(11) || '1.5' || char(12)",
        "X'0b312e350c'",
    ] {
        assert_eq!(probability(value), Ok(1.5), "{value}");
    }
    let corroborations = |value: &str| {
        conn.execute_batch(&format!(
            "UPDATE tombstones SET corroborations = {value} WHERE id = '{}'",
            ulid(9)
        ))
        .unwrap();
        tr::iter_tombstone_rows(&conn)
            .map(|rows| rows[1].corroborations.clone())
            .map_err(|e| unicode::to_string(&e.text().unwrap()).unwrap())
    };
    assert_eq!(
        corroborations("char(11) || '12' || char(133)"),
        Ok("12".to_owned())
    );
    let digits = "replace(hex(zeroblob(2150)), '0', '9')";
    for value in [
        format!("char(28) || '1' || {digits}"),
        format!("'1' || {digits} || char(31)"),
        format!("'1__' || {digits}"),
    ] {
        let got = corroborations(&value).unwrap_err();
        assert!(
            got.starts_with("invalid literal for int() with base 10: "),
            "{value}: {got}"
        );
    }
    let got = corroborations(&format!("char(12288) || '1' || {digits}")).unwrap_err();
    assert!(got.starts_with("Exceeds the limit (4300 digits)"), "{got}");
}

/// A text that is not UTF-8 is `sqlite3`'s OperationalError, raised as
/// the cursor fetches the row, in every read.
#[test]
fn undecodable_text_is_operational_error() {
    let conn = main_store();
    conn.execute_batch(&format!(
        "UPDATE memories SET category = CAST(X'ff' AS TEXT) WHERE id = '{}'; \
         UPDATE tombstones SET removed_reason = CAST(X'ff' AS TEXT) WHERE id = '{}'",
        ulid(4),
        ulid(9)
    ))
    .unwrap();
    let classes = [
        rr::standing_rows(&conn, None)
            .map(|_| ())
            .unwrap_err()
            .class(),
        rr::load_all(&conn).map(|_| ()).unwrap_err().class(),
        rr::iter_memory_rows(&conn).map(|_| ()).unwrap_err().class(),
        rr::records_linking_to::<ReadError, ReadError>(&conn, &cps(&[ulid(1)]), None)
            .map(|_| ())
            .unwrap_err()
            .class(),
        tr::get_tombstone(&conn, &ulid(9))
            .map(|_| ())
            .unwrap_err()
            .class(),
        tr::iter_tombstone_rows(&conn)
            .map(|_| ())
            .unwrap_err()
            .class(),
        tr::load_tombstones(&conn).map(|_| ()).unwrap_err().class(),
    ];
    for class in classes {
        assert_eq!(class, "OperationalError");
    }
}

/// Records linking to ids in two chunks of 100 reach the admit once, and
/// an admit naming a record in two load chunks loads it once.
#[test]
fn linking_records_once_across_chunks() {
    let conn = main_store();
    let mut ids = vec![ulid(1)];
    ids.extend((1000..1099).map(ulid));
    ids.push(ulid(2));
    let mut saw = Vec::new();
    let mut admit = |got: &[PyStr]| -> Result<Vec<PyStr>, ReadError> {
        saw.push(got.to_vec());
        let mut out = got.to_vec();
        out.extend((2000..2100).map(|k| unicode::cps(&ulid(k))));
        out.extend(got.iter().cloned());
        Ok(out)
    };
    let got = rr::records_linking_to::<ReadError, ReadError>(&conn, &cps(&ids), Some(&mut admit))
        .unwrap();
    assert_eq!(saw, vec![cps(&[ulid(2), ulid(4), ulid(3)])]);
    assert_eq!(ids_of(&got), vec![ulid(2), ulid(3), ulid(4)]);
}

/// Two statements whose answers concatenate out of order are sorted
/// again; two digest rows naming one ambient id answer it once.
#[test]
fn batches_sorted_and_ambient_once() {
    let conn = main_store();
    let mut ids = vec![ulid(1)];
    ids.extend((1000..1500).map(ulid));
    ids.push(ulid(5));
    let got: Vec<String> = rr::standing_rows(&conn, Some(&ids))
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(got, vec![ulid(5), ulid(1)]);
    conn.execute_batch(&format!(
        "DROP INDEX digest_records_by_id; \
         INSERT INTO digest_records (removed, id, category) VALUES (0, '{}', 'ambient')",
        ulid(2)
    ))
    .unwrap();
    let got = rr::standing_candidate_ids(&conn, "/s", &mut Mark(json!("m")), None).unwrap();
    assert_eq!(got.rows, Some(vec![ulid(2), ulid(3), ulid(7)]));
}
