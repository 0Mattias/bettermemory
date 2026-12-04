//! `store::respell` at sizes no fixture holds: a store of 100,000
//! memories re-spelled at the owner's writing open, `rebuild_index`'s time
//! growing with the number of memories and with a body's length (a 10 MB
//! body), and scopes nested 100,000 deep, which the re-spelling reports as
//! its failure (`RecursionError`) and the open survives.
//!
//! The rebuild reads and writes an SQLite file, so its claims are timed by
//! the wall clock (`timing::wall`).

#![cfg(unix)]

mod common;
mod timing;

use std::path::{Path, PathBuf};

use bettermemory_core::store::create::Fixed;
use bettermemory_core::store::open::{open_for_writing_mut, WritableStore};
use bettermemory_core::store::respell::{self, rebuild_index, Respell};
use common::opened;
use common::stores::{scratch, Scratch};
use common::written::{clock, instant};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

fn provider() -> Fixed {
    clock(&[instant("2001-02-03T04:05:06.123456Z")])
}

fn header() -> Value {
    common::jsonl("store_respell.jsonl").remove(0)
}

/// The intact base bound to its file, with `extra` copies of its second
/// memory (body `body(i)`, the index columns empty), then, when `drift`,
/// the fixture's older tokenizer planted.
fn store(
    name: &str,
    extra: usize,
    body: &dyn Fn(usize) -> String,
    sql: &str,
    drift: bool,
) -> (Scratch, PathBuf) {
    let header = header();
    let dir = scratch(name);
    let c = dir.0.join("c");
    opened::made("intact", &c);
    {
        let conn = Connection::open(c.join("memory.sqlite")).expect("open");
        conn.execute_batch(
            "BEGIN; CREATE TEMP TABLE copy AS SELECT * FROM memories WHERE rowid = 2;",
        )
        .expect("copy");
        let mut set = conn
            .prepare(
                "UPDATE copy SET rowid = ?1, id = printf('R%025d', ?1), body = ?2, \
                 body_fts = '', scopes_fts = ''",
            )
            .expect("prepare");
        let mut insert = conn
            .prepare("INSERT INTO memories SELECT * FROM copy")
            .expect("prepare");
        for i in 0..extra {
            let rowid = i64::try_from(i).expect("rowid") + 1000;
            set.execute(params![rowid, body(i)]).expect("set");
            insert.execute([]).expect("insert");
        }
        drop((set, insert));
        conn.execute_batch(&format!("{sql} COMMIT;"))
            .expect("commit");
    }
    let mut recipe = vec![json!({"bind": "memory.sqlite"})];
    if drift {
        recipe.extend(
            header["planted"]["intact"]
                .as_array()
                .expect("planted")
                .clone(),
        );
    }
    opened::setup(&recipe, &c, header["store_id"].as_str().expect("id"));
    (dir, c)
}

fn open(c: &Path) -> WritableStore {
    open_for_writing_mut(&c.join("memory.sqlite"), &c.join("keys"), &mut provider())
        .expect("opened")
}

fn note(i: usize) -> String {
    format!(
        "Note {i} says the staging database runs postgres {}.\n",
        i % 97
    )
}

#[test]
fn a_hundred_thousand_memories_are_re_spelled_at_the_open() {
    let (_dir, c) = store("many", 100_000, &note, "", true);
    let store = open(&c);
    match store.respell() {
        Respell::Rebuilt(r) => {
            assert_eq!(r.memories, 100_002);
            assert_eq!(r.respelled, 100_000);
            assert_eq!(r.reason, respell::REBUILT_FOR_TOKENIZER);
        }
        other => panic!("{other:?}"),
    }
    let found: i64 = store
        .connection()
        .query_row(
            "SELECT count(*) FROM memories_fts WHERE memories_fts MATCH '\"stage\" OR \"staging\"'",
            [],
            |r| r.get(0),
        )
        .expect("match");
    assert!(found >= 100_000, "{found}");
    store.close().expect("close");
}

/// The time `rebuild_index` (repair) takes over a store made by `make`.
fn rebuild_time(make: &dyn Fn() -> (Scratch, PathBuf)) -> std::time::Duration {
    let (_dir, c) = make();
    let mut store = open(&c);
    assert!(matches!(store.respell(), Respell::Settled));
    let mut p = provider();
    let took = timing::wall(|| {
        rebuild_index(&mut store, &mut p, respell::REBUILT_FOR_REPAIR)
            .expect("rebuild")
            .expect("re-spelled")
    });
    store.close().expect("close");
    took
}

#[test]
fn the_rebuild_grows_linearly_with_the_memories() {
    timing::grows_within(
        "rebuild_index over 2,000 and 20,000 memories",
        timing::TENFOLD,
        &mut || rebuild_time(&|| store("grow-s", 2_000, &note, "", false)),
        &mut || rebuild_time(&|| store("grow-l", 20_000, &note, "", false)),
    );
}

fn long_body(bytes: usize) -> String {
    let words = [
        "staging", "postgres", "replaced", "database", "compose", "zürich",
    ];
    let mut out = String::with_capacity(bytes + 16);
    let mut i = 0;
    while out.len() < bytes {
        out.push_str(words[i % words.len()]);
        out.push_str(&format!("{} ", i % 1000));
        i += 1;
    }
    out
}

#[test]
fn the_rebuild_grows_linearly_with_a_body_up_to_ten_megabytes() {
    let one = long_body(1 << 20);
    let ten = long_body(10 << 20);
    timing::grows_within(
        "rebuild_index over a 1 MB and a 10 MB body",
        timing::TENFOLD,
        &mut || rebuild_time(&|| store("body-s", 1, &|_| one.clone(), "", false)),
        &mut || rebuild_time(&|| store("body-l", 1, &|_| ten.clone(), "", false)),
    );
}

#[test]
fn scopes_nested_deep_fail_the_re_spelling_and_not_the_open() {
    let deep = 100_000;
    let sql = format!(
        "UPDATE memories SET scopes_json = '{}{}' WHERE rowid = 2;",
        "[".repeat(deep),
        "]".repeat(deep)
    );
    let (_dir, c) = store("nested", 0, &note, &sql, true);
    let before: i64 = Connection::open(c.join("memory.sqlite"))
        .expect("open")
        .query_row("SELECT max(seq) FROM log", [], |r| r.get(0))
        .expect("seq");
    let store = open(&c);
    match store.respell() {
        Respell::Failed { error, told } => {
            assert_eq!(error.class(), "RecursionError");
            assert!(told.is_some());
        }
        other => panic!("{other:?}"),
    }
    store.close().expect("close");
    let after: i64 = Connection::open(c.join("memory.sqlite"))
        .expect("open")
        .query_row("SELECT max(seq) FROM log", [], |r| r.get(0))
        .expect("seq");
    assert_eq!(after, before);
}
