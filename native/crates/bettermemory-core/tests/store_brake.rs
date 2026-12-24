//! The limit on what other devices may forget here: past it a store holds
//! back every forget that takes one of its memories until its owner says
//! yes, and loses nothing. Below it, or for a memory it never had, a forget
//! is taken at once.

mod common;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::exchange::Allowed;
use bettermemory_core::store::writers::Relink;
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::Version;
use bettermemory_core::sync::rows::{Forget, Row, Salt};
use common::brake::{against, ask, here, holding, meet, only, set, there, value, DAY_AFTER};
use common::paired::{m, provider, unpaired, Paired, AT};
use common::written::instant;
use serde_json::{json, Value};

/// One device forgets 21 of what both hold, and one that only it had. The
/// other keeps its 21, does not take the forget of the one it never held
/// either, and both say so. A second exchange says the same and writes
/// nothing.
#[test]
fn many_are_held_back() {
    for caller in [0, 1] {
        for forgot in [0, 1] {
            let mut d = holding(&format!("br-many-{caller}{forgot}"), 2, 30);
            d[forgot].forget_these((1..=21).chain([99]));
            let mut log = Vec::new();
            for round in 0..2 {
                let ends = meet(&mut d, caller, 1 - caller, AT, &Allowed::default());
                let end = |device: usize| &ends[usize::from(device != caller)];
                let (here, there) = (end(1 - forgot), end(forgot));
                assert_eq!(here.held_back.memories(), set(1..=21), "round {round}");
                assert_eq!(there.held_back_there, here.held_back);
                assert_eq!(here.held_back, d[1 - forgot].whole(set(1..=21)));
                assert!(here.held_back_there.is_empty());
                assert!(!here.same && !there.same);
                for end in [here, there] {
                    // Nor is the memory offered to who forgot it.
                    assert!(end.refused_there.is_empty() && end.took.is_empty());
                    assert!(end.forgets_refused.is_empty() && end.sent.is_empty());
                }
                assert_eq!(d[1 - forgot].count(), 30);
                assert_eq!(d[forgot].count(), 9);
                assert!(d[1 - forgot].forgotten().is_empty());
                assert_eq!(here.forgets_held_back, set((1..=21).chain([99])));
                if round == 0 {
                    log = d.iter().map(Paired::log_rows).collect();
                }
            }
            assert_eq!(d.iter().map(Paired::log_rows).collect::<Vec<_>>(), log);
        }
    }
}

/// A message carries a thousand forgets, and these are more. The 21 of what
/// both hold are among the first of them and the last, and none is taken.
#[test]
fn many_among_thousands_are_held_back() {
    for caller in [0, 1] {
        let mut d = holding(&format!("br-thousands-{caller}"), 2, 10);
        for n in 5001..=5011 {
            d[0].write(n, "late");
        }
        meet(&mut d, 0, 1, AT, &Allowed::default());
        d[1].forget_ids(&(2000..=3100).map(m).collect::<Vec<_>>());
        d[1].forget_these((1..=10).chain(5001..=5011));
        let ends = meet(&mut d, caller, 1 - caller, AT, &Allowed::default());
        assert_eq!(d[0].count(), 21);
        assert_eq!(ends[caller].held_back.memories().len(), 21);
        assert_eq!(ends[caller].forgets_held_back.len(), 1122);
        assert!(d[0].forgotten().is_empty());
    }
}

/// Twenty in a day are taken without a question, from however many
/// exchanges and devices, and the next one is not. It waits for a yes when
/// the day has passed too.
#[test]
fn twenty_in_a_day_are_taken() {
    let mut d = holding("br-day", 3, 40);
    let none = Allowed::default();
    d[1].forget_these(1..=12);
    meet(&mut d, 0, 1, AT, &none);
    d[2].forget_these(13..=20);
    let ends = meet(&mut d, 0, 2, AT, &none);
    assert!(ends[0].held_back.memories().is_empty());
    assert_eq!(d[0].count(), 20);
    d[1].forget_these([21].into_iter());
    let ends = meet(&mut d, 0, 1, AT, &none);
    assert_eq!(ends[0].held_back.memories(), set([21].into_iter()));
    assert_eq!(d[0].count(), 20);
    // A day later there is room again, but not for what waits for a yes.
    d[1].forget_these([22].into_iter());
    let ends = meet(&mut d, 0, 1, DAY_AFTER, &none);
    assert_eq!(ends[0].held_back.memories(), set([21].into_iter()));
    assert_eq!(d[0].count(), 19);
}

