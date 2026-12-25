//! `device add`, `remove` and `reset` on real stores: what each does when it
//! goes well, and what the devices hold after it.

mod common;

use std::collections::BTreeSet;

use bettermemory_core::store::exchange::Allowed;
use bettermemory_core::store::pairing::Names;
use bettermemory_core::store::writers::{Put, Relink};
use bettermemory_core::sync::device;
use common::brake::{meet as meet_limited, set};
use common::owner::{line, owner, sync, sync_over, two};
use common::paired::{m, provider, unpaired, Paired, AT};
use common::pairing::{
    adds, around, backup, closed, copied, key_of, list_of, names_of, own_again, pair, pair_over,
    put_back, remove, reset, why, without_keys, Says,
};
use serde_json::json;

fn three(name: &str) -> Vec<Paired> {
    (0..3).map(|i| unpaired(&format!("{name}-{i}"))).collect()
}

/// Whether both hold the same after an exchange, or why there was none.
fn meet(d: &mut [Paired], a: usize, b: usize) -> [Result<bool, String>; 2] {
    let (a, b) = two(d, a, b);
    sync_over(a, b, usize::MAX).map(|(ended, _)| ended.map(|r| r.same).map_err(|e| e.to_string()))
}

fn forget(p: &mut Paired, n: u64) {
    p.store
        .forget(&mut provider(), &[m(n)], Relink::default(), None)
        .expect("forgotten");
}

/// The same as a store with no `strict_provenance` set does it.
fn forget_loosely(p: &mut Paired, n: u64) {
    let reads = Relink {
        strict: false,
        ..Relink::default()
    };
    p.store
        .forget(&mut provider(), &[m(n)], reads, None)
        .expect("forgotten");
}

fn bodies(p: &Paired) -> Vec<String> {
    p.texts("SELECT body FROM memories ORDER BY body")
}

/// The tables are what the log says. A log with a part from before its key
/// does not verify whole, as nobody can tell of that part.
fn folds(p: &Paired) {
    assert_eq!(common::written::refold(&p.file)["status"], json!("ok"));
}

const REMOVED: &str = "that device was removed; reset it and pair it again";

/// The first device added starts the list. The next hears of the ones
/// before it, and they of it when they exchange. A name is freed when its
/// device is removed, and its key is not.
#[test]
fn devices_are_added_and_removed() {
    let mut d = three("pair-all");
    d[1].write(1, "the kettle");
    forget(&mut d[1], 1);
    let (mac, hub) = two(&mut d, 0, 1);
    pair(mac, hub, "hub");
    let (mac, flight) = two(&mut d, 0, 2);
    pair(mac, flight, "flight");
    assert_eq!(names_of(&d[0]), ["mac", "hub", "flight"]);
    assert_eq!(names_of(&d[1]), ["mac", "hub"]);
    assert_eq!(names_of(&d[2]), ["mac", "hub", "flight"]);
    assert_eq!(meet(&mut d, 1, 2), [Ok(true), Ok(true)]);
    assert_eq!(names_of(&d[1]), names_of(&d[0]));
    // What it forgot before it was paired is known to the others.
    assert_eq!(d[2].forgotten(), [m(1)].into());

    let stops = |done: Result<_, String>| done.map(|_: _| ()).expect_err("refused");
    assert_eq!(
        stops(remove(&mut d[1], "flight")),
        "only the device that started the list can change it"
    );
    assert_eq!(
        stops(remove(&mut d[0], "mac")),
        "the device that started the list cannot be removed from it"
    );
    assert_eq!(
        stops(remove(&mut d[0], "kettle")),
        "no device on the list has that name"
    );
    let list = remove(&mut d[0], "flight").expect("removed");
    assert_eq!(Some(list), list_of(&d[0]));
    assert_eq!(meet(&mut d, 0, 1), [Ok(true), Ok(true)]);
    assert_eq!(names_of(&d[1]), ["mac", "hub"]);
    for one in [0, 1] {
        let ends = meet(&mut d, one, 2);
        assert!(ends.iter().all(Result::is_err), "{ends:?}");
    }
    // Told before anyone compares words.
    let (mac, flight) = two(&mut d, 0, 2);
    let (mut here, mut there) = (Says::yes(), Says::yes());
    let [added, joined] = pair_over(mac, flight, "flight", (&mut here, &mut there), usize::MAX);
    assert_eq!(why(added), REMOVED);
    assert!(why(joined).ends_with(REMOVED));
    assert_eq!((here.words, there.words), (None, None));
    reset(flight).expect("reset");
    pair(mac, flight, "flight");
    assert_eq!(names_of(&d[2]), ["mac", "hub", "flight"]);
    assert_eq!(meet(&mut d, 0, 2), [Ok(true), Ok(true)]);
    for one in &d {
        one.sound();
    }
}

/// A no on either screen pairs nothing on either device, and the other side
/// hears of it.
#[test]
fn a_no_on_either_screen_pairs_nothing() {
    let mut d = three("pair-no");
    let (mac, hub) = two(&mut d, 0, 1);
    for yes in [[false, true], [true, false], [false, false]] {
        let mut says = yes.map(|same| Says {
            same,
            ..Says::yes()
        });
        let [here, there] = &mut says;
        let ends = pair_over(mac, hub, "hub", (here, there), usize::MAX);
        for ended in ends {
            let said = why(ended);
            let same = "the words were not said to be the same, so nothing was paired";
            assert!(said.ends_with(same), "{yes:?}: {said}");
        }
        assert_eq!((list_of(mac), list_of(hub)), (None, None), "{yes:?}");
    }
    pair(mac, hub, "hub");
}

