//! What a listed device cannot do with the number of a text's removals and
//! restores, nor with a memory whose copies are held here. It signs what it
//! likes, in its own name.
//!
//! Of two edits made apart, which one stands is drawn from the versions' ids,
//! so what depends on it is tried until it is so.

mod common;

use std::collections::BTreeMap;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::given;
use bettermemory_core::store::received::{Limits, Terms, Took};
use bettermemory_core::store::writers::{Put, Relink};
use bettermemory_core::sync::device::DeviceKey;
use bettermemory_core::sync::history::{agree_id, merge_id, split_id, Version};
use bettermemory_core::sync::rows::{Forget, Row, Salt};
use common::brake::{text_id, value, word};
use common::owner::{owner, sync, two, Sent, LIMITS};
use common::paired::{m, provider, Paired, AT};
use common::written::{instant, payload};
use serde_json::{json, Value};

const HALL: &str = "the kettle is in the hall";
const ATTIC: &str = "the kettle is in the attic";
const CELLAR: &str = "the kettle is in the cellar";

/// A row that `key` signs. `content` is its salt, all it says, and how often
/// that was removed or restored.
fn signed(
    key: &DeviceKey,
    memory: &str,
    id: &str,
    [parents, split_from]: [&[&str]; 2],
    content: Option<(&str, &Value, u32)>,
) -> Value {
    let owned = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
    let version = Version {
        id: id.to_owned(),
        parents: owned(parents),
        split_from: owned(split_from),
        restates: false,
        changes: 0,
    };
    let commitment = content.map(|(salt, content, changes)| {
        let salt = Salt::from_hex(salt).expect("a salt");
        let content = payload(&content.to_string());
        salt.commit_as(&content, changes).expect("commits")
    });
    let row = Row::signed(key, memory, version, commitment).expect("signed");
    value(&row.sent())
}

fn memory(d: &Paired, id: &str) -> Value {
    let given = given::memory(d.store.connection(), id).expect("read");
    value(&given.expect("held"))
}

fn rows(memory: &mut Value) -> &mut Vec<Value> {
    memory["versions"].as_array_mut().expect("rows")
}

fn salt() -> String {
    Salt::draw().expect("salt").to_hex()
}

/// Take `sent` where `most` memories may lose what they said in a day.
fn takes(d: &mut Paired, sent: &[Value], most: i64) -> Vec<Took> {
    let sent: Vec<PyValue> = sent.iter().map(|one| payload(&one.to_string())).collect();
    let limits = Limits {
        max_forgotten: most,
        ..LIMITS
    };
    let done = d
        .store
        .take_memories(&mut provider(), &sent, Terms::of(limits, Some("sync")));
    done.expect("taken").0.memories
}

/// The copy of each memory that has one.
fn copies(d: &Paired) -> BTreeMap<String, String> {
    let rows = d.texts(
        "SELECT DISTINCT json_extract(split_from_json, '$[0]') || ' ' || memory_id FROM versions \
         WHERE split_from_json != '[]'",
    );
    let pair = |row: &String| {
        row.split_once(' ')
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
    };
    rows.iter().filter_map(pair).collect()
}