/// What the device forgets itself is not counted: its owner did that.
#[test]
fn what_is_forgotten_here_is_not_counted() {
    let mut d = holding("br-own", 2, 40);
    d[0].forget_these(1..=19);
    d[1].forget_these(1..=10);
    d[1].forget_these(20..=39);
    let ends = meet(&mut d, 0, 1, AT, &Allowed::default());
    assert!(ends[0].held_back.memories().is_empty() && ends[1].held_back.memories().is_empty());
    assert_eq!((d[0].count(), d[1].count()), (1, 1));
}

/// A yes covers the forgets it names and no other, though more came since,
/// and what it let through does not count against the day.
#[test]
fn a_yes_covers_what_it_names() {
    let mut d = holding("br-yes", 2, 60);
    d[1].forget_these(1..=25);
    let shown = meet(&mut d, 0, 1, AT, &Allowed::default())[0]
        .held_back
        .clone();
    d[1].forget_these(26..=50);
    let ends = meet(&mut d, 0, 1, AT, &here(&shown));
    assert_eq!(ends[0].held_back.memories(), set(26..=50));
    assert_eq!(d[0].count(), 35);
    let shown = &ends[0].held_back;
    assert!(meet(&mut d, 0, 1, AT, &here(shown))[0].same);
    d[1].forget_these(51..=59);
    assert!(meet(&mut d, 0, 1, AT, &Allowed::default())[0].same);
    assert_eq!(d[0].count(), 1);
}

/// The admin's owner can say yes for the device at the other end. The word
/// of any other device is not taken.
#[test]
fn a_yes_travels_from_the_admin_alone() {
    let mut d = holding("br-there", 3, 30);
    d[1].forget_these(1..=25);
    let none = Allowed::default();
    let shown = meet(&mut d, 1, 2, AT, &none)[0].held_back_there.clone();
    assert_eq!(shown.whole(), set(1..=25));
    let ends = meet(&mut d, 1, 2, AT, &there(&shown));
    assert_eq!(ends[0].held_back_there, shown);
    assert_eq!((ends[1].held_back.memories().len(), d[2].count()), (25, 30));
    let all = d[0].whole(set(1..=25));
    let ends = meet(&mut d, 0, 1, AT, &here(&all));
    assert!(ends[0].same);
    assert_eq!(
        meet(&mut d, 0, 2, AT, &Allowed::default())[1]
            .held_back
            .memories()
            .len(),
        25
    );
    assert!(meet(&mut d, 0, 2, AT, &there(&shown))[0].same);
    assert_eq!(d[2].count(), 5);
}

/// What is held back on one device does not go past it to the next.
#[test]
fn a_mistake_stops_at_the_first_device() {
    let mut d = holding("br-stops", 3, 30);
    d[2].forget_these(1..=30);
    meet(&mut d, 1, 2, AT, &Allowed::default());
    let ends = meet(&mut d, 0, 1, AT, &Allowed::default());
    assert!(ends[0].same && ends[0].held_back.memories().is_empty());
    assert_eq!((d[0].count(), d[1].count()), (30, 30));
}

/// A removed memory counts as one, and so does the copy that a forget takes
/// along.
#[test]
fn a_copy_and_a_removed_memory_count() {
    let mut d = holding("br-copies", 2, 11);
    for n in 1..=11 {
        d[0].write(n, &format!("kettle {n} in the attic"));
        d[1].write(n, &format!("kettle {n} in the cellar"));
    }
    meet(&mut d, 0, 1, AT, &Allowed::default());
    assert_eq!(d[0].count(), 22);
    d[0].store
        .tombstone(&mut provider(), &m(1), "stale", None, None)
        .expect("removed");
    d[1].forget_these(1..=11);
    let ends = meet(&mut d, 0, 1, AT, &Allowed::default());
    assert_eq!((ends[0].held_back.memories().len(), d[0].count()), (22, 21));
    let ends = meet(&mut d, 0, 1, AT, &here(&ends[0].held_back));
    assert!(ends[0].same);
    assert_eq!(d[0].count(), 0);
}