/// What is refused before anyone compares words, and what a device that has
/// a list already answers.
#[test]
fn what_cannot_be_added_is_told_first() {
    let mut d = three("pair-first");
    let (mac, hub) = two(&mut d, 0, 1);
    pair(mac, hub, "hub");
    let mut refuse = |on: usize, own: &str, other: &str| {
        let (mut end, there) = line(usize::MAX);
        drop(there);
        let mut says = Says::yes();
        let done = adds(&mut d[on], &mut end, Names { own, other }, &mut says);
        assert_eq!(says.words, None);
        assert!(end.wrote.is_empty());
        why(done)
    };
    let name = "a device's name is 1 to 32 of a-z, 0-9 and -";
    let not_the_admin = "only the device that started the list can change it";
    assert_eq!(refuse(1, "hub", "flight"), not_the_admin);
    assert_eq!(refuse(1, "hub", "mac"), not_the_admin);
    assert_eq!(refuse(0, "mac", "Flight 1"), name);
    assert_eq!(refuse(2, "Flight 1", "mac"), name);

    let told = |mac: &mut Paired, other: &mut Paired, name: &str| {
        let (mut here, mut there) = (Says::yes(), Says::yes());
        let ends = pair_over(mac, other, name, (&mut here, &mut there), usize::MAX);
        assert_eq!(there.words, None, "{name}");
        ends.map(why)
    };
    // Another's name, and a device by another name than it has.
    let (mac, flight) = two(&mut d, 0, 2);
    let [added, _] = told(mac, flight, "hub");
    assert_eq!(added, "another device has that name");
    assert_eq!(list_of(flight), None);
    let (mac, hub) = two(&mut d, 0, 1);
    let [added, _] = told(mac, hub, "hub-2");
    assert_eq!(added, "that device is on the list already, as hub");
    // Paired by the mac, and now by another.
    let (hub, flight) = two(&mut d, 1, 2);
    let [_, joined] = told(flight, hub, "hub");
    assert!(joined.starts_with("the device to add is paired already"));
    assert_eq!(names_of(hub), ["mac", "hub"]);
    // A copy of this device.
    let key = |p: &Paired| device::key_path(&p.c.join("keys"), &p.id);
    let mut copy = unpaired("pair-first-copy");
    std::fs::copy(key(&d[0]), key(&copy)).expect("copied");
    let [added, _] = told(&mut d[0], &mut copy, "copy");
    assert!(added.contains("one is a copy of the other"));
    reset(&mut copy).expect("reset");
    pair(&mut d[0], &mut copy, "copy");
}

/// A device that is on a list and lost its key says so. It does not draw
/// another one, which no list has.
#[test]
fn a_paired_store_that_lost_its_device_key_says_so() {
    let mut d = three("pair-keyless");
    let (mac, hub) = two(&mut d, 0, 1);
    pair(mac, hub, "hub");
    for p in &d[..2] {
        std::fs::remove_file(device::key_path(&p.c.join("keys"), &p.id)).expect("gone");
    }
    let (mac, flight) = two(&mut d, 0, 2);
    let gone = "its device key is gone";
    let (mut here, mut there) = (Says::yes(), Says::yes());
    let [added, _] = pair_over(mac, flight, "flight", (&mut here, &mut there), usize::MAX);
    assert!(why(added).contains(gone));
    let removed = remove(mac, "hub").expect_err("refused");
    assert!(removed.contains(gone), "{removed}");
    let (hub, flight) = two(&mut d, 1, 2);
    let [_, joined] = pair_over(flight, hub, "hub", (&mut here, &mut there), usize::MAX);
    assert!(why(joined).contains(gone));
    for p in &d[..2] {
        assert!(!device::key_path(&p.c.join("keys"), &p.id).exists());
    }
    reset(&mut d[1]).expect("reset");
    let (hub, flight) = two(&mut d, 1, 2);
    pair(flight, hub, "hub");
}

/// The admin is put back to a backup from before it removed a device, or
/// before it had a list at all. The removed one stays out: it tells of its
/// removal itself, or another does, and the admin takes it from no other.
#[test]
fn a_removed_device_stays_out_when_the_admin_goes_back() {
    for had_a_list in [true, false] {
        let mut d = three(&format!("pair-back-{had_a_list}"));
        let kept = d[0].c.join("kept.sqlite");
        if !had_a_list {
            backup(&d[0], &kept);
        }
        for (other, name) in [(1, "hub"), (2, "flight")] {
            let (mac, other) = two(&mut d, 0, other);
            pair(mac, other, name);
        }
        if had_a_list {
            backup(&d[0], &kept);
        }
        assert_eq!(meet(&mut d, 0, 1), [Ok(true), Ok(true)]);
        let removed = remove(&mut d[0], "flight").expect("removed");
        for other in [1, 2] {
            let _ = meet(&mut d, 0, other);
            assert_eq!(names_of(&d[other]), ["mac", "hub"]);
        }
        closed(&mut d[0], |mac| put_back(mac, &kept));
        assert_eq!(list_of(&d[0]).is_some(), had_a_list);

        let (mac, flight) = two(&mut d, 0, 2);
        let (mut here, mut there) = (Says::yes(), Says::yes());
        let [added, joined] = pair_over(mac, flight, "flight", (&mut here, &mut there), usize::MAX);
        assert_eq!(why(added), REMOVED);
        why(joined);
        // It knows now, whatever the next device it meets says.
        let list = list_of(&d[0]).expect("a list");
        assert_eq!(list.removed(), removed.removed());
        assert_eq!(names_of(&d[0]), ["mac", "hub"]);
        let (mac, hub) = two(&mut d, 0, 1);
        pair(mac, hub, "hub");
        assert_eq!(meet(&mut d, 0, 1), [Ok(true), Ok(true)]);
        for one in [0, 1] {
            assert!(list_of(&d[one])
                .expect("a list")
                .named(d[2].key.public())
                .is_none());
            assert!(meet(&mut d, one, 2).iter().all(Result::is_err));
        }
    }
}

/// The removed device says nothing of its removal, and the admin that was put
/// back takes it for one of its own. Any other device ends that.
#[test]
fn a_removal_is_heard_from_another_device_when_the_removed_one_is_silent() {
    let mut d = three("pair-silent");
    for (other, name) in [(1, "hub"), (2, "flight")] {
        let (mac, other) = two(&mut d, 0, other);
        pair(mac, other, name);
    }
    let kept = d[0].c.join("kept.sqlite");
    backup(&d[0], &kept);
    remove(&mut d[0], "flight").expect("removed");
    let _ = meet(&mut d, 0, 1);
    closed(&mut d[0], |mac| put_back(mac, &kept));
    let (mac, flight) = two(&mut d, 0, 2);
    pair(mac, flight, "flight");
    // Adding another signs a list that names it again, at the revision the
    // removal had.
    let mut other = unpaired("pair-silent-other");
    pair(&mut d[0], &mut other, "other");
    assert_eq!(names_of(&d[0]), ["mac", "hub", "flight", "other"]);
    let refused = meet(&mut d, 1, 2);
    assert!(refused.iter().all(Result::is_err), "{refused:?}");
    let _ = meet(&mut d, 0, 1);
    let out = d[2].key.public();
    for one in [0, 1] {
        assert!(list_of(&d[one]).expect("a list").named(out).is_none());
        assert!(meet(&mut d, one, 2).iter().all(Result::is_err));
    }
}