/// A forget says so of an edit that has yet to come: the copy as it would be
/// after one more restore. Then the memory comes with that restore, so the
/// store settles the copy with it. Then the copy moves on.
///
/// As many copies as may go in a day lose what they said, and no more.
#[test]
fn a_copy_settled_with_its_memory_counts_for_the_day() {
    const N: u64 = 16;
    const MOST: usize = 2;
    let mut d = owner("settled-counts", 2);
    for n in 1..=N {
        d[0].write(n, "one");
    }
    sync(&mut d, 0, 1);
    for n in 1..=N {
        d[0].write(n, &word(n));
        d[1].write(n, &word(N + n));
    }
    sync(&mut d, 0, 1);
    sync(&mut d, 0, 1);
    let (a, h) = two(&mut d, 0, 1);
    let all = copies(a);
    let of: Vec<(u64, String)> = (1..=N).map(|n| (n, all[&m(n)].clone())).collect();
    // Whichever of the two edits was drawn, its copy keeps a word of its own.
    let word_of = |copy: &String| {
        let kept = memory(a, copy)["content"]["body"].clone();
        kept.as_str().expect("a body").to_owned()
    };
    let words: Vec<String> = of.iter().map(|(_, copy)| word_of(copy)).collect();

    let restore = |n: u64| m(7000 + n);
    let forgets: Vec<PyValue> = of
        .iter()
        .map(|(n, copy)| {
            Forget::signed(
                &h.key,
                &split_id(copy, &restore(*n), 2, &[m(*n)]),
                &instant(AT),
            )
        })
        .map(|forget| forget.expect("signed").sent())
        .collect();
    let terms = Terms::of(LIMITS, Some("sync"));
    a.store
        .take_forgets(&mut provider(), &forgets, terms)
        .expect("forgets");
    let mut sent = Vec::new();
    for (n, copy) in &of {
        let (mut whole, kept) = (memory(h, &m(*n)), memory(h, copy));
        let salt = kept["salt"].as_str().expect("a salt");
        let said = Some((salt, &kept["content"], 2));
        let row = signed(&h.key, &m(*n), &restore(*n), [&[copy], &[]], said);
        let edit = rows(&mut whole)
            .iter()
            .find(|row| row["body"]["id"] == json!(copy));
        let root = edit.expect("the edit")["body"]["parents"][0].clone();
        rows(&mut whole).retain(|row| [&json!(copy), &root].contains(&&row["body"]["id"]));
        rows(&mut whole).push(row);
        whole["content"] = kept["content"].clone();
        whole["salt"] = json!(salt);
        sent.push(whole);
    }
    takes(a, &sent, MOST as i64);
    let mut sent = Vec::new();
    for (n, copy) in &of {
        let mut kept = memory(a, copy);
        let (head, salt) = (text_id(&kept), salt());
        kept["content"]["body"] = json!("nothing");
        let said = Some((salt.as_str(), &kept["content"], 0));
        let row = signed(&h.key, copy, &m(8000 + n), [&[&head], &[]], said);
        rows(&mut kept).push(row);
        kept["salt"] = json!(salt);
        sent.push(kept);
    }
    takes(a, &sent, MOST as i64);
    let gone = of.iter().zip(&words).filter(|((_, copy), word)| {
        let said = format!(
            "SELECT mac FROM log WHERE kind = 'memory_put' AND payload LIKE '%{copy}%' \
             AND payload LIKE '%{word}%'"
        );
        a.texts(&said).is_empty()
    });
    // A memory that takes the text back counts as well.
    let gone = gone.count();
    assert!((1..=MOST).contains(&gone), "{gone} of {}", of.len());
}

/// The text of an edit comes to say the highest number. The owner removes the
/// memory and restores it, and the text is kept as a copy.
#[test]
fn the_highest_number_stops_no_split() {
    for run in 0..6 {
        let mut d = owner(&format!("highest-{run}"), 3);
        d[0].write(1, HALL);
        sync(&mut d, 0, 1);
        sync(&mut d, 0, 2);
        d[0].write(1, ATTIC);
        d[1].write(1, CELLAR);
        sync(&mut d, 0, 2);
        let mut sent = memory(&d[2], &m(1));
        let (head, root) = (text_id(&sent), m(6000));
        let salt = sent["salt"].as_str().expect("a salt").to_owned();
        let said = Some((salt.as_str(), &sent["content"], 1 << 24));
        let key = &d[2].key;
        let first = signed(key, &m(1), &root, [&[], &[&m(999)]], said);
        let both = agree_id(&m(1), &head, &root);
        let both = signed(key, &m(1), &both, [&[&head, &root], &[]], None);
        rows(&mut sent).extend([first, both]);
        let took = takes(&mut d[0], &[sent], 0);
        assert!(!matches!(took[0], Took::Refused(_)), "{took:?}");

        let store = &mut d[0].store;
        store
            .tombstone(&mut provider(), &m(1), "stale", None, None)
            .expect("removed");
        d[0].gives(&BTreeMap::new());
        let store = &mut d[0].store;
        store
            .restore(&mut provider(), &m(1), None, Relink::default())
            .expect("restored");
        d[0].gives(&BTreeMap::new());
        for _ in 0..3 {
            sync(&mut d, 0, 1);
        }
        assert_eq!(d[0].all(), d[1].all(), "run {run}");
        let says = d[1].texts("SELECT body FROM memories ORDER BY body");
        assert_eq!(says, [ATTIC, CELLAR], "run {run}");
    }
}

