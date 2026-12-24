//! What a yes to the limit on other devices' forgets covers, what goes later
//! than the exchange that brought it, and how long one message can hold the
//! store: what the reviews of the limit found in these.

mod common;

use std::ops::RangeInclusive;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::brake::{Loss, Shown};
use bettermemory_core::store::exchange::Allowed;
use bettermemory_core::store::received::{Limits, Terms, Took};
use bettermemory_core::store::writers::Put;
use bettermemory_core::sync::device::DeviceKey;
use bettermemory_core::sync::history::{merge_id, split_id};
use bettermemory_core::sync::rows::{Forget, Salt};
use common::brake::{
    against, all, also_a_copy, ask, edited, forget, give, here, holding, meet, meet_by, row, set,
    text_id, word, BRAKE, DAY_AFTER,
};
use common::paired::{m, provider, unpaired, Paired, AT};
use common::written::{instant, payload};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

impl Paired {
    fn track(&mut self) {
        self.store
            .track_versions(&mut provider(), None)
            .expect("tracked");
    }
    fn put_linked(&mut self, id: &str, body: &str, links: &Value) {
        let record = json!({"id": id, "body": body, "scopes": ["global"], "links": links,
            "confidence": "high", "source": "explicit-statement",
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        self.store
            .put_memory(
                &mut provider(),
                &common::bulk::memory(&record),
                Put::default(),
            )
            .expect("put");
    }
    /// The versions that the memories stand at.
    fn texts_at(&mut self) -> Vec<String> {
        self.track();
        self.heads().into_values().collect()
    }
}

fn none() -> Allowed {
    Allowed::default()
}

fn signed(key: &DeviceKey, id: &str) -> PyValue {
    let row = Forget::signed(key, id, &instant(AT)).expect("signed");
    row.sent()
}

/// An owner is told where the text a memory stands at is what goes, and
/// where it is only what the memory said before.
#[test]
fn a_text_that_stands_is_shown_to_go() {
    let mut d = holding("by-stands", 2, 0);
    d[0].write_words(60);
    meet(&mut d, 0, 1, AT, &none());
    let texts = d[1].texts_at();
    for n in 1..=60 {
        d[1].write(n, "nothing");
    }
    d[1].track();
    d[1].forget_ids(&texts);
    for n in 1..=30 {
        d[0].write(n, "gone on already");
    }
    let shown = &meet(&mut d, 0, 1, AT, &none())[0].held_back;
    let of = |loss| {
        let some = shown.iter().filter(move |(_, of, _)| *of == loss);
        some.map(|(id, _, _)| id.clone()).collect()
    };
    assert_eq!(shown.memories(), set(1..=60));
    assert_eq!(set(1..=30), of(Loss::Earlier));
    assert_eq!(set(31..=60), of(Loss::Current));
    assert_eq!(d[0].words_left(60), 60);
    meet(&mut d, 0, 1, AT, &here(shown));
    d[0].sound();
    assert_eq!(d[0].words_left(60), 0);
}

/// A yes to an earlier text is none to the one that stood when the owner was
/// asked, nor to one written since. They are asked again.
#[test]
fn a_yes_takes_no_text_written_since() {
    let mut d = holding("by-since", 2, 0);
    for n in 1..=30 {
        d[0].write(n, &format!("old {n}."));
    }
    meet(&mut d, 0, 1, AT, &none());
    let texts = d[1].texts_at();
    // The owner has gone on from those texts.
    d[0].write_words(30);
    d[1].forget_ids(&texts);
    let shown = meet(&mut d, 0, 1, AT, &none())[0].held_back.clone();
    assert_eq!((shown.memories().len(), shown.whole().len()), (30, 0));
    // And goes on again before the yes, but for five.
    for n in 1..=25 {
        d[0].write(n, "newer still");
    }
    let again = meet(&mut d, 0, 1, AT, &here(&shown))[0].held_back.clone();
    assert_eq!(d[0].words_left(30), 30);
    assert_eq!(again.memories(), set(1..=25));
    let old = |d: &Paired| {
        let left = (1..=30).filter(|n| d.holds(&format!("old {n}.")) > 0);
        left.map(m).collect()
    };
    assert_eq!(set(1..=25), old(&d[0]));
    meet(&mut d, 0, 1, AT, &here(&again));
    let last = meet(&mut d, 0, 1, AT, &none())[0].clone();
    assert!(last.same, "{last:?}");
    assert_eq!(d[0].words_left(30), 5, "those of the five that stand");
    assert!(old(&d[0]).is_empty());
}

/// A yes to earlier texts ends no wait of the memory itself, though it is
/// one that few are left of.
#[test]
fn a_yes_to_a_text_does_not_end_the_wait_of_the_memory() {
    let mut d = holding("by-wait", 2, 30);
    d[1].track();
    let heads = d[1].heads();
    let texts: Vec<String> = (1..=21).map(|n| heads[&m(n)].clone()).collect();
    d[1].forget_ids(&texts);
    let shown = meet(&mut d, 0, 1, AT, &none())[0].held_back.clone();
    assert_eq!((shown.memories().len(), shown.whole().len()), (21, 0));
    d[1].forget_these(1..=21);
    let held = meet(&mut d, 0, 1, AT, &none())[0].held_back.clone();
    assert_eq!(held.whole(), set(1..=21));
    // The owner forgets one and says yes to the first report alone.
    d[0].forget_these(21..=21);
    let ends = meet(&mut d, 0, 1, AT, &here(&shown));
    assert_eq!(d[0].count(), 29, "{:?}", ends[0].held_back);
}

/// A memory that is new here can stand at a forgotten text. Its owner's own
/// words in it go with it later, so it counts when it comes.
#[test]
fn a_new_memory_at_a_forgotten_text_counts() {
    let mut d = holding("by-new", 2, 0);
    for n in 1..=60 {
        d[1].write(n, &format!("kettle {n}"));
    }
    let texts = d[1].texts_at();
    d[1].forget_ids(&texts);
    let ends = meet(&mut d, 0, 1, AT, &none());
    assert_eq!(d[0].count(), 20);
    assert_eq!(ends[0].held_back.memories().len(), 40);
    let here_now = d[0].texts("SELECT id FROM memories");
    for id in &here_now {
        d[0].put_linked(id, "the owner's first words", &json!([]));
        d[0].put_linked(id, "the owner's second words", &json!([]));
    }
    d[0].track();
    d[0].sound();
    // The next day there is room for more, and a yes makes room for all.
    let ends = meet(&mut d, 0, 1, DAY_AFTER, &none());
    assert_eq!(d[0].count(), 40);
    let shown = ends[0].held_back.clone();
    assert_eq!(shown.memories().len(), 20);
    assert!(meet(&mut d, 0, 1, DAY_AFTER, &here(&shown))[0].same);
    assert_eq!(d[0].count(), 60);
}

/// The place of a version in the order that settles a conflict.
fn rank(id: &str) -> [u8; 32] {
    Sha256::digest(id.as_bytes()).into()
}

/// The id of a copy's first version is made of the text's, so a device can
/// forget it before the conflict that makes the copy. The copy stands at a
/// forgotten text then, and takes from its memory too.
#[test]
fn a_copy_made_at_a_forgotten_text_counts() {
    let mut d = unpaired("by-copy");
    d.write_words(60);
    let mut copies = Vec::new();
    let report = against(&mut d, |key, end| {
        let have = all(end, 60);
        for one in &have {
            let own = text_id(one);
            let memory = one["memory_id"].as_str().expect("an id").to_owned();
            let heard = forget(key, end, &split_id(&own, &own, 0, &[memory]));
            assert_eq!(heard["refused"], json!([]));
        }
        let mut next = 100_000;
        let mut edits = Vec::new();
        for (n, one) in (1..).zip(&have) {
            let own = text_id(one);
            while rank(&m(next)) < rank(&own) {
                next += 1;
            }
            let mut content = one["content"].clone();
            content["body"] = json!("nothing");
            let salt = Salt::draw().expect("salt");
            let said = Some((salt, &content));
            let root = row(key, &m(n), m(next), vec![], vec![], said);
            next += 1;
            edits.push(
                json!({"memory_id": m(n), "versions": [root], "content": content,
                "salt": salt.to_hex()}),
            );
            copies.push(own);
        }
        assert_eq!(give(end, edits), 50);
    });
    assert_eq!(report.held_back.memories().len(), 100);
    let settled = |t: &&Took| matches!(t, Took::Settled { copies } if !copies.is_empty());
    assert_eq!(report.took.values().filter(settled).count(), 10);
    assert_eq!((d.count(), d.words_left(60)), (70, 60));
    // The owner settles the conflicts by a word more in each copy.
    for id in copies.iter().take(10) {
        d.put_linked(id, "settled by its owner", &json!([]));
    }
    d.track();
    d.sound();
    assert_eq!(d.words_left(60), 50);
}

/// What the memory `n` stands at, said to be split off `of` as well.
fn of_another(key: &DeviceKey, n: u64, mut memory: Value, of: &str) -> Value {
    let rows = memory["versions"].as_array().expect("a list").len();
    let head = memory["versions"][rows - 1]["body"]["id"].clone();
    let head = head.as_str().expect("an id").to_owned();
    let root = m(7000 + n * 100 + rows as u64);
    let salt = Salt::draw().expect("salt");
    let said = Some((salt, &memory["content"]));
    let first = row(key, &m(n), root.clone(), vec![], vec![of.to_owned()], said);
    let id = merge_id(&m(n), &head, &root);
    let merged = row(key, &m(n), id, vec![head, root], vec![], None);
    let versions = memory["versions"].as_array_mut().expect("a list");
    versions.extend([first, merged]);
    memory
}

/// A memory that stands at a forgotten text already, and is then said to be
/// a copy of others, takes from those when it moves on.
#[test]
fn what_a_text_that_waits_is_said_to_be_of_counts() {
    let mut d = unpaired("by-of");
    d.write_words(60);
    for n in 1..=40 {
        d.write(n, "the owner's second words");
    }
    against(&mut d, |key, end| {
        let have = all(end, 60);
        for n in 41..=50 {
            forget(key, end, &text_id(&have[n - 1]));
        }
        let copies = (41..=50).map(|n: u64| {
            let one = have[n as usize - 1].clone();
            (1..=4).fold(one, |one, of| {
                of_another(key, n, one, &m((n - 41) * 4 + of))
            })
        });
        // Ten stand at a forgotten text. Two of them with four each are 18.
        assert_eq!(give(end, copies.collect()), 8);
    });
    for n in 41..=50 {
        d.write(n, "the owner's second words");
    }
    d.track();
    d.sound();
    let left = (1..=40).filter(|n| d.holds(&word(*n)) > 0).count();
    assert_eq!(left, 32);
}

/// A few forgets are not held up by what earlier ones left to go with the
/// next edits: those edits were the owner's, and are seen to first.
#[test]
fn what_an_edit_lets_go_holds_up_no_forget() {
    for caller in [0, 1] {
        let mut d = holding(&format!("by-few-{caller}"), 2, 30);
        d[1].track();
        let heads = d[1].heads();
        let texts =
            |ns: RangeInclusive<u64>| -> Vec<String> { ns.map(|n| heads[&m(n)].clone()).collect() };
        d[1].forget_ids(&texts(1..=20));
        assert!(meet(&mut d, caller, 1 - caller, AT, &none())[0].same);
        d[1].forget_ids(&texts(21..=25));
        assert!(meet(&mut d, caller, 1 - caller, DAY_AFTER, &none())[0].same);
        // The owner links each of them to one more.
        for n in 1..=25 {
            let link = json!([{"type": "extends", "target_id": m(30), "note": "see"}]);
            d[0].put_linked(&m(n), &format!("edited {n}"), &link);
        }
        d[1].forget_these(29..=30);
        let later = "2001-02-08T04:00:00+00:00";
        let ends = meet(&mut d, caller, 1 - caller, later, &none());
        assert!(ends[caller].held_back.is_empty(), "{:?}", ends[caller]);
        assert_eq!(d[0].count(), 28);
    }
}

/// Of forgets given together, without a word of them before, those that take
/// more than was to be seen are held back, and the others are not.
#[test]
fn what_was_not_to_be_seen_holds_up_no_other() {
    let mut d = unpaired("by-half");
    d.write_words(30);
    against(&mut d, |key, end| {
        // 1 to 20 stand at forgotten texts, and the day is used up.
        for one in &all(end, 30)[..20] {
            forget(key, end, &text_id(one));
        }
    });
    for n in 1..=20 {
        let link = json!([{"type": "extends", "target_id": m(30), "note": "see"}]);
        d.put_linked(&m(n), "the owner's second words", &link);
    }
    // No exchange, so nobody saw to the owner's edits first.
    let key = DeviceKey::from_seed(&[7; 32]);
    let rows = [30, 29, 28].map(|n| signed(&key, &m(n)));
    let later = instant("2001-03-04T04:00:00+00:00");
    let take = |d: &mut Paired| {
        let mut clock = common::bulk::Replay::setup(later);
        let (done, _) = d
            .store
            .take_forgets(&mut clock, &rows, Terms::of(BRAKE, None))
            .expect("taken");
        done
    };
    let done = take(&mut d);
    assert_eq!(set(28..=29), done.ids.into_iter().collect());
    assert_eq!(done.held_back.forgets, set(30..=30));
    assert_eq!(done.held_back.losses.memories(), set((1..=20).chain([30])));
    assert_eq!((d.count(), d.words_left(30)), (28, 28));
    // It waits, and once the edits are seen to it is for that one alone.
    d.track();
    assert_eq!(take(&mut d).held_back.losses.memories(), set(30..=30));
}

/// A copy can be said to be of two sets. All it takes from is shown at once,
/// and one yes to that ends it.
#[test]
fn a_yes_to_what_is_shown_ends_it() {
    let mut d = unpaired("by-ends");
    d.write_words(60);
    against(&mut d, |key, end| {
        let have = all(end, 60);
        let content = have[0]["content"].clone();
        let edits = (1..).zip(have);
        let edits = edits.map(|(n, one)| edited(key, n, one, m(5000 + n)));
        assert_eq!(give(end, edits.collect()), 0);
        let salt = Salt::draw().expect("salt");
        let said = Some((salt, &content));
        let from = |ns: RangeInclusive<u64>| ns.map(m).collect();
        let a = row(key, &m(998), m(7000), vec![], from(1..=8), said);
        let b = row(key, &m(998), m(7001), vec![], from(9..=16), said);
        let id = merge_id(&m(998), &m(7000), &m(7001));
        let both = row(key, &m(998), id, vec![m(7000), m(7001)], vec![], None);
        let copy = json!({"memory_id": m(998), "versions": [a, b, both], "content": content,
            "salt": salt.to_hex()});
        assert_eq!(give(end, vec![copy]), 0);
        for n in 57..=60 {
            forget(key, end, &m(n));
        }
    });
    let rows = [signed(&DeviceKey::from_seed(&[7; 32]), &m(998))];
    let take = |d: &mut Paired, yes: &Shown| {
        let mut terms = Terms::of(BRAKE, None);
        terms.allowed = Some(yes);
        let (done, _) = d
            .store
            .take_forgets(&mut provider(), &rows, terms)
            .expect("taken");
        done.held_back
    };
    let held = take(&mut d, &Shown::default());
    assert_eq!(held.losses.memories(), set((1..=16).chain([998])));
    d.allow(&held.losses);
    assert!(take(&mut d, &held.losses).forgets.is_empty());
    d.sound();
    assert_eq!(d.words_left(60), 40);
}

/// The owner is shown that thirty memories lose what they said before, and
/// says yes. An edit from another device, or one of the owner's own, comes
/// first: what stood when they said so is an earlier text by then, and it is
/// not what they said may go.
#[test]
fn a_yes_ends_where_a_memory_is_written() {
    for by_owner in [false, true] {
        let mut d = unpaired(&format!("by-written-{by_owner}"));
        for n in 1..=30 {
            d.write(n, &format!("old {n}."));
        }
        let mut old = Vec::new();
        against(&mut d, |_, end| {
            old = all(end, 30).iter().map(text_id).collect();
        });
        d.write_words(30);
        let mut have = Vec::new();
        let report = against(&mut d, |_, end| {
            have = all(end, 30);
            ask(end, &json!({"kind": "forgotten", "ids": old}));
        });
        let shown = report.held_back;
        assert_eq!(shown.memories(), set(1..=30));
        assert!(shown.iter().all(|(_, loss, _)| loss == Loss::Earlier));
        d.allow(&shown);
        let key = DeviceKey::from_seed(&[7; 32]);
        let mut terms = Terms::of(BRAKE, None);
        terms.allowed = Some(&shown);
        if by_owner {
            (1..=30).for_each(|n| d.write(n, "nothing"));
            d.track();
        } else {
            let edits = (1..).zip(have);
            let edits =
                edits.map(|(n, one)| payload(&edited(&key, n, one, m(9000 + n)).to_string()));
            let edits: Vec<PyValue> = edits.collect();
            let taken = d.store.take_memories(&mut provider(), &edits, terms);
            let taken = taken.expect("taken").0.memories;
            assert!(!taken.iter().any(|took| matches!(took, Took::Refused(_))));
        }
        let rows: Vec<PyValue> = old.iter().map(|id| signed(&key, id)).collect();
        let (done, _) = d
            .store
            .take_forgets(&mut provider(), &rows, terms)
            .expect("taken");
        assert_eq!((done.held_back.forgets.len(), d.words_left(30)), (30, 30));
        d.sound();
    }
}

/// Also within one message: the edits are taken, and then a copy of the
/// edited memories that turns out to be one of a forgotten memory too.
#[test]
fn a_yes_ends_within_a_message() {
    let mut d = unpaired("by-within");
    for n in 1..=12 {
        d.write(n, &format!("old {n}."));
    }
    d.write_words(12);
    let (mut have, mut copy) = (Vec::new(), Value::Null);
    against(&mut d, |key, end| {
        have = all(end, 12);
        let content = have[0]["content"].clone();
        let from = (1..=12).map(m).collect();
        let salt = Salt::draw().expect("salt");
        let root = row(key, &m(998), m(7000), vec![], from, Some((salt, &content)));
        copy = json!({"memory_id": m(998), "versions": [root], "content": content,
            "salt": salt.to_hex()});
        assert_eq!(give(end, vec![copy.clone()]), 0);
        forget(key, end, &m(999));
    });
    let key = DeviceKey::from_seed(&[7; 32]);
    let copy = also_a_copy(&key, 998, copy, &m(999));
    // The owner said yes to what forgetting that copy would take.
    let mut shown = d.whole(set([998].into_iter()));
    for (id, _, at) in d.whole(set(1..=12)).iter() {
        shown.insert(id.clone(), Loss::Earlier, at.clone());
    }
    let edits = (1..)
        .zip(have)
        .map(|(n, one)| edited(&key, n, one, m(9000 + n)));
    let sent: Vec<PyValue> = edits
        .chain([copy])
        .map(|one| payload(&one.to_string()))
        .collect();
    let limits = Limits {
        max_forgotten: 11,
        ..BRAKE
    };
    let mut terms = Terms::of(limits, None);
    terms.allowed = Some(&shown);
    let (done, _) = d
        .store
        .take_memories(&mut provider(), &sent, terms)
        .expect("taken");
    assert!(
        matches!(done.memories[12], Took::Refused(_)),
        "{:?}",
        done.memories[12]
    );
    assert_eq!(d.words_left(12), 12);
    d.sound();
}

/// A yes lasts for all the forgets it is about, though they come one to a
/// message and each writes the next memory again, without its link.
#[test]
fn a_yes_lasts_for_all_its_forgets() {
    let mut d = holding("by-lasts", 2, 25);
    for n in 2..=25 {
        let link = json!([{"type": "extends", "target_id": m(n - 1), "note": "see"}]);
        d[0].put_linked(&m(n), &format!("linked {n}"), &link);
    }
    assert!(meet(&mut d, 0, 1, AT, &none())[0].same);
    d[1].forget_these(1..=25);
    let held = meet(&mut d, 0, 1, AT, &none())[0].held_back.clone();
    assert_eq!((held.memories(), d[0].count()), (set(1..=25), 25));
    let [ends, _] = meet_by(&mut d, [0, 1], AT, &here(&held), 1);
    assert!(ends.held_back.is_empty(), "{:?}", ends.held_back);
    assert_eq!(d[0].count(), 0);
}

/// A copy that names the same memories in each of its many versions is
/// looked through once.
#[test]
fn many_versions_of_a_copy_do_not_take_long() {
    let mut d = unpaired("by-many-versions");
    d.write(1, "the kettle");
    against(&mut d, |key, end| {
        let content = all(end, 1)[0]["content"].clone();
        let salt = Salt::draw().expect("salt");
        let from: Vec<String> = (100..116).map(m).collect();
        let mut head = m(20_000);
        let first = |id: &str| {
            row(
                key,
                &m(900),
                id.to_owned(),
                vec![],
                from.clone(),
                Some((salt, &content)),
            )
        };
        let mut rows = vec![first(&head)];
        let mut named = vec![head.clone()];
        for n in 1..500 {
            let other = m(20_000 + n);
            let made = merge_id(&m(900), &head, &other);
            rows.push(first(&other));
            rows.push(row(
                key,
                &m(900),
                made.clone(),
                vec![head, other.clone()],
                vec![],
                None,
            ));
            named.extend([other, made.clone()]);
            head = made;
        }
        let copy = json!({"memory_id": m(900), "versions": rows, "content": content,
            "salt": salt.to_hex()});
        assert_eq!(give(end, vec![copy]), 0);
        named.sort();
        let started = std::time::Instant::now();
        for _ in 0..4 {
            ask(end, &json!({"kind": "forgotten", "ids": named}));
        }
        let took = started.elapsed();
        println!("{took:?}");
        assert!(took.as_secs() < 5, "{took:?}");
    });
}

/// What waits already is no part of the day: a few more go beside it.
#[test]
fn what_waits_takes_up_no_room() {
    let mut d = holding("by-room", 2, 60);
    d[1].forget_these(1..=21);
    meet(&mut d, 0, 1, AT, &none());
    d[1].forget_these(30..=34);
    let ends = meet(&mut d, 0, 1, AT, &none());
    assert_eq!(ends[0].held_back.memories(), set(1..=21));
    assert_eq!(d[0].count(), 55);
}

/// The day goes by the clock, also one that was set back between two
/// devices, and what is long past is not kept.
#[test]
fn the_day_goes_by_the_clock() {
    let mut d = holding("by-clock", 4, 60);
    d[1].forget_these(1..=20);
    meet(&mut d, 0, 1, "2001-02-05T04:00:00+00:00", &none());
    assert_eq!(d[0].count(), 40);
    d[2].forget_these(21..=21);
    meet(&mut d, 0, 2, "2001-02-05T01:00:00+00:00", &none());
    assert_eq!(d[0].count(), 40);
    d[3].forget_these(22..=22);
    meet(&mut d, 0, 3, "2001-02-06T04:00:01+00:00", &none());
    assert_eq!(d[0].count(), 39);
    let kept: Value = serde_json::from_str(&d[0].limit_row()).expect("json");
    let taken = kept["taken"].as_array().expect("a list");
    assert_eq!(taken.len(), 1, "{kept}");
}

/// One message makes the store look for what goes only so often. The rest of
/// what it brings is taken with a later one.
#[test]
fn one_message_has_only_so_many_looks() {
    let mut d = unpaired("by-looks");
    d.write(1, "kettle 1");
    let report = against(&mut d, |key, end| {
        let base = all(end, 1)[0]["content"].clone();
        for n in 1..=150 {
            forget(key, end, &m(1000 + n));
        }
        let new = |n: u64| {
            let salt = Salt::draw().expect("salt");
            let said = Some((salt, &base));
            let (id, was, now) = (m(5000 + n), m(1000 + n), m(9000 + n));
            let before = Some((Salt::draw().expect("salt"), &base));
            let first = row(key, &id, was.clone(), vec![], vec![], before);
            let last = row(key, &id, now, vec![was], vec![], said);
            json!({"memory_id": id, "versions": [first, last], "content": base,
                "salt": salt.to_hex()})
        };
        let memories: Vec<Value> = (1..=150).map(new).collect();
        assert_eq!(give(end, memories.clone()), 50);
        assert_eq!(give(end, memories), 0);
    });
    assert!(report.held_back.is_empty());
    d.sound();
    assert_eq!(d.count(), 151);
}

/// More than one message holds of each, both ways.
#[test]
fn large_stores_come_to_the_same() {
    let mut d = holding("by-large", 2, 30);
    let ids = |from: u64| -> Vec<String> { (from..from + 2_500).map(m).collect() };
    d[0].forget_ids(&ids(100_000));
    d[1].forget_ids(&ids(200_000));
    d[0].forget_these(1..=8);
    d[1].forget_these(5..=20);
    let ends = meet(&mut d, 0, 1, AT, &none());
    assert!(ends[0].same && ends[1].same, "{:?}", ends[0].held_back);
    assert_eq!((d[0].count(), d[1].count()), (10, 10));
    assert_eq!(d[0].forgotten(), d[1].forgotten());
    assert_eq!(d[0].forgotten().len(), 5_020);
}
