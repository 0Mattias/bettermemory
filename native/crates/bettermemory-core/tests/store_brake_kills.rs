//! What reviews of the limit on other devices' forgets found: ways past it
//! that name no memory, and what held up a device or its owner for nothing.

mod common;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::brake::Shown;
use bettermemory_core::store::exchange::Allowed;
use bettermemory_core::store::given;
use bettermemory_core::store::paired::devices;
use bettermemory_core::store::received::{Terms, Took};
use bettermemory_core::store::writers::{Put, RecordWriteError, Relink};
use bettermemory_core::sync::device::DeviceKey;
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::rows::{Forget, Salt};
use common::brake::{
    against, all, also_a_copy, ask, changed, edited, forget, give, here, holding, meet, only, row,
    set, text_id, there, word, BRAKE, DAY_AFTER,
};
use common::paired::{m, provider, unpaired, Paired, AT};
use common::written::{instant, payload};
use serde_json::{json, Value};

/// A new memory that says it was split off one that is forgotten takes with
/// it all that are said to be copies of its own.
#[test]
fn copies_of_a_copy_that_arrives_count() {
    let mut d = unpaired("bk-copies");
    d.write_words(60);
    let report = against(&mut d, |key, end| {
        let (copied, gone) = (m(998), m(999));
        let memories = (1..).zip(all(end, 60));
        let copies = memories.map(|(n, one)| also_a_copy(key, n, one, &copied));
        assert_eq!(give(end, copies.collect()), 0);
        forget(key, end, &gone);
        let empty = json!({});
        let content = Some((Salt::draw().expect("salt"), &empty));
        let root = row(key, &copied, m(7000), vec![], vec![gone], content);
        let refused = give(end, vec![json!({"memory_id": copied, "versions": [root]})]);
        assert_eq!(refused, 1);
    });
    d.sound();
    assert_eq!(d.words_left(60), 60);
    assert_eq!(report.held_back.memories(), set(1..=60));
}

/// A text that is forgotten before the memory arrives at it, and goes when
/// the memory moves on.
#[test]
fn a_text_forgotten_before_it_arrives_counts() {
    let mut d = holding("bk-before", 2, 0);
    d[0].write_words(60);
    meet(&mut d, 0, 1, AT, &Allowed::default());
    for n in 1..=60 {
        d[1].write(n, "nothing");
    }
    d[1].store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    let texts: Vec<String> = d[1].heads().into_values().collect();
    d[1].forget_ids(&texts);
    meet(&mut d, 0, 1, AT, &Allowed::default());
    for n in 1..=60 {
        d[1].write(n, "nothing at all");
    }
    meet(&mut d, 0, 1, AT, &Allowed::default());
    assert_eq!(d[0].words_left(60), 40);
    // The rest has to wait for the owner or for room, also in bits.
    for _ in 0..3 {
        meet(&mut d, 0, 1, AT, &Allowed::default());
    }
    assert_eq!(d[0].words_left(60), 40);
    meet(&mut d, 0, 1, DAY_AFTER, &Allowed::default());
    assert_eq!(d[0].words_left(60), 20);
}

/// The same between devices that do nothing wrong: a third settles a
/// conflict, and the copies are forgotten there.
#[test]
fn copies_forgotten_elsewhere_count() {
    let mut d = holding("bk-elsewhere", 4, 0);
    let none = Allowed::default();
    d[0].write_words(80);
    for other in 1..4 {
        meet(&mut d, 0, other, AT, &none);
    }
    for n in 1..=80 {
        d[1].write(n, "edited there");
        d[2].write(n, "edited here");
    }
    meet(&mut d, 1, 3, AT, &none);
    meet(&mut d, 2, 3, AT, &none);
    let copies =
        d[3].texts("SELECT DISTINCT memory_id FROM versions WHERE split_from_json != '[]'");
    assert_eq!(copies.len(), 80);
    d[3].forget_ids(&copies);
    // The first hears of the forgets, which name nothing it has, then of
    // the edits, and then of what became of them.
    let forgets = given::forgets(d[3].store.connection()).expect("read");
    let forgets: Vec<PyValue> = forgets.into_values().collect();
    let terms = Terms::of(BRAKE, None);
    d[0].store
        .take_forgets(&mut provider(), &forgets, terms)
        .expect("taken");
    meet(&mut d, 0, 1, AT, &none);
    meet(&mut d, 0, 3, AT, &none);
    assert!(d[0].words_left(80) >= 60, "{}", d[0].words_left(80));
}

