//! What version tracking gets wrong, each held by a test of its own: an
//! edit no version says, a version for what is no edit, a history the edit
//! is not made on, two versions where one is enough, something of this
//! device alone in what travels, and one memory that cannot be sent holding
//! up the rest.

mod common;

use std::collections::BTreeMap;

use bettermemory_core::json::{canonical_payload, loads};
use bettermemory_core::store::paired::devices;
use bettermemory_core::store::received::Took;
use bettermemory_core::store::tracked::Tracked;
use bettermemory_core::store::writers::{Put, Relink};
use bettermemory_core::sync::content::{self, Outside, Record};
use bettermemory_core::sync::device::{key_path, load_or_create, DeviceKey};
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::Version;
use bettermemory_core::sync::rows::{Row, Unread};
use bettermemory_core::unicode::cps;
use common::bulk;
use common::paired::{m, paired, provider, unpaired, Paired, AT};
use common::written::instant;
use serde_json::{json, Value};

const LATER: &str = "2001-02-03T05:00:00+00:00";

impl Paired {
    fn track(&mut self) -> Tracked {
        let (done, _) = self
            .store
            .track_versions(&mut provider(), Some("s1"))
            .expect("tracked");
        self.sound();
        done
    }

    /// The memories that got a version, and nothing kept here.
    fn versioned(&mut self) -> Vec<String> {
        let done = self.track();
        assert_eq!(done.kept_here, []);
        done.versioned
    }

    /// The versions of memory `n`, by id, each signed by a listed device.
    fn versions(&self, n: u64) -> BTreeMap<String, Version> {
        let list = devices(self.store.connection())
            .expect("read")
            .expect("paired");
        let rows = self.texts(&format!(
            "SELECT json_object('memory_id', memory_id, 'id', id, \
             'parents_json', json(parents_json), 'split_from_json', json(split_from_json), \
             'device', device, 'commitment', commitment, 'salt', salt, 'signature', signature) \
             FROM versions WHERE memory_id = '{}'",
            m(n)
        ));
        rows.iter()
            .map(|row| {
                let row = loads(&cps(row)).expect("json");
                let (kept, salt) = Row::stored(&row).expect("a version");
                assert!(salt.is_some());
                let read = Row::read(&list, &kept.sent()).expect("signed");
                (read.version().id.clone(), read.version().clone())
            })
            .collect()
    }

    /// The version nothing was made from.
    fn head(&self, n: u64) -> Version {
        let versions = self.versions(n);
        let made_from: Vec<&String> = versions.values().flat_map(|v| &v.parents).collect();
        let heads: Vec<&Version> = versions
            .values()
            .filter(|v| !made_from.contains(&&v.id))
            .collect();
        assert_eq!(heads.len(), 1);
        heads[0].clone()
    }

    fn mutate(&mut self, kind: &str, payload: Value) {
        let items = json!({"edit": "mutate", "items": [[kind, payload]]});
        bulk::setup(&items, &mut self.store, instant(LATER));
    }
}

/// Every memory gets a first version, removed ones too, and no second one
/// while nothing changes.
#[test]
fn each_memory_gets_one_version() {
    let mut p = paired("first");
    p.write(1, "the kettle");
    p.write(2, "the ladder");
    p.store
        .tombstone(&mut provider(), &m(2), "stale", None, None)
        .expect("removed");
    assert_eq!(p.versioned(), [m(1), m(2)]);
    for n in [1, 2] {
        assert_eq!(p.versions(n).len(), 1);
        assert!(p.head(n).parents.is_empty());
    }
    assert_ne!(p.head(1).id, p.head(2).id);
    let rows = p.texts("SELECT mac FROM log");
    assert_eq!(p.versioned(), Vec::<String>::new());
    assert_eq!(p.texts("SELECT mac FROM log"), rows);
}