/// The admin is lost. Another device resets, starts a new list and pairs
/// the rest again. Their memories join up, and nothing forgotten is back.
#[test]
fn a_new_list_is_started_when_the_admin_is_lost() {
    let mut d = three("pair-lost");
    for (other, name) in [(1, "hub"), (2, "flight")] {
        let (mac, other) = two(&mut d, 0, other);
        pair(mac, other, name);
    }
    for (n, body) in [(1, "the kettle"), (2, "the ladder"), (3, "the anvil")] {
        d[0].write(n, body);
    }
    d[0].write(4, "the lamp");
    for other in [1, 2] {
        assert_eq!(meet(&mut d, 0, other), [Ok(true), Ok(true)]);
    }
    forget(&mut d[1], 2);
    d[2].write(3, "the anvil is in the hall");

    let before = key_of(&d[1]);
    reset(&mut d[1]).expect("reset");
    assert_ne!(key_of(&d[1]), before);
    assert_eq!(list_of(&d[1]), None);
    // Forgotten while on no list, and signed when it has one again.
    forget(&mut d[1], 1);
    let (hub, flight) = two(&mut d, 1, 2);
    let (mut here, mut there) = (Says::yes(), Says::yes());
    let [_, joined] = pair_over(hub, flight, "flight", (&mut here, &mut there), usize::MAX);
    assert!(why(joined).starts_with("the device to add is paired already"));
    reset(flight).expect("reset");
    pair(hub, flight, "flight");
    assert_eq!(meet(&mut d, 1, 2), [Ok(true), Ok(true)]);
    for one in &d[1..] {
        assert_eq!(names_of(one), ["mac", "flight"]);
        assert_eq!(bodies(one), ["the anvil is in the hall", "the lamp"]);
        assert_eq!(one.forgotten(), [m(1), m(2)].into());
        one.sound();
    }
    // The admin that was not lost after all is a stranger to them.
    assert!(meet(&mut d, 0, 1).iter().all(Result::is_err));
}

/// A key file that cannot be read stops a pairing and not a reset, and one
/// reset that stopped half way is ended by the next.
#[test]
fn a_reset_mends_what_it_finds() {
    let mut d = three("pair-reset");
    let (mac, hub) = two(&mut d, 0, 1);
    let path = device::key_path(&hub.c.join("keys"), &hub.id);
    std::fs::write(&path, b"short").expect("damaged");
    let (mut here, mut there) = (Says::yes(), Says::yes());
    let [_, joined] = pair_over(mac, hub, "hub", (&mut here, &mut there), usize::MAX);
    let said = why(joined);
    assert!(said.contains("bettermemory device reset"), "{said}");
    assert_eq!(std::fs::read(&path).expect("left"), b"short");
    reset(hub).expect("reset");
    pair(mac, hub, "hub");

    hub.write(1, "the kettle");
    let before = key_of(hub);
    around(
        hub,
        "CREATE TRIGGER stop BEFORE DELETE ON device_list BEGIN SELECT raise(ABORT, 'stopped'); END",
    );
    reset(hub).expect_err("stopped");
    // On a list that does not have it, and so nobody's device.
    assert_ne!(key_of(hub), before);
    assert_eq!(names_of(hub), ["mac", "hub"]);
    assert!(meet(&mut d, 0, 1).iter().all(Result::is_err));
    around(&d[1], "DROP TRIGGER stop");
    reset(&mut d[1]).expect("reset");
    assert_eq!(list_of(&d[1]), None);
    assert!(remove(&mut d[0], "hub").is_ok());
    let (mac, hub) = two(&mut d, 0, 1);
    pair(mac, hub, "hub");
    assert_eq!(meet(&mut d, 0, 1), [Ok(true), Ok(true)]);
    assert_eq!(bodies(&d[0]), ["the kettle"]);
}

/// Two devices that migrated one folder have the same memories under the
/// same ids. Each is one memory after the pairing, and where one of them was
/// edited since, or removed, nothing of it is lost.
#[test]
fn stores_with_the_same_memories_join_up() {
    for caller in [0, 1] {
        let mut d = three(&format!("pair-same-{caller}"));
        for p in &mut d[..2] {
            for n in 1..=6 {
                p.write(n, &format!("kettle {n}"));
            }
        }
        d[0].write(7, "of one alone");
        d[1].write(2, "kettle 2, edited since");
        d[1].store
            .tombstone(&mut provider(), &m(3), "stale", None, None)
            .expect("removed");
        forget(&mut d[0], 4);
        let (mac, hub) = two(&mut d, 0, 1);
        let [here, there] = pair(mac, hub, "hub");
        // Neither has a new key, so nobody is asked.
        assert!(here.told.is_empty() && there.told.is_empty());
        let ends = sync(&mut d, caller, 1 - caller);
        assert!(ends.iter().all(|end| end.same));
        assert_eq!(d[0].all(), d[1].all());
        for p in &d[..2] {
            p.sound();
            let live = p.texts("SELECT id FROM memories");
            assert_eq!(p.texts("SELECT id FROM tombstones"), [m(3)]);
            let all: BTreeSet<String> = live.iter().cloned().collect();
            // Both texts of the one that differs, in two memories.
            assert!(all.is_superset(&[1, 2, 5, 6, 7].map(m).into()), "{all:?}");
            let has = bodies(p);
            for body in ["kettle 2", "kettle 2, edited since"] {
                assert_eq!(has.iter().filter(|b| *b == body).count(), 1, "{has:?}");
            }
            assert_eq!(live.len(), 6);
            assert_eq!(p.forgotten(), [m(4)].into());
        }
    }
}