/// A memory that says it came of fifteen, forgotten, takes the earlier texts
/// of all of them. It is one that goes, and fifteen that lose something.
#[test]
fn a_copy_of_many_counts_for_each() {
    let mut d = unpaired("bk-of-many");
    d.write_words(60);
    against(&mut d, |key, end| {
        let have = all(end, 60);
        let mut content = have[0]["content"].clone();
        let memories = (1..).zip(have);
        let edits = memories.map(|(n, one)| edited(key, n, one, m(5000 + n)));
        assert_eq!(give(end, edits.collect()), 0);
        content["body"] = json!("a note");
        let salt = Salt::draw().expect("salt");
        for n in 0..4 {
            let from = (n * 15 + 1..=n * 15 + 15).map(m).collect();
            let said = Some((salt, &content));
            let root = row(key, &m(900 + n), m(7000 + n), vec![], from, said);
            let copy = json!({"memory_id": m(900 + n), "versions": [root], "content": content,
                "salt": salt.to_hex()});
            assert_eq!(give(end, vec![copy]), 0);
            forget(key, end, &m(900 + n));
        }
    });
    d.sound();
    assert_eq!(d.words_left(60), 45);
}

/// This store signs a forget itself when a copy of a forgotten memory comes,
/// and its owner forgets here too. Neither is a yes to what another device
/// says was once said under those ids.
#[test]
fn an_id_forgotten_here_opens_no_way() {
    for by_owner in [false, true] {
        let mut d = unpaired(&format!("bk-signed-here-{by_owner}"));
        d.write_words(60);
        if by_owner {
            d.pair();
            d.forget_ids(&(6001..=6060).map(m).collect::<Vec<_>>());
        }
        let report = against(&mut d, |key, end| {
            let mine = all(end, 60);
            let salt = || Salt::draw().expect("salt");
            if !by_owner {
                forget(key, end, &m(999));
                let none = json!({});
                let copies = (6001..=6060).map(|n| {
                    let root = row(
                        key,
                        &m(n),
                        m(1000 + n),
                        vec![],
                        vec![m(999)],
                        Some((salt(), &none)),
                    );
                    json!({"memory_id": m(n), "versions": [root]})
                });
                assert_eq!(give(end, copies.collect()), 0);
            }
            let edits = (1..=60).zip(mine).map(|(n, mut one)| {
                let stands = text_id(&one);
                let (said, last) = (salt(), salt());
                let mut content = one["content"].clone();
                content["body"] = json!("nothing");
                let was = Some((said, &content));
                let gone = row(key, &m(n), m(6000 + n), vec![stands], vec![], was);
                let then = json!("nothing more");
                let mut now = content.clone();
                now["body"] = then;
                let head = row(
                    key,
                    &m(n),
                    m(8000 + n),
                    vec![m(6000 + n)],
                    vec![],
                    Some((last, &now)),
                );
                one["versions"]
                    .as_array_mut()
                    .expect("rows")
                    .extend([gone, head]);
                one["content"] = now;
                one["salt"] = json!(last.to_hex());
                one
            });
            assert_eq!(give(end, edits.collect()), 40);
        });
        d.sound();
        assert_eq!(d.words_left(60), 40);
        assert_eq!(report.held_back.memories().len(), 40);
    }
}

