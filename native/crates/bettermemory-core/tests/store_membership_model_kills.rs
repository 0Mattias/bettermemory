//! Cases a plausible wrong binding of the membership model to the store
//! fails: a failed call's puts committed, a joined batch committing (or
//! rolling back) on its own, a write outside the held transaction, a read
//! inside one that misses its own writes, `in_batch` wrong, a store left
//! unusable after a begin it could not take or a closure that panicked,
//! a joined batch whose RELEASE fails kept, a commit that fails or a
//! panicking joined batch's writes kept, a write after SQLite ended the
//! held transaction let through, `declared_scopes` keeping a non-list,
//! dropping an episode, keeping a memory's list over an episode's, not
//! taking each id once or batching other than 500, the log read whole
//! (the store's error before a row's raise, a read past the row a reader
//! stops at or raises at, the eager read's kinds dropped), and a failed
//! step answered after the row fetched before it (the log,
//! `declared_scopes` and `membership_rows`).
//! The answers were read from the reference under CPython 3.13.13
//! (`store_membership_model.jsonl` holds the same cases end to end).
//! POSIX only, as the store fixtures are.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;

use std::ops::ControlFlow;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::time::Duration;

use bettermemory_core::membership::queries::ScopeReader;
use bettermemory_core::membership::shared_heal::MembershipLog;
use bettermemory_core::membership::{Error, MembershipStore, Query};
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::membership as m;
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::store::write::WriteError;
use bettermemory_core::unicode::cps;
use common::opened;
use common::rows::Counting;
use common::stores::scratch;
use common::written;
use membership_model::{class, created, model, Model, Opened};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;

fn setup(name: &str) -> (Opened, MembershipBinding, Model) {
    let (at, store) = created(&json!({"engine_version": opened::ENGINE}), name);
    let binding = MembershipBinding::new(store, Box::new(Counting::at("2001-02-03T04:05:06Z", 0)));
    let m = model(&binding, written::instant("2005-06-07T08:09:10Z"));
    (at, binding, m)
}

fn scripted<T>() -> Result<T, Error<WriteError>> {
    Err(Error::Raised(Raised {
        class: "Scripted",
        message: String::new(),
    }))
}

fn mint(m: &mut Model, name: &str) -> Result<PyStr, Error<WriteError>> {
    let p = m.mint_project(&cps(name), &cps("r"), None, None, false)?;
    Ok(p.id)
}