/// A copy of a store without its keys has all its memories from before its
/// new key. Its owner is told how many, once, and on a yes they are its own
/// again: on the log under the new key, whether in force or removed.
#[test]
fn a_copy_without_its_key_is_vouched_for_at_once() {
    let mut d = three("pair-copied");
    for n in 1..=6 {
        d[0].write(n, &format!("kettle {n}"));
    }
    d[0].store
        .tombstone(&mut provider(), &m(5), "stale", None, None)
        .expect("removed");
    d[1] = copied(&d[0], "pair-copied-to");
    d[1].write(6, "kettle 6, edited here since");
    d[1].write(7, "kettle 7, new here");
    let before = d[1].all();
    let (mac, hub) = two(&mut d, 0, 1);
    let [here, there] = pair(mac, hub, "hub");
    assert!(here.told.is_empty());
    assert_eq!(there.told, [set(1..=5)]);
    assert!(before.is_empty());
    folds(&d[1]);
    // They are held against the log under the key it has now.
    assert_eq!(own_again(&mut d[1], &mut Says::yes()).expect("asked"), 0);
    around(
        &d[1],
        &format!("UPDATE memories SET body = 'altered' WHERE id = '{}'", m(1)),
    );
    let ends = sync(&mut d, 0, 1);
    let kept: Vec<&String> = ends[1].kept_here.keys().collect();
    assert_eq!(kept, [&m(1)]);
    assert!(ends[1].kept_here[&m(1)].contains("not by bettermemory"));
    around(
        &d[1],
        &format!(
            "UPDATE memories SET body = 'kettle 1' WHERE id = '{}'",
            m(1)
        ),
    );
    let ends = sync(&mut d, 0, 1);
    assert!(ends.iter().all(|end| end.same), "{ends:?}");
    assert_eq!(d[0].all(), d[1].all());
    let has = bodies(&d[0]);
    let mut expected: Vec<String> = [1, 2, 3, 4, 6].map(|n| format!("kettle {n}")).into();
    expected.extend(["kettle 6, edited here since", "kettle 7, new here"].map(String::from));
    expected.sort();
    assert_eq!(has, expected);
    d[1].store
        .restore(&mut provider(), &m(5), None, Relink::default())
        .expect("restored");
    assert!(sync(&mut d, 1, 0).iter().all(|end| end.same));
    assert!(bodies(&d[0]).contains(&"kettle 5".to_owned()));
}

/// On a no they stay where they are, as they were, and the owner can be asked
/// again.
#[test]
fn a_no_leaves_them_as_they_are() {
    let mut d = three("pair-unvouched");
    for n in 1..=3 {
        d[0].write(n, &format!("kettle {n}"));
    }
    d[1] = copied(&d[0], "pair-unvouched-to");
    forget(&mut d[0], 3);
    d[0].write(2, "kettle 2, edited since");
    let puts = "SELECT count(*) || '' FROM log WHERE kind = 'memory_put'";
    let log = d[1].texts(puts);
    let (mac, hub) = two(&mut d, 0, 1);
    let mut no = Says {
        vouch: false,
        ..Says::yes()
    };
    let [added, joined] = pair_over(mac, hub, "hub", (&mut Says::yes(), &mut no), usize::MAX);
    added.expect("added");
    assert_eq!(joined.expect("joined").vouched.expect("asked"), 0);
    assert_eq!(no.told, [set(1..=3)]);
    assert_eq!(d[1].texts(puts), log);
    let ends = sync(&mut d, 0, 1);
    // The same text that another device signed is taken. The rest waits.
    let kept: Vec<&String> = ends[1].kept_here.keys().collect();
    assert!(kept.contains(&&m(2)), "{ends:?}");
    assert!(ends[1].kept_here[&m(2)].contains("before this store got a new key"));
    assert_eq!(bodies(&d[1]), ["kettle 1", "kettle 2"]);
    let mut yes = Says::yes();
    assert_eq!(own_again(&mut d[1], &mut yes).expect("asked"), 1);
    assert_eq!(yes.told, [set(2..=2)]);
    let ends = sync(&mut d, 0, 1);
    assert!(ends.iter().all(|end| end.same));
    for p in &d[..2] {
        let has = bodies(p);
        assert_eq!(has, ["kettle 1", "kettle 2", "kettle 2, edited since"]);
        folds(p);
    }
}

/// Their owner said no, and forgets a memory that one of them links to. That
/// the link goes is no yes to the rest of it.
#[test]
fn a_link_that_goes_is_no_yes() {
    let mut d = three("pair-unlinked");
    d[1].write(2, "goes");
    d[1].write(3, "kettle 3");
    let record = json!({"id": m(1), "body": "kettle 1", "scopes": ["global"],
        "confidence": "high", "source": "explicit-statement", "created": AT, "updated": AT,
        "links": [{"type": "extends", "target_id": m(2), "note": "goes too"},
            {"type": "extends", "target_id": m(3), "note": "stays"}]});
    d[1].store
        .put_memory(
            &mut provider(),
            &common::bulk::memory(&record),
            Put::default(),
        )
        .expect("put");
    closed(&mut d[1], without_keys);
    let mut no = Says {
        vouch: false,
        ..Says::yes()
    };
    let (mac, hub) = two(&mut d, 0, 1);
    let ends = pair_over(mac, hub, "hub", (&mut Says::yes(), &mut no), usize::MAX);
    assert!(ends.iter().all(Result::is_ok));
    forget_loosely(&mut d[1], 2);
    assert_eq!(d[1].holds("goes too"), 0);
    folds(&d[1]);
    let ends = sync(&mut d, 0, 1);
    let kept: Vec<&String> = ends[1].kept_here.keys().collect();
    assert_eq!(kept, [&m(1), &m(3)]);
    assert_eq!(bodies(&d[0]), Vec::<String>::new());
    assert_eq!(own_again(&mut d[1], &mut Says::yes()).expect("asked"), 2);
    assert!(sync(&mut d, 0, 1).iter().all(|end| end.same));
    for p in &d[..2] {
        assert_eq!(bodies(p), ["kettle 1", "kettle 3"]);
        assert_eq!(p.texts("SELECT target_id FROM memory_links"), [m(3)]);
        folds(p);
    }
}

