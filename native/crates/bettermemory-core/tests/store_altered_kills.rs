//! What someone who can write a store's file, and not its keys, could have it
//! sign: each test puts an earlier text back with the row of the log that it
//! had, and does something to the rows that say more. The other device keeps
//! the later text. And what must not suffer beside a row that is damaged.

mod common;

use bettermemory_core::json::{canonical_payload, loads};
use bettermemory_core::store::open::open_for_writing_mut;
use bettermemory_core::store::tracked::Tracked;
use bettermemory_core::store::writers::{Put, Relink};
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::Version;
use bettermemory_core::sync::rows::{Row, Salt};
use bettermemory_core::unicode::cps;
use common::bulk;
use common::owner::{exchange, owner, sync};
use common::paired::{m, provider, Paired, AT};
use common::written::{native_verify, refold};
use serde_json::{json, Value};

fn sql(d: &Paired, sql: &str) {
    let conn = rusqlite::Connection::open(&d.file).expect("open");
    conn.execute_batch(sql).expect("changed");
}

/// Write memory `n` with `links`, as read from the 8.x file `filename`.
fn put(d: &mut Paired, n: u64, body: &str, links: &Value, filename: Option<&str>) {
    let record = json!({"id": m(n), "body": body, "scopes": ["global"], "confidence": "high",
        "source": "explicit-statement", "links": links, "created": AT, "updated": AT});
    let of = Put {
        filename,
        ..Put::default()
    };
    d.store
        .put_memory(&mut provider(), &bulk::memory(&record), of)
        .expect("put");
}

fn track(d: &mut Paired) -> Tracked {
    let tracked = d.store.track_versions(&mut provider(), None);
    tracked.expect("tracked").0
}

fn forget(d: &mut Paired, ids: &[String]) {
    d.store
        .forget_missing_ok(&mut provider(), ids, Relink::default(), None)
        .expect("forgotten");
}

fn body(d: &Paired, n: u64) -> Vec<String> {
    d.texts(&format!("SELECT body FROM memories WHERE id = '{}'", m(n)))
}

fn link(n: u64) -> Value {
    json!([{"type": "extends", "target_id": m(n), "note": "n"}])
}

/// Open the store again, with the key `new` where it has none.
fn reopen_with(d: &mut Paired, new: u8) {
    let mut aside = common::paired::unpaired(&format!("al-aside-{}", d.id));
    std::mem::swap(&mut d.store, &mut aside.store);
    drop(aside);
    let mut open = common::opened::engine_provider();
    open.clock = vec![common::written::instant(AT); 50];
    open.key = bettermemory_core::log::Key::new(vec![new; 32]);
    let keys = d.c.join("keys");
    d.store = open_for_writing_mut(&d.file, &keys, &mut open).expect("open");
}

fn reopen(d: &mut Paired) {
    reopen_with(d, 1);
}

/// The store loses the key of its log.
fn lose_key(d: &mut Paired) {
    let key = d.c.join("keys").join(format!("{}.key", d.id));
    std::fs::remove_file(key).expect("a key");
    reopen_with(d, 61);
}

/// Forget as a store does that does not hold its records to the log.
fn forget_loosely(d: &mut Paired, ids: &[String]) {
    let reads = Relink {
        strict: false,
        ..Relink::default()
    };
    d.store
        .forget_missing_ok(&mut provider(), ids, reads, None)
        .expect("forgotten");
}

/// Memory 1 said ONE and says TWO, and the other device has both.
fn said_twice(name: &str) -> Vec<Paired> {
    let mut d = owner(name, 2);
    d[0].write(1, "pay account ONE");
    sync(&mut d, 0, 1);
    d[0].write(1, "pay account TWO");
    sync(&mut d, 0, 1);
    d
}

/// Memory 1 says ONE again in the file, on the row that said so.
fn put_back(d: &Paired) {
    sql(
        d,
        "UPDATE memories SET body = 'pay account ONE', log_mac = (SELECT mac FROM log WHERE \
         kind = 'memory_put' AND payload LIKE '%account ONE%' ORDER BY seq LIMIT 1) \
         WHERE body = 'pay account TWO'",
    );
}