/// The projects committed, read from another connection.
fn committed(at: &Opened) -> Vec<String> {
    let conn =
        Connection::open_with_flags(&at.file, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
    let mut st = conn
        .prepare("SELECT id FROM projects ORDER BY id")
        .expect("prepare");
    let ids = st
        .query_map([], |r| r.get::<_, String>(0))
        .expect("query")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("ids");
    ids
}

fn ids(v: &[&str]) -> Vec<PyStr> {
    v.iter().map(|t| cps(t)).collect()
}

#[test]
fn a_failed_call_commits_none_of_its_puts() {
    let (at, b, mut m) = setup("kills-failed-call");
    let before = written::last_seq(&at.file);
    let got = m.call(|m| {
        mint(m, "alpha")?;
        mint(m, "beta")?;
        scripted::<()>()
    });
    assert_eq!(got.map_err(|e| class(&e)), Err("Scripted".to_owned()));
    assert!(committed(&at).is_empty());
    assert_eq!(written::last_seq(&at.file), before);
    assert!(!b.in_batch());
    // The model answers no project the store took back.
    assert_eq!(
        class(&m.project(&cps("P002")).expect_err("gone")),
        "KeyError"
    );
    assert!(m.rows().is_empty());
    assert!(m.call(|m| m.projects()).expect("projects").is_empty());
}

#[test]
fn a_call_commits_its_puts_once_it_returns() {
    let (at, b, mut m) = setup("kills-call");
    let seen = m
        .call(|m| {
            mint(m, "alpha")?;
            assert!(m.store().in_batch());
            assert!(committed(&at).is_empty(), "a write outside the transaction");
            mint(m, "beta")
        })
        .expect("call");
    assert_eq!(seen, cps("P002"));
    assert_eq!(committed(&at), ["P001", "P002"]);
    assert!(!b.in_batch());
}

#[test]
fn a_joined_batch_commits_only_with_the_outer_one() {
    let (at, b, mut m) = setup("kills-joined");
    let got = b.batch(&mut || {
        b.batch(&mut || m.call(|m| mint(m, "alpha")))?;
        assert!(
            committed(&at).is_empty(),
            "the joined batch committed alone"
        );
        assert!(b.in_batch());
        scripted::<()>()
    });
    assert_eq!(got.map_err(|e| class(&e)), Err("Scripted".to_owned()));
    assert!(committed(&at).is_empty());
    assert!(!b.in_batch());
}

#[test]
fn a_joined_batch_that_fails_takes_back_only_its_own_writes() {
    let (at, b, mut m) = setup("kills-joined-fails");
    b.batch(&mut || {
        m.call(|m| mint(m, "alpha"))?;
        let inner = b.batch(&mut || {
            m.call(|m| mint(m, "beta"))?;
            scripted::<()>()
        });
        assert!(inner.is_err());
        assert!(b.in_batch(), "the joined batch ended the outer one");
        // beta's id is free again inside the outer batch.
        assert_eq!(m.call(|m| mint(m, "gamma"))?, cps("P002"));
        Ok(())
    })
    .expect("outer");
    assert_eq!(committed(&at), ["P001", "P002"]);
    let names = b
        .membership_rows("projects", &Query::default())
        .expect("rows");
    let gamma = names
        .iter()
        .any(|r| r.get("name") == Some(&PyValue::str("gamma")));
    assert!(gamma, "the outer batch lost what followed the joined one");
}

#[test]
fn a_call_that_fails_inside_an_outer_batch_leaves_nothing_in_it() {
    let (at, b, mut m) = setup("kills-call-in-batch");
    b.batch(&mut || {
        m.call(|m| mint(m, "before"))?;
        let failed = m.call(|m| {
            mint(m, "alpha")?;
            scripted::<()>()
        });
        assert!(failed.is_err());
        assert!(m.project(&cps("P002")).is_err());
        assert!(m.project(&cps("P001")).is_ok());
        Ok(())
    })
    .expect("outer");
    assert_eq!(committed(&at), ["P001"]);
}

#[test]
fn a_project_of_a_batch_taken_back_later_is_not_answered() {
    let (at, b, mut m) = setup("kills-outer-fails");
    let failed = b.batch(&mut || {
        m.call(|m| mint(m, "alpha"))?;
        assert!(m.project(&cps("P001")).is_ok());
        scripted::<()>()
    });
    assert!(failed.is_err());
    assert!(m.project(&cps("P001")).is_err());
    assert!(committed(&at).is_empty());
}

#[test]
fn in_batch_answers_whether_a_transaction_is_held() {
    let (_at, b, mut m) = setup("kills-in-batch");
    assert!(!b.in_batch());
    let inside = m.call(|m| Ok(m.store().in_batch())).expect("call");
    assert!(inside);
    assert!(!b.in_batch());
    let _ = b.batch(&mut || {
        assert!(b.in_batch());
        scripted::<()>()
    });
    assert!(!b.in_batch());
}

#[test]
fn reads_inside_a_batch_see_its_own_writes() {
    let (_at, b, mut m) = setup("kills-reads");
    m.call(|m| {
        mint(m, "alpha")?;
        assert_eq!(
            m.store().next_membership_id("projects", "P").expect("id"),
            cps("P002")
        );
        let rows = m.read("projects", &Query::default())?;
        assert_eq!(rows.len(), 1, "a read missed the batch's own put");
        assert_eq!(mint(m, "beta")?, cps("P002"));
        Ok(())
    })
    .expect("call");
    // A batch rolled back takes its ids back.
    let _ = b.batch(&mut || {
        m.call(|m| mint(m, "gamma"))?;
        assert_eq!(
            b.next_membership_id("projects", "P").expect("id"),
            cps("P004")
        );
        scripted::<()>()
    });
    assert_eq!(
        b.next_membership_id("projects", "P").expect("id"),
        cps("P003")
    );
}

#[test]
fn a_write_outside_a_batch_takes_a_transaction_of_its_own() {
    let (at, b, mut m) = setup("kills-own");
    let row = PyValue::Dict(vec![
        (PyValue::str("project"), PyValue::str("P001")),
        (PyValue::str("remote_key"), PyValue::str("r1")),
    ]);
    m.put("project_remote", &row).expect("put");
    assert!(!b.in_batch());
    let rows = written::log_rows(&at.file, 0);
    let kinds: Vec<&str> = rows
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r[3].as_str().expect("kind"))
        .collect();
    assert_eq!(kinds.last(), Some(&"project_remote_put"));
}

#[test]
fn a_begin_refused_leaves_the_store_usable() {
    let (at, b, mut m) = setup("kills-busy");
    b.with_connection(|c| c.busy_timeout(Duration::from_millis(10)))
        .expect("timeout");
    let other = Connection::open(&at.file).expect("another writer");
    other.execute_batch("BEGIN IMMEDIATE").expect("the lock");
    let got = m.call(|m| mint(m, "alpha"));
    assert_eq!(
        got.map_err(|e| class(&e)),
        Err("OperationalError".to_owned())
    );
    assert!(!b.in_batch());
    other.execute_batch("ROLLBACK").expect("free");
    assert_eq!(m.call(|m| mint(m, "alpha")).expect("again"), cps("P001"));
    assert_eq!(committed(&at), ["P001"]);
}

#[test]
fn a_closure_that_panics_rolls_back_and_leaves_the_store_usable() {
    let (at, b, mut m) = setup("kills-panic");
    let unwound = catch_unwind(AssertUnwindSafe(|| {
        let _ = b.batch(&mut || {
            m.call(|m| mint(m, "alpha"))?;
            let _ = b.batch(&mut || -> Result<(), Error<WriteError>> {
                m.call(|m| mint(m, "beta"))?;
                panic!("a closure that panics")
            });
            Ok(())
        });
    }));
    assert!(unwound.is_err());
    assert!(!b.in_batch());
    assert!(committed(&at).is_empty());
    assert_eq!(m.call(|m| mint(m, "gamma")).expect("again"), cps("P001"));
}

fn remote(key: &str) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::str("project"), PyValue::str("P001")),
        (PyValue::str("remote_key"), PyValue::str(key)),
    ])
}

fn put(b: &MembershipBinding, key: &str) -> Result<(), Error<WriteError>> {
    b.put_membership(&cps("project_remote"), &remote(key), Some(&cps("s1")))
        .map(|_| ())
        .map_err(Error::Store)
}

