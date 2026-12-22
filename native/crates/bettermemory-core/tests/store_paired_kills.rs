//! What a forget gets wrong in a paired store, each held by a test of its
//! own: a forget no other device hears of, one made before the pairing left
//! unsigned, a store an older build would still open, a copy a conflict
//! left behind that outlives its memory, and the text of a forgotten copy
//! left where the device that wrote it had it: on the log under the
//! memory's own id, in events, conflicts and salts, or as the memory itself.

mod common;

use std::collections::BTreeSet;
use std::path::PathBuf;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::json::loads;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::standing::body_sha256;
use bettermemory_core::store::create;
use bettermemory_core::store::forget::is_forgotten;
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use bettermemory_core::store::paired::{devices, SYNC_REVISION};
use bettermemory_core::store::record_event::{record_event, EventCall, EventTransaction};
use bettermemory_core::store::writers::{Put, Relink};
use bettermemory_core::sync::device::{key_path, load_or_create, DeviceKey};
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::{merge_id, split_id, Version};
use bettermemory_core::sync::rows::{Forget, Row, Salt};
use bettermemory_core::unicode::cps;
use common::bulk::{self, Replay};
use common::created::{fixed, fixture};
use common::opened;
use common::stores::{scratch, Scratch};
use common::written::{instant, native_verify, payload, refold, ulid};
use rusqlite::Connection;
use serde_json::{json, Value};

const AT: &str = "2001-02-03T04:00:00.500000+00:00";
/// In the text that lost the conflict, and in no other.
const WORD: &str = "quaggazephyr";

struct Paired {
    _dir: Scratch,
    c: PathBuf,
    file: PathBuf,
    id: String,
    store: WritableStore,
    key: DeviceKey,
}

fn provider() -> Replay {
    Replay::setup(instant(AT))
}

fn m(n: u64) -> String {
    ulid(n, "01M")
}