/// The two edited memory 1 apart, and the first device's edit stands. The id
/// of the copy that keeps the other one.
fn edited_apart(name: &str, filename: Option<&str>) -> (Vec<Paired>, String) {
    for n in 0..60 {
        let mut d = owner(&format!("{name}-{n}"), 2);
        put(&mut d[0], 1, "pay account ONE", &json!([]), filename);
        exchange(&mut d, 0, 1);
        put(&mut d[0], 1, "attic", &json!([]), filename);
        d[1].write(1, "cellar");
        exchange(&mut d, 0, 1);
        if body(&d[0], 1) == ["attic"] {
            let copy = d[0].texts("SELECT id FROM memories WHERE body = 'cellar'");
            return (d, copy.concat());
        }
    }
    panic!("the first one never stood");
}

/// A forget of a copy takes the earlier texts of what it came of out of the
/// log, and the later one with them where an earlier one was put back.
#[test]
fn a_forgotten_copy_leaves_no_earlier_text() {
    let (mut d, copy) = edited_apart("al-copy", None);
    d[0].write(1, "pay account TWO");
    exchange(&mut d, 0, 1);
    assert_eq!(body(&d[1], 1), ["pay account TWO"]);
    put_back(&d[0]);
    assert_eq!(track(&mut d[0]).kept_here.len(), 1);
    forget(&mut d[0], &[copy]);
    assert_eq!(body(&d[0], 1), ["pay account TWO"]);
    d[0].sound();
    sync(&mut d, 0, 1);
    for one in &d {
        assert_eq!(body(one, 1), ["pay account TWO"]);
    }
}

/// So does one of a memory that an earlier text linked to.
#[test]
fn a_forgotten_link_of_before_leaves_no_earlier_text() {
    let mut d = owner("al-quoted", 2);
    d[0].write(2, "goes");
    let link = json!([{"type": "extends", "target_id": m(2), "note": "n"}]);
    put(&mut d[0], 1, "pay account ONE", &json!([]), None);
    sync(&mut d, 0, 1);
    put(&mut d[0], 1, "with a link", &link, None);
    sync(&mut d, 0, 1);
    put(&mut d[0], 1, "pay account TWO", &json!([]), None);
    sync(&mut d, 0, 1);
    put_back(&d[0]);
    forget(&mut d[0], &[m(2)]);
    assert_eq!(body(&d[0], 1), ["pay account TWO"]);
    sync(&mut d, 0, 1);
    assert_eq!(body(&d[1], 1), ["pay account TWO"]);
}

/// A row that was changed names a memory that is forgotten later. The forget
/// clears it, and does not vouch for what is left of it.
#[test]
fn a_forget_does_not_vouch_for_a_damaged_row() {
    let mut d = said_twice("al-launder");
    d[0].write(2, "goes one day");
    sync(&mut d, 0, 1);
    put_back(&d[0]);
    let other = json!({"memory": {"id": "x", "links": [{"target_id": m(2)}]}});
    sql(
        &d[0],
        &format!(
            "UPDATE log SET payload = '{other}' \
             WHERE kind = 'memory_put' AND payload LIKE '%account TWO%'"
        ),
    );
    assert_eq!(track(&mut d[0]).versioned, Vec::<String>::new());
    forget(&mut d[0], &[m(2)]);
    let names_it = "SELECT kind FROM log WHERE kind = 'memory_put' AND payload LIKE";
    let names_it = d[0].texts(&format!("{names_it} '%{}%'", m(2)));
    assert_eq!(names_it, Vec::<String>::new());
    assert_eq!(native_verify(&d[0].c, &d[0].id).0, "tampered");
    assert_eq!(track(&mut d[0]).versioned, Vec::<String>::new());
    sync(&mut d, 0, 1);
    assert_eq!(body(&d[1], 1), ["pay account TWO"]);
}

/// With the end of the log cut off, and more written until it is longer than
/// it was, the chain holds. The store still keeps a version the log has not.
#[test]
fn a_log_that_grew_again_has_lost_what_it_said() {
    let mut d = said_twice("al-grown");
    put_back(&d[0]);
    sql(
        &d[0],
        "DELETE FROM log WHERE seq >= \
         (SELECT min(seq) FROM log WHERE payload LIKE '%account TWO%')",
    );
    reopen(&mut d[0]);
    for n in 20..40 {
        d[0].write(n, "more");
    }
    let file = bettermemory_core::store::StoreFile::open(&d[0].file).expect("open");
    let mut keys = common::written::loader(d[0].c.join("keys"), d[0].id.clone());
    let report = file.log_verify_loading(&mut keys).expect("verified");
    assert_ne!(report.chain.status, "tampered");
    drop(file);
    let ends = sync(&mut d, 0, 1);
    assert!(ends[0].kept_here[&m(1)].contains("log verify"));
    assert_eq!(body(&d[1], 1), ["pay account TWO"]);
}