/// The owner forgets a copy here while the memory still stands at its text.
/// The edit that moves the memory on comes from another device: the text
/// goes from the files with it, and takes nothing of the day's.
#[test]
fn a_text_forgotten_here_goes_when_the_memory_moves_on() {
    let says = |d: &Paired| d.texts(&format!("SELECT body FROM memories WHERE id = '{}'", m(1)));
    let mut told = 0;
    // Which of the two edits wins is drawn.
    for n in 0..64 {
        if told == 4 {
            break;
        }
        let mut d = holding(&format!("bk-moves-{n}"), 2, 0);
        d[0].write(1, "the kettle");
        meet(&mut d, 0, 1, AT, &Allowed::default());
        d[0].write(1, &format!("the {}", word(1)));
        d[1].write(1, "in the cellar");
        let has = d[1].heads();
        let sent = d[0].gives(&has);
        d[1].takes(&sent);
        if says(&d[1]) != ["in the cellar"] {
            continue;
        }
        // The copy arrives, and then the line breaks.
        let has = d[0].heads();
        let mut sent = d[1].gives(&has);
        sent.memories
            .retain(|one| one.get("memory_id") != Some(&PyValue::str(&m(1))));
        d[0].takes(&sent);
        let copy = d[0].texts(&format!("SELECT id FROM memories WHERE id != '{}'", m(1)));
        assert_eq!(copy.len(), 1);
        d[0].forget_ids(&copy);
        let count = d[0].limit_row();
        meet(&mut d, 0, 1, AT, &Allowed::default());
        assert_eq!(says(&d[0]), ["in the cellar"]);
        assert_eq!([0, 1].map(|n| d[n].holds(&word(1))), [0, 0]);
        assert_eq!(d[0].limit_row(), count);
        told += 1;
    }
    assert_eq!(told, 4);
}

/// One version id is one memory's. Said to be of sixty, it is taken with the
/// first, and its forget reaches no other.
#[test]
fn a_version_is_one_memorys() {
    let mut d = unpaired("bk-in-many");
    d.write_words(60);
    let report = against(&mut d, |key, end| {
        let have = all(end, 60);
        let edits = (1..).zip(have);
        let edits: Vec<Value> = edits.map(|(n, one)| edited(key, n, one, m(5000))).collect();
        assert_eq!(give(end, edits.clone()), 59);
        assert_eq!(give(end, edits.clone()), 59);
        assert_eq!(forget(key, end, &m(5000))["refused"], json!([]));
        assert_eq!(give(end, edits), 59);
    });
    d.sound();
    assert_eq!(d.words_left(60), 59);
    assert!(report.held_back.is_empty());
    let why = |took: &Took| matches!(took, Took::Refused(why) if why.ends_with(&m(1)));
    assert_eq!(report.took.values().filter(|took| why(took)).count(), 59);
}

/// A yes to one memory is not one to those that were made its copies after
/// it was shown.
#[test]
fn a_yes_covers_no_copy_made_since() {
    let mut d = unpaired("bk-since");
    d.write_words(60);
    let report = against(&mut d, |key, end| {
        let ids: Vec<String> = (1..=21).map(m).collect();
        let heard = ask(end, &json!({"kind": "forgotten", "ids": ids}));
        assert_eq!(heard["held_back"].as_array().expect("a list").len(), 21);
        let memories = (1..).zip(all(end, 60)).skip(21);
        let copies = memories.map(|(n, one)| also_a_copy(key, n, one, &m(1)));
        assert_eq!(give(end, copies.collect()), 0);
    });
    assert_eq!(report.held_back.memories(), set(1..=21));
    let key = DeviceKey::from_seed(&[7; 32]);
    let row = Forget::signed(&key, &m(1), &instant(AT)).expect("signed");
    let yes = d.whole(set([1].into_iter()));
    d.allow(&yes);
    let mut terms = Terms::of(BRAKE, None);
    terms.allowed = Some(&yes);
    let (done, _) = d
        .store
        .take_forgets(&mut provider(), &[row.sent()], terms)
        .expect("taken");
    assert_eq!(d.count(), 60);
    // Shown with the rest, it can be allowed.
    let shown = done.held_back.losses;
    assert_eq!(shown, d.whole(set([1].into_iter().chain(22..=60))));
    d.allow(&shown);
    terms.allowed = Some(&shown);
    d.store
        .take_forgets(&mut provider(), &[row.sent()], terms)
        .expect("taken");
    assert_eq!(d.count(), 20);
}

