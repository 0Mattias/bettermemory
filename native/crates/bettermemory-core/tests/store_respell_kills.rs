//! `store::respell` and `store::digest_mark` held to what a plausible
//! wrong port gets wrong: the native build's tokenizer fingerprint written
//! in place of the reference's, every row rewritten where only the changed
//! ones are, the FTS5 index left as it was, meta's copy left stale, the
//! drift refused on an open that can draw on the log's clock or let
//! through on one that cannot, a failed re-spelling failing the open, a
//! failure or a drift said twice in a process, the re-spelling run after
//! the digest or before the held-back read, an overflow of the digest's
//! seq swallowed as None, and `" ".join`'s answers over JSON that is not a
//! list.

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};

use bettermemory_core::lexicon::{native_tokenizer_fingerprint, python_tokenizer_fingerprint};
use bettermemory_core::store::create::Fixed;
use bettermemory_core::store::digest_mark::DigestMarkError;
use bettermemory_core::store::open::{
    open_for_writing, open_for_writing_mut, open_for_writing_mut_with, Boundary, DigestOutcome,
    NotPorted, OpenError, WritableStore,
};
use bettermemory_core::store::respell::{
    self, cannot_write, drift_named, joined_scopes, rebuild_index, tell_drift, IndexRebuild,
    Respell,
};
use bettermemory_core::store::SqlValue;
use bettermemory_core::unicode::cps;
use common::opened;
use common::stores::{scratch, Scratch};
use common::written::{clock, instant};
use rusqlite::Connection;
use serde_json::{json, Value};

const STALE: &str = "5555555555555555555555555555555555555555555555555555555555555555";

fn provider() -> Fixed {
    clock(&[instant("2001-02-03T04:05:06.123456Z")])
}

fn header() -> Value {
    common::jsonl("store_respell.jsonl").remove(0)
}

/// `base` bound to its file, its index named as spelled by [`STALE`] (the
/// fixture's signed `index_rebuilt` row, the head and meta), then `sql`.
fn drifted(name: &str, base: &str, sql: &str) -> (Scratch, PathBuf) {
    let header = header();
    let dir = scratch(name);
    let c = dir.0.join("c");
    opened::made(base, &c);
    let mut recipe = vec![json!({"bind": "memory.sqlite"})];
    recipe.extend(header["planted"][base].as_array().expect("planted").clone());
    if !sql.is_empty() {
        recipe.push(json!({"sql": sql}));
    }
    opened::setup(&recipe, &c, header["store_id"].as_str().expect("id"));
    assert_eq!(meta(&c), STALE);
    (dir, c)
}

fn open(c: &Path) -> WritableStore {
    open_for_writing_mut(&c.join("memory.sqlite"), &c.join("keys"), &mut provider())
        .expect("opened")
}

fn conn(c: &Path) -> Connection {
    Connection::open(c.join("memory.sqlite")).expect("open")
}

fn meta(c: &Path) -> String {
    conn(c)
        .query_row(
            "SELECT value FROM meta WHERE key = 'tokenizer_fingerprint'",
            [],
            |r| r.get(0),
        )
        .expect("meta")
}

fn kinds(c: &Path) -> Vec<String> {
    conn(c)
        .prepare("SELECT kind FROM log ORDER BY seq")
        .expect("prepare")
        .query_map([], |r| r.get(0))
        .expect("kinds")
        .collect::<Result<_, _>>()
        .expect("kinds")
}

fn matched(c: &Path, token: &str) -> Vec<i64> {
    conn(c)
        .prepare("SELECT rowid FROM memories_fts WHERE memories_fts MATCH ? ORDER BY rowid")
        .expect("prepare")
        .query_map([format!("\"{token}\"")], |r| r.get(0))
        .expect("match")
        .collect::<Result<_, _>>()
        .expect("match")
}

fn body_fts(c: &Path, rowid: i64) -> String {
    conn(c)
        .query_row(
            "SELECT body_fts FROM memories WHERE rowid = ?",
            [rowid],
            |r| r.get(0),
        )
        .expect("row")
}