/// Nor does it get a version when a link goes out of it, whether the file has
/// what it said before or another text. And the log does not come to have the
/// version it lost.
#[test]
fn a_link_that_goes_does_not_vouch_for_what_the_log_lost() {
    for text in ["pay account ONE", "pay account SIX"] {
        let mut d = owner(&format!("al-lost-{}", &text[12..]), 2);
        d[0].write(2, "goes");
        for said in ["pay account ONE", "pay account TWO"] {
            put(&mut d[0], 1, said, &link(2), None);
            sync(&mut d, 0, 1);
        }
        put_back(&d[0]);
        sql(
            &d[0],
            &format!(
                "UPDATE memories SET body = '{text}' WHERE body = 'pay account ONE'; \
                 DELETE FROM log WHERE seq >= \
                 (SELECT min(seq) FROM log WHERE payload LIKE '%account TWO%')"
            ),
        );
        reopen(&mut d[0]);
        for n in 20..40 {
            d[0].write(n, "more");
        }
        track(&mut d[0]);
        let versions = "SELECT count(*) || '' FROM versions WHERE memory_id = '";
        let versions = format!("{versions}{}'", m(1));
        let before = d[0].texts(&versions);
        forget(&mut d[0], &[m(2)]);
        sync(&mut d, 0, 1);
        assert_eq!(d[0].texts(&versions), before);
        assert_eq!(body(&d[1], 1), ["pay account TWO"]);
        let linked = "SELECT links_json FROM memories WHERE links_json != '[]'";
        assert_eq!(d[0].texts(linked), Vec::<String>::new());
    }
}

/// A memory from before the store lost its key can have been changed in the
/// file and in the log. Nothing a forget takes out of it makes it this
/// device's own: not the name of the file it was read from.
#[test]
fn a_file_name_that_goes_is_no_yes() {
    let (mut d, copy) = edited_apart("al-named", Some("pay-account-ONE-01.md"));
    lose_key(&mut d[0]);
    sql(
        &d[0],
        &format!(
            "UPDATE log SET payload = replace(payload, 'attic\"', 'other\"') WHERE mac = \
             (SELECT log_mac FROM memories WHERE id = '{0}'); \
             UPDATE memories SET body = 'other' WHERE id = '{0}'",
            m(1)
        ),
    );
    forget(&mut d[0], &[copy]);
    assert_eq!(d[0].holds("pay-account"), 0);
    let waits = track(&mut d[0]).kept_here;
    assert!(waits.iter().any(|(id, _)| *id == m(1)), "{waits:?}");
    sync(&mut d, 0, 1);
    assert_eq!(body(&d[1], 1), ["attic"]);
}

/// Such a memory that nobody touched stays in the log, also where it links to
/// a copy of its own that is forgotten, and loses the link in both forms of a
/// forget.
#[test]
fn what_is_from_before_a_new_key_stays_in_the_log() {
    for (lost, loosely) in [(false, true), (true, true), (true, false)] {
        let name = format!("al-stays-{lost}-{loosely}");
        let (mut d, copy) = edited_apart(&name, Some("pay-account-ONE-01.md"));
        let to_copy = json!([{"type": "extends", "target_id": copy, "note": "n"}]);
        put(
            &mut d[0],
            1,
            "attic, edited",
            &to_copy,
            Some("pay-account-ONE-01.md"),
        );
        if lost {
            lose_key(&mut d[0]);
        }
        match loosely {
            true => forget_loosely(&mut d[0], &[copy]),
            false => forget(&mut d[0], &[copy]),
        }
        let row = "SELECT json_extract(payload, '$.memory.body') || \
                   json_extract(payload, '$.memory.links') FROM log WHERE mac = \
                   (SELECT log_mac FROM memories WHERE id = '";
        let row = d[0].texts(&format!("{row}{}')", m(1)));
        assert_eq!(row, ["attic, edited[]"], "{name}");
        assert_eq!(d[0].texts("SELECT target_id FROM memory_links").len(), 0);
        assert_eq!(d[0].holds("pay-account"), 0);
        assert_eq!(refold(&d[0].file)["status"], json!("ok"), "{name}");
        let status = native_verify(&d[0].c, &d[0].id).0;
        assert_eq!(status, if lost { "unverifiable" } else { "ok" });
    }
}