/// The yes is to memories as the log has them. One that was changed in the
/// file is not among them, whichever key the log's row has. Neither is one
/// that points to no row of the log, nor one that is changed between the
/// question and the answer.
#[test]
fn nothing_that_was_altered_is_vouched_for() {
    let mut p = unpaired("pair-altered");
    for n in [1, 2, 3, 4, 7] {
        p.write(n, &format!("kettle {n}"));
    }
    closed(&mut p, without_keys);
    p.write(5, "kettle 5");
    p.write(6, "kettle 6");
    let alter = |p: &Paired, n: u64| {
        around(
            p,
            &format!("UPDATE memories SET body = 'altered' WHERE id = '{}'", m(n)),
        );
    };
    alter(&p, 1);
    alter(&p, 5);
    let unpoint = format!("UPDATE memories SET log_mac = NULL WHERE id = '{}'", m(7));
    around(&p, &unpoint);
    // An earlier text of its own, in place of what the log says last.
    let told = p.store.unchecked(&mut provider()).expect("read");
    let ids: Vec<&str> = told.ids().collect();
    assert_eq!(ids, [2, 3, 4].map(m));
    assert_eq!((told.len(), told.is_empty()), (3, false));
    alter(&p, 2);
    p.write(3, "kettle 3, edited");
    let (done, _) = p
        .store
        .own_again(&mut provider(), &told, None)
        .expect("written");
    assert_eq!(done, [m(4)]);
    // Nothing that was not shown is written, though it waits.
    let none = Default::default();
    around(
        &p,
        "UPDATE memories SET body = 'kettle 2' WHERE body = 'altered' AND id LIKE '%2'",
    );
    let (done, _) = p
        .store
        .own_again(&mut provider(), &none, None)
        .expect("written");
    assert_eq!(done, Vec::<String>::new());
    assert_eq!(p.store.unchecked(&mut provider()).expect("read").len(), 1);
}

/// Both the file and the old part of the log can be changed together, and
/// nothing shows it. The yes is still to what was there when it was asked
/// for. A memory a newer build wrote is left to that build, and how often one
/// was confirmed is not counted again.
#[test]
fn the_yes_is_to_what_was_shown() {
    let mut p = unpaired("pair-shown");
    for n in 1..=3 {
        p.write(n, &format!("kettle {n}"));
    }
    p.store
        .record_corroboration(&mut provider(), &m(1), Some("s9"))
        .expect("confirmed");
    around(
        &p,
        &format!(
            "UPDATE log SET payload = json_set(payload, '$.memory.later', 1)
             WHERE kind = 'memory_put' AND payload LIKE '%{}%'",
            m(3)
        ),
    );
    closed(&mut p, without_keys);
    let told = p.store.unchecked(&mut provider()).expect("read");
    assert_eq!(told.ids().collect::<Vec<_>>(), [1, 2].map(m));
    around(
        &p,
        "UPDATE log SET payload = replace(payload, 'kettle 2', 'altered');
         UPDATE memories SET body = 'altered' WHERE body = 'kettle 2'",
    );
    let again = p.store.unchecked(&mut provider()).expect("read");
    assert_eq!(again.len(), 2);
    let (done, _) = p
        .store
        .own_again(&mut provider(), &told, None)
        .expect("written");
    assert_eq!(done, [m(1)]);
    let last = "SELECT payload FROM log WHERE kind = 'memory_put' ORDER BY seq DESC LIMIT 1";
    let last = p.texts(last).concat();
    assert!(last.contains("kettle 1") && !last.contains("\"corroboration\""));
    assert!(last.contains("\"corroborations\":1"), "{last}");
}

/// A paired device's store is moved without its keys. What a version of it
/// says is signed, by this device before or by another, and nobody is asked
/// about it: only about what was written since the last exchange.
#[test]
fn what_was_exchanged_before_needs_no_yes() {
    let mut d = three("pair-moved");
    for n in 1..=3 {
        d[0].write(n, &format!("kettle {n}"));
    }
    let (mac, hub) = two(&mut d, 0, 1);
    pair(mac, hub, "hub");
    sync(&mut d, 0, 1);
    d[1].write(2, "kettle 2, edited since");
    d[1].write(4, "kettle 4");
    closed(&mut d[1], without_keys);
    reset(&mut d[1]).expect("reset");
    remove(&mut d[0], "hub").expect("removed");
    let (mac, hub) = two(&mut d, 0, 1);
    let [_, there] = pair(mac, hub, "hub");
    assert_eq!(there.told, [[2, 4].map(m).into()]);
    assert!(sync(&mut d, 0, 1).iter().all(|end| end.same));
    let expected = ["kettle 1", "kettle 2, edited since", "kettle 3", "kettle 4"];
    for p in &d[..2] {
        assert_eq!(bodies(p), expected);
        folds(p);
    }
}

/// The end of the log went while the store had its old key, and so did the
/// head that would show it. The store still keeps a version that the log has
/// not, so there was more.
#[test]
fn a_version_the_log_lost_is_not_vouched_for() {
    let mut d = owner("pair-lost", 2);
    d[0].write(1, "pay account ONE");
    sync(&mut d, 0, 1);
    around(&d[0], "CREATE TABLE kept AS SELECT log_mac FROM memories");
    d[0].write(1, "pay account TWO");
    sync(&mut d, 0, 1);
    around(
        &d[0],
        "DELETE FROM log WHERE seq >= (SELECT min(seq) FROM log WHERE payload LIKE '%account TWO%');
         UPDATE memories SET body = 'pay account ONE', log_mac = (SELECT log_mac FROM kept)",
    );
    closed(&mut d[0], without_keys);
    let refused = d[0].store.unchecked(&mut provider());
    let refused = refused.expect_err("refused").to_string();
    assert!(refused.contains("changed around bettermemory"), "{refused}");
    let mut yes = Says::yes();
    own_again(&mut d[0], &mut yes).expect_err("refused");
    assert!(yes.told.is_empty());
}