/// B edits a copy that stands at a forgotten text, and before the next
/// exchange the memory it was split off arrives.
#[test]
fn a_forgotten_text_goes_when_its_copy_was_edited_meanwhile() {
    const WORD: &str = "quaggazephyr";
    for run in 0..60 {
        let mut d = owner(&format!("edited-{run}"), 3);
        d[0].write(1, HALL);
        sync(&mut d, 0, 1);
        sync(&mut d, 0, 2);
        d[0].write(1, ATTIC);
        d[1].write(1, CELLAR);
        // The last device stays at the attic.
        sync(&mut d, 0, 2);
        sync(&mut d, 0, 1);
        let Some(copy) = copies(&d[1]).get(&m(1)).cloned() else {
            continue;
        };
        if memory(&d[1], &copy)["content"]["body"] != json!(ATTIC) {
            continue;
        }
        let edits = |d: &mut Paired, body: &str| {
            let record = json!({
                "id": copy, "body": body, "scopes": ["global"], "confidence": "high",
                "source": "explicit-statement", "created": AT, "updated": AT,
            });
            let record = common::bulk::memory(&record);
            d.store
                .put_memory(&mut provider(), &record, Put::default())
                .expect("put");
        };
        edits(&mut d[1], WORD);
        d[1].gives(&BTreeMap::new());
        let said = d[1].heads()[&copy].clone();
        d[1].forget_ids(&[said]);
        assert!(d[1].holds(WORD) > 0, "it still stands at it");
        let heads = d[1].heads();
        let sent = d[2].gives(&heads);
        edits(&mut d[1], "all clear");
        d[1].takes(&Sent {
            forgets: Vec::new(),
            memories: sent.memories,
        });
        sync(&mut d, 1, 2);
        assert_eq!(d[1].holds(WORD), 0);
        return;
    }
    panic!("the draw never went that way");
}

/// A listed device keeps a memory under the id of an edit, as a copy of as
/// many as may be, so what a copy of that edit would be fits in none. The
/// memory of the edit still arrives.
#[test]
fn a_copy_that_cannot_be_settled_holds_up_no_memory() {
    let mut d = owner("not-settled", 3);
    d[0].write(1, HALL);
    sync(&mut d, 0, 1);
    sync(&mut d, 0, 2);
    d[0].write(1, ATTIC);
    d[1].write(1, CELLAR);
    sync(&mut d, 0, 2);
    let sent = memory(&d[2], &m(1));
    let edit = text_id(&sent);
    let salt = sent["salt"].as_str().expect("a salt");
    let from: Vec<String> = (0..16).map(|n| m(5000 + n)).collect();
    let from: Vec<&str> = from.iter().map(String::as_str).collect();
    let said = Some((salt, &sent["content"], 0));
    let row = signed(&d[2].key, &edit, &m(6001), [&[], &from], said);
    let copy = json!({
        "memory_id": edit, "versions": [row], "content": sent["content"], "salt": salt,
    });
    assert_eq!(takes(&mut d[1], &[copy], 0), [Took::Stored]);
    let store = &mut d[0].store;
    store
        .tombstone(&mut provider(), &m(1), "stale", None, None)
        .expect("removed");
    for _ in 0..2 {
        sync(&mut d, 0, 1);
    }
    assert_eq!(d[0].all().get(&m(1)), d[1].all().get(&m(1)));
}