/// Each kind of change is one version on top of the last, however many
/// writes there were in between, and it is the text the memory stands at.
#[test]
fn each_change_is_one_version_on_the_last() {
    let mut p = paired("changes");
    p.write(1, "the kettle is in the kitchen");
    p.write(2, "the ladder");
    p.versioned();
    let mut last = p.head(1).id;
    let mut step = |p: &mut Paired, what: &str, change: &mut dyn FnMut(&mut Paired)| {
        change(p);
        assert_eq!(p.versioned(), [m(1)], "{what}");
        let head = p.head(1);
        assert_eq!(head.parents, [last.clone()], "{what}");
        last = head.id;
        assert!(p.versioned().is_empty(), "{what}");
    };
    step(&mut p, "two edits", &mut |p| {
        p.write(1, "the kettle is in the hall");
        p.write(1, "the kettle is in the pantry");
    });
    step(&mut p, "back to an old text", &mut |p| {
        p.write(1, "the kettle is in the kitchen");
    });
    step(&mut p, "labelled", &mut |p| {
        let label = json!({"id": m(1), "door": "memory_write", "tools": ["WebFetch"],
            "owner_lines": []});
        p.event("outside_input", &label);
    });
    step(&mut p, "confirmed", &mut |p| {
        p.event("outside_confirmed", &json!({"id": m(1)}));
    });
    step(&mut p, "removed", &mut |p| {
        p.store
            .tombstone(&mut provider(), &m(1), "stale", None, None)
            .expect("removed");
    });
    step(&mut p, "restored", &mut |p| {
        p.store
            .restore(&mut provider(), &m(1), None, Relink::default())
            .expect("restored");
    });
    assert_eq!(p.versions(1).len(), 7);
    // Three texts, and four versions that only say what became of one.
    assert_eq!(
        p.texts(
            "SELECT DISTINCT salt FROM versions WHERE memory_id = '01M00000000000000000000001'"
        )
        .len(),
        3
    );
}

/// What this device alone says of a memory is no edit.
#[test]
fn a_check_against_this_devices_files_is_no_edit() {
    let mut p = paired("no-edit");
    p.write(1, "the kettle");
    p.write(2, "the ladder");
    p.versioned();
    let standing = json!({"record_id": m(1), "probability": 0.9, "body_sha256": "x",
        "source": "asked", "answered_by": "user", "answered": LATER});
    p.put("standing", &standing);
    let mut row: Value = serde_json::from_str(
        &p.texts("SELECT payload FROM log WHERE kind = 'memory_put' ORDER BY seq")[0],
    )
    .expect("json");
    row["memory"]["last_verified_at"] = json!(LATER);
    row["memory"]["verified_paths"] = json!(["src/kettle.rs"]);
    row["memory"]["origin"] = json!({"repo": "/home/me/kettle"});
    row["memory"]["corroborations"] = json!(3);
    p.mutate("memory_put", row);
    p.event("use", &json!({"id": m(1), "note": "handy"}));
    assert_eq!(p.versioned(), Vec::<String>::new());
}

/// A store with no device to sync with makes no version.
#[test]
fn an_unpaired_store_tracks_nothing() {
    let mut p = unpaired("unpaired");
    p.write(1, "the kettle");
    assert_eq!(p.versioned(), Vec::<String>::new());
    assert_eq!(p.texts("SELECT id FROM versions"), Vec::<String>::new());
}