/// The log's last word on a memory was taken out of it, which makes an
/// earlier one from before the new key its last. Then the log does not hold,
/// and there is nothing to say yes to.
#[test]
fn a_log_that_was_cut_is_not_vouched_for() {
    let mut p = unpaired("pair-cut");
    p.write(1, "pay account ONE");
    p.write(2, "the kettle");
    around(&p, "CREATE TABLE kept AS SELECT * FROM memories");
    closed(&mut p, without_keys);
    p.write(1, "pay account TWO");
    p.write(3, "the ladder");
    let mut yes = Says::yes();
    assert_eq!(own_again(&mut p, &mut yes).expect("asked"), 1);
    assert_eq!(yes.told, [set(2..=2)]);
    around(
        &p,
        "DELETE FROM log WHERE payload LIKE '%account TWO%';
         UPDATE memories SET body = 'pay account ONE', log_mac = (SELECT log_mac FROM kept
         WHERE body = 'pay account ONE') WHERE body = 'pay account TWO'",
    );
    let mut yes = Says::yes();
    let refused = own_again(&mut p, &mut yes)
        .expect_err("refused")
        .to_string();
    assert!(refused.contains("changed around bettermemory"), "{refused}");
    assert!(yes.told.is_empty());
    // It can be paired, and nothing of it goes to the other device.
    let mut mac = unpaired("pair-cut-mac");
    let (mut here, mut there) = (Says::yes(), Says::yes());
    let [added, joined] = pair_over(&mut mac, &mut p, "hub", (&mut here, &mut there), usize::MAX);
    assert!(added.is_ok() && joined.expect("joined").vouched.is_err());
    assert!(there.told.is_empty());
    let [_, (ended, _)] = sync_over(&mut mac, &mut p, usize::MAX);
    let kept = ended.expect("exchanged").kept_here;
    assert_eq!(kept.keys().collect::<Vec<_>>(), [1, 2, 3].map(m).each_ref());
    assert!(kept.values().all(|why| why.contains("log verify")));
    assert_eq!(bodies(&mac), Vec::<String>::new());
    assert_eq!(bodies(&p), ["pay account ONE", "the kettle", "the ladder"]);
}

/// Two stores paired by this module and no other have the rest of sync's
/// rules: a mistake on one does not empty the other, and a memory is filed
/// under its project.
#[test]
fn a_paired_store_has_the_limit_and_the_projects() {
    let mut d = three("pair-guard");
    d[0].put(
        "project",
        &json!({"id": "P005", "name": "kettles", "merged_into": null, "provisional": null,
            "parent": null, "tenant": null, "folder": 1, "boundary": 0, "minted": AT}),
    );
    for n in 1..=30 {
        d[0].write(n, &format!("kettle {n}"));
        d[0].put(
            "home",
            &json!({"record_id": m(n), "kind": "memory", "project": "P005", "checkout": null,
                "rule": "x", "decided": AT}),
        );
    }
    let (mac, hub) = two(&mut d, 0, 1);
    pair(mac, hub, "hub");
    // Each says which one it is before the first sync, for the health check.
    let own = "SELECT value FROM meta WHERE key = 'sync_own'";
    let own = [d[0].texts(own), d[1].texts(own)];
    assert!(own[0].len() == 1 && own[1].len() == 1 && own[0] != own[1]);
    let nobody = Allowed::default();
    let ends = meet_limited(&mut d, 0, 1, AT, &nobody);
    assert!(ends.iter().all(|end| end.same && end.no_project.is_empty()));
    let homes = "SELECT projects.name || count(*) FROM homes JOIN projects \
                 ON projects.id = homes.project GROUP BY projects.id";
    assert_eq!(d[1].texts(homes), ["kettles30"]);

    d[0].forget_these(1..=21);
    let ends = meet_limited(&mut d, 0, 1, AT, &nobody);
    assert_eq!(ends[1].held_back.memories(), set(1..=21));
    assert_eq!([d[0].count(), d[1].count()], [9, 30]);
    // Taking the device off the list and adding it again is no way around it.
    remove(&mut d[0], "hub").expect("removed");
    let (mac, hub) = two(&mut d, 0, 1);
    reset(hub).expect("reset");
    pair(mac, hub, "hub");
    meet_limited(&mut d, 0, 1, AT, &nobody);
    assert_eq!(d[1].count(), 30);
}

/// How long a store is held for a yes to 5,000 memories. Run by hand:
/// `cargo test --release -- --ignored how_long`.
#[test]
#[ignore = "a measurement"]
fn how_long_a_yes_takes() {
    let mut p = unpaired("pair-timing");
    for n in 0..5000 {
        p.write(
            n,
            &format!("the kettle of house {n} is in the kitchen, by the window"),
        );
    }
    closed(&mut p, without_keys);
    let from = std::time::Instant::now();
    let told = p.store.unchecked(&mut provider()).expect("read");
    println!("told: {:?}", from.elapsed());
    let from = std::time::Instant::now();
    let done = p.store.own_again(&mut provider(), &told, None);
    assert_eq!(done.expect("written").0.len(), 5000);
    println!("written: {:?}", from.elapsed());
}

/// The owner of a device that waits to be added, and what happens there.
mod waits {
    use std::io::{Read, Write};
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use bettermemory_core::store::create::Provider;
    use bettermemory_core::store::pair_over_ssh::{waiting, Line, Waiting};
    use bettermemory_core::store::pairing::{Ask, Words};
    use bettermemory_core::store::tracked::Unchecked;
    use bettermemory_core::sync::timed::Patience;

    use super::common::pairing::Ended;
    use super::*;

    /// One who takes a while over the words.
    struct Slow(u64);

    impl Ask for Slow {
        fn same(&mut self, _: &Words) -> bool {
            std::thread::sleep(Duration::from_millis(self.0));
            true
        }

        fn vouch(&mut self, _: &Unchecked) -> bool {
            true
        }
    }

    struct Hub {
        hub: Paired,
        place: (PathBuf, String),
    }

    impl Hub {
        fn new(name: &str) -> Hub {
            let hub = unpaired(name);
            let place = (hub.c.join("keys"), hub.store.store_id().to_owned());
            Hub { hub, place }
        }

