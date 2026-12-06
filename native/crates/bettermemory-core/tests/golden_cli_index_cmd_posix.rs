//! Every case of `cli_index_cmd_posix.jsonl`: `bettermemory index
//! rebuild` through the product's `main` over a store rebuilt from
//! `store_bases.json`'s `intact` with the case's recipe, opened as the
//! case opens it (the owner's writing open; with the re-spelling at the
//! open left busy; held to reading; busy for the command; its writer
//! revision edited by another connection after the open; read-only or
//! without its key as the stand-in the reference's `Store` is there),
//! the log's and the monotonic clocks handing out the reference's
//! readings. The status, both streams (the store's path, this build's
//! tokenizer and an exception's text in a refusal spelled as the
//! generator spells them) and the log's last seq after.
//!
//! POSIX only, as the fixture is; `cli_index_cmd_not_posix.rs` records
//! the gap.

#![cfg(unix)]

mod common;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::rc::Rc;

use bettermemory_core::cli::index_cmd::{class_of, IndexStore, Owner};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsutil::fsdecode;
use bettermemory_core::lexicon::python_tokenizer_fingerprint;
use bettermemory_core::log::Key;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::open::{open_for_writing_mut_with, Boundary, WritableStore};
use bettermemory_core::store::respell::{self, IndexRebuild, RespellError};
use bettermemory_core::unicode::to_string;
use common::cli_index_cmd::{argv, run};
use common::jsonl;
use common::opened::{self, ENGINE};
use common::parity::Ledger;
use common::stores::scratch;
use common::written::instant;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};

/// The reference's clocks as the case read them, handed out in order.
struct Clocks {
    log: VecDeque<DateTime>,
    mono: VecDeque<f64>,
}

impl Clocks {
    fn of(row: &Value, log: &str, mono: bool) -> Clocks {
        Clocks {
            log: row[log]
                .as_array()
                .expect(log)
                .iter()
                .map(|t| instant(t.as_str().expect("a stamp")))
                .collect(),
            mono: if mono {
                row["monotonic"]
                    .as_array()
                    .expect("monotonic")
                    .iter()
                    .map(|v| v.as_f64().expect("a reading"))
                    .collect()
            } else {
                VecDeque::new()
            },
        }
    }
}

impl Provider for Clocks {
    fn store_id(&mut self) -> io::Result<String> {
        Err(io::Error::other("no store id is drawn"))
    }
    fn key(&mut self) -> io::Result<Key> {
        Err(io::Error::other("no key is drawn"))
    }
    fn membership_store_id(&mut self) -> io::Result<String> {
        Err(io::Error::other("no membership id is drawn"))
    }
    fn now(&mut self) -> io::Result<DateTime> {
        self.log
            .pop_front()
            .ok_or_else(|| io::Error::other("the log's clock read more often than fixed"))
    }
    fn wall_now(&mut self) -> io::Result<DateTime> {
        Err(io::Error::other("the wall clock is not read"))
    }
    fn engine_version(&self) -> String {
        ENGINE.to_owned()
    }
    fn monotonic(&mut self) -> io::Result<f64> {
        // The open's own re-spelling reads a clock the fixture does not
        // fix; the command's readings are the reference's.
        Ok(self.mono.pop_front().unwrap_or(0.0))
    }
}

/// The owner's writing store, its re-spelling failure kept for the
/// reduction of its text to its class.
struct Recorded {
    store: WritableStore,
    failed: Rc<RefCell<Option<(String, String)>>>,
}

impl IndexStore for Recorded {
    fn path(&self) -> PyStr {
        IndexStore::path(&self.store)
    }
    fn cannot_write(&self) -> Result<Option<&'static str>, rusqlite::Error> {
        IndexStore::cannot_write(&self.store)
    }
    fn rebuild(
        &mut self,
        provider: &mut dyn Provider,
        reason: &str,
    ) -> Result<Option<IndexRebuild>, RespellError> {
        let got = IndexStore::rebuild(&mut self.store, provider, reason);
        if let Err(e) = &got {
            *self.failed.borrow_mut() = Some((e.to_string(), class_of(e)));
        }
        got
    }
    fn close(self: Box<Self>) -> Result<(), rusqlite::Error> {
        IndexStore::close(Box::new(self.store))
    }
}

/// A store the reference opened read-only, or without its key: the
/// reference's `cannot_write` reads its two flags first.
struct Flagged {
    conn: Connection,
    path: PyStr,
    read_only: bool,
    has_key: bool,
}

impl IndexStore for Flagged {
    fn path(&self) -> PyStr {
        self.path.clone()
    }
    fn cannot_write(&self) -> Result<Option<&'static str>, rusqlite::Error> {
        respell::cannot_write(&self.conn, self.read_only, self.has_key)
    }
    fn rebuild(
        &mut self,
        _: &mut dyn Provider,
        _: &str,
    ) -> Result<Option<IndexRebuild>, RespellError> {
        panic!("a store that cannot be written is not rebuilt")
    }
    fn close(self: Box<Self>) -> Result<(), rusqlite::Error> {
        self.conn.close().map_err(|(_, e)| e)
    }
}