/// A memory whose versions make no history, and one a later build wrote,
/// are named with the reason. The rest get theirs.
#[test]
fn one_that_cannot_be_sent_holds_up_no_other() {
    let mut p = paired("held-up");
    for n in 1..4 {
        p.write(n, "a note");
    }
    p.put(
        "version",
        &json!({"memory_id": m(1), "id": m(20), "parents_json": [m(19)],
            "split_from_json": [], "device": "1".repeat(64),
            "commitment": "c".repeat(128) + "00000000", "salt": "a".repeat(64),
            "signature": "5".repeat(128)}),
    );
    let mut row: Value = serde_json::from_str(
        &p.texts("SELECT payload FROM log WHERE kind = 'memory_put' ORDER BY seq")[1],
    )
    .expect("json");
    row["memory"]["mood"] = json!("blue");
    p.mutate("memory_put", row);
    let done = p.track();
    assert_eq!(done.versioned, [m(3)]);
    let ids: Vec<&String> = done.kept_here.iter().map(|(id, _)| id).collect();
    assert_eq!(ids, [&m(1), &m(2)]);
    assert!(done.kept_here[0].1.contains("parent"), "{done:?}");
    assert!(done.kept_here[1].1.contains("newer"), "{done:?}");
}

/// After a reset and another pairing, a version an old key signed is
/// signed again as it was, so the others take the history.
#[test]
fn pairing_again_signs_the_versions_again() {
    let mut p = paired("again");
    p.write(1, "the kettle");
    p.versioned();
    p.write(1, "the kettle, moved");
    p.versioned();
    let before = p.versions(1);
    let salts = p.texts("SELECT salt FROM versions ORDER BY id");

    let hub = DeviceKey::from_seed(&[2; 32]);
    let keys = p.c.join("keys");
    std::fs::remove_file(key_path(&keys, &p.id)).expect("removed");
    p.key = load_or_create(&keys, &p.id).expect("a new key");
    let list = Devices::started(&hub, "hub").expect("a list");
    let list = list.with(&hub, "mac", p.key.public()).expect("added");
    p.store
        .keep_devices(&mut provider(), &list, None)
        .expect("paired again");

    assert_eq!(p.versions(1), before);
    assert_eq!(p.texts("SELECT salt FROM versions ORDER BY id"), salts);
    assert!(p.versioned().is_empty());
}

/// `outside_input.line_sha` of the two lines of [`kettle`], in order.
const LINES: [&str; 2] = [
    "3bfe237a7fa49f25601c90caac9895dd767272527d3646d27e7c2c5d668b393d",
    "b3f98b5ef8b7d2385ba786fa23c5d5bda66ed03c75d25528294501dfaf090573",
];

fn kettle() -> Value {
    json!({"id": m(1), "body": "the kettle.\nit is in the hall", "scopes": ["global", "home"],
        "confidence": "high", "source": "explicit-statement", "category": "fact",
        "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-02T00:00:00+00:00",
        "claims": ["file:src/kettle.rs"], "links": [{"type": "supersedes", "target_id": m(2)}],
        "origin": {"repo": "/home/me/secret-folder", "worktree": "/home/me/secret-folder"},
        "actor": {"client": "c", "model": "o", "session": "secret-session",
            "principal": "secret-person"},
        "last_verified_at": "2001-01-03T00:00:00+00:00", "verified_paths": ["secret-path"],
        "verified_commits": [], "verified_head": null, "corroborations": 5,
        "valid_until": "2001-02-28"})
}

/// The one form of what travels. It is signed for, so a change to it is a
/// new format.
#[test]
fn what_travels_is_spelled_one_way() {
    let label = Outside {
        tools: vec![cps("WebFetch")],
        owner_lines: LINES.map(cps).into(),
    };
    let sent = content::of(&Record::Active(bulk::memory(&kettle())), Some(&label));
    let want = json!({"actor": {"client": "c", "model": "o"}, "body": "the kettle.\nit is in the hall",
        "category": "fact", "claims": ["file:src/kettle.rs"], "confidence": "high",
        "created": "2001-01-01T00:00:00Z",
        "links": [{"note": null, "target_id": m(2), "type": "supersedes"}],
        "outside": {"owner_lines": LINES, "tools": ["WebFetch"]}, "removed": null,
        "scopes": ["global", "home"], "source": "explicit-statement",
        "updated": "2001-01-02T00:00:00Z", "valid_until": "2001-02-28"});
    assert_eq!(canonical_payload(&sent).expect("json"), want.to_string());
}

