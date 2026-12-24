//! What a memory still says when the owner was told that it stays, and what a
//! few bytes can have the store read: found by the last review of the limit
//! on what other devices erase.

mod common;

use std::ops::RangeInclusive;
use std::path::Path;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::brake::{Loss, Shown};
use bettermemory_core::store::exchange::Allowed;
use bettermemory_core::store::received::{Limits, Terms, Took};
use bettermemory_core::store::writers::Put;
use bettermemory_core::sync::device::DeviceKey;
use bettermemory_core::sync::history::{merge_id, split_id};
use bettermemory_core::sync::rows::{Forget, Salt};
use common::brake::{
    against, all, ask, edited, forget, give, holding, meet, row, text_id, value, word, BRAKE,
    DAY_AFTER,
};
use common::paired::{m, provider, unpaired, Paired, AT};
use common::written::instant;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn track(d: &mut Paired) {
    d.store
        .track_versions(&mut provider(), None)
        .expect("tracked");
}

fn said(n: u64, when: &str) -> String {
    format!("zq{when}{n:03}zq")
}

/// Of how many of the memories `1..=most` is that text in the store?
fn left(d: &Paired, most: u64, when: &str) -> usize {
    (1..=most).filter(|n| d.holds(&said(*n, when)) > 0).count()
}

/// Give each of the memories `of` some `most` versions more. They only have to
/// be there to be counted and read.
fn many_versions(d: &Paired, of: RangeInclusive<u64>, most: usize) {
    many(&d.file, &of.collect::<Vec<_>>(), most);
}

fn many(file: &Path, of: &[u64], most: usize) {
    let conn = rusqlite::Connection::open(file).expect("open");
    let sql =
        "SELECT group_concat(name, ', ') FROM pragma_table_info('versions') WHERE name != 'id'";
    let columns: String = conn.query_row(sql, [], |row| row.get(0)).expect("columns");
    let sql = format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?2) \
         INSERT INTO versions (id, {columns}) \
         SELECT v.memory_id || i, {columns} FROM n, \
         (SELECT * FROM versions WHERE memory_id = ?1 LIMIT 1) v"
    );
    for n in of {
        conn.execute(&sql, rusqlite::params![m(*n), most as i64])
            .expect("rows");
    }
}

fn rank(id: &str) -> [u8; 32] {
    Sha256::digest(id.as_bytes()).into()
}

/// The new memory `n` with the first text `at`, said to be a copy of all `of`.
fn copy_at(key: &DeviceKey, n: u64, at: &str, of: Vec<String>, content: &Value) -> Value {
    let salt = Salt::draw().expect("salt");
    let root = row(key, &m(n), at.to_owned(), vec![], of, Some((salt, content)));
    json!({"memory_id": m(n), "versions": [root], "content": content, "salt": salt.to_hex()})
}

/// `memory` as it is, and said to be a copy of all `of` as well.
fn a_copy_of(key: &DeviceKey, n: u64, mut memory: Value, of: Vec<String>) -> Value {
    let (own, root) = (text_id(&memory), m(5000 + n));
    let salt = Salt::draw().expect("salt");
    let text = Some((salt, &memory["content"]));
    let first = row(key, &m(n), root.clone(), vec![], of, text);
    let merged = merge_id(&m(n), &own, &root);
    let merged = row(key, &m(n), merged, vec![own, root], vec![], None);
    let versions = memory["versions"].as_array_mut().expect("a list");
    versions.extend([first, merged]);
    memory
}