fn hold(c: &Path) -> Connection {
    let holder = Connection::open(c.join("memory.sqlite")).expect("open");
    holder.execute_batch("BEGIN IMMEDIATE").expect("the lock");
    holder
}

fn max_seq(c: &Path) -> i64 {
    Connection::open(c.join("memory.sqlite"))
        .expect("open")
        .query_row("SELECT COALESCE(MAX(seq), 0) FROM log", [], |r| r.get(0))
        .expect("seq")
}

fn scrubbed(text: &str, path: &str, failed: Option<&(String, String)>) -> String {
    let live = python_tokenizer_fingerprint();
    let lead: String = live.chars().take(16).collect();
    // The exception's text first, as the generator reduces it before it
    // scrubs: the text may hold the store's path.
    let mut text = text.to_owned();
    if let Some((said, class)) = failed {
        text = text.replace(
            &format!("({said}); nothing changed"),
            &format!("(<exc:{class}>); nothing changed"),
        );
    }
    text.replace(path, "<store>")
        .replace(&live, "<live>")
        .replace(&lead, "<live16>")
}

fn check(row: &Value, store_id: &str) {
    let dir = scratch("index_cmd");
    let c = dir.0.join("c");
    opened::made("intact", &c);
    opened::setup(row["recipe"].as_array().expect("recipe"), &c, store_id);
    let db = c.join("memory.sqlite");
    let keys = c.join("keys");
    let how = row.get("open").and_then(Value::as_str);
    let failed = Rc::new(RefCell::new(None));
    let mut held = Vec::new();
    let owner: Box<dyn IndexStore> = match how {
        Some(kind @ ("read_only" | "without_key")) => Box::new(Flagged {
            conn: Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .expect("a reader"),
            path: fsdecode(db.as_os_str()),
            read_only: kind == "read_only",
            has_key: kind != "without_key",
        }),
        _ => {
            let mut clocks = Clocks::of(row, "open_clock", false);
            let drift_left = how == Some("drift_left");
            let mut holder = None;
            let store = open_for_writing_mut_with(&db, &keys, &mut clocks, &mut |b| {
                if drift_left && b == Boundary::RestoreSettled {
                    holder = Some(hold(&c));
                }
            })
            .expect("the owner's open");
            drop(holder);
            assert!(clocks.log.is_empty(), "the open's clock read less");
            if how == Some("query_only") {
                store
                    .connection()
                    .execute_batch("PRAGMA query_only = ON")
                    .expect("query_only");
            }
            if how == Some("version_edited") {
                // Another connection writes an invalid writer revision
                // after the open: the writer check inside the rebuild's
                // transaction raises StoreVersionError.
                Connection::open(&db)
                    .expect("an editor")
                    .execute_batch(
                        "INSERT OR REPLACE INTO meta(key, value) \
                         VALUES ('min_writer_revision', 'x')",
                    )
                    .expect("the edit");
            }
            if how == Some("busy") {
                store
                    .connection()
                    .execute_batch("PRAGMA busy_timeout = 0")
                    .expect("busy_timeout");
                held.push(hold(&c));
            }
            Box::new(Recorded {
                store,
                failed: failed.clone(),
            })
        }
    };
    let path = to_string(&owner.path()).expect("a UTF-8 path");
    let clocks = Clocks::of(row, "log_clock", true);
    let mut slot = Some(Owner {
        store: owner,
        provider: Box::new(clocks),
    });
    let got = run(&argv(row), || Ok(slot.take().expect("one open")));
    drop(held);
    let failed = failed.borrow().clone();
    let text = |k: &str| scrubbed(got[k].as_str().expect(k), &path, failed.as_ref());
    let got = json!({
        "code": got["code"],
        "out": text("out"),
        "err": text("err"),
        "seq_after": max_seq(&c),
    });
    let want = json!({
        "code": row["code"],
        "out": row["out"],
        "err": row["err"],
        "seq_after": row["seq_after"],
    });
    assert_eq!(got, want, "{}", row["case"]);
}

#[test]
fn index_rebuild_over_real_stores_every_case() {
    let name = "cli_index_cmd_posix.jsonl";
    let rows = jsonl(name);
    let header = &rows[0];
    let store_id = header["store_id"].as_str().expect("store id");
    let mut ledger = Ledger::new("index_rebuild_over_real_stores_every_case", name);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{name}:{} {}", i + 1, row["case"]), || {
            if i == 0 {
                assert_eq!(row["fixture"], "cli_index_cmd_posix");
                return;
            }
            // `gen_cli_index_cmd._store_row` empties the told set first.
            respell::clear_drift_told();
            check(row, store_id);
        });
    }
    assert_eq!(header["cases"].as_u64(), Some(rows.len() as u64 - 1));
    ledger.finish(rows.len());
}