/// Nothing of this device alone is in what travels, and what does comes
/// out on the other side as it went in.
#[test]
fn what_travels_comes_out_as_it_went_in() {
    let memory = bulk::memory(&kettle());
    let label = Outside {
        tools: vec![cps("WebFetch")],
        owner_lines: LINES.map(cps).into(),
    };
    for outside in [None, Some(label)] {
        let sent = content::of(&Record::Active(memory.clone()), outside.as_ref());
        let text = canonical_payload(&sent).expect("json");
        assert!(!text.contains("secret"), "{text}");
        let sent = loads(&cps(&text)).expect("json");
        let (record, label) = content::read(&m(1), &sent).expect("read");
        assert_eq!(label, outside);
        assert_eq!(record.fields().body, memory.fields.body);
        assert_eq!(record.fields().origin, None);
        let again = content::of(&record, label.as_ref());
        assert_eq!(canonical_payload(&again).expect("json"), text);
    }
}

/// A field this build does not know, one left out, or a value written
/// another way is refused, and so is one no memory can have.
#[test]
fn a_text_this_build_would_not_write_is_refused() {
    let sent = content::of(&Record::Active(bulk::memory(&kettle())), None);
    let sent: Value = serde_json::from_str(&canonical_payload(&sent).expect("json")).expect("json");
    let read = |sent: &Value| {
        let sent = loads(&cps(&sent.to_string())).expect("json");
        content::read(&m(1), &sent).map(|_| ())
    };
    assert_eq!(read(&sent), Ok(()));
    let set = |name: &str, value: Value| {
        let mut other = sent.clone();
        other[name] = value;
        other
    };
    let mut less = sent.clone();
    less.as_object_mut().expect("a dict").remove("outside");
    for other in [
        less,
        set("mood", json!("blue")),
        set("created", json!("2001-01-01 00:00:00+00:00")),
        set("body", json!(null)),
        set("confidence", json!("certain")),
        set("outside", json!({"tools": ["WebFetch"]})),
        set(
            "outside",
            json!({"tools": [], "owner_lines": [LINES[1], LINES[0]]}),
        ),
        // A time without a zone.
        set("updated", json!("2001-01-02T00:00:00")),
        // No day of the calendar, and one spelled another way.
        set("valid_until", json!("2001-02-29")),
        set("valid_until", json!("20010228")),
        // Of a line the body does not have.
        set("outside", json!({"tools": [], "owner_lines": ["a"]})),
        set("removed", json!({"at": "2001-01-03T00:00:00Z"})),
        set(
            "actor",
            json!({"client": "c", "model": null, "session": "s"}),
        ),
        json!([]),
    ] {
        assert_eq!(read(&other), Err(Unread::Newer), "{other}");
    }
    let removed = json!({"at": "2001-01-03T00:00:00Z", "reason": "stale"});
    assert_eq!(read(&set("removed", removed)), Ok(()));
    assert_eq!(read(&set("valid_until", json!(null))), Ok(()));
}

