//! A store paired with other devices, and what a test asks of one.

use std::path::PathBuf;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::create;
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use bettermemory_core::store::record_event::{record_event, EventCall, EventTransaction};
use bettermemory_core::store::writers::Put;
use bettermemory_core::sync::device::{load_or_create, DeviceKey};
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::unicode::cps;
use rusqlite::Connection;
use serde_json::{json, Value};

use super::bulk::{self, Replay};
use super::created::{fixed, fixture};
use super::opened;
use super::stores::{scratch, Scratch};
use super::written::{instant, native_verify, payload, refold, ulid};

pub const AT: &str = "2001-02-03T04:00:00.500000+00:00";

pub struct Paired {
    _dir: Scratch,
    pub c: PathBuf,
    pub file: PathBuf,
    pub id: String,
    pub store: WritableStore,
    pub key: DeviceKey,
}

pub fn provider() -> Replay {
    Replay::setup(instant(AT))
}

pub fn m(n: u64) -> String {
    ulid(n, "01M")
}

pub fn unpaired(name: &str) -> Paired {
    let dir = scratch(&format!("paired-kills-{name}"));
    let c = dir.0.join("c");
    create::create(&c, &c.join("keys"), &mut fixed(&fixture())).expect("create");
    let file = c.join("memory.sqlite");
    let store = open_for_writing(&file, &c.join("keys"), &opened::engine_provider()).expect("open");
    let id = store.store_id().to_owned();
    let key = load_or_create(&c.join("keys"), &id).expect("a key");
    Paired {
        _dir: dir,
        c,
        file,
        id,
        store,
        key,
    }
}

pub fn paired(name: &str) -> Paired {
    let mut p = unpaired(name);
    p.pair();
    p
}

impl Paired {
    pub fn list(&self) -> Devices {
        Devices::started(&self.key, "mac").expect("a list")
    }

    pub fn pair(&mut self) {
        let list = self.list();
        self.store
            .keep_devices(&mut provider(), &list, Some("s1"))
            .expect("paired");
    }

    pub fn write(&mut self, n: u64, body: &str) {
        let record = json!({"id": m(n), "body": body, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement",
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        let put = Put {
            session: Some("s1"),
            ..Put::default()
        };
        self.store
            .put_memory(&mut provider(), &bulk::memory(&record), put)
            .expect("put");
    }

    pub fn put(&mut self, kind: &str, row: &Value) {
        self.put_row(kind, &payload(&row.to_string()));
    }

    pub fn put_row(&mut self, kind: &str, row: &PyValue) {
        self.put_row_at(kind, row, AT);
    }

    /// The same at the time `at`.
    pub fn put_at(&mut self, kind: &str, row: &Value, at: &str) {
        self.put_row_at(kind, &payload(&row.to_string()), at);
    }

    fn put_row_at(&mut self, kind: &str, row: &PyValue, at: &str) {
        let PyValue::Dict(row) = row else {
            panic!("a row is a dict")
        };
        self.store
            .put_membership(&mut Replay::setup(instant(at)), &cps(kind), row, Some("s1"))
            .expect("put");
    }

    /// `ids` and the copies of them the store holds, which a forget wants
    /// named.
    pub fn with_copies(&self, ids: &[String]) -> Vec<String> {
        let mut all = ids.to_vec();
        for id in ids {
            let copies = format!(
                "SELECT memory_id FROM versions WHERE split_from_json LIKE '%{id}%' \
                 AND (memory_id IN (SELECT id FROM memories) \
                 OR memory_id IN (SELECT id FROM tombstones))"
            );
            all.extend(self.texts(&copies));
        }
        let mut seen = std::collections::BTreeSet::new();
        all.retain(|id| seen.insert(id.clone()));
        all
    }

    pub fn event(&mut self, kind: &str, fields: &Value) {
        self.event_at(kind, fields, AT);
    }

    pub fn event_at(&mut self, kind: &str, fields: &Value, at: &str) {
        let fields = payload(&fields.to_string());
        let PyValue::Dict(ref fields) = fields else {
            panic!("fields are a dict")
        };
        let call = EventCall {
            kind: &cps(kind),
            session: None,
            best_effort: false,
            attempts: 1,
            deadline: None,
        };
        let mut clocks = Replay::setup(instant(at));
        record_event(
            Ok(EventTransaction::Store(&mut self.store, &mut clocks)),
            &call,
            fields,
            None,
            &mut |_: &[u32]| Vec::new(),
            &mut Vec::new(),
        )
        .expect("recorded");
    }

    pub fn texts(&self, sql: &str) -> Vec<String> {
        let conn = Connection::open(&self.file).expect("open");
        let mut statement = conn.prepare(sql).expect("prepare");
        let rows = statement.query_map([], |r| r.get(0)).expect("query");
        rows.map(|r| r.expect("a text")).collect()
    }

    /// The log verifies, and the tables are what it folds to.
    pub fn sound(&self) {
        assert_eq!(native_verify(&self.c, &self.id).0, "ok");
        assert_eq!(refold(&self.file)["status"], json!("ok"));
    }
}