/// Two stores that each forgot before they were paired. The other's list of
/// what it forgot is held back like any other.
#[test]
fn the_first_exchange_is_held_back_too() {
    let mut d: Vec<Paired> = ["a", "b"]
        .map(|n| unpaired(&format!("br-first-{n}")))
        .into();
    for one in &mut d {
        for n in 1..=30 {
            one.write(n, &format!("kettle {n}"));
        }
    }
    d[1].forget_these(1..=25);
    let list = Devices::started(&d[0].key, "d0").expect("a list");
    let list = list.with(&d[0].key, "d1", d[1].key.public()).expect("two");
    for one in &mut d {
        one.store
            .keep_devices(&mut provider(), &list, None)
            .expect("paired");
    }
    let ends = meet(&mut d, 0, 1, AT, &Allowed::default());
    assert_eq!(ends[0].held_back.memories(), set(1..=25));
    assert_eq!((d[0].count(), d[1].count()), (30, 5));
}

/// A yes to some leaves the others where they are, and so does the owner's
/// own forget of one: what is left is not few enough to go by itself.
#[test]
fn what_is_held_back_waits_for_its_own_yes() {
    let mut d = holding("br-some", 2, 30);
    d[1].forget_these(1..=25);
    let shown = &meet(&mut d, 0, 1, AT, &Allowed::default())[0].held_back;
    let yes = here(&only(shown, &set(1..=5)));
    let ends = meet(&mut d, 0, 1, AT, &yes);
    assert_eq!((ends[0].held_back.memories().len(), d[0].count()), (20, 25));
    d[0].forget_these([6].into_iter());
    let ends = meet(&mut d, 0, 1, AT, &Allowed::default());
    assert_eq!((ends[0].held_back.memories().len(), d[0].count()), (19, 24));
    assert_eq!(ends[0].held_back.memories(), set(7..=25));
}

/// A memory and its copy that are both named, or removed first and then
/// forgotten, are what they are: 10 with their copies are 20.
#[test]
fn nothing_counts_twice() {
    for caller in [0, 1] {
        let mut d = holding(&format!("br-twice-{caller}"), 2, 30);
        for n in 1..=10 {
            d[0].write(n, &format!("kettle {n} in the attic"));
            d[1].write(n, &format!("kettle {n} in the cellar"));
        }
        for n in 1..=9 {
            d[1].store
                .tombstone(&mut provider(), &m(20 + n), "stale", None, None)
                .expect("removed");
        }
        meet(&mut d, 0, 1, AT, &Allowed::default());
        d[0].forget_these(21..=29);
        d[1].forget_these(1..=10);
        let ends = meet(&mut d, caller, 1 - caller, AT, &Allowed::default());
        assert!(
            ends[0].same && ends[0].held_back.memories().is_empty(),
            "{ends:?}"
        );
        assert!(
            ends[1].same && ends[1].held_back.memories().is_empty(),
            "{ends:?}"
        );
        d[1].forget_these([11].into_iter());
        let ends = meet(&mut d, caller, 1 - caller, AT, &Allowed::default());
        assert_eq!(ends[usize::from(caller == 1)].held_back.memories().len(), 1);
    }
}

/// A copy that the device which forgot its memory never saw stays with it,
/// and is not offered to that device.
#[test]
fn a_copy_of_what_is_held_back_stays() {
    for caller in [1, 2] {
        let mut d = holding(&format!("br-unseen-{caller}"), 3, 30);
        for n in 1..=5 {
            d[0].write(n, &format!("kettle {n} in the attic"));
            d[1].write(n, &format!("kettle {n} in the cellar"));
        }
        meet(&mut d, 0, 1, AT, &Allowed::default());
        assert_eq!(d[1].count(), 35);
        d[2].forget_these(1..=25);
        for _ in 0..2 {
            let ends = meet(&mut d, caller, 3 - caller, AT, &Allowed::default());
            // The copies would go with their memories, so they are named.
            let end = &ends[usize::from(caller != 1)];
            assert_eq!(end.forgets_held_back, set(1..=25));
            assert_eq!(end.held_back.memories().len(), 30);
            assert_eq!((d[1].count(), d[2].count()), (35, 5));
            assert_eq!(d[2].forgotten(), set(1..=25));
        }
    }
}

/// A clock that was ahead for one exchange does not use up the days since.
#[test]
fn a_wrong_clock_does_not_last() {
    let mut d = holding("br-clock", 2, 40);
    d[1].forget_these(1..=20);
    meet(
        &mut d,
        0,
        1,
        "2031-01-01T00:00:00+00:00",
        &Allowed::default(),
    );
    assert_eq!(d[0].count(), 20);
    d[1].forget_these([21].into_iter());
    assert!(meet(&mut d, 0, 1, DAY_AFTER, &Allowed::default())[0].same);
}