/// The owner is told that what forty memories say now stays, and says yes.
/// It is in the store after an edit of each, and also once the owner edits
/// the four that the forgets are about.
#[test]
fn what_the_owner_was_told_stays() {
    let mut d = unpaired("bs-told");
    d.write_words(44);
    track(&mut d);
    for n in 1..=40 {
        d.write(n, &said(n, "now"));
    }
    let mut texts = Vec::new();
    let report = against(&mut d, |key, end| {
        let have = all(end, 44);
        texts = (41..=44).map(|n| text_id(&have[n - 1])).collect();
        let copies = (41..=44_u64).map(|n| {
            let of = (1..=10).map(|k| m((n - 41) * 10 + k)).collect();
            a_copy_of(key, n, have[n as usize - 1].clone(), of)
        });
        assert_eq!(give(end, copies.collect()), 0);
        ask(end, &json!({"kind": "forgotten", "ids": texts}));
    });
    let shown = report.held_back;
    let stays = shown.iter().filter(|(_, loss, _)| *loss == Loss::Earlier);
    assert_eq!((shown.memories().len(), stays.count()), (44, 40));
    let key = DeviceKey::from_seed(&[7; 32]);
    let signed = |id: &String| Forget::signed(&key, id, &instant(AT)).expect("signed");
    let rows: Vec<PyValue> = texts.iter().map(|id| signed(id).sent()).collect();
    let terms = Terms {
        allowed: Some(&shown),
        ..Terms::of(BRAKE, None)
    };
    let taken = d.store.take_forgets(&mut provider(), &rows, terms);
    assert_eq!(taken.expect("taken").0.ids.len(), 4);
    assert_eq!((left(&d, 40, "now"), left(&d, 40, "own")), (40, 0));
    against(&mut d, |key, end| {
        let have = (1..).zip(all(end, 40));
        let edits = have.map(|(n, one)| edited(key, n, one, m(9000 + n)));
        assert_eq!(give(end, edits.collect()), 0);
    });
    for n in 41..=44 {
        d.write(n, "the owner's next words");
    }
    track(&mut d);
    assert_eq!(left(&d, 40, "now"), 40);
    // The text of the four themselves is gone.
    assert_eq!(
        (41..=44).filter(|n| d.holds(&said(*n, "own")) > 0).count(),
        0
    );
    d.sound();
}

/// A copy arrives at a text that was forgotten before. The earlier texts of
/// what it was split off go with it, counted, and not later, when it moves on:
/// then they could be texts written since.
#[test]
fn what_goes_with_a_copy_goes_when_it_arrives() {
    let mut d = unpaired("bs-arrives");
    d.write_words(5);
    track(&mut d);
    for n in 1..=5 {
        d.write(n, &said(n, "now"));
    }
    against(&mut d, |key, end| {
        let content = all(end, 1)[0]["content"].clone();
        forget(key, end, &m(700));
        let of = (1..=5).map(m).collect();
        assert_eq!(give(end, vec![copy_at(key, 900, &m(700), of, &content)]), 0);
    });
    assert_eq!((left(&d, 5, "own"), left(&d, 5, "now")), (0, 5));
    let count = d.limit_row();
    for n in (1..=5).chain([900]) {
        assert!(count.contains(&m(n)), "{count}");
        d.write(n, &said(n, "new"));
    }
    track(&mut d);
    assert_eq!((left(&d, 5, "now"), left(&d, 5, "new")), (5, 5));
    assert_eq!(d.limit_row(), count);
    d.sound();
}