/// A row about memory 9 that is no longer the last is damaged.
fn damaged(d: &mut Paired) {
    d.write(9, "unrelated ONE");
    d.write(9, "unrelated TWO");
    sql(
        d,
        "UPDATE log SET payload = replace(payload, 'unrelated ONE', 'x') \
         WHERE payload LIKE '%unrelated ONE%'",
    );
}

/// Beside a damaged row, a memory that nobody touched stays in the log when a
/// link has to go out of it, or the name of the file it was read from. No
/// version says so.
#[test]
fn what_nobody_touched_stays_in_a_damaged_log() {
    let mut linked = owner("al-honest", 2);
    linked[0].write(2, "goes");
    let link = json!([{"type": "extends", "target_id": m(2), "note": "n"}]);
    put(&mut linked[0], 1, "attic", &link, None);
    sync(&mut linked, 0, 1);
    let (read, copy) = edited_apart("al-honest-file", Some("pay-account-ONE-01.md"));
    for (mut d, goes, has_link) in [(linked, m(2), true), (read, copy, false)] {
        damaged(&mut d[0]);
        let versions = "SELECT count(*) || '' FROM versions WHERE memory_id = '";
        let versions = format!("{versions}{}'", m(1));
        let before = d[0].texts(&versions);
        forget(&mut d[0], &[goes]);
        assert_eq!(d[0].texts(&versions), before);
        let row = format!(
            "SELECT json_extract(payload, '$.memory.body') FROM log WHERE kind = 'memory_put' \
             AND mac = (SELECT log_mac FROM memories WHERE id = '{}')",
            m(1)
        );
        assert_eq!(d[0].texts(&row), ["attic"]);
        assert_eq!(d[0].holds("pay-account"), 0);
        assert!(!refold(&d[0].file).to_string().contains("diverged"));
        let done = track(&mut d[0]);
        assert_eq!(done.versioned, Vec::<String>::new());
        // The name of the file is nothing that travels.
        let waits = done.kept_here.iter().any(|(id, _)| *id == m(1));
        assert_eq!(waits, has_link);
        d[0].store.clear_residue();
    }
}

/// In a log that holds, a forget in several parts leaves an edit that no
/// version said before a version, and the log one that holds.
#[test]
fn edits_beside_a_long_forget_travel() {
    let mut d = owner("al-parts", 2);
    for n in 1..=150 {
        d[0].write(n, &format!("goes {n}"));
    }
    let link = |n: u64| json!([{"type": "extends", "target_id": m(n), "note": "n"}]);
    for (n, to) in [(500, 1), (501, 149)] {
        put(&mut d[0], n, "before", &link(to), None);
    }
    sync(&mut d, 0, 1);
    for (n, to) in [(500, 1), (501, 149)] {
        put(&mut d[0], n, "after", &link(to), None);
    }
    let ids: Vec<String> = (1..=150).map(m).collect();
    forget(&mut d[0], &ids);
    d[0].sound();
    assert_eq!(track(&mut d[0]).kept_here, []);
    forget(&mut d[1], &ids);
    sync(&mut d, 0, 1);
    for n in [500, 501] {
        assert_eq!(body(&d[1], n), ["after"]);
    }
}

/// Under another admin's list this device signs again for the versions of a
/// device that the list does not know. One whose row was changed in the file
/// is none of the log's, and is not signed.
#[test]
fn a_version_that_was_changed_is_not_signed_again() {
    let mut d = owner("al-again", 2);
    d[0].write(1, "attic");
    sync(&mut d, 0, 1);
    let content = d[1].all().remove(&m(1)).expect("content");
    let content = loads(&cps(&content.replace("attic", "other"))).expect("json");
    let salt = d[1].texts("SELECT salt FROM versions").concat();
    let forged = Salt::from_hex(&salt).expect("a salt").commit(&content);
    let version = Version {
        id: m(77),
        parents: vec![],
        split_from: vec![],
        restates: false,
        changes: 0,
    };
    let forged = Some(forged.expect("a commitment"));
    let row = Row::signed(&d[1].key, &m(1), version, forged).expect("signed");
    let row = canonical_payload(&row.row(None)).expect("json");
    let row: Value = serde_json::from_str(&row).expect("json");
    let forged = row["commitment"].as_str().expect("text");
    sql(
        &d[1],
        &format!(
            "UPDATE memories SET body = 'other'; \
             UPDATE versions SET commitment = '{forged}'"
        ),
    );
    let mut hub = common::paired::unpaired("al-again-hub");
    let list = Devices::started(&hub.key, "hub")
        .and_then(|list| list.with(&hub.key, "d1", d[1].key.public()))
        .expect("a list");
    for one in [&mut hub, &mut d[1]] {
        one.store
            .keep_devices(&mut provider(), &list, None)
            .expect("kept");
    }
    let mut d = [d.remove(1), hub];
    sync(&mut d, 0, 1);
    assert_eq!(body(&d[1], 1), Vec::<String>::new());
}