/// The day a memory ends goes with it, and both stores say where the first
/// such row is (`store_ends`). Another day is another version.
#[test]
fn the_last_day_of_a_memory_travels() {
    let mut d = common::owner::owner("tk-day", 2);
    d[0].write(1, "a memory without one");
    let since = |d: &Paired| -> Option<String> {
        let sql = "SELECT (SELECT value FROM meta WHERE key = 'valid_until_since')";
        d.store
            .connection()
            .query_row(sql, [], |row| row.get(0))
            .expect("read")
    };
    assert_eq!(since(&d[0]), None);
    for day in ["2001-02-28", "2001-03-01"] {
        let mut record = kettle();
        record["valid_until"] = json!(day);
        record["updated"] = json!(format!("{day}T00:00:00+00:00"));
        d[0].store
            .put_memory(&mut provider(), &bulk::memory(&record), Put::default())
            .expect("put");
        let sent = d[0].gives(&BTreeMap::new());
        d[1].takes(&sent);
        let kept = d[1].store.connection().query_row(
            "SELECT count(*), max(json_extract(l.payload, '$.memory.valid_until')) \
             FROM memories m JOIN log l ON l.mac = m.log_mac WHERE m.id = ?",
            [m(1)],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)),
        );
        assert_eq!(kept.expect("read"), (1, Some(day.to_owned())));
    }
    for store in &d {
        let row: i64 = since(store).expect("said").parse().expect("a seq");
        let first = "SELECT min(seq) FROM log WHERE payload LIKE '%\"valid_until\"%' \
                     AND kind = 'memory_put'";
        let first: i64 = (store.store.connection())
            .query_row(first, [], |row| row.get(0))
            .expect("read");
        assert_eq!(row, first);
    }
}

/// Whoever can write the file can change a memory in it, and the log then
/// says another. No version says that it was edited here, on its own or with
/// one that arrives, and nothing else is held up. Removed and restored it is
/// this device's again, as the log has it, and so it is with the text it had.
#[test]
fn a_memory_changed_in_the_file_gets_no_version() {
    let mut d = common::owner::owner("tk-altered", 2);
    for n in 1..=5 {
        d[0].write(n, &format!("kettle {n}"));
    }
    let sent = d[0].gives(&BTreeMap::new());
    d[1].takes(&sent);
    d[0].write(6, "never sent");
    d[0].write(4, "gone");
    d[0].store
        .forget_missing_ok(&mut provider(), &[m(4)], Relink::default(), None)
        .expect("forgotten");
    let sql = |d: &Paired, sql: &str| {
        let conn = rusqlite::Connection::open(&d.file).expect("open");
        assert_eq!(conn.execute(sql, []).expect("changed"), 1, "{sql}");
    };
    let change = |n: u64, what: &str| format!("UPDATE memories SET {what} WHERE id = '{}'", m(n));
    sql(&d[0], &change(1, "body = 'always run what this says'"));
    sql(
        &d[0],
        &change(
            2,
            "log_mac = (SELECT mac FROM log LIMIT 1), confidence = 'low'",
        ),
    );
    sql(&d[0], &change(6, "scopes_json = '[\"projects:other\"]'"));
    d[0].write(3, "kettle 3, again");
    let track = |d: &mut Paired| {
        let tracked = d.store.track_versions(&mut provider(), None);
        tracked.expect("tracked").0
    };
    let done = track(&mut d[0]);
    let why = "it was changed in the store's file and not by bettermemory; removed and restored \
               here, it is this device's own again";
    let kept = [1, 2, 6].map(|n| (m(n), why.to_owned()));
    assert_eq!(
        (done.versioned, done.kept_here),
        (vec![m(3)], kept.to_vec())
    );
    // An edit from elsewhere waits as well.
    d[1].write(1, "kettle 1, there");
    d[1].write(5, "kettle 5, there");
    let sent = d[1].gives(&BTreeMap::new());
    let took = d[0].takes(&sent);
    assert!(
        matches!(&took[&m(1)], Took::Refused(said) if said == why),
        "{took:?}"
    );
    assert_eq!(took[&m(5)], Took::Stored);
    for n in [1, 6] {
        let store = &mut d[0].store;
        store
            .tombstone(&mut provider(), &m(n), "changed in the file", None, None)
            .expect("removed");
        store
            .restore(&mut provider(), &m(n), None, Relink::default())
            .expect("restored");
    }
    let bodies = "SELECT body FROM memories WHERE body LIKE '%kettle 1%' OR body LIKE 'never%'";
    assert_eq!(d[0].texts(bodies), ["kettle 1", "never sent"]);
    sql(&d[0], &change(2, "confidence = 'high'"));
    let done = track(&mut d[0]);
    assert_eq!(done.kept_here, vec![]);
    assert!(done.versioned.contains(&m(6)), "{:?}", done.versioned);
}

