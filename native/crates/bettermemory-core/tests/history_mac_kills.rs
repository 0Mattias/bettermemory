//! Cases a plausible wrong `RowVerifier` or `set` fails, each with the
//! reference's answer (`log.RowCheck`, `history._set`).

use bettermemory_core::history::{set, RowVerifier};
use bettermemory_core::log::{compute_mac, fingerprint, Key, KeyRing, LogRow};
use bettermemory_core::pyvalue::PyValue;
use rusqlite::Connection;

const DDL: &str = "CREATE TABLE log (seq INTEGER PRIMARY KEY, ts TEXT NOT NULL, \
    session TEXT, kind TEXT NOT NULL, payload TEXT NOT NULL, prev_mac TEXT NOT NULL, \
    mac TEXT NOT NULL);";

fn key(n: u8) -> Vec<u8> {
    vec![n; 32]
}

fn fp(n: u8) -> String {
    fingerprint(&key(n))
}

fn rekey(old: &str, new: &str) -> String {
    format!("{{\"old_fingerprint\": \"{old}\", \"new_fingerprint\": \"{new}\"}}")
}

/// A log of plain rows, each by its seq and the key that signed it, and of
/// `rekey` rows by seq and payload.
fn store(rows: &[(i64, u8)], rekeys: &[(i64, String)]) -> Connection {
    let conn = Connection::open_in_memory().expect("memory");
    conn.execute_batch(DDL).expect("ddl");
    for (seq, under) in rows {
        let row = row(*seq, *under);
        conn.execute(
            "INSERT INTO log VALUES (?, 't', NULL, 'write', '{}', 'pm', ?)",
            rusqlite::params![seq, row.mac],
        )
        .expect("insert");
    }
    for (seq, payload) in rekeys {
        conn.execute(
            "INSERT INTO log VALUES (?, 't', NULL, 'rekey', ?, 'pm', 'm')",
            rusqlite::params![seq, payload],
        )
        .expect("insert");
    }
    conn
}

fn row(seq: i64, under: u8) -> LogRow {
    let mac = compute_mac(&key(under), seq, "t", None, "write", "{}", "pm");
    LogRow {
        seq,
        ts: "t".into(),
        session: None,
        kind: "write".into(),
        payload: "{}".into(),
        prev_mac: "pm".into(),
        mac,
    }
}

fn ring(current: u8, retired: &[u8]) -> KeyRing {
    let mut ring = KeyRing {
        current: Some(Key::new(key(current))),
        ..KeyRing::default()
    };
    for n in retired {
        ring.retire(Key::new(key(*n)));
    }
    ring
}

#[test]
fn the_earliest_rekey_names_the_first_segment_not_the_store() {
    let conn = store(&[(1, 1)], &[(5, rekey(&fp(1), &fp(2)))]);
    let ring = ring(2, &[1]);
    let v = RowVerifier::new(&conn, &ring, &fp(3)).expect("verifier");
    assert_eq!(v.verified(&row(1, 1)), Some(true));
    assert_eq!(v.verified(&row(5, 2)), Some(true));
    assert_eq!(v.verified(&row(4, 2)), Some(false));
}

#[test]
fn a_log_that_opens_with_a_rekey_has_no_segment_before_it() {
    let conn = store(&[], &[(1, rekey(&fp(1), &fp(2)))]);
    let ring = ring(2, &[1]);
    let v = RowVerifier::new(&conn, &ring, &fp(1)).expect("verifier");
    assert_eq!(v.verified(&row(1, 2)), Some(true));
    assert_eq!(v.verified(&row(1, 1)), Some(false));
}

#[test]
fn a_row_below_seq_1_sits_in_no_segment() {
    // No store writes one, so its `rekey` payload names nothing here.
    let conn = store(&[(1, 2)], &[(0, rekey(&fp(1), &fp(2)))]);
    let ring = ring(2, &[1]);
    let v = RowVerifier::new(&conn, &ring, &fp(2)).expect("verifier");
    assert_eq!(v.verified(&row(-3, 1)), None);
    assert_eq!(v.verified(&row(1, 2)), Some(true));
    assert_eq!(v.verified(&row(1, 1)), Some(false));
}

#[test]
fn a_rekey_missing_a_name_opens_a_segment_no_key_reads() {
    let conn = store(
        &[(1, 2)],
        &[
            (2, format!("{{\"old_fingerprint\": \"{}\"}}", fp(9))),
            (4, rekey(&fp(1), &fp(2))),
        ],
    );
    let ring = ring(2, &[1]);
    let v = RowVerifier::new(&conn, &ring, &fp(2)).expect("verifier");
    // The store's own name leads: the row that names no key names none.
    assert_eq!(v.verified(&row(1, 2)), Some(true));
    assert_eq!(v.verified(&row(3, 1)), None);
    assert_eq!(v.verified(&row(3, 2)), None);
    assert_eq!(v.verified(&row(4, 2)), Some(true));
}

#[test]
fn a_key_not_held_is_none_not_false() {
    let conn = store(&[(1, 1)], &[]);
    let ring = ring(2, &[]);
    let v = RowVerifier::new(&conn, &ring, &fp(1)).expect("verifier");
    assert_eq!(v.verified(&row(1, 1)), None);
    assert_eq!(v.verified(&row(1, 2)), None);
}

#[test]
fn a_name_that_is_not_text_is_no_name() {
    let conn = store(
        &[(1, 1)],
        &[(
            4,
            format!(
                "{{\"old_fingerprint\": true, \"new_fingerprint\": \"{}\"}}",
                fp(2)
            ),
        )],
    );
    let ring = ring(2, &[1]);
    let v = RowVerifier::new(&conn, &ring, &fp(1)).expect("verifier");
    assert_eq!(v.verified(&row(1, 1)), Some(true));
    assert_eq!(v.verified(&row(1, 2)), Some(false));
    assert_eq!(v.verified(&row(4, 2)), None);
}

#[test]
fn a_first_name_nobody_holds_is_tried_by_the_first_row() {
    // A `rekey` row that names another key as the old one: the first row
    // verifies under a key held here, so that key leads.
    let conn = store(&[(1, 1)], &[(4, rekey(&fp(9), &fp(2)))]);
    let ring = ring(2, &[1]);
    let v = RowVerifier::new(&conn, &ring, &fp(2)).expect("verifier");
    assert_eq!(v.verified(&row(1, 1)), Some(true));
    assert_eq!(v.verified(&row(1, 2)), Some(false));
    assert_eq!(v.verified(&row(4, 2)), Some(true));
}

#[test]
fn set_keeps_a_present_name_in_its_place() {
    let mut detail = vec![
        ("a".to_owned(), PyValue::None),
        ("b".to_owned(), PyValue::Bool(true)),
    ];
    set(
        &mut detail,
        vec![
            ("c", Some(PyValue::Bool(false))),
            ("a", Some(PyValue::Bool(true))),
            ("b", None),
        ],
    );
    assert_eq!(
        detail,
        vec![
            ("a".to_owned(), PyValue::Bool(true)),
            ("b".to_owned(), PyValue::Bool(true)),
            ("c".to_owned(), PyValue::Bool(false)),
        ]
    );
}
