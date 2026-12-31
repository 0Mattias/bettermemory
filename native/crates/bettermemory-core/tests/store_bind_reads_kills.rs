//! What a plausible wrong binding gets wrong: an id asked twice answered
//! twice, a link both ways read one way, an empty id list that still
//! queries, `links_for` apart from `links_for_many([id])`, a text that is
//! not UTF-8 raised as anything but sqlite3's error, a tombstone whose
//! reason is bytes taken for a refusal or answered without its text, a
//! memory row beside a tombstone taken for the tombstone, a decline taken
//! for a reference class or lost, the variable limit (stated difference
//! D1) and a surrogate id refused before a failing read (D2).

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::handlers::show::ShowStore;
use bettermemory_core::log::KeyRing;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::response_objections::{AdmissionError, ObjectionStore, ReadError as Family};
use bettermemory_core::store::index_reads::links_for_many;
use bettermemory_core::store::provenance::{ConnSource, Provenance};
use bettermemory_core::store::record_reads::ReadError;
use bettermemory_core::store::SqlValue;
use bettermemory_core::store_bind::errors::{self, family};
use bettermemory_core::store_bind::{BindError, StoreReads};
use bettermemory_core::unicode::cps;
use bettermemory_core::use_reads::UseReads;
use common::jsonl;
use common::store_record_reads::store;
use rusqlite::limits::Limit;
use rusqlite::Connection;

fn main_store() -> Connection {
    store(&jsonl("store_bind_reads.jsonl")[0], "main")
}

fn u(n: u32) -> String {
    format!("01J0000000000000000000000{n}")
}

fn no_zone(_: &DateTime) -> Option<i32> {
    None
}

fn with<T>(conn: &Connection, f: impl FnOnce(&mut StoreReads<'_, '_>) -> T) -> T {
    let mut uses = UseReads::new();
    let mut reads = StoreReads::new(conn, true, &mut uses, None, &no_zone);
    f(&mut reads)
}

#[test]
fn an_id_asked_twice_is_answered_once_at_its_first_place() {
    let conn = main_store();
    let ids = [cps(&u(4)), cps(&u(2)), cps(&u(4))];
    let map = with(&conn, |r| r.links_for_many(&ids)).unwrap();
    let order: Vec<PyStr> = map.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(order, vec![cps(&u(4)), cps(&u(2))]);
    // Record 4 contradicts 2: the row is 4's outbound and 2's inbound.
    let (out4, _) = &map[0].1;
    assert!(out4
        .iter()
        .any(|(k, o, _)| *k == cps("contradicts") && *o == cps(&u(2))));
    let (_, in2) = &map[1].1;
    assert!(in2
        .iter()
        .any(|(k, o, _)| *k == cps("contradicts") && *o == cps(&u(4))));
}

#[test]
fn a_link_both_ways_is_read_both_ways() {
    let conn = main_store();
    let map = with(&conn, |r| r.links_for_many(&[cps(&u(6))])).unwrap();
    let (outbound, inbound) = &map[0].1;
    let both = |rows: &Vec<(PyStr, PyStr, Option<PyStr>)>| {
        rows.iter()
            .filter(|(k, o, _)| *k == cps("contradicts") && *o == cps(&u(7)))
            .count()
    };
    assert_eq!((both(outbound), both(inbound)), (1, 1));
    assert_eq!(outbound[1].2, Some(cps("both")));
    assert_eq!(inbound[0].2, None);
}

#[test]
fn an_empty_id_list_reads_nothing() {
    let conn = main_store();
    conn.execute_batch("DROP TABLE memory_links").unwrap();
    assert!(links_for_many(&conn, &[]).unwrap().is_empty());
    assert!(with(&conn, |r| r.links_for_many(&[])).unwrap().is_empty());
    let asked = with(&conn, |r| r.links_for_many(&[cps(&u(2))]));
    assert_eq!(asked, Err(Family::Sqlite));
}

#[test]
fn links_for_answers_links_for_many_of_the_one_id() {
    let conn = main_store();
    conn.execute_batch(&format!(
        "INSERT INTO memory_links VALUES ('{}', X'6869', '{}', NULL)",
        u(5),
        u(2)
    ))
    .unwrap();
    let source = ConnSource(&conn);
    let ring = KeyRing {
        current: None,
        retired: Default::default(),
        head_file: None,
        origin_file: None,
        pending: None,
    };
    let reader = Provenance::new(&source, &ring, false, false).unwrap();
    for id in [u(2), u(5), u(6), u(7), "absent".to_owned()] {
        let one = reader.links_for(&id).unwrap();
        let many = links_for_many(&conn, &[cps(&id)]).unwrap();
        assert_eq!(many.len(), 1);
        assert_eq!(one, many[0].1, "{id}");
    }
    // The trust half: a reader that does not verify answers no row.
    let mut uses = UseReads::new();
    let mut reads = StoreReads::new(&conn, false, &mut uses, Some(&reader), &no_zone);
    assert_eq!(reads.links_with_status(&u(6)).unwrap().trust, None);
    assert!(!reads.can_verify());
}