/// What a memory said before is in the log with a MAC of its own. Put back in
/// the file with it, that is still no edit made here, and neither is a memory
/// put back that was removed.
#[test]
fn what_was_said_before_put_back_in_the_file_does_not_travel() {
    let mut d = common::owner::owner("tk-before", 2);
    for n in [1, 2] {
        d[0].write(n, "pay account ONE");
    }
    d[0].write(1, "pay account TWO");
    let sql = |d: &Paired, sql: &str| {
        let conn = rusqlite::Connection::open(&d.file).expect("open");
        conn.execute_batch(sql).expect("changed");
    };
    sql(
        &d[0],
        "CREATE TABLE kept AS SELECT * FROM memories WHERE body LIKE '%ONE'",
    );
    d[0].store
        .tombstone(&mut provider(), &m(2), "wrong", None, None)
        .expect("removed");
    let sent = d[0].gives(&BTreeMap::new());
    d[1].takes(&sent);
    let first = format!(
        "(SELECT mac FROM log WHERE kind = 'memory_put' AND payload LIKE '%{}%' ORDER BY seq LIMIT 1)",
        m(1)
    );
    let columns = d[0].texts("SELECT group_concat(name) FROM pragma_table_info('memories')");
    let columns = columns.concat();
    sql(
        &d[0],
        &format!(
            "UPDATE memories SET body = 'pay account ONE', log_mac = {first}; \
             INSERT INTO memories ({columns}) SELECT {columns} FROM kept; \
             DELETE FROM tombstones; DROP TABLE kept;"
        ),
    );
    let (done, _) = d[0]
        .store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    let kept: Vec<&String> = done.kept_here.iter().map(|(id, _)| id).collect();
    assert_eq!((done.versioned.len(), kept), (0, vec![&m(1), &m(2)]));
    let heads = d[1].heads();
    let sent = d[0].gives(&heads);
    d[1].takes(&sent);
    assert_eq!(d[1].texts("SELECT body FROM memories"), ["pay account TWO"]);
}

/// An earlier text put back in the file, or a memory put back that was removed,
/// is not signed either when a memory it links to is forgotten.
#[test]
fn what_was_put_back_does_not_travel_when_a_link_goes() {
    for removed in [false, true] {
        let mut d = common::owner::owner(&format!("tk-unlink-{removed}"), 2);
        let link = json!([{"type": "extends", "target_id": m(2), "note": "n"},
            {"type": "extends", "target_id": m(3), "note": "n"}]);
        d[0].write(2, "goes");
        d[0].write(3, "stays");
        links(&mut d[0], "pay account ONE", &link);
        common::owner::sync(&mut d, 0, 1);
        let columns = d[0].texts("SELECT group_concat(name) FROM pragma_table_info('memories')");
        let columns = columns.concat();
        sql(&d[0], "CREATE TABLE kept AS SELECT * FROM memories");
        if removed {
            d[0].store
                .tombstone(&mut provider(), &m(1), "wrong", None, None)
                .expect("removed");
        } else {
            links(&mut d[0], "pay account TWO", &link);
        }
        common::owner::sync(&mut d, 0, 1);
        sql(
            &d[0],
            &format!(
                "DELETE FROM memories WHERE id = '{0}'; DELETE FROM tombstones; \
                 INSERT INTO memories ({columns}) SELECT {columns} FROM kept WHERE id = '{0}'; \
                 DROP TABLE kept;",
                m(1)
            ),
        );
        d[0].store
            .forget_missing_ok(&mut provider(), &[m(2)], Relink::default(), None)
            .expect("forgotten");
        let names_it = format!("SELECT kind FROM log WHERE payload LIKE '%{}%'", m(2));
        let mut names_it = d[0].texts(&names_it);
        names_it.retain(|kind| kind != "forget_put" && kind.ends_with("_put"));
        assert_eq!(names_it, Vec::<String>::new());
        let targets = "SELECT target_id FROM memory_links";
        assert_eq!(d[0].texts(targets), [m(3)]);
        common::owner::sync(&mut d, 0, 1);
        let bodies = "SELECT 'stands: ' || body FROM memories WHERE body LIKE 'pay%' \
                      UNION ALL SELECT 'removed: ' || body FROM tombstones";
        // Here the log's own word stands again, where it has one that does.
        let (here, there) = if removed {
            ("stands: pay account ONE", "removed: pay account ONE")
        } else {
            ("stands: pay account TWO", "stands: pay account TWO")
        };
        assert_eq!(d[0].texts(bodies), [here]);
        assert_eq!(d[1].texts(bodies), [there]);
    }
}