        /// Wait to be added while `calls` goes on. How that ended, and what
        /// was missed.
        fn joined(
            &mut self,
            slow: u64,
            calls: impl FnOnce(&(dyn Fn() -> Line + Sync)),
        ) -> (Ended, Vec<String>) {
            let (keys, id) = self.place.clone();
            let waits = Waiting::at(&keys, &id).expect("it waits");
            let patience = Patience {
                silence: Duration::from_millis(1500),
                whole: Duration::from_millis(3000),
            };
            let hub = &mut self.hub;
            let mut missed = Vec::new();
            let joined = std::thread::scope(|scope| {
                let missed = &mut missed;
                let joined = scope.spawn(move || {
                    let mut clock = provider();
                    let store = &mut (&mut hub.store, &mut clock as &mut dyn Provider);
                    let missed = |why: &_, _| missed.push(format!("{why}"));
                    waits.join(store, patience, &mut Slow(slow), missed)
                });
                let call = || waiting(&keys, &id).expect("somebody waits");
                let called = catch_unwind(AssertUnwindSafe(|| calls(&call)));
                if called.is_err() {
                    // It waits for as long as nobody adds it.
                    let _ = adds(&mut unpaired("released"), &mut call(), NAMES, &mut Slow(0));
                }
                let joined = joined.join().expect("it joins");
                called.unwrap_or_else(|why| resume_unwind(why));
                joined
            });
            assert!(waiting(&keys, &id).is_none());
            (joined, missed)
        }
    }

