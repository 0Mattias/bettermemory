//! What a forget gets wrong in a paired store, each held by a test of its
//! own: a forget no other device hears of, one made before the pairing left
//! unsigned, a store an older build would still open, a copy a conflict
//! left behind that outlives its memory, and the text of a forgotten copy
//! left where the device that wrote it had it: on the log under the
//! memory's own id, in events, conflicts and salts, or as the memory itself.

mod common;

use std::collections::BTreeSet;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::json::loads;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::standing::body_sha256;
use bettermemory_core::store::forget::is_forgotten;
use bettermemory_core::store::paired::{devices, SYNC_REVISION};
use bettermemory_core::store::writers::Relink;
use bettermemory_core::sync::device::{key_path, load_or_create, DeviceKey};
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::{merge_id, split_id, Version};
use bettermemory_core::sync::rows::{Forget, Row, Salt};
use bettermemory_core::unicode::cps;
use common::bulk;
use common::paired::{m, paired, provider, unpaired, Paired, AT};
use common::written::instant;
use rusqlite::Connection;
use serde_json::{json, Value};

/// In the text that lost the conflict, and in no other.
const WORD: &str = "quaggazephyr";
/// The salt of each text with [`WORD`].
const SALT: &str = "5a17000000000000000000000000000000000000000000000000000000005a17";

impl Paired {
    /// The row of `version` of memory `n`, with [`SALT`] where `salted`.
    fn version(&mut self, n: u64, version: &str, parents: &[&str], from: &[&str], salted: bool) {
        // No two alike, so none restates another. A merge has none.
        let hex: String = version.bytes().map(|b| format!("{b:02x}")).collect();
        let commitment = (parents.len() < 2).then(|| format!("{hex:0<136}"));
        self.put(
            "version",
            &json!({"memory_id": m(n), "id": version, "parents_json": parents,
                "split_from_json": from, "device": "1".repeat(64), "commitment": commitment,
                "salt": salted.then_some(SALT), "signature": "5".repeat(128)}),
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
        self.version(21, &split_id(&lost, &lost, 0, &[m(1)]), &[], &[&m(1)], true);
    }

    /// Forget `ids` and what a conflict split off them.
    fn forget(&mut self, ids: &[String]) -> Vec<String> {
        let ids = self.with_copies(ids);
        let (done, _) = self
            .store
            .forget(&mut provider(), &ids, Relink::default(), Some("s1"))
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

    /// The hash of the text with [`WORD`], as an event can hold it.
    fn hash(&self) -> String {
        body_sha256(&cps(&format!("the {WORD} is in the kitchen"))).expect("a hash")
    }

    /// How often [`WORD`], its salt or the hash of its text stands in the bytes of
    /// the store's files.
    fn words(&self) -> usize {
        let hash = self.hash();
        let files = std::fs::read_dir(&self.c).expect("the store's folder");
        files
            .map(|e| e.expect("an entry").path())
            .filter(|p| p.is_file())
            .map(|p| {
                let bytes = std::fs::read(&p).expect("read");
                [WORD, SALT, hash.as_str()]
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
    // The conflict is open still, with the texts that stand.
    assert_eq!(
        p.texts("SELECT id || ': ' || summary_a FROM conflicts"),
        ["cf-12: the kettle is in the pantry"]
    );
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
    let first = split_id(&m(21), &m(21), 0, &[m(1)]);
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
    p.version(
        23,
        &split_id(&lost, &lost, 0, &[m(1), m(21)]),
        &[],
        &[&m(1), &m(21)],
        true,
    );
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

/// The device that wrote the text was away when the conflict was settled:
/// its memory stands at the copy's text, or at an edit of it. Nobody forgot
/// the memory. It stays, and loses only what it says no more.
#[test]
fn a_memory_that_stands_at_a_forgotten_text_stays() {
    for edited in [false, true] {
        let mut p = paired(if edited { "stands-edited" } else { "stands" });
        let (first, second) = (
            format!("the {WORD} is in the kitchen"),
            "the kettle is in the hall",
        );
        p.write(1, "the kettle is in the kitchen");
        p.write(1, &first);
        p.version(1, &m(10), &[], &[], false);
        p.version(1, &m(21), &[&m(10)], &[], true);
        if edited {
            p.write(1, second);
        }
        assert_eq!(p.forget_known(&[m(21)]), [m(21)]);
        let left = p.texts("SELECT body FROM memories");
        assert_eq!(left, [if edited { second } else { &first }]);
        assert_eq!(p.words() == 0, edited);
        // The kitchen the memory left long ago is gone all the same.
        let put = "SELECT payload FROM log WHERE kind = 'memory_put' AND payload LIKE '%kitchen%'";
        assert_eq!(p.texts(put).len(), usize::from(!edited));
        assert_eq!(p.signed(), set(&[21]));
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
        restates: false,
        changes: 0,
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

/// More ids at once than are looked for one after another find the same
/// rows, wherever in a word an id stands, and no other row is touched.
#[test]
fn many_forgotten_at_once_go_as_a_few_do() {
    let ids: Vec<String> = (1..=20).map(m).collect();
    let after = |at_once: usize| {
        let mut p = paired("many-at-once");
        for n in 1..=24 {
            p.write(n, "the kettle");
        }
        let around = [("", ""), ("A", "B"), ("see", "now"), ("0", ""), ("é", "é")];
        for n in 1..=24 {
            let (before, after) = around[n as usize % around.len()];
            let named = format!("{WORD}{n:02} {before}{}{after}", m(n));
            p.event("use", &json!({"id": m(n), "note": named}));
            p.event("use", &json!({"id": m(24), "note": named}));
            p.event(
                "search",
                &json!({"returned": [m(n), m(24)], "snippet": named}),
            );
        }
        // An id cut short is not that id.
        p.event(
            "use",
            &json!({"id": &m(1)[..25], "note": format!("{WORD}00")}),
        );
        for ids in ids.chunks(at_once) {
            p.forget(ids);
        }
        p.sound();
        p.texts("SELECT payload FROM log WHERE kind IN ('use', 'search') ORDER BY seq")
    };
    let (few, many) = (after(5), after(20));
    assert_eq!(few, many);
    let left = many.concat();
    let times = |n: u64| left.matches(&format!("{WORD}{n:02}")).count();
    assert_eq!((times(0), times(21)), (1, 3));
    assert!((1..=20).all(|n| times(n) < 3));
}