/// A copy stands at a forgotten text, and the owner edits it. Before that edit
/// has a version they forget what the copy links to, which gives it one, and
/// the text goes. What the copy was split off has the link as well. It lost
/// its earlier texts before, and keeps those written since.
#[test]
fn a_link_that_goes_takes_no_text_of_others() {
    let mut d = unpaired("bs-link");
    d.write_words(6);
    let links = |d: &mut Paired, n: u64, body: &str| {
        let record = json!({"id": m(n), "body": body, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement",
            "links": [{"type": "extends", "target_id": m(6), "note": "why"}],
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        let record = common::bulk::memory(&record);
        d.store
            .put_memory(&mut provider(), &record, Put::default())
            .expect("put");
    };
    links(&mut d, 7, "see the ladder");
    track(&mut d);
    against(&mut d, |key, end| {
        let content = all(end, 7)[6]["content"].clone();
        forget(key, end, &m(700));
        let of = (1..=5).map(m).collect();
        assert_eq!(give(end, vec![copy_at(key, 900, &m(700), of, &content)]), 0);
    });
    for when in ["now", "new"] {
        for n in 1..=5 {
            // Not all of them, as a device can claim any.
            if n < 4 {
                links(&mut d, n, &said(n, when));
            } else {
                d.write(n, &said(n, when));
            }
        }
        track(&mut d);
    }
    links(&mut d, 900, "see the steps");
    d.forget_ids(&[m(6)]);
    let links = d.texts("SELECT target_id FROM memory_links");
    assert_eq!(links, Vec::<String>::new());
    assert_eq!((left(&d, 5, "now"), left(&d, 5, "new")), (5, 5));
    d.sound();
}

/// An entry of a few bytes has all versions of a long memory read. One
/// message can ask for that only so often, whatever it asks about.
#[test]
fn few_bytes_do_not_have_much_read() {
    let mut d = unpaired("bs-bytes");
    d.write_words(6);
    track(&mut d);
    let file = &d.file.clone();
    let mut heard = Vec::new();
    against(&mut d, |key, end| {
        let have: Vec<Value> = (4..=6)
            .map(|n| {
                let want = json!({"kind": "memories", "memories": [], "want": [m(n)]});
                ask(end, &want)["memories"][0].clone()
            })
            .collect();
        many(file, &(1..=3).collect::<Vec<_>>(), 9000);
        let id = |n: u64| json!({"memory_id": m(n)});
        let edit = edited(key, 4, have[0].clone(), m(9004));
        let sent = json!({"kind": "memories", "want": [],
            "memories": [id(1), id(1), id(2), id(3), edit, edit]});
        heard.push(ask(end, &sent)["refused"].clone());
        let sent = json!({"kind": "memories", "want": [], "memories": [id(3)]});
        heard.push(ask(end, &sent)["refused"].clone());
        // As many versions as came with it are read anyway.
        let whole = |n: u64| json!({"memory_id": m(n), "versions": vec![0; 9000]});
        let sent =
            json!({"kind": "memories", "want": [], "memories": [whole(1), whole(2), whole(3)]});
        heard.push(ask(end, &sent)["refused"].clone());
    });
    println!("{heard:?}");
    let why = |of: &Value| -> Vec<String> {
        let all = of.as_array().expect("a list").iter();
        all.map(|one| one[1].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    let (first, then) = (why(&heard[0]), why(&heard[1]));
    let is = |why: &String, what: &str| assert!(why.contains(what), "{first:?} {then:?}");
    for (at, what) in ["versions", "twice", "versions", "another exchange", "twice"]
        .into_iter()
        .enumerate()
    {
        is(&first[at], what);
    }
    assert_eq!((first.len(), then.len()), (5, 1));
    is(&then[0], "versions");
    let whole = why(&heard[2]);
    assert_eq!(whole.len(), 3);
    let read = whole.iter().all(|why| !why.contains("another exchange"));
    assert!(read, "{whole:?}");
    assert_eq!(d.words_left(6), 6);
}

/// Thirty memories wait for a yes to what they said before. Their owner says
/// it, and in the same exchange edits arrive that were made apart from what
/// they say now. That text goes to a copy, and with it from the memory: more
/// than the yes was for, so those edits count, and the last ten wait.
#[test]
fn a_yes_to_earlier_texts_lets_no_edit_take_the_last() {
    let mut d = unpaired("bs-yes-before");
    d.write_words(30);
    track(&mut d);
    let mut olds = Vec::new();
    let mut edits: Vec<(u64, Value)> = Vec::new();
    against(&mut d, |_, end| {
        let have = all(end, 30);
        olds = have.iter().map(text_id).collect();
        edits = (1..)
            .zip(&have)
            .map(|(n, one)| (n, one["content"].clone()))
            .collect();
    });
    let key = DeviceKey::from_seed(&[7; 32]);
    for n in 1..=30 {
        d.write(n, &said(n, "now"));
    }
    track(&mut d);
    let mut stands = Vec::new();
    against(&mut d, |_, end| {
        stands = all(end, 30).iter().map(text_id).collect()
    });
    let forget = |id: &String| {
        let forget = Forget::signed(&key, id, &instant(AT)).expect("signed");
        forget.sent()
    };
    let take = |d: &mut Paired, ids: &[String], yes: &Shown| {
        let rows: Vec<PyValue> = ids.iter().map(forget).collect();
        let terms = Terms {
            allowed: Some(yes),
            ..Terms::of(BRAKE, None)
        };
        let taken = d.store.take_forgets(&mut provider(), &rows, terms);
        taken.expect("taken").0.held_back.losses
    };
    let shown = take(&mut d, &olds, &Shown::default());
    assert_eq!(shown.memories().len(), 30);
    assert!(shown.iter().all(|(_, loss, _)| loss == Loss::Earlier));
    // The ids that the copies of what stands will have.
    let copies = (1..)
        .zip(&stands)
        .map(|(n, text)| split_id(text, text, 0, &[m(n)]));
    let copies: Vec<String> = copies.collect();
    assert!(take(&mut d, &copies, &shown).is_empty());
    let mut took = Vec::new();
    for ((n, content), stands) in edits.iter().zip(&stands) {
        // One that wins over what stands.
        let wins = (5_000_000 + n * 1000..)
            .map(m)
            .find(|id| rank(id) > rank(stands));
        let salt = Salt::draw().expect("salt");
        let text = Some((salt, content));
        let root = row(&key, &m(*n), wins.expect("one"), vec![], vec![], text);
        let one = json!({"memory_id": m(*n), "versions": [root], "content": content,
            "salt": salt.to_hex()});
        let terms = Terms {
            allowed: Some(&shown),
            ..Terms::of(BRAKE, None)
        };
        let one = common::written::payload(&one.to_string());
        let done = d.store.take_memories(&mut provider(), &[one], terms);
        let done = done.expect("taken").0;
        let refused = matches!(done.memories[0], Took::Refused(_));
        let of = done.held_back.iter().find(|(id, _, _)| **id == m(*n));
        assert_eq!(
            of.map(|(_, loss, _)| loss),
            refused.then_some(Loss::Current)
        );
        took.push(!refused);
    }
    assert_eq!(took.iter().filter(|took| **took).count(), 10);
    d.sound();
}

/// A memory says that it was split off its own first text, by whose name there
/// is another memory, a copy of a third. That third is forgotten, and the copy
/// goes with it. Of the first only that text goes, once its owner edits it.
#[test]
fn an_edit_takes_no_memory() {
    let mut d = unpaired("bs-own-copy");
    d.write_words(3);
    let report = against(&mut d, |key, end| {
        let content = all(end, 3)[0]["content"].clone();
        let named = copy_at(key, 700, &m(701), vec![m(2)], &content);
        let own = copy_at(key, 50, &m(700), vec![], &content);
        let own = a_copy_of(key, 50, own, vec![m(700)]);
        assert_eq!(give(end, vec![named, own]), 0);
        forget(key, end, &m(2));
    });
    assert!(report.held_back.is_empty());
    let held = |d: &Paired| d.texts("SELECT id FROM memories ORDER BY id");
    assert_eq!(held(&d), [m(1), m(3), m(50)]);
    d.write(50, "the owner's next words");
    track(&mut d);
    assert_eq!(held(&d), [m(1), m(3), m(50)]);
    d.sound();
}

/// The hub lacks fifteen of the sixty memories that one device forgot by
/// mistake. It holds back all sixty forgets: passed on, those fifteen would be
/// too few for the third device to ask about.
#[test]
fn a_mistake_is_not_passed_on_in_part() {
    let mut d = holding("bs-behind", 3, 45);
    for n in 46..=60 {
        d[2].write(n, &format!("kettle {n}"));
    }
    let none = Allowed::default();
    assert!(meet(&mut d, 1, 2, AT, &none)[0].same);
    d[1].forget_these(1..=60);
    let hub = meet(&mut d, 0, 1, AT, &none)[0].clone();
    assert_eq!(
        (hub.held_back.memories().len(), hub.forgets_held_back.len()),
        (45, 60)
    );
    assert!(hub.forgotten.is_empty());
    let third = meet(&mut d, 0, 2, AT, &none)[1].clone();
    assert!(third.held_back.is_empty() && third.forgotten.is_empty());
    assert_eq!((d[0].count(), d[2].count()), (60, 60));
    // The hub has those fifteen by now, and they would be few here as well.
    // The next day all of it waits still, and a yes to what was shown lets
    // all of it through.
    let hub = meet(&mut d, 0, 1, DAY_AFTER, &none)[0].clone();
    assert_eq!(
        (hub.held_back.memories().len(), hub.forgets_held_back.len()),
        (60, 60)
    );
    let yes = Allowed {
        here: hub.held_back,
        ..Allowed::default()
    };
    let hub = meet(&mut d, 0, 1, DAY_AFTER, &yes)[0].clone();
    assert_eq!((hub.forgotten.len(), d[0].count()), (60, 0));
    // Nothing is kept in mind of them.
    assert!(
        d[0].limit_row().contains("\"others\":[]"),
        "{}",
        d[0].limit_row()
    );
}

/// Another device names one forget that this store has, with those that are
/// too many. It is not held back, whatever stands at its text.
#[test]
fn what_is_forgotten_here_is_not_held_back() {
    let mut d = unpaired("bs-known");
    d.write_words(30);
    against(&mut d, |key, end| {
        let content = all(end, 1)[0]["content"].clone();
        forget(key, end, &m(700));
        assert_eq!(
            give(end, vec![copy_at(key, 50, &m(700), vec![], &content)]),
            0
        );
        let ids: Vec<String> = (1..=21).chain([700]).map(m).collect();
        let held = ask(end, &json!({"kind": "forgotten", "ids": ids}));
        let held = held["held_back"].as_array().expect("a list");
        assert_eq!(held.len(), 21);
        assert!(!held.contains(&json!(m(700))));
    });
}

/// Eleven texts are named that memories stand at, each with a copy that says
/// it was split off that text. The copies go, and those texts too.
#[test]
fn a_text_that_stands_is_shown_beside_its_copies() {
    let mut d = unpaired("bs-stands");
    d.write_words(22);
    let report = against(&mut d, |key, end| {
        let have = all(end, 22);
        let texts: Vec<String> = have[..11].iter().map(text_id).collect();
        let copies = (12..=22_u64).map(|n| {
            let of = vec![texts[n as usize - 12].clone()];
            a_copy_of(key, n, have[n as usize - 1].clone(), of)
        });
        assert_eq!(give(end, copies.collect()), 0);
        ask(end, &json!({"kind": "forgotten", "ids": texts}));
    });
    let of = |loss| report.held_back.iter().filter(|one| one.1 == loss).count();
    assert_eq!((of(Loss::Current), of(Loss::Whole)), (11, 11));
}

/// A memory moves on from a forgotten text with an edit from elsewhere. That
/// takes nothing of the many that say they were split off that text, and is
/// not refused for them.
#[test]
fn an_edit_from_elsewhere_takes_no_copy() {
    let mut d = unpaired("bs-own-copies");
    d.write_words(3);
    against(&mut d, |key, end| {
        let content = all(end, 3)[0]["content"].clone();
        let named = copy_at(key, 700, &m(701), vec![m(2)], &content);
        let own = copy_at(key, 50, &m(700), vec![], &content);
        let mut sent = vec![named, own.clone()];
        for n in 100..125 {
            sent.push(copy_at(key, n, &m(1000 + n), vec![m(700)], &content));
        }
        assert_eq!(give(end, sent), 0);
        assert_eq!(forget(key, end, &m(2))["refused"], json!([]));
        assert_eq!(give(end, vec![edited(key, 50, own, m(9050))]), 0);
    });
    assert_eq!(d.count(), 28);
    d.sound();
}

/// New memories say that they were split off long ones. Those are read only
/// where they say the same, and then no more than one message may have read.
#[test]
fn new_memories_have_no_long_ones_read() {
    let mut d = unpaired("bs-long-origins");
    d.write_words(4);
    let mut have = Vec::new();
    against(&mut d, |_, end| have = all(end, 4));
    many_versions(&d, 1..=3, 9000);
    against(&mut d, |key, end| {
        let of = |n: u64, from: u64, like: usize| {
            let content = &have[like]["content"];
            copy_at(key, n, &m(1000 + n), vec![m(from)], content)
        };
        let others = (1..=3).map(|n| of(100 + n, n, 3)).collect();
        assert_eq!(give(end, others), 0);
        let same = (1..=3).map(|n| of(200 + n, n, n as usize - 1)).collect();
        assert_eq!(give(end, same), 1);
    });
}

/// A memory that is new here has more copies at forgotten texts than one
/// message may have looks for what goes with them. It arrives all the same:
/// they are looked at together.
#[test]
fn many_copies_at_forgotten_texts_keep_no_memory_out() {
    let mut d = unpaired("bs-many-copies");
    d.write(1, "the kettle");
    let key = DeviceKey::from_seed(&[7; 32]);
    let mut content = Value::Null;
    against(&mut d, |key, end| {
        content = all(end, 1)[0]["content"].clone();
        for n in 0..101 {
            forget(key, end, &m(5000 + n));
        }
    });
    let limits = Limits {
        max_forgotten: 1000,
        ..BRAKE
    };
    let mut take = |sent: Vec<Value>| {
        let sent: Vec<PyValue> = sent
            .iter()
            .map(|one| common::written::payload(&one.to_string()))
            .collect();
        let taken = d
            .store
            .take_memories(&mut provider(), &sent, Terms::of(limits, None));
        let took = taken.expect("taken").0.memories;
        assert!(took.iter().all(|took| *took == Took::Stored), "{took:?}");
    };
    let copy = |n: u64| copy_at(&key, 6000 + n, &m(5000 + n), vec![m(900)], &content);
    take((0..50).map(copy).collect());
    take((50..101).map(copy).collect());
    take(vec![copy_at(&key, 900, &m(901), vec![], &content)]);
    d.sound();
}

/// Copies arrive at forgotten texts, each split off a long memory, whose
/// versions are read to see what goes with the text. That counts as well.
#[test]
fn copies_have_no_long_ones_read_over_and_over() {
    let mut d = unpaired("bs-long-sources");
    d.write_words(4);
    let mut content = Value::Null;
    against(&mut d, |_, end| content = all(end, 4)[3]["content"].clone());
    many_versions(&d, 1..=3, 9000);
    against(&mut d, |key, end| {
        let copies = (1..=3).map(|n| {
            forget(key, end, &m(700 + n));
            copy_at(key, 100 + n, &m(700 + n), vec![m(n)], &content)
        });
        let copies: Vec<Value> = copies.collect();
        assert_ne!(give(end, copies.clone()), 0);
        for copy in copies {
            assert_eq!(give(end, vec![copy]), 0);
        }
    });
}

/// Six hundred forgets, among them two of earlier texts of long memories. The
/// second that has a long memory read is for another message.
#[test]
fn forgets_have_few_long_ones_read() {
    let mut d = unpaired("bs-forgets");
    d.write(1, "the kettle");
    against(&mut d, |key, end| {
        let content = all(end, 1)[0]["content"].clone();
        for (n, at) in [(50, 2000), (51, 2500)] {
            let one = copy_at(key, n, &m(at), vec![], &content);
            assert_eq!(give(end, vec![edited(key, n, one, m(9000 + n))]), 0);
        }
    });
    many_versions(&d, 50..=51, 11_000);
    against(&mut d, |key, end| {
        let rows: Vec<Value> = (2000..2600)
            .map(|n| Forget::signed(key, &m(n), &instant(AT)).expect("signed"))
            .map(|forget| value(&forget.sent()))
            .collect();
        for left in [1, 0] {
            let heard = ask(end, &json!({"kind": "forget", "rows": rows, "want": []}));
            let refused = heard["refused"].as_array().expect("a list");
            assert_eq!(refused.len(), left, "{refused:?}");
        }
    });
    assert_eq!(d.forgotten().len(), 600);
}

/// A memory of which others here say that they are copies, with thousands of
/// versions each, still arrives, alone in its message or first in it.
#[test]
fn long_copies_keep_no_memory_out() {
    let mut d = unpaired("bs-long-copies");
    d.write_words(4);
    track(&mut d);
    let mut sent = Value::Null;
    against(&mut d, |key, end| {
        let mut have = all(end, 4);
        let copies =
            (2..=4_u64).map(|n| a_copy_of(key, n, have[n as usize - 1].clone(), vec![m(99)]));
        assert_eq!(give(end, copies.collect()), 0);
        let content = have.remove(0)["content"].clone();
        sent = copy_at(key, 99, &m(9_099), vec![], &content);
    });
    many_versions(&d, 2..=4, 9000);
    against(&mut d, |_, end| {
        assert_eq!(give(end, vec![sent]), 0);
    });
    assert_eq!(
        d.texts(&format!("SELECT id FROM memories WHERE id = '{}'", m(99)))
            .len(),
        1
    );
}

/// Forgets of one text of each of many long memories. Past what may be read
/// the owner is told that what stands goes too, though it would not.
#[test]
fn forgets_of_long_memories_are_not_read_to_the_end() {
    let mut d = unpaired("bs-long-forgets");
    d.write_words(25);
    let mut olds = Vec::new();
    against(&mut d, |_, end| {
        olds = all(end, 25).iter().map(text_id).collect()
    });
    for n in 1..=25 {
        d.write(n, &said(n, "now"));
    }
    track(&mut d);
    many_versions(&d, 1..=25, 1500);
    let report = against(&mut d, |_, end| {
        ask(end, &json!({"kind": "forgotten", "ids": olds}));
    });
    let of = |loss| report.held_back.iter().filter(|one| one.1 == loss).count();
    assert_eq!((of(Loss::Earlier), of(Loss::Current)), (13, 12));
}

/// Thirty memories a newer build edited here. A forget of what each said
/// before is taken, so a mistake of thirty is held back like any other.
#[test]
fn texts_before_a_newer_builds_edit_are_held_back() {
    let mut d = unpaired("bs-newer");
    d.write_words(30);
    let mut texts = Vec::new();
    against(&mut d, |_, end| {
        texts = all(end, 30).iter().map(text_id).collect()
    });
    for n in 1..=30 {
        d.newer(&word(n), Some(&said(n, "now")));
    }
    let report = against(&mut d, |key, end| {
        let held = ask(end, &json!({"kind": "forgotten", "ids": texts}));
        assert_eq!(held["held_back"].as_array().map(Vec::len), Some(30));
        for text in &texts {
            forget(key, end, text);
        }
    });
    assert_eq!(report.held_back.memories().len(), 30);
    assert_eq!(d.words_left(30), 30);
}

/// A memory waits to go whole. Later in the exchange it is written, and
/// something else is refused that would take only its earlier texts.
#[test]
fn what_waits_whole_is_shown_whole() {
    let mut d = unpaired("bs-whole");
    d.write_words(30);
    let report = against(&mut d, |key, end| {
        let have = all(end, 30);
        let ids: Vec<String> = (1..=21).map(m).collect();
        ask(end, &json!({"kind": "forgotten", "ids": ids}));
        assert_eq!(give(end, vec![edited(key, 1, have[0].clone(), m(9001))]), 0);
        forget(key, end, &m(700));
        let copy = copy_at(key, 900, &m(700), vec![m(1)], &have[1]["content"]);
        assert_eq!(give(end, vec![copy]), 1);
    });
    assert_eq!(report.held_back.whole().len(), 21);
}

/// Two parts of one report that name a memory as it stands show its owner
/// the larger loss. Where it was written between them, the later one counts.
#[test]
fn the_larger_loss_is_shown() {
    let of = |loss, at: &str| {
        let mut one = Shown::default();
        one.insert(m(1), loss, at.to_owned());
        one
    };
    let both = |mut one: Shown, more: Shown| {
        one.extend(more);
        one
    };
    let (small, large) = (of(Loss::Earlier, "a"), of(Loss::Whole, "a"));
    assert_eq!(both(large.clone(), small.clone()), large);
    assert_eq!(both(small, large.clone()), large);
    // It may still wait, however it stands by now.
    let later = both(large, of(Loss::Earlier, "b"));
    assert_eq!(later, of(Loss::Whole, "b"));
}