fn unpaired(name: &str) -> Paired {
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

fn paired(name: &str) -> Paired {
    let mut p = unpaired(name);
    p.pair();
    p
}

impl Paired {
    fn list(&self) -> Devices {
        Devices::started(&self.key, "mac").expect("a list")
    }

    fn pair(&mut self) {
        let list = self.list();
        self.store
            .keep_devices(&mut provider(), &list, Some("s1"))
            .expect("paired");
    }

    fn write(&mut self, n: u64, body: &str) {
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

    fn put(&mut self, kind: &str, row: &Value) {
        self.put_row(kind, &payload(&row.to_string()));
    }

    fn put_row(&mut self, kind: &str, row: &PyValue) {
        let PyValue::Dict(row) = row else {
            panic!("a row is a dict")
        };
        self.store
            .put_membership(&mut provider(), &cps(kind), row, Some("s1"))
            .expect("put");
    }

    /// The row of `version` of memory `n`, with a salt that holds [`WORD`]
    /// where `salted`.
    fn version(&mut self, n: u64, version: &str, parents: &[&str], from: &[&str], salted: bool) {
        self.put(
            "version",
            &json!({"memory_id": m(n), "id": version, "parents_json": parents,
                "split_from_json": from, "device": "1".repeat(64), "commitment": "c".repeat(64),
                "salt": salted.then(|| format!("salt of {WORD}")), "signature": "5".repeat(128)}),
        );
    }

    /// Memory 1 stood at a text with the word (version 21) on this device,
    /// a conflict was settled for the other text (version 20), and the word
    /// is kept as memory 21. Events, a conflict and a standing answer quote
    /// or hash what memory 1 said.
    fn settled(&mut self) {
        self.write(1, "the kettle is in the kitchen");
        self.write(2, "the ladder is in the shed");
        self.write(1, &format!("the {WORD} is in the kitchen"));
        self.put(
            "standing",
            &json!({"record_id": m(1), "probability": 0.9, "body_sha256": WORD,
                "source": "asked", "answered_by": "user", "answered": AT}),
        );
        bulk::setup(
            &json!({"edit": "mutate", "items": [["conflict_put", {"conflict": {
                "id": "cf-12", "a_id": m(1), "b_id": m(2), "summary_a": format!("the {WORD}"),
                "summary_b": "the ladder", "similarity": 0.5, "method": "test",
                "detector": "test", "created": AT, "status": "pending"}}]]}),
            &mut self.store,
            instant(AT),
        );
        self.event(
            "search",
            &json!({"returned": [m(1), m(2)], "snippet": format!("the {WORD} is")}),
        );
        self.event(
            "use",
            &json!({"id": m(1), "note": format!("it said {WORD}")}),
        );
        let label = json!({"id": m(1), "door": "memory_write", "tools": ["WebFetch"],
            "owner_lines": [format!("hash of the line with {WORD}")]});
        self.event("outside_input", &label);
        let hash = json!({"id": m(1), "bodies": [self.hash()]});
        self.event("use", &hash);
        self.write(1, "the kettle is in the pantry");
        self.write(21, &format!("the {WORD} is in the kitchen"));
        let (kept, lost, first) = (m(20), m(21), m(10));
        let merged = merge_id(&m(1), &kept, &lost);
        self.version(1, &first, &[], &[], false);
        self.version(1, &kept, &[&first], &[], false);
        self.version(1, &lost, &[&first], &[], true);
        self.version(1, &merged, &[&kept, &lost], &[], false);
        self.version(21, &split_id(&lost), &[], &[&m(1)], true);
    }

    fn event(&mut self, kind: &str, fields: &Value) {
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
        let mut clocks = provider();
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

    fn forget(&mut self, ids: &[String]) -> Vec<String> {
        let (done, _) = self
            .store
            .forget(&mut provider(), ids, Relink::default(), Some("s1"))
            .expect("forget");
        assert!(done.residue.cleared());
        done.ids
    }

    /// A forget made elsewhere, of memories this store may not have.
    fn forget_known(&mut self, ids: &[String]) -> Vec<String> {
        let (done, _) = self
            .store
            .forget_missing_ok(&mut provider(), ids, Relink::default(), None)
            .expect("forget");
        done.ids
    }

    fn texts(&self, sql: &str) -> Vec<String> {
        let conn = Connection::open(&self.file).expect("open");
        let mut statement = conn.prepare(sql).expect("prepare");
        let rows = statement.query_map([], |r| r.get(0)).expect("query");
        rows.map(|r| r.expect("a text")).collect()
    }

    /// The hash of the text with [`WORD`], as an event can hold it.
    fn hash(&self) -> String {
        body_sha256(&cps(&format!("the {WORD} is in the kitchen"))).expect("a hash")
    }

    /// How often [`WORD`], or the hash of its text, stands in the bytes of
    /// the store's files.
    fn words(&self) -> usize {
        let hash = self.hash();
        let files = std::fs::read_dir(&self.c).expect("the store's folder");
        files
            .map(|e| e.expect("an entry").path())
            .filter(|p| p.is_file())
            .map(|p| {
                let bytes = std::fs::read(&p).expect("read");
                [WORD, hash.as_str()]
                    .map(|of| {
                        bytes
                            .windows(of.len())
                            .filter(|w| *w == of.as_bytes())
                            .count()
                    })
                    .iter()
                    .sum::<usize>()
            })
            .sum()
    }

    /// The log verifies, and the tables are what it folds to.
    fn sound(&self) {
        assert_eq!(native_verify(&self.c, &self.id).0, "ok");
        assert_eq!(refold(&self.file)["status"], json!("ok"));
    }

    /// The signed forgets, each read as another device reads it.
    fn signed(&self) -> BTreeSet<String> {
        let list = devices(self.store.connection())
            .expect("read")
            .expect("paired");
        let rows = self.texts(
            "SELECT json_object('body', json_object('at', at, 'device', device, \
             'memory_id', memory_id), 'format', 1, 'signature', signature) FROM forgets",
        );
        rows.iter()
            .map(|row| {
                let row = loads(&cps(row)).expect("json");
                Forget::read(&list, &row)
                    .expect("signed here")
                    .memory_id()
                    .to_owned()
            })
            .collect()
    }
}

fn set(ids: &[u64]) -> BTreeSet<String> {
    ids.iter().map(|n| m(*n)).collect()
}

/// Pairing keeps the list, asks an older build to stay out, and signs what
/// was forgotten before it. A second list signs nothing twice.
#[test]
fn pairing_signs_the_forgets_made_before_it() {
    let mut p = unpaired("before");
    for n in 1..5 {
        p.write(n, "a note");
    }
    p.forget(&[m(1), m(2)]);
    p.forget(&[m(3)]);
    assert!(devices(p.store.connection()).expect("read").is_none());
    let least = "SELECT value FROM meta WHERE key LIKE 'min_%_revision'";
    assert_eq!(p.texts(least), ["7", "7"]);

    p.pair();
    assert_eq!(p.signed(), set(&[1, 2, 3]));
    assert_eq!(p.texts(least), vec![SYNC_REVISION.to_string(); 2]);
    let held = devices(p.store.connection())
        .expect("read")
        .expect("paired");
    assert_eq!(held, p.list());

    let with = held
        .with(&p.key, "hub", DeviceKey::from_seed(&[2; 32]).public())
        .expect("added");
    p.store
        .keep_devices(&mut provider(), &with, None)
        .expect("kept");
    assert_eq!(devices(p.store.connection()).expect("read"), Some(with));
    assert_eq!(
        p.texts("SELECT payload FROM log WHERE kind = 'forget_put'")
            .len(),
        3
    );
    p.sound();
}

/// Each forget is signed in its own transaction, once.
#[test]
fn a_forget_in_a_paired_store_is_signed() {
    let mut p = paired("signed");
    p.write(1, "a note");
    p.write(2, "a note");
    p.forget(&[m(1)]);
    assert_eq!(p.signed(), set(&[1]));
    assert_eq!(p.forget_known(&[m(1), m(2), m(9)]), [m(2), m(9)]);
    assert_eq!(p.signed(), set(&[1, 2, 9]));
    p.sound();
}

/// A device that was reset has a new key, and its next list was started by
/// another device. What was signed under the old list is signed again, or
/// the others would refuse it. What a listed device signed stays as it is.
#[test]
fn pairing_again_signs_what_the_new_list_does_not_know() {
    let mut p = paired("again");
    p.write(1, "a note");
    p.write(2, "a note");
    p.forget(&[m(1), m(2)]);
    let hub = DeviceKey::from_seed(&[2; 32]);
    let at = DateTime::from_isoformat(&cps(AT)).expect("a time");
    let theirs = Forget::signed(&hub, &m(2), &at).expect("signed");
    p.put_row("forget", &theirs.row());

    let keys = p.c.join("keys");
    std::fs::remove_file(key_path(&keys, &p.id)).expect("removed");
    p.key = load_or_create(&keys, &p.id).expect("a new key");
    let list = Devices::started(&hub, "hub").expect("a list");
    let list = list.with(&hub, "mac", p.key.public()).expect("added");
    p.store
        .keep_devices(&mut provider(), &list, None)
        .expect("paired again");

    assert_eq!(p.signed(), set(&[1, 2]));
    assert_eq!(
        p.texts("SELECT device FROM forgets ORDER BY memory_id"),
        [p.key.public().to_hex(), hub.public().to_hex()]
    );
    assert_eq!(
        p.texts("SELECT admin FROM device_list"),
        [hub.public().to_hex()]
    );
    p.sound();
}

/// Without its device key a paired store cannot tell the others, so the
/// forget is refused whole and says what to do.
#[test]
fn a_forget_no_device_would_hear_of_is_refused() {
    let mut p = paired("no-key");
    p.write(1, "a note");
    std::fs::remove_file(key_path(&p.c.join("keys"), &p.id)).expect("removed");
    let rows = p.texts("SELECT mac FROM log");
    let refused = p
        .store
        .forget(&mut provider(), &[m(1)], Relink::default(), None)
        .expect_err("refused");
    assert!(format!("{refused:?}").contains("RuntimeError"));
    assert_eq!(p.texts("SELECT mac FROM log"), rows);
    assert_eq!(p.texts("SELECT id FROM memories"), [m(1)]);
}

/// A list another device signed, or none could have, pairs nothing.
#[test]
fn an_altered_list_is_not_read() {
    let p = paired("altered");
    let conn = Connection::open(&p.file).expect("open");
    conn.execute_batch("UPDATE device_list SET list_json = replace(list_json, 'mac', 'cam')")
        .expect("edit");
    assert!(devices(p.store.connection()).is_err());
}

/// Forgetting a memory takes the copies a conflict left of it, and signs
/// for each.
#[test]
fn a_forgotten_memory_takes_its_copies() {
    let mut p = paired("copies");
    p.settled();
    assert_eq!(p.forget(&[m(1)]), [m(1), m(21)]);
    assert_eq!(p.texts("SELECT id FROM memories"), [m(2)]);
    assert!(p.texts("SELECT id FROM versions").is_empty());
    assert_eq!(p.signed(), set(&[1, 21]));
    assert_eq!(p.words(), 0);
    p.sound();
}

/// Forgetting the copy alone leaves the memory as it stands, and nothing of
/// what it said when it was the copy's text.
#[test]
fn a_forgotten_copy_leaves_no_word_under_its_memory() {
    let mut p = paired("copy");
    p.settled();
    assert!(p.words() > 5);
    assert_eq!(p.forget(&[m(21)]), [m(21)]);
    assert_eq!(p.words(), 0);
    let kept = p.texts("SELECT body FROM memories WHERE id = '01M00000000000000000000001'");
    assert_eq!(kept, ["the kettle is in the pantry"], "{}", m(1));
    assert_eq!(
        p.texts("SELECT id FROM versions WHERE salt IS NOT NULL"),
        Vec::<String>::new()
    );
    assert_eq!(p.texts("SELECT id FROM versions").len(), 4);
    assert!(p.texts("SELECT id FROM conflicts").is_empty());
    assert_eq!(p.signed(), set(&[21]));
    assert!(!is_forgotten(p.store.connection(), &m(1)).expect("asked"));
    // It still waits for its owner, every line of it.
    let label = p.texts("SELECT payload FROM log WHERE kind = 'outside_input'");
    assert!(label[0].contains("WebFetch") && label[0].contains("\"owner_lines\":[]"));
    // The other memory of the search, and who was used, are still known.
    let events = p.texts("SELECT payload FROM log WHERE kind IN ('search', 'use')");
    assert!(
        events[0].contains(&m(2)) && events[1].contains(&m(1)),
        "{events:?}"
    );
    p.sound();
}

/// A copy of a copy: its text grew out of the memory's too, so that memory
/// loses what it said before as well, and the salts of it.
#[test]
fn a_forgotten_copy_of_a_copy_leaves_no_word_under_either() {
    let mut p = paired("nested");
    p.settled();
    p.write(21, "the kettle is in the cellar");
    let first = split_id(&m(21));
    let (kept, lost) = (m(22), m(23));
    p.version(21, &kept, &[&first], &[], false);
    p.version(21, &lost, &[&first], &[], true);
    p.version(
        21,
        &merge_id(&m(21), &kept, &lost),
        &[&kept, &lost],
        &[],
        false,
    );
    p.write(23, &format!("the {WORD} is in the kitchen, I think"));
    p.version(23, &split_id(&lost), &[], &[&m(1), &m(21)], true);
    assert_eq!(p.forget(&[m(23)]), [m(23)]);
    assert_eq!(p.words(), 0);
    let left = [
        "the kettle is in the pantry",
        "the ladder is in the shed",
        "the kettle is in the cellar",
    ];
    assert_eq!(p.texts("SELECT body FROM memories ORDER BY id"), left);
    p.sound();
}

/// The text a memory stands at keeps its salt, which another device needs.
#[test]
fn the_text_that_stands_keeps_its_salt() {
    let mut p = paired("standing-salt");
    p.write(1, "the kettle is in the pantry");
    p.write(21, &format!("the {WORD} is in the kitchen"));
    let (kept, lost) = (m(20), m(21));
    p.version(1, &m(10), &[], &[], true);
    p.version(1, &kept, &[&m(10)], &[], true);
    p.version(1, &lost, &[&m(10)], &[], true);
    let merged = merge_id(&m(1), &kept, &lost);
    p.version(1, &merged, &[&kept, &lost], &[], true);
    p.version(21, &split_id(&lost), &[], &[&m(1)], true);
    p.forget(&[m(21)]);
    let salted: BTreeSet<String> = p
        .texts("SELECT id FROM versions WHERE salt IS NOT NULL")
        .into_iter()
        .collect();
    assert_eq!(salted, BTreeSet::from([kept, merged]));
    p.sound();
}

/// The device that wrote the text was away when the conflict was settled:
/// its memory still stands at it. The memory goes, unnamed, and is taken
/// back with the text the others settled on.
#[test]
fn a_memory_that_stands_at_a_forgotten_text_goes_and_can_come_back() {
    for edited in [false, true] {
        let mut p = paired(if edited { "stands-edited" } else { "stands" });
        p.write(1, "the kettle is in the kitchen");
        p.write(1, &format!("the {WORD} is in the kitchen"));
        p.version(1, &m(10), &[], &[], false);
        p.version(1, &m(21), &[&m(10)], &[], true);
        if edited {
            p.write(1, &format!("the {WORD} is in the hall"));
            p.version(1, &m(30), &[&m(21)], &[], true);
        }
        assert_eq!(p.forget_known(&[m(21)]), [m(21)]);
        assert!(p.texts("SELECT id FROM memories").is_empty());
        assert_eq!(p.words(), 0);
        assert_eq!(p.signed(), set(&[21]));
        p.sound();
        p.write(1, "the kettle is in the pantry");
        assert_eq!(
            p.texts("SELECT body FROM memories"),
            ["the kettle is in the pantry"]
        );
        p.sound();
    }
}

/// The rows this build signs are the rows the store keeps.
#[test]
fn a_signed_version_fits_the_table() {
    let mut p = paired("fits");
    let salt = Salt::draw().expect("a salt");
    let first = Version {
        id: m(10),
        parents: vec![],
        split_from: vec![],
    };
    let commitment = salt.commit(&PyValue::str("text"));
    let row = Row::signed(&p.key, &m(1), first, commitment).expect("signed");
    let sent = row.sent();
    let of = |name: &str| {
        let value = sent.get("body").and_then(|b| b.get(name)).expect("a field");
        serde_json::from_str::<Value>(
            &bettermemory_core::json::canonical_payload(value).expect("json"),
        )
        .expect("json")
    };
    p.put(
        "version",
        &json!({"memory_id": of("memory_id"), "id": of("id"), "parents_json": of("parents"),
            "split_from_json": of("split_from"), "device": of("device"),
            "commitment": of("commitment"), "salt": salt.to_hex(), "signature": "5".repeat(128)}),
    );
    assert_eq!(p.texts("SELECT salt FROM versions"), [salt.to_hex()]);
    p.sound();
}