    const NAMES: Names<'static> = Names {
        own: "mac",
        other: "hub",
    };

    /// Somebody who calls and says nothing, hangs up, or says a byte now and
    /// then keeps the owner from nothing: the next one is heard. A person
    /// takes longer over the words than any of them may.
    #[test]
    fn a_caller_that_says_nothing_is_not_waited_for() {
        let mut mac = unpaired("silent-mac");
        let mut hub = Hub::new("silent-hub");
        let (joined, missed) = hub.joined(0, |call| {
            let (_silent, gone, mut drips, mut line) = (call(), call(), call(), call());
            drop(gone);
            std::thread::spawn(move || {
                while drips.write_all(b"b").is_ok() {
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            adds(&mut mac, &mut line, NAMES, &mut Slow(3500)).expect("added");
        });
        joined.expect("added");
        assert_eq!(missed.len(), 3, "{missed:?}");
        assert!(missed[0].contains("silent"), "{missed:?}");
    }

    /// While the owner is asked about one caller the others are told so, and
    /// where that one is gone by the time of the answer it waits on.
    #[test]
    fn who_calls_during_a_question_hears_of_it() {
        let mut mac = unpaired("asked-mac");
        let mut hub = Hub::new("asked-hub");
        let (joined, missed) = hub.joined(700, |call| {
            let mut first = call();
            let cut = first.try_clone().expect("the same line");
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(300));
                    let began = Instant::now();
                    let mut other = unpaired("asked-other");
                    let busy = adds(&mut other, &mut call(), NAMES, &mut Slow(0));
                    assert!(why(busy).contains("it is busy with another call"));
                    assert!(began.elapsed() < Duration::from_secs(5));
                    cut.shutdown(std::net::Shutdown::Both).expect("cut");
                });
                adds(&mut mac, &mut first, NAMES, &mut Slow(0)).expect_err("it was cut");
            });
            // The owner answers the first one, and is asked anew.
            std::thread::sleep(Duration::from_millis(700));
            adds(&mut mac, &mut call(), NAMES, &mut Slow(0)).expect("added");
        });
        joined.expect("added");
        assert_eq!(missed.len(), 1, "{missed:?}");
    }

    /// Another program that has the store does not end the wait either.
    #[test]
    fn a_store_in_use_does_not_end_the_wait() {
        let mut mac = unpaired("busy-mac");
        let mut hub = Hub::new("busy-hub");
        let other = rusqlite::Connection::open(&hub.hub.file).expect("open");
        let (joined, missed) = hub.joined(0, |call| {
            other.execute_batch("BEGIN IMMEDIATE").expect("held");
            let mut line = call();
            let mut said = Vec::new();
            let _ = line.read_to_end(&mut said);
            other.execute_batch("COMMIT").expect("let go");
            adds(&mut mac, &mut call(), NAMES, &mut Slow(0)).expect("added");
        });
        joined.expect("added");
        assert_eq!(missed.len(), 1, "{missed:?}");
        assert!(missed[0].contains("locked"), "{missed:?}");
    }

    /// Nor does one that has it when the owner has said yes: nothing was
    /// kept, and the next call pairs the two.
    #[test]
    fn a_store_in_use_after_the_yes_does_not_end_the_wait() {
        let mut mac = unpaired("late-mac");
        let mut hub = Hub::new("late-hub");
        let other = rusqlite::Connection::open(&hub.hub.file).expect("open");
        let (joined, missed) = hub.joined(0, |call| {
            struct Holds<'a>(&'a rusqlite::Connection);
            impl Ask for Holds<'_> {
                fn same(&mut self, _: &Words) -> bool {
                    self.0.execute_batch("BEGIN IMMEDIATE").expect("held");
                    true
                }
                fn vouch(&mut self, _: &Unchecked) -> bool {
                    true
                }
            }
            let ended = adds(&mut mac, &mut call(), NAMES, &mut Holds(&other));
            assert!(why(ended).contains("add it again under the same name"));
            other.execute_batch("COMMIT").expect("let go");
            // For a moment more it is busy with the one that failed.
            while let Err(why) = adds(&mut mac, &mut call(), NAMES, &mut Slow(0)) {
                assert!(why.to_string().contains("it is busy"), "{why}");
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        joined.expect("added");
        assert_eq!(missed.len(), 1, "{missed:?}");
        assert!(missed[0].contains("locked"), "{missed:?}");
    }

    /// Those who send a byte now and then hold back neither the question nor
    /// the end, and are told why they are turned away.
    #[test]
    fn who_is_turned_away_holds_up_nobody() {
        let mut mac = unpaired("away-mac");
        let mut hub = Hub::new("away-hub");
        let (joined, _) = hub.joined(0, |call| {
            let mut line = call();
            let drips: Vec<Line> = (0..7).map(|_| call()).collect();
            for mut drip in drips {
                std::thread::spawn(move || {
                    while drip.write_all(b"b").is_ok() {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                });
            }
            let began = Instant::now();
            adds(&mut mac, &mut line, NAMES, &mut Slow(0)).expect("added");
            assert!(began.elapsed() < Duration::from_secs(3));
        });
        joined.expect("added");
    }

    /// The place is found also where the temporary directory has a long
    /// name, and where somebody else looks at the note all the time.
    #[test]
    fn a_look_at_the_note_refuses_no_wait() {
        let hub = Hub::new("looked-hub");
        let (keys, id) = &hub.place;
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    drop(waiting(keys, id));
                }
            });
            for _ in 0..200 {
                drop(Waiting::at(keys, id).expect("it waits"));
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        });
    }

    /// Any user of a machine with Windows can call the port. Who does not know
    /// what the note says gets nothing, is told to nobody and holds up nobody.
    #[cfg(windows)]
    mod strangers {
        use std::net::{TcpListener, TcpStream};

        use bettermemory_core::log::hmac_sha256;

        use super::*;

        /// The note, as whoever may read it does.
        fn note((keys, id): &(PathBuf, String)) -> (u16, Vec<u8>) {
            let note = std::fs::read_to_string(keys.join(format!("{id}.join"))).expect("a note");
            let (port, secret) = note.trim_end().split_once(' ').expect("two words");
            let byte = |at| u8::from_str_radix(&secret[at..at + 2], 16).expect("hex");
            let secret = (0..secret.len()).step_by(2).map(byte).collect();
            (port.parse().expect("a port"), secret)
        }

        fn proof(secret: &[u8], label: &str, number: [u8; 32]) -> Vec<u8> {
            let label = format!("bettermemory join: the {label}\n");
            let shown = hmac_sha256(secret, &[label.as_bytes(), &number]);
            [number, shown].concat()
        }

        /// All that one who says this hears, until it is hung up on.
        fn hears(port: u16, says: &[u8]) -> Vec<u8> {
            let mut line = TcpStream::connect(("127.0.0.1", port)).expect("a line");
            line.write_all(says).expect("said");
            let mut heard = Vec::new();
            let _ = line.read_to_end(&mut heard);
            heard
        }

        #[test]
        fn who_does_not_know_the_secret_gets_nothing() {
            let mut mac = unpaired("secret-mac");
            let mut hub = Hub::new("secret-hub");
            let place = hub.place.clone();
            let (joined, missed) = hub.joined(0, |call| {
                let (port, secret) = note(&place);
                let good = proof(&secret, "caller", [7; 32]);
                let mut wrong = good.clone();
                wrong[63] ^= 1;
                let of_nobody = proof(&[0; 32], "caller", [7; 32]);
                let as_the_other = proof(&secret, "listener", [7; 32]);
                let shouts = vec![b'x'; 100_000];
                for says in [&wrong, &of_nobody, &as_the_other, &shouts] {
                    let began = Instant::now();
                    assert_eq!(hears(port, says), b"");
                    assert!(began.elapsed() < Duration::from_millis(1500));
                }
                // Those that say nothing, or no more than a part, are waited
                // for no longer than two seconds, each by itself.
                std::thread::scope(|scope| {
                    for says in [&good[..0], &good[..63]] {
                        scope.spawn(move || {
                            let began = Instant::now();
                            assert_eq!(hears(port, says), b"");
                            let took = began.elapsed();
                            assert!(took > Duration::from_millis(1500), "{took:?}");
                            assert!(took < Duration::from_secs(6), "{took:?}");
                        });
                    }
                });
                // What one has said who knows it lets in nobody else.
                let line = std::thread::spawn({
                    let good = good.clone();
                    move || hears(port, &good)
                });
                let first = line.join().expect("heard");
                let answer = &proof(&secret, "listener", [7; 32])[32..];
                assert!(first.starts_with(answer), "{first:?}");
                assert_eq!(hears(port, &good), b"");

                // However many there are, one who knows it is let in at once.
                let many: Vec<TcpStream> = (0..100)
                    .map(|_| TcpStream::connect(("127.0.0.1", port)).expect("a line"))
                    .collect();
                let began = Instant::now();
                let mut line = call();
                assert!(began.elapsed() < Duration::from_millis(1500));
                adds(&mut mac, &mut line, NAMES, &mut Slow(0)).expect("added");
                drop(many);
            });
            joined.expect("added");
            // The one that was let in and said no more.
            assert_eq!(missed.len(), 1, "{missed:?}");
        }

        /// What one says to another that has said this.
        type Answer = fn(&[u8]) -> Vec<u8>;

        /// Somebody listens on a port that the note names, and knows no more:
        /// nobody talks to them.
        #[test]
        fn a_stranger_cannot_pose_as_the_one_that_waits() {
            let hub = Hub::new("posed-hub");
            let (keys, id) = &hub.place;
            let waits = Waiting::at(keys, id).expect("it waits");
            let (_, secret) = note(&hub.place);
            let at = keys.join(format!("{id}.join"));
            let kept = std::fs::read_to_string(&at).expect("a note");
            let listener = TcpListener::bind("127.0.0.1:0").expect("bound");
            let port = listener.local_addr().expect("a port").port();
            let there = kept.replacen(
                kept.split(' ').next().expect("a port"),
                &port.to_string(),
                1,
            );
            std::fs::write(&at, there).expect("written");
            // What each says to one that has shown its own half.
            let answers: [Answer; 4] = [
                |_| Vec::new(),
                |_| vec![0; 32],
                // The caller's own words back, either half.
                |heard| heard[..32].to_vec(),
                |heard| heard[32..].to_vec(),
            ];
            for answer in answers {
                std::thread::scope(|scope| {
                    let listener = &listener;
                    let poses = scope.spawn(move || {
                        let mut line = listener.accept().expect("a call").0;
                        let mut heard = [0; 64];
                        line.read_exact(&mut heard).expect("a proof");
                        line.write_all(&answer(&heard)).expect("said");
                        let mut more = Vec::new();
                        let _ = line.read_to_end(&mut more);
                        (heard, more)
                    });
                    assert!(waiting(keys, id).is_none());
                    let (heard, more) = poses.join().expect("heard");
                    assert_eq!(more, b"");
                    assert!(!heard.windows(8).any(|part| secret.starts_with(part)));
                });
            }
            for odd in [
                "",
                "1",
                "1 2\n",
                &format!("70000 {}\n", "0".repeat(64)),
                "x y",
            ] {
                std::fs::write(&at, odd).expect("written");
                assert!(waiting(keys, id).is_none(), "{odd:?}");
            }
            std::fs::write(&at, kept).expect("written");
            assert!(waiting(keys, id).is_some());
            drop(waits);
            assert!(waiting(keys, id).is_none());
            assert_eq!(std::fs::read(&at).expect("the note"), b"");
        }
    }
}