/// The rows with which the memory `id` comes to say that `n` devices settled
/// one edit apart, each in a version of its own. Each of these can be held as
/// a copy.
fn settled_apart(key: &DeviceKey, base: &Value, n: u64, said: &Value) -> (Value, Vec<String>) {
    let (id, root) = (m(1), text_id(base));
    let (edit, other) = (m(100), m(200));
    let own = salt();
    let text = |id: &str, content: &Value, own: &str| {
        signed(key, &m(1), id, [&[&root], &[]], Some((own, content, 0)))
    };
    let mut stands = base["content"].clone();
    stands["body"] = json!("another");
    let mut whole = base.clone();
    let of_edit = text(&edit, said, &own);
    rows(&mut whole).extend([of_edit, text(&other, &stands, &own)]);
    let (mut head, mut names) = (other.clone(), Vec::new());
    for n in 0..n {
        let same = m(300 + n);
        let both = agree_id(&id, &edit, &same);
        let merged = merge_id(&id, &other, &both);
        let none = [
            (both.clone(), [edit.clone(), same.clone()]),
            (merged.clone(), [other.clone(), both.clone()]),
        ];
        rows(&mut whole).push(text(&same, said, &salt()));
        for (version, [a, b]) in &none {
            rows(&mut whole).push(signed(key, &id, version, [&[a, b], &[]], None));
        }
        if n > 0 {
            let joined = merge_id(&id, &head, &merged);
            let of: [&str; 2] = [&head, &merged];
            rows(&mut whole).push(signed(key, &id, &joined, [&of, &[]], None));
            head = joined;
        } else {
            head = merged;
        }
        names.push(both);
    }
    whole["content"] = stands;
    whole["salt"] = json!(own);
    (whole, names)
}

/// Forty copies are held of one edit. A few hundred bytes that remove it do
/// not have all of them written again.
#[test]
fn a_small_message_settles_few_copies() {
    let mut d = owner("few-copies", 2);
    d[0].write(1, "the kettle");
    sync(&mut d, 0, 1);
    let (a, h) = two(&mut d, 0, 1);
    let base = memory(h, &m(1));
    let mut said = base["content"].clone();
    said["body"] = json!("k".repeat(1900));
    let (whole, names) = settled_apart(&h.key, &base, 40, &said);
    let salt = whole["salt"].as_str().expect("a salt").to_owned();
    let took = takes(a, std::slice::from_ref(&whole), 0);
    assert!(!matches!(took[0], Took::Refused(_)), "{took:?}");
    let kept = |copy: &String| {
        let of = Some((salt.as_str(), &said, 0));
        let id = split_id(copy, &m(100), 0, &[m(1)]);
        let row = signed(&h.key, copy, &id, [&[], &[&m(1)]], of);
        json!({"memory_id": copy, "versions": [row], "content": said, "salt": salt})
    };
    let copies: Vec<Value> = names.iter().map(kept).collect();
    let took = takes(a, &copies, 0);
    assert!(took.iter().all(|took| !matches!(took, Took::Refused(_))));

    let mut gone = said.clone();
    gone["removed"] = json!({"at": "2001-02-03T04:00:00.500000Z", "reason": "stale"});
    let mut sent = base.clone();
    let edit = rows(&mut whole.clone())[rows(&mut base.clone()).len()].clone();
    let of = Some((salt.as_str(), &gone, 1));
    let removal = signed(&h.key, &m(1), &m(900), [&[&m(100)], &[]], of);
    rows(&mut sent).extend([edit, removal]);
    sent["content"] = gone;
    sent["salt"] = json!(salt);
    let took = takes(a, &[sent], 0);
    assert!(!matches!(took[0], Took::Refused(_)), "{took:?}");
    let removed = a.texts("SELECT id FROM tombstones").len();
    assert!((1..=8).contains(&removed), "{removed} were");
}

/// What the memories say, and which are removed.
fn bodies(d: &Paired) -> Vec<String> {
    d.texts(
        "SELECT body FROM memories WHERE body LIKE 'the kettle%' \
             UNION ALL SELECT body || ' (removed)' FROM tombstones ORDER BY 1",
    )
}

fn removed(body: &str) -> String {
    format!("{body} (removed)")
}

fn removes(d: &mut Paired, id: &str) {
    d.store
        .tombstone(&mut provider(), id, "stale", None, None)
        .expect("removed");
    d.gives(&BTreeMap::new());
}

/// The first two devices settled two edits, and the attic is the copy. The
/// others stand at the attic. None where the draw went the other way.
fn with_copy(name: &str, run: usize, n: usize) -> Option<(Vec<Paired>, String)> {
    let mut d = owner(&format!("{name}-{run}"), n);
    d[0].write(1, HALL);
    for o in 1..n {
        sync(&mut d, 0, o);
    }
    d[0].write(1, ATTIC);
    d[1].write(1, CELLAR);
    for o in 2..n {
        sync(&mut d, 0, o);
    }
    sync(&mut d, 0, 1);
    let copy = copies(&d[0]).get(&m(1)).cloned()?;
    (memory(&d[0], &copy)["content"]["body"] == json!(ATTIC)).then_some((d, copy))
}