/// Memory 1 says "attic" in the file and stands on another row than it says:
/// an older one, or one from before a new key that was changed. No forget puts
/// that text in its place, or signs it.
#[test]
fn a_row_that_says_another_text_is_not_put_again() {
    let name = Some("pay-account-ONE-01.md");
    for (lost, has_link) in [(false, true), (false, false), (true, true), (true, false)] {
        let case = format!("al-row-{lost}-{has_link}");
        let (mut d, goes) = if has_link {
            let mut d = owner(&case, 2);
            d[0].write(2, "goes");
            for said in ["pay account ONE", "attic"] {
                put(&mut d[0], 1, said, &link(2), None);
                sync(&mut d, 0, 1);
            }
            (d, m(2))
        } else {
            edited_apart(&case, name)
        };
        let row = "FROM log WHERE kind = 'memory_put' AND payload LIKE";
        if lost {
            lose_key(&mut d[0]);
            sql(
                &d[0],
                "UPDATE log SET payload = replace(payload, 'attic\"', 'other\"') \
                 WHERE mac = (SELECT log_mac FROM memories WHERE body = 'attic')",
            );
        } else {
            sql(
                &d[0],
                &format!(
                    "UPDATE memories SET log_mac = (SELECT mac {row} '%account ONE\"%' \
                     ORDER BY seq LIMIT 1) WHERE body = 'attic'"
                ),
            );
        }
        forget(&mut d[0], &[goes]);
        track(&mut d[0]);
        sync(&mut d, 0, 1);
        for one in &d {
            assert_eq!(body(one, 1), ["attic"], "{case}");
        }
    }
}

/// The link was taken out of the file alone, or the memory stands on the row
/// of an earlier text without it. What the log said last still has it, and is
/// not put again with it.
#[test]
fn a_forgotten_link_is_not_put_back_from_the_log() {
    for is_cut in [true, false] {
        let mut d = owner(&format!("al-link-{is_cut}"), 2);
        d[0].write(2, "goes");
        for (said, links) in [("before", json!([])), ("attic", link(2))] {
            put(&mut d[0], 1, said, &links, None);
            sync(&mut d, 0, 1);
        }
        let change = match is_cut {
            true => "links_json = '[]'",
            false => {
                "log_mac = (SELECT mac FROM log WHERE kind = 'memory_put' \
                 AND payload LIKE '%before%')"
            }
        };
        sql(
            &d[0],
            &format!("UPDATE memories SET {change} WHERE body = 'attic'"),
        );
        forget(&mut d[0], &[m(2)]);
        let links = "SELECT links_json FROM memories";
        assert_eq!(d[0].texts(links), ["[]"], "{is_cut}");
        sync(&mut d, 0, 1);
        for one in &d {
            assert_eq!(body(one, 1), ["attic"], "{is_cut}");
            assert_eq!(one.texts(links), ["[]"], "{is_cut}");
        }
    }
}

/// A row that holds no text at all, or a memory that names none, does not
/// keep another one from being forgotten.
#[test]
fn a_forget_does_not_fail_on_an_unreadable_row() {
    let row = "mac = (SELECT log_mac FROM memories WHERE body = 'attic')";
    for (n, change) in [
        format!("UPDATE log SET payload = CAST(payload AS BLOB) WHERE {row}"),
        "UPDATE memories SET log_mac = x'00' WHERE body = 'attic'".to_owned(),
    ]
    .iter()
    .enumerate()
    {
        for has_link in [true, false] {
            let case = format!("al-unread-{n}-{has_link}");
            let (mut d, goes) = if has_link {
                let mut d = owner(&case, 2);
                d[0].write(2, "goes");
                put(&mut d[0], 1, "attic", &link(2), None);
                sync(&mut d, 0, 1);
                (d, m(2))
            } else {
                edited_apart(&case, None)
            };
            sql(&d[0], change);
            forget(&mut d[0], std::slice::from_ref(&goes));
            assert!(d[0].forgotten().contains(&goes), "{case}");
            assert_eq!(body(&d[0], 1), ["attic"], "{case}");
        }
    }
}