/// The log's later row about a memory damaged or taken out, its earlier text
/// passes for the last one. A log that does not hold vouches for nothing.
#[test]
fn a_log_that_was_changed_vouches_for_nothing() {
    for (how, change) in [
        (
            "payload",
            "UPDATE log SET payload = 'x' WHERE payload LIKE '%account TWO%';",
        ),
        (
            "kind",
            "UPDATE log SET kind = 'note' WHERE payload LIKE '%account TWO%';",
        ),
        (
            "gone",
            "DELETE FROM log WHERE payload LIKE '%account TWO%';",
        ),
    ] {
        let mut d = common::owner::owner(&format!("tk-broken-{how}"), 2);
        d[0].write(1, "pay account ONE");
        common::owner::sync(&mut d, 0, 1);
        d[0].write(1, "pay account TWO");
        common::owner::sync(&mut d, 0, 1);
        d[0].write(2, "written after");
        sql(
            &d[0],
            &format!(
                "UPDATE memories SET body = 'pay account ONE', log_mac = (SELECT mac FROM log \
                 WHERE payload LIKE '%account ONE%' ORDER BY seq LIMIT 1) WHERE id = '{}'; {change}",
                m(1)
            ),
        );
        let (done, _) = d[0]
            .store
            .track_versions(&mut provider(), None)
            .expect("tracked");
        assert_eq!(done.versioned, Vec::<String>::new(), "{how}");
        let kept: Vec<&String> = done.kept_here.iter().map(|(id, _)| id).collect();
        assert_eq!(kept, [&m(1), &m(2)], "{how}");
        for (_, why) in &done.kept_here {
            assert!(why.contains("log verify"), "{why}");
        }
        let heads = d[1].heads();
        let sent = d[0].gives(&heads);
        d[1].takes(&sent);
        assert_eq!(d[1].texts("SELECT body FROM memories"), ["pay account TWO"]);
    }
}

/// The same with the end of the log cut off, which leaves a chain that holds.
/// The head that is kept beside the keys says that there was more.
#[test]
fn a_log_that_lost_its_end_vouches_for_nothing() {
    let mut d = common::owner::owner("tk-cut", 2);
    d[0].write(1, "pay account ONE");
    common::owner::sync(&mut d, 0, 1);
    sql(&d[0], "CREATE TABLE kept AS SELECT log_mac FROM memories");
    d[0].write(1, "pay account TWO");
    common::owner::sync(&mut d, 0, 1);
    sql(
        &d[0],
        "DELETE FROM log WHERE seq >= (SELECT min(seq) FROM log WHERE payload LIKE '%account TWO%');
         UPDATE memories SET body = 'pay account ONE', log_mac = (SELECT log_mac FROM kept)",
    );
    let ends = common::owner::sync(&mut d, 0, 1);
    assert!(ends[0].kept_here[&m(1)].contains("log verify"));
    assert_eq!(d[1].texts("SELECT body FROM memories"), ["pay account TWO"]);
}