/// A removal comes at the end of a message with `junk` small memories that
/// have the store read much. What the two devices that go on then say.
fn crowded(junk: usize) -> Vec<String> {
    for run in 0..40 {
        let Some((mut d, _)) = with_copy(&format!("crowd{junk}"), run, 3) else {
            continue;
        };
        for n in 0..16 {
            d[0].write(3000 + n, "x");
        }
        d[0].gives(&BTreeMap::new());
        removes(&mut d[2], &m(1));
        let m1 = memory(&d[2], &m(1));
        let mut content = memory(&d[0], &m(3000))["content"].clone();
        content["confidence"] = json!("low");
        let from: Vec<String> = (0..16).map(|n| m(3000 + n)).collect();
        let from: Vec<&str> = from.iter().map(String::as_str).collect();
        let mut sent = Vec::new();
        for k in 0..junk as u64 {
            let s = salt();
            let row = signed(
                &d[2].key,
                &m(4000 + k),
                &m(9000 + k),
                [&[], &from],
                Some((&s, &content, 0)),
            );
            sent.push(
                json!({"memory_id": m(4000 + k), "versions": [row], "content": content, "salt": s}),
            );
        }
        sent.push(m1);
        let took = takes(&mut d[0], &sent, 0);
        if let Some(Took::Refused(why)) = took.last() {
            assert!(why.contains("another exchange"), "{why}");
            takes(&mut d[0], &sent[junk..], 0);
        }
        // The device that removed it is gone; the others go on.
        for _ in 0..3 {
            sync(&mut d, 0, 1);
        }
        assert_eq!(bodies(&d[0]), bodies(&d[1]));
        return bodies(&d[0]);
    }
    panic!("draw");
}

#[test]
fn a_removal_reaches_the_copy_from_a_full_message() {
    for junk in [0, 62] {
        assert_eq!(crowded(junk), [removed(ATTIC), CELLAR.to_owned()]);
    }
}