/// Nor one to a memory whose copy was shown beside it, and not allowed.
#[test]
fn a_copy_that_was_not_allowed_stays() {
    let mut d = holding("bk-shown", 2, 30);
    for n in 1..=5 {
        d[0].write(n, &format!("attic {n}"));
        d[1].write(n, &format!("cellar {n}"));
    }
    meet(&mut d, 0, 1, AT, &Allowed::default());
    d[1].forget_these(1..=25);
    let shown = &meet(&mut d, 0, 1, AT, &Allowed::default())[0].held_back;
    assert_eq!((shown.memories().len(), shown.whole().len()), (30, 30));
    let yes = here(&only(shown, &set(1..=10)));
    let ends = meet(&mut d, 0, 1, AT, &yes);
    // 6 to 10 have no copy.
    assert_eq!((d[0].count(), ends[0].held_back.memories().len()), (30, 25));
    let held = &ends[0].held_back.memories();
    assert!(held.is_disjoint(&d[0].forgotten()));
}

/// What a device named that is no longer on the list holds up no forget of
/// another, and a yes to it ends it.
#[test]
fn what_a_removed_device_named_holds_up_nothing() {
    let mut d = holding("bk-removed", 3, 60);
    let none = Allowed::default();
    d[2].forget_these(1..=25);
    let held = meet(&mut d, 0, 2, AT, &none)[0].held_back.clone();
    assert_eq!(held.memories().len(), 25);
    let list = devices(d[0].store.connection())
        .expect("read")
        .expect("paired");
    let list = list.without(&d[0].key, "d2").expect("removed");
    d[0].store
        .keep_devices(&mut provider(), &list, None)
        .expect("kept");
    d[1].forget_these(30..=31);
    let ends = meet(&mut d, 0, 1, AT, &none);
    assert!(ends[0].same && ends[0].held_back.memories().is_empty());
    assert_eq!(d[0].count(), 58);
    // One of them waits still, now from this device, until the yes.
    d[1].forget_these(1..=1);
    let ends = meet(&mut d, 0, 1, DAY_AFTER, &none);
    assert_eq!(ends[0].held_back.memories(), set(1..=1));
    let yes = here(&held);
    assert!(meet(&mut d, 0, 1, DAY_AFTER, &yes)[0].same);
    d[1].forget_these(2..=9);
    assert!(meet(&mut d, 0, 1, DAY_AFTER, &none)[0].same);
    assert_eq!(d[0].count(), 49);
}

/// A memory and its text by a name of its own are one.
#[test]
fn a_memory_and_its_text_are_one() {
    let mut d = holding("bk-one", 3, 40);
    let none = Allowed::default();
    for n in 1..=20 {
        d[0].write(n, &format!("attic {n}"));
        d[1].write(n, &format!("cellar {n}"));
    }
    meet(&mut d, 0, 2, AT, &none);
    meet(&mut d, 1, 2, AT, &none);
    d[2].forget_these(1..=20);
    let ends = meet(&mut d, 0, 2, AT, &none);
    assert!(ends[0].held_back.memories().is_empty());
    assert_eq!(d[0].count(), 20);
}