#[test]
fn the_reference_fingerprint_is_written_and_meta_set() {
    assert_ne!(
        python_tokenizer_fingerprint(),
        native_tokenizer_fingerprint()
    );
    let (_dir, c) = drifted("kill-fp", "intact", "");
    let store = open(&c);
    let Respell::Rebuilt(r) = store.respell() else {
        panic!("{:?}", store.respell())
    };
    assert_eq!(r.new_fingerprint, python_tokenizer_fingerprint());
    assert_eq!(r.old_fingerprint.as_deref(), Some(cps(STALE).as_slice()));
    store.close().expect("close");
    assert_eq!(meta(&c), python_tokenizer_fingerprint());
    let payload: String = conn(&c)
        .query_row(
            "SELECT payload FROM log WHERE kind = 'index_rebuilt' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("the row");
    assert!(
        payload.contains(&python_tokenizer_fingerprint()),
        "{payload}"
    );
    assert!(
        !payload.contains(&native_tokenizer_fingerprint()),
        "{payload}"
    );
}

#[test]
fn only_the_rows_whose_text_changes_count_as_re_spelled() {
    let (_clean, k) = drifted("kill-rows-clean", "intact", "");
    let clean = open(&k);
    assert!(matches!(clean.respell(), Respell::Rebuilt(r) if r.respelled == 0));
    clean.close().expect("close");
    let (_dir, c) = drifted(
        "kill-rows",
        "intact",
        "UPDATE memories SET body_fts = 'old' WHERE rowid = 2;",
    );
    let store = open(&c);
    let Respell::Rebuilt(r) = store.respell() else {
        panic!("{:?}", store.respell())
    };
    assert_eq!((r.memories, r.respelled), (2, 1));
    store.close().expect("close");
    assert_eq!(body_fts(&c, 2), body_fts(&k, 2));
}

#[test]
fn the_fts_index_is_rebuilt_from_the_columns() {
    // A row's entries taken out of the index, its columns left as they
    // are: only `'rebuild'` puts them back.
    let (_dir, c) = drifted(
        "kill-fts",
        "intact",
        "INSERT INTO memories_fts(memories_fts, rowid, body_fts, scopes_fts) \
         SELECT 'delete', rowid, body_fts, scopes_fts FROM memories WHERE rowid = 2;",
    );
    let body = body_fts(&c, 2);
    let token = body
        .split_whitespace()
        .find(|t| t.len() > 2 && t.chars().all(|ch| ch.is_ascii_alphanumeric()))
        .expect("a plain token")
        .to_owned();
    assert!(!matched(&c, &token).contains(&2));
    let store = open(&c);
    assert!(matches!(store.respell(), Respell::Rebuilt(r) if r.respelled == 0));
    store.close().expect("close");
    assert_eq!(body_fts(&c, 2), body);
    assert!(matched(&c, &token).contains(&2));
}

#[test]
fn the_drift_is_refused_only_where_the_open_cannot_draw() {
    let (_dir, c) = drifted("kill-shared", "intact", "");
    let before = kinds(&c);
    let shared = open_for_writing(
        &c.join("memory.sqlite"),
        &c.join("keys"),
        &opened::engine_provider(),
    );
    assert!(
        matches!(
            shared,
            Err(OpenError::NotPorted(NotPorted::TokenizerDrift { .. }))
        ),
        "{:?}",
        shared.map(|_| ())
    );
    assert_eq!(kinds(&c), before);
    let store = open(&c);
    assert!(matches!(store.respell(), Respell::Rebuilt(_)));
    store.close().expect("close");
    assert_eq!(kinds(&c).last().map(String::as_str), Some("index_rebuilt"));
}

#[test]
fn a_failed_re_spelling_does_not_fail_the_open_and_is_said_once() {
    let (_dir, c) = drifted(
        "kill-failed",
        "intact",
        "UPDATE memories SET scopes_json = '5' WHERE rowid = 2;",
    );
    let before = kinds(&c);
    let first = open(&c);
    match first.respell() {
        Respell::Failed {
            error,
            told: Some(told),
        } => {
            assert_eq!(error.class(), "TypeError");
            assert_eq!(told.format, respell::RESPELL_FAILED);
        }
        other => panic!("{other:?}"),
    }
    let second = open(&c);
    assert!(
        matches!(second.respell(), Respell::Failed { told: None, .. }),
        "{:?}",
        second.respell()
    );
    first.close().expect("close");
    second.close().expect("close");
    assert_eq!(kinds(&c), before);
    assert_eq!(meta(&c), STALE);
}

#[test]
fn the_re_spelling_comes_before_the_digest() {
    // The digest dropped: the open builds it, and at its first boundary
    // the `index_rebuilt` row is already committed.
    let (_dir, c) = drifted("kill-order", "intact", "DELETE FROM digest_state;");
    let mut seen = None;
    let store = open_for_writing_mut_with(
        &c.join("memory.sqlite"),
        &c.join("keys"),
        &mut provider(),
        &mut |b| {
            if b == Boundary::BuildBegun && seen.is_none() {
                seen = Some(kinds(&c).contains(&"index_rebuilt".to_owned()));
            }
        },
    )
    .expect("opened");
    assert_eq!(seen, Some(true));
    store.close().expect("close");
}

#[test]
fn a_held_back_read_fails_the_open_before_any_re_spelling() {
    // The tokenizer's read raises after the upkeep (`plan.later`): the open
    // fails with it, where a re-spelling run first would have failed
    // inside and let the open through.
    let deep = 100_000;
    let (_dir, c) = drifted(
        "kill-later",
        "intact",
        &format!(
            "UPDATE log SET payload = '{{\"new_fingerprint\": {}{}}}' WHERE seq = 9;",
            "[".repeat(deep),
            "]".repeat(deep)
        ),
    );
    let before = kinds(&c);
    let got = open_for_writing_mut(&c.join("memory.sqlite"), &c.join("keys"), &mut provider());
    match got {
        Err(e) => assert_eq!(e.class(), "RecursionError"),
        Ok(store) => panic!("opened: {:?}", store.respell()),
    }
    assert_eq!(kinds(&c), before);
    assert_eq!(meta(&c), STALE);
}

#[test]
fn an_overflowing_digest_seq_is_not_swallowed() {
    let (_dir, c) = drifted("kill-overflow", "intact", "");
    let store = open(&c);
    conn(&c)
        .execute_batch("UPDATE digest_state SET value = '9223372036854775808' WHERE key = 'seq';")
        .expect("sql");
    assert_eq!(store.digest_mark(true), Err(DigestMarkError::Overflow));
    assert_eq!(store.digest_mark(false), Err(DigestMarkError::Overflow));
    assert_eq!(store.digest_sync(), Err(DigestMarkError::Overflow));
    assert!(store.digest_warnings().is_empty());
    store.close().expect("close");
}

#[test]
fn a_dropped_digest_is_built_only_when_asked() {
    let (_dir, c) = drifted("kill-build", "intact", "");
    let store = open(&c);
    let mark = store.digest_mark(false).expect("mark").expect("current");
    conn(&c)
        .execute_batch("DELETE FROM digest_state;")
        .expect("sql");
    assert_eq!(store.digest_mark(false), Ok(None));
    assert_eq!(store.digest_mark(true), Ok(Some(mark.clone())));
    assert_eq!(store.digest_mark(false), Ok(Some(mark)));
    assert!(store.digest_sync().expect("sync"));
    assert!(store.may_write().expect("may_write"));
    store
        .connection()
        .execute_batch("PRAGMA query_only = ON")
        .expect("pragma");
    assert!(!store.may_write().expect("may_write"));
    store.close().expect("close");
}

#[test]
fn a_rebuild_for_the_tokenizer_leaves_a_current_store_and_a_repair_does_not() {
    let (_dir, c) = drifted("kill-repair", "intact", "");
    let mut store = open(&c);
    let rows = kinds(&c).len();
    let mut p = provider();
    assert!(
        rebuild_index(&mut store, &mut p, respell::REBUILT_FOR_TOKENIZER)
            .expect("rebuild")
            .is_none()
    );
    assert_eq!(kinds(&c).len(), rows);
    let r = rebuild_index(&mut store, &mut p, respell::REBUILT_FOR_REPAIR)
        .expect("rebuild")
        .expect("re-spelled");
    assert_eq!(r.reason, "repair");
    assert_eq!(
        r.old_fingerprint.as_deref(),
        Some(cps(&python_tokenizer_fingerprint()).as_slice())
    );
    assert_eq!(kinds(&c).len(), rows + 1);
    store.close().expect("close");
}

#[test]
fn a_drift_is_told_once_per_subject_or_path() {
    let live = cps("live-fingerprint-abcdef");
    let path = cps("/kills/told/memory.sqlite");
    let first = tell_drift(&path, None, &live, respell::NOT_THE_OWNER).expect("told");
    assert_eq!(first.format, respell::TOKENIZER_DRIFT);
    assert_eq!(first.args[1], cps("none"));
    assert_eq!(first.args[2], cps("live-fingerprint"));
    assert!(tell_drift(&path, None, &live, respell::QUERY_ONLY).is_none());
    // Another stored tokenizer is another drift.
    assert!(tell_drift(&path, Some(&cps("x")), &live, respell::QUERY_ONLY).is_some());
    {
        let _named = drift_named(&cps("a bundle"));
        let named = tell_drift(&path, None, &live, "ignored").expect("told");
        assert_eq!(named.format, respell::TOKENIZER_DRIFT_NAMED);
        assert_eq!(
            named.args,
            [cps("a bundle"), cps("none"), cps("live-fingerprint")]
        );
        {
            let _inner = drift_named(&cps("another"));
            assert!(tell_drift(&path, None, &live, "").is_some());
        }
        assert!(tell_drift(&path, None, &live, "").is_none());
        // Another thread starts from no subject.
        std::thread::scope(|s| {
            s.spawn(|| {
                let other = cps("/kills/told/other.sqlite");
                let told = tell_drift(&other, None, &live, "x").expect("told");
                assert_eq!(told.format, respell::TOKENIZER_DRIFT);
            });
        });
    }
    let again = cps("/kills/told/again.sqlite");
    assert_eq!(
        tell_drift(&again, None, &live, "x").map(|t| t.format),
        Some(respell::TOKENIZER_DRIFT)
    );
}

#[test]
fn cannot_write_answers_in_the_references_order() {
    let conn = Connection::open_in_memory().expect("open");
    conn.execute_batch("PRAGMA query_only = ON")
        .expect("pragma");
    assert_eq!(
        cannot_write(&conn, true, false).expect("read"),
        Some(respell::READ_ONLY)
    );
    assert_eq!(
        cannot_write(&conn, false, false).expect("read"),
        Some(respell::WITHOUT_KEY)
    );
    assert_eq!(
        cannot_write(&conn, false, true).expect("read"),
        Some(respell::QUERY_ONLY)
    );
    conn.execute_batch("PRAGMA query_only = OFF")
        .expect("pragma");
    assert_eq!(cannot_write(&conn, false, true).expect("read"), None);
}

#[test]
fn scopes_join_as_python_joins_them() {
    let t = |s: &str| SqlValue::Text(s.to_owned());
    let ok = |s: &str| String::from_utf32_lossy(&joined_scopes(&t(s)).expect(s));
    assert_eq!(ok("[\"a\", \"b-c\"]"), "a b-c");
    assert_eq!(ok("[]"), "");
    assert_eq!(ok("{\"z\": 1, \"a\": 2, \"z\": 3}"), "z a");
    assert_eq!(ok("\"ab\""), "a b");
    assert_eq!(
        String::from_utf32_lossy(&joined_scopes(&SqlValue::Null).expect("null")),
        ""
    );
    let class = |v: SqlValue| joined_scopes(&v).expect_err("raises").class();
    assert_eq!(class(t("5")), "TypeError");
    assert_eq!(class(t("null")), "TypeError");
    assert_eq!(class(t("[\"a\", null]")), "TypeError");
    assert_eq!(class(t("[[\"a\"]]")), "TypeError");
    assert_eq!(class(t("nope")), "JSONDecodeError");
    assert_eq!(class(SqlValue::Integer(5)), "TypeError");
    // `" ".join`'s text names the item by its index from 0.
    let said = |s: &str| joined_scopes(&t(s)).expect_err("raises").to_string();
    assert_eq!(
        said("[\"a\", null]"),
        "sequence item 1: expected str instance, NoneType found"
    );
    assert_eq!(
        said("[[\"a\"]]"),
        "sequence item 0: expected str instance, list found"
    );
    assert_eq!(said("5"), "can only join an iterable");
}

#[test]
fn a_row_that_does_not_decode_names_its_column() {
    let (_dir, c) = drifted("kill-decode", "intact", "");
    let mut store = open(&c);
    assert!(matches!(store.respell(), Respell::Rebuilt(_)));
    conn(&c)
        .execute_batch("UPDATE memories SET body = CAST(X'ff61' AS TEXT) WHERE rowid = 2;")
        .expect("sql");
    let rows = kinds(&c).len();
    let e = rebuild_index(&mut store, &mut provider(), respell::REBUILT_FOR_REPAIR)
        .expect_err("refused");
    assert_eq!(e.class(), "OperationalError");
    assert_eq!(e.to_string(), "memories.body: Could not decode to UTF-8");
    assert_eq!(kinds(&c).len(), rows);
    store.close().expect("close");
}

#[test]
fn a_later_writer_committed_during_the_re_spelling_leaves_the_digest_unasked() {
    // The digest dropped, and another process commits a later minimum
    // writer once the upkeep is settled: the re-spelling's writer check
    // fails and holds the connection to reading, so `keeps_digest`'s
    // `_may_write` answers False and the digest is not asked (no warning).
    let (_dir, c) = drifted("kill-may-write", "intact", "DELETE FROM digest_state;");
    let store = open_for_writing_mut_with(
        &c.join("memory.sqlite"),
        &c.join("keys"),
        &mut provider(),
        &mut |b| {
            if b == Boundary::RestoreSettled {
                conn(&c)
                    .execute_batch(
                        "INSERT OR REPLACE INTO meta(key, value) \
                         VALUES ('min_writer_revision', '99');",
                    )
                    .expect("sql");
            }
        },
    )
    .expect("opened");
    assert!(
        matches!(store.respell(), Respell::Failed { told: Some(_), .. }),
        "{:?}",
        store.respell()
    );
    assert_eq!(store.digest(), &DigestOutcome::Untouched);
    assert_eq!(store.digest_reason(), None);
    assert!(!store.may_write().expect("may_write"));
    store.close().expect("close");
}

#[test]
fn the_info_line_and_an_empty_fingerprint_are_spelled_as_the_reference() {
    let mut rebuilt = IndexRebuild {
        reason: "tokenizer".to_owned(),
        old_fingerprint: Some(Vec::new()),
        new_fingerprint: python_tokenizer_fingerprint(),
        memories: 12,
        respelled: 3,
        seq: 10,
        seconds: 1.234_56,
    };
    let lead: String = python_tokenizer_fingerprint().chars().take(16).collect();
    assert_eq!(
        rebuilt.message(&cps("/s/memory.sqlite")),
        format!(
            "store /s/memory.sqlite: search index re-spelled (tokenizer): tokenizer none to \
             {lead}, 3 of 12 memories re-spelled in 1.235 s"
        )
    );
    rebuilt.old_fingerprint = Some(cps(STALE));
    rebuilt.seconds = f64::NAN;
    let line = rebuilt.message(&cps("/s"));
    assert!(line.contains(": tokenizer 5555555555555555 to "), "{line}");
    assert!(line.ends_with(" re-spelled in nan s"), "{line}");
    rebuilt.seconds = f64::INFINITY;
    assert!(rebuilt.message(&cps("/s")).ends_with("in inf s"));
    // `(stored or "none")[:16]`: an empty stored fingerprint is "none"
    // (a path and a subject no other test of this binary tells).
    let told = tell_drift(&cps("/kill-empty"), Some(&[]), &cps("live"), "why").expect("told");
    assert_eq!(told.args[1], cps("none"));
    let named = drift_named(&cps("the kill's empty subject"));
    let told = tell_drift(&cps("/kill-empty"), Some(&[]), &cps("live"), "why").expect("told");
    assert_eq!(told.args[1], cps("none"));
    drop(named);
}

trait Utf32 {
    fn from_utf32_lossy(points: &[u32]) -> String;
}

impl Utf32 for String {
    fn from_utf32_lossy(points: &[u32]) -> String {
        points
            .iter()
            .map(|&c| char::from_u32(c).unwrap_or('\u{fffd}'))
            .collect()
    }
}