/// H sends the memory with one more first version, which says that it was
/// split off the memory that a copy of the edit would be.
#[test]
fn a_copy_that_cannot_be_made_holds_up_no_memory() {
    let mut bad = Vec::new();
    for run in 0..5 {
        let mut d = owner(&format!("made-{run}"), 3);
        d[0].write(1, HALL);
        sync(&mut d, 0, 1);
        sync(&mut d, 0, 2);
        d[0].write(1, ATTIC);
        d[1].write(1, CELLAR);
        sync(&mut d, 0, 2);
        d[1].gives(&BTreeMap::new());
        let edits = [d[0].heads()[&m(1)].clone(), d[1].heads()[&m(1)].clone()];
        let mut sent = memory(&d[2], &m(1));
        let (head, root) = (text_id(&sent), m(6000));
        let s = sent["salt"].as_str().expect("salt").to_owned();
        let key = &d[2].key;
        let first = signed(
            key,
            &m(1),
            &root,
            [&[], &[&edits[0], &edits[1]]],
            Some((&s, &sent["content"], 0)),
        );
        let both = agree_id(&m(1), &head, &root);
        let both = signed(key, &m(1), &both, [&[&head, &root], &[]], None);
        rows(&mut sent).extend([first, both]);
        let took = takes(&mut d[0], &[sent], 0);
        assert_eq!(took, [Took::Stored], "H's");
        let sent = memory(&d[1], &m(1));
        let took = takes(&mut d[0], &[sent], 0);
        for _ in 0..3 {
            sync(&mut d, 0, 1);
        }
        if d[0].all() != d[1].all() {
            bad.push((took, bodies(&d[0]), bodies(&d[1])));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The count of the text is 2^24 by H's word. Then its owner removes it on a
/// device that has not heard of the copy.
fn removed_at(count: u32) -> Vec<String> {
    for run in 0..40 {
        let mut d = owner(&format!("cut{count}-{run}"), 4);
        d[0].write(1, HALL);
        for o in 1..4 {
            sync(&mut d, 0, o);
        }
        d[0].write(1, ATTIC);
        d[1].write(1, CELLAR);
        sync(&mut d, 0, 2);
        let mut sent = memory(&d[2], &m(1));
        let (head, root) = (text_id(&sent), m(6000));
        let s = sent["salt"].as_str().expect("salt").to_owned();
        let key = &d[2].key;
        let first = signed(
            key,
            &m(1),
            &root,
            [&[], &[&m(999)]],
            Some((&s, &sent["content"], count)),
        );
        let both = agree_id(&m(1), &head, &root);
        let both = signed(key, &m(1), &both, [&[&head, &root], &[]], None);
        let agreed = agree_id(&m(1), &head, &root);
        let again = signed(
            key,
            &m(1),
            &m(6100),
            [&[&agreed], &[]],
            Some((&s, &sent["content"], count + 2)),
        );
        rows(&mut sent).extend([first, both, again]);
        assert_eq!(takes(&mut d[0], &[sent], 0), [Took::Stored]);
        sync(&mut d, 0, 3);
        sync(&mut d, 0, 1);
        let copy = copies(&d[0])
            .into_values()
            .find(|c| memory(&d[0], c)["content"]["body"] == json!(ATTIC));
        let Some(copy) = copy else { continue };
        if copy == m(1) || memory(&d[0], &m(1))["content"]["body"] == json!(ATTIC) {
            continue;
        }
        // d3, the owner's, never met the copy.
        removes(&mut d[3], &m(1));
        for _ in 0..2 {
            sync(&mut d, 0, 3);
            sync(&mut d, 0, 1);
            sync(&mut d, 1, 3);
        }
        assert_eq!(bodies(&d[0]), bodies(&d[3]));
        return bodies(&d[0]);
    }
    panic!("draw");
}
#[test]
fn a_removal_reaches_the_copy_at_the_highest_number() {
    for number in [2, 1 << 24] {
        assert_eq!(removed_at(number), [removed(ATTIC), CELLAR.to_owned()]);
    }
}

/// Eight copies that are removed already need nothing, and one is in force.
fn decoys(n: usize) -> bool {
    let mut d = owner(&format!("decoys-{n}"), 2);
    d[0].write(1, "the kettle");
    sync(&mut d, 0, 1);
    let (a, h) = two(&mut d, 0, 1);
    let base = memory(h, &m(1));
    let mut said = base["content"].clone();
    said["body"] = json!("the text");
    let (whole, mut names) = settled_apart(&h.key, &base, 9, &said);
    names.sort();
    let s = whole["salt"].as_str().expect("a salt").to_owned();
    takes(a, std::slice::from_ref(&whole), 0);
    let mut gone = said.clone();
    gone["removed"] = json!({"at": "2001-02-03T04:00:00.500000Z", "reason": "stale"});
    let real = names[8].clone();
    let kept: Vec<Value> = names[8 - n..]
        .iter()
        .map(|copy| {
            let (said, c) = if *copy == real {
                (&said, 0)
            } else {
                (&gone, 1)
            };
            let row = signed(
                &h.key,
                copy,
                &split_id(copy, &m(100), c, &[m(1)]),
                [&[], &[&m(1)]],
                Some((s.as_str(), said, c)),
            );
            json!({"memory_id": copy, "versions": [row], "content": said, "salt": s})
        })
        .collect();
    let took = takes(a, &kept, 0);
    assert!(
        took.iter().all(|t| !matches!(t, Took::Refused(_))),
        "{took:?}"
    );
    let mut sent = base.clone();
    let edit = rows(&mut whole.clone())[rows(&mut base.clone()).len()].clone();
    let removal = signed(
        &h.key,
        &m(1),
        &m(900),
        [&[&m(100)], &[]],
        Some((s.as_str(), &gone, 1)),
    );
    rows(&mut sent).extend([edit, removal]);
    sent["content"] = gone;
    sent["salt"] = json!(s);
    let took = takes(a, &[sent], 0);
    assert!(!matches!(took[0], Took::Refused(_)), "{took:?}");
    a.texts("SELECT id FROM tombstones").contains(&real)
}
#[test]
fn a_removal_reaches_a_copy_beside_eight_that_need_nothing() {
    assert!(decoys(7) && decoys(8));
}

/// A copy that is past the day holds its memory back; the owner is shown what
/// it is and can allow it; nothing of it stays before.
#[test]
fn held_with_its_copy_is_shown_undone_and_can_be_allowed() {
    for run in 0..40 {
        let Some((mut d, copy)) = with_copy("held", run, 3) else {
            continue;
        };
        for n in 50..52 {
            d[0].write(n, "spare");
        }
        d[0].gives(&BTreeMap::new());
        let of = |ids: &[String], d: &Paired| -> Vec<PyValue> {
            ids.iter()
                .map(|id| Forget::signed(&d.key, id, &instant(AT)).expect("s").sent())
                .collect()
        };
        let limits = Limits {
            max_forgotten: 1,
            ..LIMITS
        };
        removes(&mut d[2], &m(1));
        let r = d[2].heads()[&m(1)].clone();
        let one = of(&[m(50), split_id(&copy, &r, 1, &[m(1)])], &d[2]);
        d[0].store
            .take_forgets(&mut provider(), &one, Terms::of(limits, None))
            .expect("forgets");
        let sent = memory(&d[2], &m(1));
        let sent = [payload(&sent.to_string())];
        let before = (
            d[0].all(),
            d[0].heads(),
            d[0].texts("SELECT count(*) || max(mac) FROM log"),
        );
        let got = d[0]
            .store
            .take_memories(&mut provider(), &sent, Terms::of(limits, None))
            .expect("t")
            .0;
        assert!(matches!(got.memories[0], Took::Refused(_)));
        assert_eq!(
            before,
            (
                d[0].all(),
                d[0].heads(),
                d[0].texts("SELECT count(*) || max(mac) FROM log")
            )
        );
        assert!(got.held_back.memories().contains(&copy));
        let terms = Terms {
            allowed: Some(&got.held_back),
            ..Terms::of(limits, None)
        };
        let again = d[0]
            .store
            .take_memories(&mut provider(), &sent, terms)
            .expect("t")
            .0;
        assert!(!matches!(again.memories[0], Took::Refused(_)));
        return;
    }
    panic!("draw");
}

/// Eight copies that nobody can settle, first by id, and one in force.
#[test]
fn a_removal_reaches_a_copy_beside_eight_that_cannot_be_settled() {
    let mut d = owner("bad-decoys", 2);
    d[0].write(1, "the kettle");
    sync(&mut d, 0, 1);
    let (a, h) = two(&mut d, 0, 1);
    let base = memory(h, &m(1));
    let mut said = base["content"].clone();
    said["body"] = json!("the text");
    let (whole, mut names) = settled_apart(&h.key, &base, 9, &said);
    names.sort();
    let s = whole["salt"].as_str().expect("a salt").to_owned();
    takes(a, std::slice::from_ref(&whole), 0);
    let real = names[8].clone();
    let from: Vec<String> = (0..16).map(|n| m(5000 + n)).collect();
    let from: Vec<&str> = from.iter().map(String::as_str).collect();
    let kept: Vec<Value> = names
        .iter()
        .enumerate()
        .map(|(n, copy)| {
            let root = if *copy == real {
                split_id(copy, &m(100), 0, &[m(1)])
            } else {
                m(6000 + n as u64)
            };
            let one = [m(1)];
            let one: Vec<&str> = one.iter().map(String::as_str).collect();
            let row = signed(
                &h.key,
                copy,
                &root,
                [&[], if *copy == real { &one } else { &from }],
                Some((s.as_str(), &said, 0)),
            );
            json!({"memory_id": copy, "versions": [row], "content": said, "salt": s})
        })
        .collect();
    let took = takes(a, &kept, 0);
    assert!(
        took.iter().all(|t| !matches!(t, Took::Refused(_))),
        "{took:?}"
    );
    let mut gone = said.clone();
    gone["removed"] = json!({"at": "2001-02-03T04:00:00.500000Z", "reason": "stale"});
    let mut sent = base.clone();
    let edit = rows(&mut whole.clone())[rows(&mut base.clone()).len()].clone();
    let removal = signed(
        &h.key,
        &m(1),
        &m(900),
        [&[&m(100)], &[]],
        Some((s.as_str(), &gone, 1)),
    );
    rows(&mut sent).extend([edit, removal]);
    sent["content"] = gone;
    sent["salt"] = json!(s);
    let took = takes(a, &[sent], 0);
    assert!(!matches!(took[0], Took::Refused(_)), "{took:?}");
    assert!(
        a.texts("SELECT id FROM tombstones").contains(&real),
        "the removal is lost"
    );
}