/// A forget that cannot be done here, of a memory a newer build wrote, is
/// asked for each time and takes nothing: it does not use up the day.
#[test]
fn a_forget_that_cannot_be_done_costs_nothing() {
    let mut d = holding("bk-newer", 2, 10);
    let none = Allowed::default();
    d[0].newer("kettle 7", None);
    d[1].forget_these([7].into_iter());
    for _ in 0..3 {
        let ends = meet(&mut d, 0, 1, AT, &none);
        assert_eq!(ends[0].forgets_refused.len(), 1, "{ends:?}");
    }
    assert_eq!(d[0].limit_row(), "");
    d[1].forget_these([1].into_iter());
    meet(&mut d, 0, 1, AT, &none);
    assert_eq!(d[0].count(), 9);
}

/// What arrives and is taken counts for the next exchange too, and what is
/// refused does not.
#[test]
fn only_what_was_taken_is_kept() {
    let mut d = unpaired("bk-kept");
    d.write_words(50);
    against(&mut d, |key, end| {
        forget(key, end, &m(999));
        let memories = (1..).zip(all(end, 50));
        let copies = memories.map(|(n, one)| also_a_copy(key, n, one, &m(999)));
        assert_eq!(give(end, copies.collect()), 30);
    });
    assert_eq!(d.count(), 30);
    let kept: Value = serde_json::from_str(&d.limit_row()).expect("json");
    let taken = kept["taken"].as_array().expect("a list");
    assert_eq!(taken.len(), 20, "{kept}");
    against(&mut d, |key, end| {
        forget(key, end, &m(50));
    });
    assert_eq!(d.count(), 30);
}

/// The admin's yes reaches a memory that another device refuses for want of
/// room, though no forget is left to send.
#[test]
fn a_yes_travels_for_a_memory_that_arrives() {
    let mut d = holding("bk-travels", 2, 0);
    let none = Allowed::default();
    d[0].write_words(30);
    meet(&mut d, 0, 1, AT, &none);
    let texts: Vec<String> = d[1].heads().into_values().collect();
    for n in 1..=30 {
        d[0].write(n, "nothing");
    }
    d[0].store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    d[0].forget_ids(&texts);
    let ends = meet(&mut d, 0, 1, AT, &none);
    let shown = &ends[0].held_back_there;
    assert_eq!(shown.memories(), set(1..=30));
    assert_eq!(d[1].words_left(30), 30);
    let ends = meet(&mut d, 0, 1, AT, &there(shown));
    assert!(ends[0].same, "{ends:?}");
    assert_eq!(d[1].words_left(30), 0);
    let refused = |took: &Took| matches!(took, Took::Refused(_));
    assert!(!ends[1].took.values().any(refused));
    assert!(ends[0].held_back_there.is_empty());
}

/// A row that no store of this build wrote is read as far as it goes, and
/// stops nothing.
#[test]
fn a_row_of_another_make_is_no_trouble() {
    let mut d = holding("bk-count", 2, 30);
    d[1].forget_these(1..=2);
    meet(&mut d, 0, 1, AT, &Allowed::default());
    let far = [i64::MAX, i64::MIN].map(|at| json!([m(1), at]));
    let huge: Value = serde_json::from_str(&"9".repeat(30)).expect("a number");
    let taken = json!([far[0], far[1], [m(2), huge], [m(2)], 7, "x"]);
    for row in [
        json!({"held": 7, "taken": taken}).to_string(),
        json!([]).to_string(),
        "{".to_owned(),
    ] {
        rusqlite::Connection::open(&d[0].file)
            .expect("open")
            .execute(
                "UPDATE meta SET value = ?1 WHERE key = 'sync_brake'",
                [&row],
            )
            .expect("set");
        let next = 3 + 30 - d[0].count() as u64 - 2;
        d[1].forget_these(next..=next);
        assert!(meet(&mut d, 0, 1, AT, &Allowed::default())[0].same, "{row}");
    }
    assert_eq!(d[0].count(), 25);
}

