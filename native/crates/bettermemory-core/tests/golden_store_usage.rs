//! Old usage emptied by the owner's writing open, held to
//! `store_usage.jsonl` (`gen_store_usage`): the rows it empties, the signed
//! `emptied` row, and what it moves in meta. Every case is opened twice, so
//! the second open finds nothing left to do.
//!
//! POSIX only: the key ring binds a store by its resolved path.

#![cfg(unix)]

mod common;

use std::collections::VecDeque;
use std::io;
use std::path::Path;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::log::erased::ERASED_PAYLOAD;
use bettermemory_core::log::Key;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::open::open_for_writing_mut_with;
use common::opened::{self, ENGINE};
use common::parity::Ledger;
use common::stores::scratch;
use common::written::instant;
use rusqlite::Connection;
use serde_json::{json, Value};

/// The reference's clocks as the case read them, handed out in order.
struct Clocks {
    log: VecDeque<DateTime>,
    wall: VecDeque<DateTime>,
}

impl Clocks {
    fn of(case: &Value) -> Clocks {
        let list = |k: &str| {
            let stamps = case[k].as_array().expect(k).iter();
            stamps
                .map(|t| instant(t.as_str().expect("stamp")))
                .collect()
        };
        Clocks {
            log: list("log_clock"),
            wall: list("wall_clock"),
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
        let next = self.log.pop_front();
        next.ok_or_else(|| io::Error::other("the log's clock read more often than fixed"))
    }
    fn wall_now(&mut self) -> io::Result<DateTime> {
        let next = self.wall.pop_front();
        next.ok_or_else(|| io::Error::other("the wall clock read more often than fixed"))
    }
    fn engine_version(&self) -> String {
        ENGINE.to_owned()
    }
}

/// Every row of the log as `gen_store_usage._rows` lists it.
fn rows(conn: &Connection) -> Vec<Value> {
    conn.prepare("SELECT seq, ts, session, kind, payload, mac FROM log ORDER BY seq")
        .expect("prepare")
        .query_map([], |r| {
            Ok(json!([
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ]))
        })
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("rows")
}

fn meta(conn: &Connection, key: &str) -> Value {
    conn.query_row("SELECT value FROM meta WHERE key = ?", [key], |r| {
        r.get::<_, String>(0)
    })
    .map_or(Value::Null, Value::from)
}

fn run(case: &Value, header: &Value) -> Result<(), String> {
    let name = case["case"].as_str().expect("name");
    let dir = scratch("usage");
    let c = dir.0.join("c");
    let file = c.join("memory.sqlite");
    opened::made("intact", &c);
    let mut recipe = vec![json!({"bind": "memory.sqlite"})];
    recipe.extend(case["recipe"].as_array().expect("recipe").iter().cloned());
    let store_id = header["store_id"].as_str().expect("id");
    opened::setup(&recipe, &c, store_id);
    let read = |file: &Path| Connection::open(file).expect("open");
    let before = rows(&read(&file));
    let mut clocks = Clocks::of(case);
    for _ in 0..2 {
        let store = open_for_writing_mut_with(&file, &c.join("keys"), &mut clocks, &mut |_| {})
            .map_err(|e| format!("{name}: {e}"))?;
        store.close().expect("close");
    }
    let conn = read(&file);
    let after = rows(&conn);
    let emptied: Vec<&Value> = before
        .iter()
        .zip(&after)
        .filter(|(b, a)| b[4] != a[4])
        .map(|(_, a)| {
            assert_eq!(a[4], ERASED_PAYLOAD);
            &a[0]
        })
        .collect();
    let keys = [
        "min_reader_revision",
        "min_writer_revision",
        "usage_emptied",
    ];
    let moved = keys.iter().map(|k| ((*k).to_owned(), meta(&conn, k)));
    let moved: serde_json::Map<String, Value> = moved.filter(|(_, v)| !v.is_null()).collect();
    for (part, got) in [
        ("emptied", json!(emptied)),
        ("added", json!(after[before.len()..])),
        ("meta", Value::Object(moved)),
    ] {
        if got != case[part] {
            return Err(format!("{name}: {part}\nwant {}\ngot  {got}", case[part]));
        }
    }
    if !clocks.log.is_empty() || !clocks.wall.is_empty() {
        return Err(format!(
            "{name}: a clock was read less than the reference's"
        ));
    }
    Ok(())
}

#[test]
fn every_open_empties_what_the_reference_empties() {
    let file = "store_usage.jsonl";
    let mut lines = common::jsonl(file);
    let header = lines.remove(0);
    assert_eq!(header["engine_version"], ENGINE);
    assert!(lines.iter().any(|case| case["added"] != json!([])));
    let failures: Vec<String> = lines.iter().filter_map(|c| run(c, &header).err()).collect();
    Ledger::new("every_open_empties_what_the_reference_empties", file)
        .settle(lines.len(), &failures);
}