/// The remote keys committed, read from another connection.
fn keys(at: &Opened) -> Vec<String> {
    let conn =
        Connection::open_with_flags(&at.file, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
    let mut st = conn
        .prepare("SELECT remote_key FROM project_remotes ORDER BY remote_key")
        .expect("prepare");
    let keys = st
        .query_map([], |r| r.get::<_, String>(0))
        .expect("query")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("keys");
    keys
}

/// What the reference raises as OperationalError here: SQLite's own error
/// (a savepoint it no longer holds), or `_require_open`'s refusal of a
/// transaction SQLite ended.
fn operational<T: std::fmt::Debug>(got: &Result<T, Error<WriteError>>) -> bool {
    match got {
        Err(Error::Store(WriteError::RolledBack(_))) => true,
        Err(e) => class(e) == "OperationalError",
        Ok(_) => false,
    }
}

#[test]
fn a_joined_batch_whose_release_fails_ends_the_outer_one() {
    // Read under 3.13.13: the joined batch's RELEASE finds no savepoint
    // (OperationalError), its ROLLBACK TO fails too, so the owner's
    // transaction is rolled back with it ("a nested write could not be
    // taken back") and the outer batch's commit raises OperationalError;
    // neither put is kept.
    let (at, b, _m) = setup("kills-release-fails");
    let mut inner = None;
    let got = b.batch(&mut || {
        put(&b, "d")?;
        let joined = b.batch(&mut || {
            put(&b, "e")?;
            b.with_connection(|c| c.execute_batch("RELEASE nested_1"))
                .expect("released under the batch");
            Ok(())
        });
        inner = Some(joined);
        Ok(())
    });
    let inner = inner.expect("the joined batch ran");
    assert!(operational(&inner), "{inner:?}");
    assert!(operational(&got), "{got:?}");
    assert!(keys(&at).is_empty(), "a put kept: {:?}", keys(&at));
    assert!(!b.in_batch());
    put(&b, "z").expect("the store goes on");
    assert_eq!(keys(&at), ["z"]);
}

#[test]
fn a_batch_whose_transaction_sqlite_ended_answers_an_error() {
    // Read under 3.13.13: `_require_open` before the commit raises
    // OperationalError, and the put the ROLLBACK took is not kept.
    let (at, b, _m) = setup("kills-ended");
    let got = b.batch(&mut || {
        put(&b, "c")?;
        b.with_connection(|c| c.execute_batch("ROLLBACK"))
            .expect("ended under the batch");
        Ok(())
    });
    assert!(operational(&got), "{got:?}");
    assert!(keys(&at).is_empty());
    assert!(!b.in_batch());
    put(&b, "z").expect("the store goes on");
    assert_eq!(keys(&at), ["z"]);
}

#[test]
fn a_joined_batch_that_panics_takes_back_its_writes() {
    // The reference's analog under 3.13.13: a KeyboardInterrupt raised in
    // a joined batch and caught in the outer one takes back only the
    // joined batch's put; the outer batch commits its own.
    let (at, b, _m) = setup("kills-joined-panics");
    b.batch(&mut || {
        put(&b, "a")?;
        let unwound = catch_unwind(AssertUnwindSafe(|| {
            let _ = b.batch(&mut || -> Result<(), Error<WriteError>> {
                put(&b, "b")?;
                panic!("a joined batch that panics")
            });
        }));
        assert!(unwound.is_err());
        assert!(b.in_batch(), "the panic ended the outer batch");
        Ok(())
    })
    .expect("outer");
    assert_eq!(keys(&at), ["a"]);
}

#[test]
fn a_write_after_sqlite_ended_the_held_transaction_is_refused() {
    // ENG-333 on the held path. A joined batch ends SQLite's transaction
    // (a raw ROLLBACK, or RELEASE of its own savepoint, whose ROLLBACK TO
    // then fails and rolls the owner back), fails or returns, and the
    // caller writes again inside the outer batch. Through the membership
    // seam every write enters `_transaction`, whose nested entry
    // (`_joined`) calls `_require_open`, so the reference under 3.13.13
    // refuses that write (OperationalError), the outer batch raises
    // OperationalError at its commit and nothing is kept. The autocommit
    // write ENG-333 names needs `_mutate` called at the outermost level,
    // which no membership write does.
    let (at, b, mut m) = setup("kills-ended-held");
    for how in ["ROLLBACK", "RELEASE nested_1"] {
        for scope_fails in [true, false] {
            let mut third = None;
            let got = b.batch(&mut || {
                put(&b, "p1")?;
                let joined = b.batch(&mut || {
                    put(&b, "p2")?;
                    b.with_connection(|c| c.execute_batch(how))
                        .expect("ended under the batch");
                    if scope_fails {
                        scripted()
                    } else {
                        Ok(())
                    }
                });
                assert!(joined.is_err(), "{how}: the joined batch answered Ok");
                third = Some(put(&b, "p3"));
                Ok(())
            });
            let third = third.expect("the third put ran");
            assert!(operational(&third), "{how}, {scope_fails}: {third:?}");
            assert!(operational(&got), "{how}, {scope_fails}: {got:?}");
            assert!(
                keys(&at).is_empty(),
                "{how}, {scope_fails}: {:?}",
                keys(&at)
            );
            assert!(!b.in_batch());
        }
    }
    // The same through the model: a call that ends the transaction and
    // fails inside an outer batch, then a call that mints.
    let mut third = None;
    let got = b.batch(&mut || {
        m.call(|m| mint(m, "alpha"))?;
        let failed = m.call(|m| {
            mint(m, "beta")?;
            b.with_connection(|c| c.execute_batch("ROLLBACK"))
                .expect("ended under the batch");
            scripted::<()>()
        });
        assert!(failed.is_err());
        third = Some(m.call(|m| mint(m, "gamma")));
        Ok(())
    });
    let third = third.expect("the third call ran");
    assert!(operational(&third), "{third:?}");
    assert!(operational(&got), "{got:?}");
    assert!(committed(&at).is_empty());
    put(&b, "z").expect("the store goes on");
    assert_eq!(keys(&at), ["z"]);
}

#[test]
fn a_session_holding_a_lone_surrogate_is_declined_before_any_write() {
    let (at, b, _m) = setup("kills-session");
    let before = written::last_seq(&at.file);
    let row = PyValue::Dict(vec![
        (PyValue::str("project"), PyValue::str("P001")),
        (PyValue::str("remote_key"), PyValue::str("r1")),
    ]);
    let got = b.put_membership(&cps("project_remote"), &row, Some(&[0xDC80]));
    assert!(matches!(got, Err(WriteError::NotPorted(_))));
    assert_eq!(written::last_seq(&at.file), before);
}

/// An invalid row raises the store's own error before a session holding
/// a lone surrogate is declined, as the reference checks the row before
/// it signs: `Store.put_membership('nope', {}, session='\udc80')` raises
/// ValueError, `delete_membership('project', {}, ...)` KeyError and
/// `record_membership('nope', {}, ...)` ValueError.
#[test]
fn an_invalid_row_raises_its_own_error_before_the_session_is_declined() {
    let (at, b, _m) = setup("kills-session-order");
    let before = written::last_seq(&at.file);
    let surrogate: &[u32] = &[0xDC80];
    let empty = PyValue::Dict(vec![]);
    let of = |got: Result<_, WriteError>| got.map(|_| ()).map_err(|e| class(&Error::Store(e)));
    assert_eq!(
        of(b.put_membership(&cps("nope"), &empty, Some(surrogate))),
        Err("ValueError".to_owned())
    );
    assert_eq!(
        of(b.delete_membership(&cps("project"), &empty, Some(surrogate))),
        Err("KeyError".to_owned())
    );
    assert_eq!(
        of(b.record_membership(&cps("nope"), &empty, Some(surrogate))),
        Err("ValueError".to_owned())
    );
    // Inside a held transaction alike.
    let held = b.batch(&mut || {
        b.put_membership(&cps("nope"), &empty, Some(surrogate))
            .map_err(Error::Store)
    });
    assert_eq!(
        held.map(|_| ()).map_err(|e| class(&e)),
        Err("ValueError".to_owned())
    );
    assert_eq!(written::last_seq(&at.file), before);
}

/// A store whose meta requires a later writer refuses the batch the
/// binding begins (`require_current_writer` after `BEGIN IMMEDIATE`, as
/// the reference's `_transaction` checks it): the call's puts never
/// reach the store, and the binding hands its parts back.
#[test]
fn a_batch_over_a_store_that_requires_a_later_writer_writes_nothing() {
    let (at, b, mut m) = setup("kills-later-writer");
    b.with_connection(|c| {
        c.execute(
            "UPDATE meta SET value = '99' WHERE key = 'min_writer_revision'",
            [],
        )
    })
    .expect("meta");
    let before = written::last_seq(&at.file);
    let got = b.batch(&mut || m.call(|m| mint(m, "alpha")));
    assert!(
        matches!(got, Err(Error::Store(WriteError::LaterWriter { .. }))),
        "{:?}",
        got.map_err(|e| class(&e))
    );
    assert!(!b.in_batch());
    assert!(committed(&at).is_empty());
    assert_eq!(written::last_seq(&at.file), before);
    drop(m);
    assert!(b.into_parts().is_ok(), "the binding kept its store");
}

/// `next_membership_number` past 64 bits is declined, as the README
/// states (the trait answers i64; the reference answers
/// 9223372036854775808 for a column holding i64::MAX), never wrapped.
#[test]
fn a_next_number_past_64_bits_is_declined() {
    let (_at, b, _m) = setup("kills-next-number");
    b.with_connection(|c| {
        c.execute(
            "INSERT INTO checkout_views(checkout, machine, path, first_seen, last_seen, \
             seen_order) VALUES ('K', 'm', 'p', 't', 't', 9223372036854775806)",
            [],
        )
    })
    .expect("a view");
    assert_eq!(
        b.next_membership_number("checkout_views", "seen_order")
            .map_err(|e| class(&Error::Store(e))),
        Ok(i64::MAX)
    );
    b.with_connection(|c| {
        c.execute(
            "UPDATE checkout_views SET seen_order = 9223372036854775807",
            [],
        )
    })
    .expect("the last number");
    let got = b.next_membership_number("checkout_views", "seen_order");
    assert!(matches!(got, Err(WriteError::NotPorted(_))), "{got:?}");
}

fn memories(b: &MembershipBinding, rows: &[(&str, &str)]) {
    b.with_connection(|c| {
        for (id, scopes) in rows {
            c.execute(
                "INSERT INTO memories(id, created, updated, confidence, body, scopes_text, \
                 scopes_json, provenance, source) VALUES (?, 't', 't', 'high', 'b', 's', ?, 'p', 's')",
                [id, scopes],
            )
            .expect("memory");
        }
    });
}

/// Damage the scopes of `id` past what `sqlite3` fetches.
fn not_utf8(b: &MembershipBinding, id: &str) {
    b.with_connection(|c| {
        c.execute(
            "UPDATE memories SET scopes_json = CAST(X'ff' AS TEXT) WHERE id = ?",
            [id],
        )
        .expect("damage");
    });
}

fn episodes(b: &MembershipBinding, rows: &[(&str, &str)]) {
    b.with_connection(|c| {
        for (id, scopes) in rows {
            c.execute(
                "INSERT INTO episodes(id, session_id, created, body, scopes_json) \
                 VALUES (?, 's', 't', 'b', ?)",
                [id, scopes],
            )
            .expect("episode");
        }
    });
}

#[test]
fn declared_scopes_keep_lists_only_an_episode_s_over_a_memory_s() {
    let (_at, b, _m) = setup("kills-scopes");
    memories(
        &b,
        &[
            ("A", r#"["x", 2, false, null, [1, "y"], {"k": [2]}]"#),
            ("B", r#"{"x": 1}"#),
            ("C", r#""x""#),
            ("D", r#"["m"]"#),
            ("E", r#"["m"]"#),
            ("F", "[]"),
        ],
    );
    episodes(
        &b,
        &[("D", r#"["e"]"#), ("E", r#"{"e": 1}"#), ("G", r#"["g"]"#)],
    );
    let got = b
        .declared_scopes(&ids(&["A", "B", "C", "D", "E", "F", "G", "H", "A"]))
        .expect("scopes");
    let at = |k: &str| got.get(&cps(k)).cloned();
    assert_eq!(
        at("A"),
        Some(ids(&["x", "2", "False", "None", "[1, 'y']", "{'k': [2]}"]))
    );
    assert_eq!((at("B"), at("C"), at("H")), (None, None, None));
    assert_eq!(
        at("D"),
        Some(ids(&["e"])),
        "the memory's list kept over the episode's"
    );
    assert_eq!(
        at("E"),
        Some(ids(&["m"])),
        "a non-list episode replaced the memory's"
    );
    assert_eq!(at("F"), Some(Vec::new()));
    assert_eq!(at("G"), Some(ids(&["g"])), "an episode dropped");
    assert_eq!(got.len(), 5);
}

#[test]
fn declared_scopes_leave_out_what_does_not_read_and_raise_as_the_reference() {
    let (_at, b, _m) = setup("kills-scopes-raise");
    memories(&b, &[("A", "not json"), ("B", r#"["b"]"#)]);
    let got = b.declared_scopes(&ids(&["B", "A"])).expect("A is left out");
    assert_eq!(got.keys().collect::<Vec<_>>(), [&cps("B")]);
    let surrogate = vec![cps("B"), vec![0x61, 0xDC80]];
    let got = b
        .declared_scopes(&surrogate)
        .map_err(|e| class(&Error::Store(e)));
    assert_eq!(got, Err("UnicodeEncodeError".to_owned()));
    assert_eq!(b.declared_scopes(&ids(&["B"])).expect("B").len(), 1);
}

#[test]
fn forty_thousand_copies_of_one_id_answer_it_once() {
    // One statement binding every id given would pass SQLite's limit of
    // 32,766 variables; the reference takes each id once, in batches.
    let (_at, b, _m) = setup("kills-scopes-many");
    memories(&b, &[("A", r#"["a"]"#)]);
    let many = vec![cps("A"); 40_000];
    let got = b.declared_scopes(&many).expect("scopes");
    assert_eq!(got.len(), 1);
}

fn scopes_class(b: &MembershipBinding, asked: &[PyStr]) -> Result<usize, String> {
    b.declared_scopes(asked)
        .map(|got| got.len())
        .map_err(|e| class(&Error::Store(e)))
}

#[test]
fn the_ids_are_taken_once_before_they_are_batched() {
    // `dict.fromkeys` first: the distinct ids are one batch, whose binding
    // refuses the lone surrogate before any row is read. Asked as given,
    // the first batch of 500 would read a row that is not UTF-8 first.
    let (_at, b, _m) = setup("kills-scopes-dedup");
    memories(&b, &[("X", "[]"), ("BAD", "[]"), ("OK", r#"["ok"]"#)]);
    not_utf8(&b, "X");
    not_utf8(&b, "BAD");
    let unencodable = |prefix: Vec<PyStr>, lone: u32| {
        let mut asked = prefix;
        asked.push(vec![lone]);
        asked
    };
    for asked in [
        unencodable(vec![cps("X"); 500], 0xD800),
        unencodable(vec![cps("X"); 499], 0xD800),
        unencodable([vec![cps("BAD")], vec![cps("OK"); 600]].concat(), 0xDC80),
    ] {
        assert_eq!(
            scopes_class(&b, &asked),
            Err("UnicodeEncodeError".to_owned()),
            "{} ids",
            asked.len()
        );
    }
}

#[test]
fn the_ids_are_read_in_batches_of_five_hundred() {
    // A row that is not UTF-8 first, then distinct absent ids, then a lone
    // surrogate: 500 ids are one batch, refused at binding; 501 are two,
    // and the first reads the row first.
    let (_at, b, _m) = setup("kills-scopes-batch");
    memories(&b, &[("BAD", "[]")]);
    not_utf8(&b, "BAD");
    let asked = |absent: usize| {
        let mut asked = vec![cps("BAD")];
        asked.extend((0..absent).map(|i| cps(&format!("P{i:03}"))));
        asked.push(vec![0xDC80]);
        asked
    };
    assert_eq!(
        scopes_class(&b, &asked(498)),
        Err("UnicodeEncodeError".to_owned())
    );
    assert_eq!(
        scopes_class(&b, &asked(499)),
        Err("OperationalError".to_owned())
    );
}

const SPOIL_LAST: &str = "UPDATE log SET ts = CAST(CAST(ts AS BLOB) || X'ff' AS TEXT) \
                          WHERE seq = (SELECT MAX(seq) FROM log)";

fn event(m: &mut Model, kind: &str, payload: Vec<(&str, PyValue)>) {
    m.call(|m| m.event(kind, payload.clone())).expect("event");
}

fn checkout(m: &mut Model, kid: &str) {
    let row = PyValue::Dict(
        [
            ("id", PyValue::str(kid)),
            ("project", PyValue::str("P001")),
            ("machine", PyValue::str("M1")),
            ("kind", PyValue::str("primary")),
            ("object_device", PyValue::str("1")),
            ("object_inode", PyValue::str("2")),
            ("object_birth", PyValue::str("3")),
            ("common_device", PyValue::None),
            ("common_inode", PyValue::None),
            ("common_birth", PyValue::None),
            ("git_dir", PyValue::str("/work/r/.git")),
            ("token", PyValue::str("tok")),
            ("token_status", PyValue::str("written")),
            ("stamps_json", PyValue::List(Vec::new())),
            ("last_head", PyValue::None),
            ("branch", PyValue::None),
            ("remotes_json", PyValue::List(Vec::new())),
            ("manifest_json", PyValue::None),
            ("legacy", PyValue::int(0)),
            ("retired", PyValue::int(1)),
            ("registered", PyValue::str("t")),
            ("unresolved_json", PyValue::None),
        ]
        .into_iter()
        .map(|(k, v)| (PyValue::str(k), v))
        .collect(),
    );
    m.call(|m| m.put("checkout", &row)).expect("checkout");
}

fn home(m: &mut Model, record: &str, kid: &str) {
    let row = PyValue::Dict(
        [
            ("record_id", PyValue::str(record)),
            ("kind", PyValue::str("memory")),
            ("project", PyValue::str("P001")),
            ("checkout", PyValue::str(kid)),
            ("rule", PyValue::str("file")),
            ("decided", PyValue::str("t")),
        ]
        .into_iter()
        .map(|(k, v)| (PyValue::str(k), v))
        .collect(),
    );
    m.call(|m| m.put("home", &row)).expect("home");
}

#[test]
fn a_row_that_raises_comes_before_a_later_row_that_cannot_be_read() {
    let (_at, b, mut m) = setup("kills-log-order");
    m.call(|m| mint(m, "alpha")).expect("mint");
    checkout(&mut m, "K1");
    home(&mut m, "R1", "K1");
    let unhashable = PyValue::List(vec![PyValue::str("Q1")]);
    event(
        &mut m,
        "checkout_moved",
        vec![("checkout", PyValue::str("KX")), ("proposal", unhashable)],
    );
    event(
        &mut m,
        "checkout_registered",
        vec![("checkout", PyValue::str("K1"))],
    );
    b.with_connection(|c| c.execute(SPOIL_LAST, []))
        .expect("spoil");
    let got = m.why(&cps("R1")).map_err(|e| class(&e));
    assert_eq!(got.map(|_| ()), Err("TypeError".to_owned()));
    // Read whole, the log answers the later row's error first.
    let whole = b
        .membership_log(None, None)
        .map_err(|e| class(&Error::Store(e)));
    assert_eq!(whole.map(|_| ()), Err("OperationalError".to_owned()));
}

#[test]
fn a_reader_that_stops_reads_no_row_past_it() {
    let (_at, b, mut m) = setup("kills-log-stop");
    m.call(|m| mint(m, "alpha")).expect("mint");
    checkout(&mut m, "K1");
    let registered = |rule: &str| {
        vec![
            ("checkout", PyValue::str("K1")),
            ("rule", PyValue::str(rule)),
        ]
    };
    event(&mut m, "checkout_registered", registered("join:T"));
    assert!(m.joined_silently_by_token(&cps("K1")).expect("joined"));
    event(
        &mut m,
        "resolution_joined",
        vec![
            ("checkout", PyValue::str("K1")),
            ("principal", PyValue::str("p")),
        ],
    );
    event(&mut m, "checkout_registered", registered("join:T"));
    b.with_connection(|c| c.execute(SPOIL_LAST, []))
        .expect("spoil");
    // `_joined_silently_by_token` returns at the declaration's row.
    assert!(!m.joined_silently_by_token(&cps("K1")).expect("joined"));
    // `retired_into` reads every row of its kind: the spoiled one is not
    // of it, so it answers; `_folded` too.
    let k = m.checkout(&cps("K1")).expect("K1");
    assert_eq!(m.retired_into(&k).expect("into"), None);
    assert!(m.folded(&cps("K1")).expect("folded").is_empty());
}

#[test]
fn a_row_that_cannot_be_read_before_the_one_that_raises_fails_the_read() {
    let (_at, b, mut m) = setup("kills-log-first");
    m.call(|m| mint(m, "alpha")).expect("mint");
    checkout(&mut m, "K1");
    home(&mut m, "R1", "K1");
    event(
        &mut m,
        "checkout_retired",
        vec![
            ("checkout", PyValue::str("K1")),
            ("into", PyValue::str("K9")),
        ],
    );
    let unhashable = PyValue::List(vec![PyValue::str("Q1")]);
    event(
        &mut m,
        "checkout_moved",
        vec![("checkout", PyValue::str("KX")), ("proposal", unhashable)],
    );
    // The retired row, before the one that raises (a write after a spoiled
    // last row fails at its read of the log's tip, here as there).
    b.with_connection(|c| {
        c.execute(
            &SPOIL_LAST.replace(
                "MAX(seq) FROM log",
                "MAX(seq) FROM log WHERE kind = 'checkout_retired'",
            ),
            [],
        )
    })
    .expect("spoil");
    let got = m.why(&cps("R1")).map_err(|e| class(&e));
    assert_eq!(got.map(|_| ()), Err("OperationalError".to_owned()));
    let k = m.checkout(&cps("K1")).expect("K1");
    let got = m.retired_into(&k).map_err(|e| class(&e));
    assert_eq!(got, Err("OperationalError".to_owned()));
}

/// A log of four `checkout_retired` rows whose third's payload runs onto
/// overflow pages, the first of which is made to point past the file, so
/// SQLite fails the step that reaches the third row.
fn corrupt_log(dir: &Path) -> Connection {
    let file = dir.join("log.sqlite");
    let conn = Connection::open(&file).expect("open");
    conn.execute_batch(
        "PRAGMA page_size = 4096; \
         CREATE TABLE log(seq INTEGER PRIMARY KEY AUTOINCREMENT, ts TEXT NOT NULL, \
         session TEXT, kind TEXT NOT NULL, payload TEXT NOT NULL, prev_mac TEXT NOT NULL, \
         mac TEXT NOT NULL); CREATE INDEX log_kind ON log(kind, seq);",
    )
    .expect("schema");
    let long = format!(r#"{{"checkout": "K3", "into": "{}"}}"#, "Q".repeat(20_000));
    for payload in [
        r#"{"checkout": "K1", "into": "A"}"#,
        r#"{"checkout": "K2", "into": "B"}"#,
        long.as_str(),
        r#"{"checkout": "K4", "into": "C"}"#,
    ] {
        conn.execute(
            "INSERT INTO log(ts, session, kind, payload, prev_mac, mac) \
             VALUES ('t', NULL, 'checkout_retired', ?, 'p', 'm')",
            [payload],
        )
        .expect("row");
    }
    drop(conn);
    spoiled(&file)
}

/// `file` (4,096-byte pages) with its first overflow page of `Q`s made to
/// point past the file, so SQLite fails the step that reaches the row
/// holding it; opened again.
fn spoiled(file: &Path) -> Connection {
    const PAGE: usize = 4096;
    let mut data = std::fs::read(file).expect("read");
    let first = (0..data.len() / PAGE)
        .find(|n| data[n * PAGE + 4..n * PAGE + 64].iter().all(|b| *b == b'Q'))
        .expect("an overflow page");
    data[first * PAGE..first * PAGE + 4].copy_from_slice(&[0xff, 0xff, 0xff, 0xf0]);
    std::fs::write(file, data).expect("write");
    Connection::open(file).expect("reopen")
}

fn corrupt(e: &WriteError) -> bool {
    matches!(
        e,
        WriteError::Sqlite(s) if s.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseCorrupt)
    )
}

#[test]
fn a_step_that_fails_comes_before_the_row_fetched_before_it() {
    // Read under 3.13.13 over the same file through
    // `store_membership.membership_log`: a loop that stops at the first
    // row answers it; one that stops at the second raises DatabaseError
    // having seen only the first, as `sqlite3`'s cursor steps to the third
    // row before it yields the second.
    let dir = scratch("model-corrupt");
    let conn = corrupt_log(&dir.0);
    let kinds = [PyValue::str("checkout_retired")];
    let first = m::membership_log_each(&conn, Some(&kinds), 0, None, |row| {
        ControlFlow::Break(row.seq)
    })
    .expect("the first row");
    assert_eq!(first, ControlFlow::Break(1));
    let mut seen = Vec::new();
    let e = m::membership_log_each(&conn, Some(&kinds), 0, None, |row| {
        seen.push(row.seq);
        if row.seq == 2 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .expect_err("the step past the second row");
    assert_eq!(seen, [1]);
    assert!(corrupt(&e), "{e:?}");
}

#[test]
fn the_first_raise_of_a_reader_ends_the_read() {
    // Read under 3.13.13: `_folded`'s loop raises KeyError at the first
    // row (an `into` and no `checkout`) and never reaches the second,
    // nested past the decoder (RecursionError).
    let (_at, b, m) = setup("kills-first-raise");
    let deep = format!(
        r#"{{"checkout": "C", "into": {}{}}}"#,
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    b.with_connection(|c| {
        for payload in [r#"{"into": "X"}"#, deep.as_str()] {
            c.execute(
                "INSERT INTO log(ts, session, kind, payload, prev_mac, mac) \
                 VALUES ('t', NULL, 'checkout_retired', ?, 'p', 'm')",
                [payload],
            )
            .expect("row");
        }
    });
    let got = m.folded(&cps("X")).map_err(|e| class(&e));
    assert_eq!(got.map(|_| ()), Err("KeyError".to_owned()));
}

#[test]
fn the_eager_log_reads_only_the_kinds_asked() {
    // Read under 3.13.13: after a mint the log holds `project_put` and
    // `project_minted`; `membership_log(["project_minted"])` reads one.
    let (_at, b, mut m) = setup("kills-eager-kinds");
    m.call(|m| mint(m, "alpha")).expect("mint");
    let all: Vec<String> = b
        .membership_log(None, None)
        .expect("the log")
        .into_iter()
        .map(|r| r.kind)
        .collect();
    assert_eq!(all, ["project_put", "project_minted"]);
    let minted: Vec<String> = b
        .membership_log(Some(&["project_minted"]), None)
        .expect("the log")
        .into_iter()
        .map(|r| r.kind)
        .collect();
    assert_eq!(minted, ["project_minted"]);
}

/// A table of two rows by id, `A` holding `first` in its JSON column and
/// `B` a value on overflow pages, the first of which points past the
/// file: SQLite fails the step that reaches `B`.
fn corrupt_table(
    dir: &Path,
    name: &str,
    ddl: &str,
    insert: &str,
    first: &str,
    second: &str,
) -> Connection {
    let file = dir.join(format!("{name}.sqlite"));
    let conn = Connection::open(&file).expect("open");
    conn.execute_batch(ddl).expect("schema");
    for (id, value) in [("A", first), ("B", second)] {
        conn.execute(insert, [id, value]).expect("row");
    }
    drop(conn);
    spoiled(&file)
}

/// A's JSON column and the class it raises alone: text that is not JSON,
/// and an int past the 4,300 digits `int()` reads.
fn firsts() -> [(&'static str, String, &'static str); 2] {
    [
        ("json", "not json".to_owned(), "JSONDecodeError"),
        ("digits", format!("[{}]", "1".repeat(4_301)), "ValueError"),
    ]
}

#[test]
fn declared_scopes_step_to_the_next_row_before_they_parse_one() {
    // Read under 3.13.13 through `store_index.declared_scopes` over the
    // same files: the cursor steps to B (DatabaseError) before A's
    // `scopes_json` is parsed; A alone names no scope.
    let dir = scratch("model-scopes-corrupt");
    for (label, first, _) in firsts() {
        let conn = corrupt_table(
            &dir.0,
            &format!("scopes-{label}"),
            "PRAGMA page_size = 4096; CREATE TABLE memories(rowid INTEGER PRIMARY KEY, \
             id TEXT NOT NULL UNIQUE, scopes_json TEXT); CREATE TABLE episodes(id TEXT \
             PRIMARY KEY, scopes_json TEXT NOT NULL DEFAULT '[]');",
            "INSERT INTO memories(id, scopes_json) VALUES (?, ?)",
            &first,
            &format!(r#"["{}"]"#, "Q".repeat(20_000)),
        );
        for asked in [["A", "B"].as_slice(), &["B"], &["B", "A"]] {
            let e = m::declared_scopes(&conn, &ids(asked)).expect_err("a corrupt page");
            assert!(corrupt(&e), "{label} {asked:?}: {e:?}");
        }
        let alone = m::declared_scopes(&conn, &ids(&["A"])).expect("A alone");
        assert!(alone.is_empty(), "{label}");
    }
}

fn machines(
    conn: &Connection,
    where_: Option<&[(PyStr, PyValue)]>,
    column_in: Option<&[PyValue]>,
    order_by: &[&str],
) -> Result<Vec<PyValue>, WriteError> {
    let id = cps("id");
    let column_in = column_in.map(|values| (id.as_slice(), values));
    m::membership_rows(conn, "machines", where_, column_in, &ids(order_by))
}

#[test]
fn membership_rows_step_to_the_next_row_before_they_parse_one() {
    // Read under 3.13.13 through `store_membership.membership_rows` over
    // the same files: the key's index is scanned row by row, so the
    // cursor steps to B (DatabaseError) before A's `facts_json` is parsed,
    // in either order and under `where` or `column_in`; A alone raises its
    // own error.
    let dir = scratch("model-rows-corrupt");
    for (label, first, own) in firsts() {
        let conn = corrupt_table(
            &dir.0,
            &format!("machines-{label}"),
            "PRAGMA page_size = 4096; CREATE TABLE machines (id TEXT PRIMARY KEY, \
             facts_json TEXT NOT NULL DEFAULT '{}', predecessor TEXT, minted TEXT NOT NULL);",
            "INSERT INTO machines(id, facts_json, minted) VALUES (?, ?, 'm')",
            &first,
            &format!(r#"{{"q": "{}"}}"#, "Q".repeat(20_000)),
        );
        let minted = [(cps("minted"), PyValue::str("m"))];
        let both = [PyValue::str("A"), PyValue::str("B")];
        for got in [
            machines(&conn, None, None, &[]),
            machines(&conn, None, None, &["-id"]),
            machines(&conn, Some(&minted), None, &[]),
            machines(&conn, None, Some(&both), &[]),
        ] {
            let e = got.expect_err("a corrupt page");
            assert!(corrupt(&e), "{label}: {e:?}");
        }
        let only_a = [(cps("id"), PyValue::str("A"))];
        let e = machines(&conn, Some(&only_a), None, &[]).expect_err("A's own error");
        assert_eq!(class(&Error::Store(e)), own, "{label}");
    }
}