/// A memory is touched by what quotes its earlier texts as well, whatever
/// its body says: claims, and the notes of links.
#[test]
fn claims_that_go_count() {
    let mut d = unpaired("bk-claims");
    for n in 1..=60 {
        let links = json!([{"type": "extends", "target_id": m(900), "note": word(n)}]);
        let record = json!({"id": m(n), "body": format!("kettle {n}"), "scopes": ["global"],
            "claims": [word(n)], "links": links,
            "confidence": "high", "source": "explicit-statement",
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        d.store
            .put_memory(
                &mut provider(),
                &common::bulk::memory(&record),
                Put::default(),
            )
            .expect("put");
    }
    let report = against(&mut d, |key, end| {
        let memories = (1..).zip(all(end, 60));
        let bare = |content: &mut Value| {
            content["claims"] = json!([]);
            content["links"] = json!([]);
        };
        let edits = memories.map(|(n, one)| changed(key, n, one, m(5000 + n), bare));
        assert_eq!(give(end, edits.collect()), 0);
        let texts: Vec<String> = (5001..=5060).map(m).collect();
        ask(end, &json!({"kind": "forgotten", "ids": texts}));
    });
    d.sound();
    assert_eq!(report.held_back.memories(), set(1..=60));
    assert_eq!(d.words_left(60), 60);
}

/// So does a forget of the text a memory stands at. What events quote of it
/// goes at once, and its earlier text with the owner's next edit.
#[test]
fn a_text_that_stands_counts() {
    let mut d = unpaired("bk-stands");
    for n in 1..=60 {
        d.write(n, &format!("kettle {n} {}", word(n)));
        let told = json!({"query": format!("asked{}", word(n)), "returned": [m(n)], "hits": 1});
        d.event("search", &told);
    }
    let report = against(&mut d, |key, end| {
        for one in all(end, 60) {
            forget(key, end, &text_id(&one));
        }
    });
    assert_eq!(report.held_back.memories(), set(21..=60));
    let asked = |d: &Paired| {
        let left = (1..=60).filter(|n| d.holds(&format!("asked{}", word(*n))) > 0);
        left.count()
    };
    assert_eq!(asked(&d), 40);
    for n in 1..=60 {
        d.write(n, "the owner's new words");
    }
    d.store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    d.sound();
    assert_eq!((asked(&d), d.words_left(60)), (40, 40));
}

/// And a version that arrives after it was forgotten, where the memory comes
/// to stand at it.
#[test]
fn coming_to_a_forgotten_text_counts() {
    let mut d = unpaired("bk-comes");
    d.write_words(60);
    against(&mut d, |key, end| {
        for n in 1..=60 {
            forget(key, end, &m(5000 + n));
        }
        let memories = (1..).zip(all(end, 60));
        let edits = memories.map(|(n, one)| edited(key, n, one, m(5000 + n)));
        assert_eq!(give(end, edits.collect()), 40);
    });
    for n in 1..=60 {
        d.write(n, "the owner's new words");
    }
    d.store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    assert_eq!(d.words_left(60), 40);
}

/// Copies said to be of others take from those as well.
#[test]
fn a_copy_and_what_it_came_of_are_two() {
    let mut d = unpaired("bk-two");
    d.write_words(60);
    let report = against(&mut d, |key, end| {
        let have = all(end, 60);
        let of = |n: u64| have[n as usize - 1].clone();
        let edits = (1..=20).map(|n| edited(key, n, of(n), m(6000 + n)));
        assert_eq!(give(end, edits.collect()), 0);
        let copies = (21..=40).map(|n| also_a_copy(key, n, of(n), &m(n - 20)));
        assert_eq!(give(end, copies.collect()), 0);
        for n in 21..=40 {
            forget(key, end, &m(n));
        }
    });
    d.sound();
    assert_eq!(d.words_left(60), 40);
    assert_eq!(report.held_back.memories(), set((11..=20).chain(31..=40)));
    assert_eq!(report.held_back.whole(), set(31..=40));
}

/// A yes to memories is none to those they are said to be copies of since,
/// and one to an earlier text none to the memory.
#[test]
fn a_yes_covers_what_each_was_shown_to_lose() {
    let mut d = unpaired("bk-each");
    d.write_words(60);
    let report = against(&mut d, |key, end| {
        let ids: Vec<String> = (31..=55).map(m).collect();
        ask(end, &json!({"kind": "forgotten", "ids": ids}));
        let have = all(end, 60);
        let of = |n: u64| have[n as usize - 1].clone();
        let edits = (1..=25).map(|n| edited(key, n, of(n), m(5000 + n)));
        assert_eq!(give(end, edits.collect()), 0);
        let texts: Vec<String> = (5001..=5025).map(m).collect();
        ask(end, &json!({"kind": "forgotten", "ids": texts}));
        let copies = (31..=55).map(|n| also_a_copy(key, n, of(n), &m(n - 30)));
        assert_eq!(give(end, copies.collect()), 0);
    });
    let key = DeviceKey::from_seed(&[7; 32]);
    let forgets = |ns: std::ops::RangeInclusive<u64>| -> Vec<PyValue> {
        let signed = ns.map(|n| Forget::signed(&key, &m(n), &instant(AT)).expect("signed"));
        signed.map(|row| row.sent()).collect()
    };
    let take = |d: &mut Paired, rows: &[PyValue], yes: &Shown| {
        let mut terms = Terms::of(BRAKE, None);
        terms.allowed = Some(yes);
        let (done, _) = d
            .store
            .take_forgets(&mut provider(), rows, terms)
            .expect("taken");
        done.held_back
    };
    let yes = d.whole(set(31..=55));
    d.allow(&yes);
    let held = take(&mut d, &forgets(31..=55), &yes);
    assert_eq!((held.forgets, d.words_left(60)), (set(31..=55), 60));
    let shown = report.held_back;
    assert_eq!(shown.memories(), set((1..=25).chain(31..=55)));
    assert_eq!(shown.whole(), set(31..=55));
    d.allow(&shown);
    let held = take(&mut d, &forgets(1..=25), &shown);
    assert_eq!((held.forgets, d.count()), (set(1..=25), 60));
    let held = take(&mut d, &forgets(31..=55), &shown);
    assert_eq!(
        (held.forgets.len(), d.count(), d.words_left(60)),
        (0, 35, 10)
    );
}

/// A memory counts once in a day, however often it is touched.
#[test]
fn a_memory_counts_once_in_a_day() {
    let mut d = unpaired("bk-once");
    d.write_words(30);
    against(&mut d, |key, end| {
        let have = all(end, 30);
        for one in &have[..20] {
            assert_eq!(forget(key, end, &text_id(one))["refused"], json!([]));
        }
        for n in 1..=20 {
            assert_eq!(forget(key, end, &m(n))["refused"], json!([]));
        }
        assert_ne!(forget(key, end, &m(21))["refused"], json!([]));
    });
    assert_eq!(d.count(), 10);
}

/// Forgets that cannot be done here hold up none that can.
#[test]
fn what_cannot_be_forgotten_holds_up_nothing() {
    let mut d = holding("bk-cannot", 2, 30);
    for n in 28..=30 {
        d[0].newer(&format!("kettle {n}"), None);
    }
    d[1].forget_these((1..=18).chain(28..=30));
    let ends = meet(&mut d, 0, 1, AT, &Allowed::default());
    assert!(ends[0].held_back.is_empty(), "{ends:?}");
    assert_eq!((d[0].count(), ends[0].forgets_refused.len()), (12, 3));
}

/// A yes ends the wait where no device has the forget to send any more.
#[test]
fn a_yes_with_nothing_to_send_ends_the_wait() {
    let mut d = holding("bk-ends", 3, 60);
    let none = Allowed::default();
    d[2].forget_these(1..=25);
    let held = meet(&mut d, 0, 2, AT, &none)[0].held_back.clone();
    let list = devices(d[0].store.connection())
        .expect("read")
        .expect("paired");
    let list = list.without(&d[0].key, "d2").expect("removed");
    d[0].store
        .keep_devices(&mut provider(), &list, None)
        .expect("kept");
    let yes = here(&held);
    assert!(meet(&mut d, 0, 1, AT, &yes)[0].same);
    d[1].forget_these(1..=1);
    let ends = meet(&mut d, 0, 1, AT, &none);
    assert!(ends[0].held_back.is_empty() && ends[0].same);
}

/// A memory that would take one that waits is refused with that reason, on
/// any day.
#[test]
fn what_waits_is_the_reason() {
    let mut d = unpaired("bk-reason");
    d.write_words(30);
    let mut sent = Value::Null;
    against(&mut d, |key, end| {
        let ids: Vec<String> = (1..=21).map(m).collect();
        ask(end, &json!({"kind": "forgotten", "ids": ids}));
        forget(key, end, &m(999));
        sent = also_a_copy(key, 1, all(end, 1)[0].clone(), &m(999));
    });
    let mut clock = common::bulk::Replay::setup(instant("2001-03-04T04:00:01+00:00"));
    let sent = [payload(&sent.to_string())];
    let (done, _) = d
        .store
        .take_memories(&mut clock, &sent, Terms::of(BRAKE, None))
        .expect("taken");
    assert_eq!(done.held_back, d.whole(set(1..=1)));
    let Took::Refused(why) = &done.memories[0] else {
        panic!("{done:?}");
    };
    assert!(why.contains("waits for its owner"), "{why}");
}

/// The limit holds between two exchanges in one second, and where the clock
/// was set back between them.
#[test]
fn a_clock_set_back_makes_no_room() {
    let mut d = holding("bk-back", 2, 50);
    let none = Allowed::default();
    d[1].forget_these(1..=20);
    meet(&mut d, 0, 1, "2001-02-05T04:00:00+00:00", &none);
    assert_eq!(d[0].count(), 30);
    d[1].forget_these(21..=21);
    for at in ["04:00:00.5", "03:59:59", "01:00:00"] {
        meet(&mut d, 0, 1, &format!("2001-02-05T{at}+00:00"), &none);
        assert_eq!(d[0].count(), 30, "{at}");
    }
}

/// What a transaction says it wrote is what the log has, also where a pass
/// over the log was undone in it.
#[test]
fn the_rows_committed_are_the_logs() {
    let mut d = unpaired("bk-rows");
    d.write_words(30);
    let key = DeviceKey::from_seed(&[7; 32]);
    let list = Devices::started(&d.key, "d0")
        .and_then(|l| l.with(&d.key, "me", key.public()))
        .expect("a list");
    d.store
        .keep_devices(&mut provider(), &list, None)
        .expect("kept");
    let ids: Vec<String> = (1..=30).map(m).collect();
    let mut clock = provider();
    let mut tx = d.store.begin(&mut clock).expect("begun");
    let marks = json!({"id": m(31), "body": "kettle 31", "scopes": ["global"],
        "confidence": "high", "source": "explicit-statement",
        "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
    tx.put_memory(&common::bulk::memory(&marks), Put::default())
        .expect("put");
    let undone: Result<(), RecordWriteError> = tx.scope(|tx| {
        let all = [&ids[..], &[m(31)]].concat();
        tx.forget(&all, Relink::default(), None)?;
        Err(RecordWriteError::Raised {
            class: "ValueError",
            message: Vec::new(),
        })
    });
    assert!(undone.is_err());
    let committed = tx.commit().expect("committed");
    d.sound();
    assert!(!committed.rows.is_empty());
    for row in &committed.rows {
        let kept = d.texts(&format!("SELECT payload FROM log WHERE seq = {}", row.seq));
        assert_eq!(kept[0], row.payload);
    }
}