/// Texts of this store that were split off elsewhere before it heard, and
/// forgotten there: each is one that goes, though it holds no memory by
/// that name.
#[test]
fn a_text_that_is_no_memory_here_counts() {
    let mut d = holding("br-texts", 2, 0);
    let word = |n: u64| format!("zqown{n:03}zq");
    for n in 1..=40 {
        d[0].write(n, &format!("the {}", word(n)));
    }
    meet(&mut d, 0, 1, AT, &Allowed::default());
    let texts: Vec<String> = d[1].heads().into_values().collect();
    d[1].store
        .forget_missing_ok(&mut provider(), &texts, Relink::default(), None)
        .expect("forgotten");
    for n in 1..=40 {
        d[1].write(n, "nothing");
    }
    let ends = meet(&mut d, 0, 1, AT, &Allowed::default());
    assert_eq!(ends[0].held_back.memories().len(), 40);
    assert!((1..=40).all(|n| d[0].holds(&word(n)) > 0));
}

/// A listed device that sends forgets it never named gets no further than
/// the day's limit, in however many messages, and it cannot say yes itself.
#[test]
fn a_device_that_does_not_say_how_many_takes_no_more() {
    let mut d = unpaired("br-lies");
    for n in 1..=40 {
        d.write(n, &format!("kettle {n}"));
    }
    let macs = d.texts("SELECT log_mac FROM memories ORDER BY id");
    let report = against(&mut d, |key, end| {
        let mut refused = 0;
        for n in 1..=40 {
            if n > 30 {
                let yes = json!([[m(n), "whole", macs[n as usize - 1]]]);
                ask(end, &json!({"kind": "allowed", "shown": yes}));
                ask(end, &json!({"kind": "forgotten", "ids": [m(n)]}));
            }
            let forget = Forget::signed(key, &m(n), &instant(AT)).expect("signed");
            let heard = ask(
                end,
                &json!({"kind": "forget", "rows": [value(&forget.sent())], "want": []}),
            );
            refused += heard["refused"].as_array().expect("a list").len();
        }
        assert_eq!(refused, 20);
    });
    assert_eq!(report.held_back.memories(), set(21..=40));
    assert_eq!(d.count(), 20);
}

/// Nor one that forgets what nobody has, and then sends each memory as a
/// copy of that.
#[test]
fn a_memory_said_to_be_a_copy_counts() {
    let mut d = unpaired("br-said");
    for n in 1..=50 {
        d.write(n, &format!("kettle {n}"));
    }
    against(&mut d, |key, end| {
        let forget = Forget::signed(key, &m(999), &instant(AT)).expect("signed");
        ask(
            end,
            &json!({"kind": "forget", "rows": [value(&forget.sent())], "want": []}),
        );
        let copy = |n: u64| {
            let salt = Salt::draw().expect("salt");
            let version = Version {
                id: m(5000 + n),
                parents: Vec::new(),
                split_from: vec![m(999)],
                restates: false,
                changes: 0,
            };
            let commitment = salt.commit(&PyValue::Dict(Vec::new())).expect("commits");
            let row = Row::signed(key, &m(n), version, Some(commitment)).expect("signed");
            json!({"memory_id": m(n), "versions": [value(&row.sent())]})
        };
        let memories: Vec<Value> = (1..=50).map(copy).collect();
        let heard = ask(
            end,
            &json!({"kind": "memories", "memories": memories, "want": []}),
        );
        assert_eq!(heard["refused"].as_array().expect("a list").len(), 30);
    });
    assert_eq!(d.count(), 30);
}

/// Nor one that forgets the versions of an edit before it sends the edit:
/// each takes the earlier texts of a memory out of the log.
#[test]
fn an_edit_that_erases_counts() {
    let mut d = holding("br-edits", 2, 0);
    let word = |n: u64| format!("zqown{n:03}zq");
    for n in 1..=40 {
        d[0].write(n, &format!("the {}", word(n)));
    }
    meet(&mut d, 0, 1, AT, &Allowed::default());
    for body in ["nothing", "nothing at all"] {
        for n in 1..=40 {
            d[1].write(n, body);
        }
        if body == "nothing" {
            // Made into versions here, and forgotten before they are sent.
            d[1].store
                .track_versions(&mut provider(), None)
                .expect("tracked");
            let texts: Vec<String> = d[1].heads().into_values().collect();
            d[1].store
                .forget_missing_ok(&mut provider(), &texts, Relink::default(), None)
                .expect("forgotten");
        }
    }
    meet(&mut d, 0, 1, AT, &Allowed::default());
    let left = (1..=40).filter(|n| d[0].holds(&word(*n)) > 0).count();
    assert_eq!(left, 20);
}