#[test]
fn a_text_that_is_not_utf8_is_sqlite3s_error_which_the_loads_skip() {
    let conn = main_store();
    conn.execute_batch(&format!(
        "UPDATE memories SET body = CAST(X'ff' AS TEXT) WHERE id = '{}'",
        u(3)
    ))
    .unwrap();
    with(&conn, |r| {
        assert!(matches!(
            ObjectionStore::load_one(r, &cps(&u(3))),
            Err(Family::Sqlite)
        ));
        assert!(matches!(
            r.records_linking_to(&[cps(&u(2))], None),
            Err(Family::Sqlite)
        ));
        assert_eq!(r.take_declined(), None);
        match ShowStore::load_one(r, &cps(&u(3))) {
            Err(BindError::Raised { class, text }) => {
                assert_eq!((class.as_str(), text), ("OperationalError", None));
            }
            other => panic!("{other:?}"),
        }
    });
}

fn shown(e: BindError) -> (String, Option<String>) {
    match e {
        BindError::Raised { class, text } => (
            class,
            text.map(|t| String::from_iter(t.iter().map(|&c| char::from_u32(c).unwrap()))),
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_tombstone_whose_reason_is_bytes_is_tombstoned_with_its_repr() {
    let conn = main_store();
    conn.execute_batch(&format!(
        "UPDATE tombstones SET removed_reason = X'ff' WHERE id = '{}'",
        u(9)
    ))
    .unwrap();
    with(&conn, |r| {
        assert!(matches!(
            ObjectionStore::load_one(r, &cps(&u(9))),
            Err(Family::Tombstoned)
        ));
        assert_eq!(r.take_declined(), None);
        // str(TombstonedError(f"memory {id} was removed: {b'\\xff'}")).
        assert_eq!(
            shown(ShowStore::load_one(r, &cps(&u(9))).unwrap_err()),
            (
                "TombstonedError".into(),
                Some(format!("\"memory {} was removed: b'\\\\xff'\"", u(9)))
            )
        );
    });
}

/// A refusal for an id that names a tombstone and a live memory stays a
/// refusal: the reference reads the memory row, never the tombstone.
/// `load_one` reads the memory row first, so it cannot refuse with one
/// present; `errors::record` holds the rule for any caller.
#[test]
fn a_memory_row_beside_a_tombstone_is_not_tombstoned() {
    let conn = main_store();
    let declined =
        |id: &str| errors::record(ReadError::NotPorted("a value"), &conn, Some(&cps(id)));
    assert!(matches!(
        declined(&u(9)),
        BindError::Raised { class, text: Some(_) } if class == "TombstonedError"
    ));
    assert_eq!(declined(&u(77)), BindError::NotPorted("a value".into()));
    conn.execute_batch(&format!(
        "UPDATE tombstones SET id = '{}' WHERE id = '{}'",
        u(1),
        u(9)
    ))
    .unwrap();
    assert_eq!(declined(&u(1)), BindError::NotPorted("a value".into()));
    with(&conn, |r| {
        assert!(ShowStore::load_one(r, &cps(&u(1))).is_ok())
    });
}

/// A decline of an underlying read (a code point past U+10FFFF, which
/// the record and index reads do not port) is kept for `take_declined`,
/// the first one kept when two reads decline.
#[test]
fn an_underlying_decline_is_kept_and_the_first_one_wins() {
    let conn = main_store();
    conn.execute_batch(&format!(
        "INSERT INTO memory_links VALUES ('{}', 'extends', X'4142', NULL)",
        u(5)
    ))
    .unwrap();
    let past = vec![0x11_0000_u32];
    with(&conn, |r| {
        assert_eq!(
            r.links_for_many(std::slice::from_ref(&past)),
            Err(Family::Other("native:not_ported".into()))
        );
        assert!(r.take_declined().is_some());
        assert_eq!(
            r.records_linking_to(std::slice::from_ref(&past), None),
            Err(Family::Other("native:not_ported".into()))
        );
        assert!(r.take_declined().is_some());
        // Two declines: the code point's, then the BLOB link's.
        assert!(r.links_for_many(std::slice::from_ref(&past)).is_err());
        assert!(r.links_for_many(&[cps(&u(5))]).is_err());
        assert_eq!(
            r.take_declined().as_deref(),
            Some("a codepoint outside Python's range")
        );
    });
}

/// Stated difference D2: `scopes_for` encodes its ids before it reads, so
/// with the table gone a lone surrogate answers UnicodeEncodeError
/// (family `Other`) where the reference's prepare fails first
/// (OperationalError, family `Sqlite`). `links_for_many` answers as the
/// reference: its statement for one id is cached, so after a failed read
/// the surrogate's bind raises the error the connection still holds
/// (OperationalError, family `Sqlite`).
#[test]
fn a_surrogate_id_is_refused_before_a_failing_read() {
    let conn = main_store();
    conn.execute_batch("DROP TABLE memories").unwrap();
    let surrogate = vec![u32::from('a'), 0xD800];
    with(&conn, |r| {
        assert_eq!(
            r.scopes_for(&[cps(&u(6)), surrogate.clone()]),
            Err(Family::Other("UnicodeEncodeError".into()))
        );
        assert_eq!(r.links_for_many(&[cps(&u(2))]).map(|m| m.len()), Ok(1));
        assert_eq!(r.scopes_for(&[cps(&u(2))]), Err(Family::Sqlite));
        assert_eq!(r.links_for_many(&[vec![0xDFFF]]), Err(Family::Sqlite));
        assert_eq!(r.take_declined(), None);
    });
}

#[test]
fn the_refusals_carry_the_references_texts() {
    let conn = main_store();
    with(&conn, |r| {
        let mut text = |id: &str| shown(ShowStore::load_one(r, &cps(id)).unwrap_err());
        assert_eq!(
            text(&u(9)),
            (
                "TombstonedError".into(),
                Some(format!("'memory {} was removed: duplicate'", u(9)))
            )
        );
        assert_eq!(
            text("01J0000000000000000000002D"),
            (
                "MemoryNotFoundError".into(),
                Some("'no memory with id 01J0000000000000000000002D'".into())
            )
        );
        assert_eq!(
            text("bad"),
            (
                "MemoryNotFoundError".into(),
                Some("\"invalid id: 'bad'\"".into())
            )
        );
    });
}

#[test]
fn a_decline_is_kept_and_never_a_reference_class() {
    let conn = main_store();
    conn.execute_batch(&format!(
        "INSERT INTO memory_links VALUES ('{}', 'extends', X'4142', NULL)",
        u(5)
    ))
    .unwrap();
    with(&conn, |r| {
        let got = r.links_for_many(&[cps(&u(5))]);
        assert_eq!(got, Err(Family::Other("native:not_ported".into())));
        assert!(r.take_declined().is_some());
        assert_eq!(r.take_declined(), None);
        // The show reads only the inbound rows: an outbound BLOB passes.
        assert!(r.links_with_status(&u(5)).is_ok());
        assert!(r.links_with_status("AB").is_ok());
    });
    let raw = links_for_many(&conn, &[cps(&u(5))]).unwrap();
    assert_eq!(raw[0].1 .0[0].1, SqlValue::Blob(b"AB".to_vec()));
}

#[test]
fn an_admission_error_escapes_by_its_class() {
    let conn = main_store();
    let mut refuse = |_: &[PyStr]| -> Result<Vec<PyStr>, AdmissionError> {
        Err(AdmissionError("OSError".into()))
    };
    let got = with(&conn, |r| {
        r.records_linking_to(&[cps(&u(2))], Some(&mut refuse))
    });
    assert_eq!(got.unwrap_err(), Family::Os);
}

#[test]
fn the_families_are_the_except_clauses() {
    assert_eq!(family("TombstonedError"), Family::Tombstoned);
    assert_eq!(family("MemoryNotFoundError"), Family::MemoryNotFound);
    assert_eq!(family("PermissionError"), Family::Os);
    assert_eq!(family("IntegrityError"), Family::Sqlite);
    assert_eq!(family("KeyError"), Family::Other("KeyError".into()));
    assert_eq!(
        family("ValidationError"),
        Family::Other("ValidationError".into())
    );
}

#[test]
fn the_show_rows_are_the_stored_values() {
    let conn = main_store();
    let links = with(&conn, |r| r.links_with_status(&u(7))).unwrap();
    let s = |t: &str| PyValue::Str(cps(t));
    assert_eq!(
        links.inbound,
        vec![
            (s("contradicts"), s(&u(6)), s("both")),
            (s("contradicts"), s(&u(7)), s("itself")),
        ]
    );
}

/// Stated difference D1: past the linked SQLite's variable limit the one
/// `IN` fails to prepare, OperationalError, as the reference's does past
/// its own SQLite's limit; the two limits follow the two builds.
#[test]
fn past_the_variable_limit_the_read_is_sqlite3s_error() {
    let conn = main_store();
    let limit = conn.limit(Limit::SQLITE_LIMIT_VARIABLE_NUMBER).unwrap() as usize;
    let at: Vec<PyStr> = (0..limit).map(|i| cps(&format!("x{i}"))).collect();
    assert_eq!(links_for_many(&conn, &at).unwrap().len(), limit);
    let past: Vec<PyStr> = (0..=limit).map(|i| cps(&format!("x{i}"))).collect();
    assert_eq!(
        with(&conn, |r| r.links_for_many(&past)),
        Err(Family::Sqlite)
    );
}