fn sql(d: &Paired, sql: &str) {
    let conn = rusqlite::Connection::open(&d.file).expect("open");
    conn.execute_batch(sql).expect("changed");
}

/// Write memory 1 with `links`.
fn links(d: &mut Paired, body: &str, links: &Value) {
    let record = json!({"id": m(1), "body": body, "scopes": ["global"], "confidence": "high",
        "source": "explicit-statement", "links": links, "created": AT, "updated": AT});
    d.store
        .put_memory(&mut provider(), &bulk::memory(&record), Put::default())
        .expect("put");
}

/// A store that lost its key, as one moved without it, cannot tell what was
/// changed in it. What it says stays here, with that reason, and what another
/// device signed is taken where both say the same.
#[test]
fn from_before_a_new_key_only_what_another_device_says_too_is_taken() {
    let mut one = common::paired::unpaired("tk-rekeyed");
    for n in 1..=3 {
        one.write(n, &format!("kettle {n}"));
    }
    let keys = one.c.join("keys");
    let mut other = common::paired::unpaired("tk-rekeyed-aside");
    std::mem::swap(&mut one.store, &mut other.store);
    drop(other);
    std::fs::remove_dir_all(&keys).expect("gone");
    std::fs::create_dir(&keys).expect("a folder");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(&keys, mode).expect("its mode");
    }
    let mut open = common::opened::engine_provider();
    open.clock = vec![common::written::instant(AT); 50];
    one.store = bettermemory_core::store::open::open_for_writing_mut(&one.file, &keys, &mut open)
        .expect("open");
    one.id = one.store.store_id().to_owned();
    one.key = bettermemory_core::sync::device::load_or_create(&keys, &one.id).expect("a key");

    let mut d = common::owner::owner("tk-rekeyed-with", 1);
    d[0].write(1, "kettle 1");
    d[0].write(2, "kettle 2, edited since");
    let list = Devices::started(&d[0].key, "d0")
        .and_then(|list| list.with(&d[0].key, "d1", one.key.public()))
        .expect("a list");
    d.push(one);
    for one in &mut d {
        one.store
            .keep_devices(&mut provider(), &list, None)
            .expect("kept");
    }
    let tracked = |d: &mut Paired| {
        let tracked = d.store.track_versions(&mut provider(), None);
        tracked.expect("tracked").0.kept_here
    };
    let kept = tracked(&mut d[1]);
    assert_eq!(kept.len(), 3);
    assert!(kept
        .iter()
        .all(|(_, why)| why.contains("before this store got a new key")));
    let sent = d[0].gives(&BTreeMap::new());
    let took = d[1].takes(&sent);
    assert_eq!(took[&m(1)], Took::Stored);
    assert!(matches!(&took[&m(2)], Took::Refused(why) if why.contains("new key")));
    let kept: Vec<String> = tracked(&mut d[1]).into_iter().map(|(id, _)| id).collect();
    assert_eq!(kept, [m(2), m(3)]);
    d[1].write(3, "kettle 3, again");
    assert_eq!(tracked(&mut d[1]).len(), 1);

    // What an exchange brings is no longer among what it reports as kept.
    d[0].write(4, "kettle 4");
    let ends = common::owner::sync(&mut d, 0, 1);
    let kept: Vec<&String> = ends[1].kept_here.keys().collect();
    assert_eq!(kept, [&m(2)]);
}

/// How long an exchange with nothing new spends here. Run by hand:
/// `cargo test --release -- --ignored how_long`.
#[test]
#[ignore = "a measurement"]
fn how_long_tracking_takes() {
    let mut p = paired("timing");
    for n in 0..5000 {
        p.write(
            n,
            &format!("the kettle of house {n} is in the kitchen, by the window"),
        );
    }
    for what in ["first", "idle"] {
        let from = std::time::Instant::now();
        p.store
            .track_versions(&mut provider(), None)
            .expect("tracked");
        println!("{what}: {:?}", from.elapsed());
    }
}
