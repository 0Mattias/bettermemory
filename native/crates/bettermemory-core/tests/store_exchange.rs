//! Two stores that exchange over a line on this machine: the cases of the
//! design's test plan that need no board, and what the exchange itself can
//! get wrong.

mod common;

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;

use bettermemory_core::json::canonical_payload;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{answer, call, Allowed, Report, Stopped};
use bettermemory_core::store::open::open_for_writing;
use bettermemory_core::store::received::Took;
use bettermemory_core::store::writers::{Put, RecordWriteError, Relink};
use bettermemory_core::sync::device::{self, DeviceKey};
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::wire::{self, WireError};
use bettermemory_core::unicode::cps;
use common::owner::{in_batches, line, owner, sync, sync_over, two, End, Ended, LIMITS};
use common::paired::{m, provider, unpaired, Paired, AT};
use serde_json::{json, Value};

const WORD: &str = "quaggazephyr";

impl Paired {
    fn forgets(&mut self, ids: &[String]) {
        self.store
            .forget(&mut provider(), ids, Relink::default(), None)
            .expect("forgotten");
    }

    fn removes(&mut self, n: u64) {
        self.store
            .tombstone(&mut provider(), &m(n), "stale", None, None)
            .expect("removed");
    }

    fn bodies(&self) -> Vec<String> {
        self.texts("SELECT body FROM memories ORDER BY body")
    }

    fn log(&self) -> Vec<String> {
        self.texts("SELECT mac || payload FROM log ORDER BY seq")
    }

    fn list_is(&mut self, list: &Devices) {
        self.store
            .keep_devices(&mut provider(), list, None)
            .expect("kept");
    }

    fn devices(&self) -> Devices {
        bettermemory_core::store::paired::devices(self.store.connection())
            .expect("read")
            .expect("paired")
    }
}

fn why(ended: &Ended) -> String {
    ended.as_ref().expect_err("it stops").to_string()
}

fn has(said: &str, part: &str) {
    assert!(said.contains(part), "{part:?} is not in {said:?}");
}

fn all_the_same(devices: &mut [Paired]) {
    let all = devices[0].all();
    for one in devices {
        assert_eq!(one.all(), all);
        one.sound();
    }
}

/// Case 1. What is written on one is on all, through the one in the middle,
/// and a second exchange has nothing to say and writes nothing.
#[test]
fn what_one_writes_all_have() {
    let mut d = owner("ex-all", 4);
    d[0].write(1, "the kettle");
    d[0].write(2, "the ladder");
    d[0].removes(2);
    d[3].write(3, "the anvil");
    let [caller, answerer] = sync(&mut d, 0, 1);
    assert_eq!(caller.with, "d1");
    assert_eq!(answerer.with, "d0");
    assert_eq!(caller.sent, [m(1), m(2)].into());
    assert_eq!(
        answerer.took,
        [(m(1), Took::Stored), (m(2), Took::Stored)].into()
    );
    assert!(caller.same && answerer.same && answerer.cleared);
    sync(&mut d, 1, 2);
    sync(&mut d, 1, 3);
    sync(&mut d, 0, 1);
    sync(&mut d, 1, 2);
    assert_eq!(d[0].all().len(), 3);
    all_the_same(&mut d);
    let sessions = "SELECT DISTINCT session FROM log WHERE kind = 'memory_put' ORDER BY session";
    assert_eq!(d[2].texts(sessions), ["sync:d1"]);

    let logs: Vec<_> = d.iter().map(Paired::log).collect();
    let (a, b) = two(&mut d, 0, 1);
    let [(caller, asked), (answerer, said)] = sync_over(a, b, usize::MAX);
    let idle = |with: &str| Report {
        with: with.to_owned(),
        same: true,
        cleared: true,
        ..Report::default()
    };
    let keeps = Report {
        keeps_the_list: true,
        ..idle("d1")
    };
    assert_eq!(caller.expect("well"), keeps);
    assert_eq!(answerer.expect("well"), idle("d0"));
    assert!(asked.len() + said.len() < 6000, "{}", asked.len());
    assert_eq!(d.iter().map(Paired::log).collect::<Vec<_>>(), logs);
}

/// Case 2. Edits made apart: the same one stands everywhere, whoever
/// calls, and nothing is lost.
#[test]
fn edits_made_apart_are_settled_in_one_exchange() {
    for caller in [0, 1] {
        let mut d = owner(&format!("ex-apart-{caller}"), 2);
        for n in 1..=12 {
            d[0].write(n, &format!("kettle {n}"));
        }
        sync(&mut d, 0, 1);
        for n in 1..=12 {
            d[0].write(n, &format!("kettle {n} in the attic"));
            d[1].write(n, &format!("kettle {n} in the cellar"));
        }
        let [one, other] = sync(&mut d, caller, 1 - caller);
        assert!(one.same && other.same);
        // The caller settles all twelve, and the other hears how.
        let settled = |r: &Report| {
            let split =
                |took: &&Took| matches!(took, Took::Settled { copies } if copies.len() == 1);
            r.took.values().filter(split).count()
        };
        assert_eq!((settled(&one), settled(&other)), (12, 0));
        assert_eq!(d[0].bodies().len(), 24);
        all_the_same(&mut d);
    }
}

/// Case 3. A forget reaches a device that was away and edited the memory
/// meanwhile: the word is in none of its files after the first contact,
/// and does not come back from it.
#[test]
fn a_forget_reaches_a_device_that_was_away() {
    for caller in [0, 1] {
        let mut d = owner(&format!("ex-away-{caller}"), 3);
        d[0].write(1, &format!("the {WORD} is in the hall"));
        d[0].write(2, "the ladder");
        sync(&mut d, 0, 1);
        sync(&mut d, 0, 2);
        d[1].write(1, &format!("the {WORD} is in the attic"));
        d[0].forgets(&[m(1)]);
        let [one, other] = sync(&mut d, caller, 1 - caller);
        let away = if caller == 0 { other } else { one };
        assert_eq!(away.forgotten, [m(1)].into());
        assert!(away.took.is_empty() && away.cleared);
        assert_eq!(d[1].holds(WORD), 0);
        // The third has it still, and hears of it from the one that was
        // away. It does not give it back.
        assert!(d[2].holds(WORD) > 0);
        sync(&mut d, 2, 1);
        sync(&mut d, 0, 2);
        for one in &d {
            assert_eq!(one.holds(WORD), 0);
            assert_eq!(one.forgotten(), [m(1)].into());
        }
        all_the_same(&mut d);
    }
}

/// Case 4. The line breaks at any point: both stores are sound, hold each
/// memory whole or not at all, and the next exchange finishes.
#[test]
fn a_line_that_breaks_leaves_both_sound() {
    let set = |name: &str| {
        let mut d = owner(name, 2);
        d[0].write(1, "the kettle");
        d[0].write(2, &format!("the {WORD}"));
        sync(&mut d, 0, 1);
        d[0].write(1, "the kettle is in the attic");
        d[1].write(1, "the kettle is in the cellar");
        d[1].write(3, "the anvil");
        d[0].forgets(&[m(2)]);
        d
    };
    let mut d = set("ex-whole");
    let (a, b) = two(&mut d, 0, 1);
    let whole: usize = sync_over(a, b, usize::MAX)
        .iter()
        .map(|(_, wrote)| wrote.len())
        .sum();
    let kettles = [
        "the kettle",
        "the kettle is in the attic",
        "the kettle is in the cellar",
    ];
    // What the two write differs by some bytes from one run to the next.
    for at in (0..whole - 200).step_by(whole / 24) {
        let mut d = set("ex-broken");
        let (a, b) = two(&mut d, 0, 1);
        let [(one, _), (other, _)] = sync_over(a, b, at);
        assert!(one.is_err() || other.is_err(), "at {at} of {whole}");
        for one in &d {
            one.sound();
            for body in one.bodies() {
                let whole = kettles.contains(&body.as_str())
                    || body == "the anvil"
                    || body == format!("the {WORD}");
                assert!(whole, "{body:?} at {at}");
            }
        }
        let [one, other] = sync(&mut d, 0, 1);
        assert!(one.same && other.same, "at {at} of {whole}");
        for one in &d {
            assert_eq!(one.holds(WORD), 0, "at {at} of {whole}");
            assert_eq!(
                one.bodies(),
                [
                    "the anvil",
                    "the kettle is in the attic",
                    "the kettle is in the cellar"
                ],
                "at {at} of {whole}"
            );
        }
        all_the_same(&mut d);
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("a folder");
    for entry in std::fs::read_dir(from).expect("read") {
        let entry = entry.expect("an entry");
        let to = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), &to).expect("copied");
        }
    }
}

/// Case 6. A device put back from an old copy of its store has what was
/// forgotten since. One exchange erases it again, and an edit made on the
/// old copy is not lost.
#[test]
fn an_old_copy_put_back_forgets_again() {
    let mut d = owner("ex-old", 2);
    d[0].write(1, &format!("the {WORD}"));
    d[0].write(2, "the ladder");
    sync(&mut d, 0, 1);
    let kept = common::stores::scratch("ex-old-copy");
    copy(&d[1].c, &kept.0.join("c"));
    d[0].forgets(&[m(1)]);
    d[0].write(2, "the ladder is in the attic");
    sync(&mut d, 0, 1);
    assert_eq!(d[1].holds(WORD), 0);

    let other = unpaired("ex-old-other");
    drop(std::mem::replace(&mut d[1].store, other.store));
    std::fs::remove_dir_all(&d[1].c).expect("gone");
    copy(&kept.0.join("c"), &d[1].c);
    let keys = d[1].c.join("keys");
    let store = open_for_writing(&d[1].file, &keys, &common::opened::engine_provider());
    d[1].store = store.expect("open");
    assert!(d[1].holds(WORD) > 0);
    d[1].write(2, "the ladder is in the cellar");
    let [_, back] = sync(&mut d, 0, 1);
    assert_eq!(back.forgotten, [m(1)].into());
    assert_eq!(d[1].holds(WORD), 0);
    let ladders = ["the ladder is in the attic", "the ladder is in the cellar"];
    assert_eq!(d[0].bodies(), ladders);
    all_the_same(&mut d);
}

/// Case 8. A removed device gets nothing and nothing new is taken from it.
/// What it wrote before stays, and it is told that it was removed.
#[test]
fn a_removed_device_gets_nothing() {
    for caller in [0, 1] {
        let mut d = owner(&format!("ex-removed-{caller}"), 3);
        d[2].write(1, "the kettle");
        sync(&mut d, 0, 2);
        let list = d[0].devices().without(&d[0].key, "d2").expect("removed");
        d[0].list_is(&list);
        sync(&mut d, 0, 1);
        d[0].write(2, &format!("the {WORD}"));
        d[2].write(3, "the anvil");
        // One that heard of it from the first refuses it as well.
        for other in [0, 1] {
            let (here, there) = two(&mut d, other, 2);
            let (one, two) = if caller == 0 {
                (here, there)
            } else {
                (there, here)
            };
            let [(one, _), (two, _)] = sync_over(one, two, usize::MAX);
            // The first to see the later list stops, and tells the other. A
            // removed one that calls is given the list, and both see it.
            let ends = [why(&one), why(&two)];
            let here = "that device was removed from the device list";
            let there = "this device is not on the device list any more. To pair it again, run \
                         `bettermemory device reset` on it first";
            let told = |why: &str| format!("the other device stopped: {why}");
            let expected = [
                [there.to_owned(), told(there)],
                [told(there), there.to_owned()],
                [there.to_owned(), here.to_owned()],
                [here.to_owned(), there.to_owned()],
            ];
            assert!(expected.contains(&ends), "{ends:?}");
        }
        assert_eq!(d[2].devices(), list);
        assert_eq!(d[2].holds(WORD), 0);
        assert_eq!(d[2].bodies(), ["the anvil", "the kettle"]);
        assert_eq!(d[0].bodies(), ["the kettle", &format!("the {WORD}")[..]]);
        assert_eq!(d[1].bodies(), ["the kettle"]);
    }
}

/// A device on no list learns nothing, not even the list.
#[test]
fn a_stranger_learns_nothing() {
    let mut d = owner("ex-stranger", 2);
    d[0].write(1, &format!("the {WORD}"));
    let mut stranger = common::paired::paired("ex-stranger-other");
    for calls in [true, false] {
        let [(one, a), (other, b)] = if calls {
            sync_over(&mut stranger, &mut d[0], usize::MAX)
        } else {
            sync_over(&mut d[0], &mut stranger, usize::MAX)
        };
        let ends = [why(&one), why(&other)];
        assert!(
            ends.iter()
                .any(|why| why.starts_with("that device is not on the device list. If it")),
            "{ends:?}"
        );
        let wrote = String::from_utf8_lossy(&[a, b].concat()).into_owned();
        for secret in [WORD, "\"name\"", &d[1].key.public().to_hex()] {
            assert!(!wrote.contains(secret), "{secret} in {wrote}");
        }
    }
    let mut alone = unpaired("ex-alone");
    let [(one, _), (other, _)] = sync_over(&mut alone, &mut d[0], usize::MAX);
    let first = "to add it, run `bettermemory device join` on it first";
    let alone = format!("this device is not paired with another; {first}");
    assert_eq!(why(&one), alone);
    assert!(matches!(
        other.map_err(|e| e.why),
        Err(Stopped::Wire(WireError::Lost(_)))
    ));
}

/// Case 11, as far as one machine shows it: a copy of a device's store has
/// its key, and is refused by that device.
#[test]
fn a_copy_of_this_device_is_refused() {
    let mut d = owner("ex-copy", 2);
    let key = |p: &Paired| device::key_path(&p.c.join("keys"), &p.id);
    std::fs::copy(key(&d[0]), key(&d[1])).expect("copied");
    let (a, b) = two(&mut d, 0, 1);
    let [(one, _), (other, _)] = sync_over(a, b, usize::MAX);
    assert!(why(&other).contains("one is a copy of the other"));
    assert!(why(&one).contains("one is a copy of the other"));
}

/// A new device is known to the others by the list it brings, and the
/// later list stands on both whoever calls.
#[test]
fn the_later_list_stands_on_both() {
    for caller in [1, 2] {
        let mut d = owner(&format!("ex-list-{caller}"), 2);
        d.push(unpaired(&format!("ex-list-new-{caller}")));
        let list = d[0]
            .devices()
            .with(&d[0].key, "flight", d[2].key.public())
            .expect("added");
        d[2].list_is(&list);
        d[2].write(1, "the kettle");
        // The second has not heard of the third.
        sync(&mut d, caller, 3 - caller);
        assert_eq!(d[1].devices(), list);
        assert_eq!(d[1].bodies(), ["the kettle"]);
        // The one that made the list was put back to before it.
        assert_ne!(d[0].devices(), list);
        sync(&mut d, 0, 1);
        assert_eq!(d[0].devices(), list);
    }
}

/// Case 10, the refusals: a secret, a text over the limit. Each is named on
/// both devices with its reason, once, and the rest goes.
#[test]
fn what_is_refused_is_named_on_both() {
    for caller in [0, 1] {
        let mut d = owner(&format!("ex-refused-{caller}"), 2);
        d[0].write(1, "the kettle");
        d[0].write(2, &format!("AKIA{}", "ABCDEFGHIJKLMNOP"));
        d[0].write(3, &"long ".repeat(500));
        d[0].write(4, "the ladder");
        for _ in 0..2 {
            let ends = sync(&mut d, caller, 1 - caller);
            let (from, to) = (&ends[caller], &ends[1 - caller]);
            assert!(!from.same && !to.same);
            let refused: BTreeMap<String, String> = to
                .took
                .iter()
                .filter_map(|(id, took)| match took {
                    Took::Refused(why) => Some((id.clone(), why.clone())),
                    _ => None,
                })
                .collect();
            assert_eq!(refused.keys().cloned().collect::<Vec<_>>(), [m(2), m(3)]);
            assert!(refused[&m(2)].contains("secret"), "{refused:?}");
            assert_eq!(from.refused_there, refused);
            assert_eq!(d[1].bodies(), ["the kettle", "the ladder"]);
        }
        // Mended, it goes.
        d[0].write(2, "the anvil");
        d[0].write(3, "the vice");
        let ends = sync(&mut d, caller, 1 - caller);
        assert!(ends[0].same && ends[1].same);
        all_the_same(&mut d);
    }
}

/// More than one message carries: all of it goes, in several.
#[test]
fn many_go_in_several_messages() {
    for caller in [0, 1] {
        let mut d = owner(&format!("ex-many-{caller}"), 2);
        for n in 1..=40 {
            d[0].write(n, &format!("kettle {n}"));
        }
        for n in 101..=130 {
            d[1].write(n, &format!("ladder {n}"));
        }
        let puts = |p: &Paired| {
            p.texts("SELECT cast(count(*) AS TEXT) FROM log WHERE kind LIKE 'memory_put%'")
        };
        assert_eq!(
            (puts(&d[0]), puts(&d[1])),
            (vec!["40".into()], vec!["30".into()])
        );
        let met = |d: &mut [Paired]| {
            let (left, right) = two(d, 0, 1);
            let (one, other) = if caller == 0 {
                (left, right)
            } else {
                (right, left)
            };
            in_batches(one, other, usize::MAX, 6000).map(|(ended, wrote)| {
                let longest = messages(&wrote).into_iter().map(|m| m.len()).max();
                assert!(longest.expect("some") < 9000, "{longest:?}");
                let ended = ended.expect("well");
                assert!(ended.same);
                ended
            })
        };
        let [one, other] = met(&mut d);
        assert_eq!(one.sent.len() + other.sent.len(), 70);
        assert_eq!(d[0].bodies().len(), 70);
        let ids: Vec<String> = (1..=35).map(m).collect();
        d[0].forgets(&ids);
        let ids: Vec<String> = (101..=125).map(m).collect();
        d[1].forgets(&ids);
        met(&mut d);
        assert_eq!(d[0].forgotten().len(), 60);
        assert_eq!(d[0].forgotten(), d[1].forgotten());
        assert_eq!(d[0].bodies().len(), 10);
        all_the_same(&mut d);
    }
}

/// What a side wrote, message by message.
fn messages(wrote: &[u8]) -> Vec<&[u8]> {
    let mut rest = &wrote[wrote.iter().position(|b| *b == b'\n').expect("a line") + 1..];
    let mut out = Vec::new();
    while let Some((length, after)) = rest.split_first_chunk::<4>() {
        let (message, after) = after.split_at(u32::from_be_bytes(*length) as usize);
        out.push(message);
        rest = after;
    }
    out
}

/// An edit that loses is on the device that made it all along: the copy
/// that keeps it arrives before the text that takes its place, wherever the
/// line breaks between the two.
#[test]
fn a_losing_edit_is_never_gone_from_its_own_device() {
    let mut breaks = 0;
    for at in 0..14 {
        let mut d = owner(&format!("ex-losing-{at}"), 2);
        for n in 1..=8 {
            d[0].write(n, &format!("kettle {n}"));
        }
        sync(&mut d, 0, 1);
        for n in 1..=8 {
            d[0].write(n, &format!("kettle {n} in the attic"));
            d[1].write(n, &format!("kettle {n} in the cellar"));
        }
        let (a, b) = two(&mut d, 0, 1);
        let [(one, _), _] = in_batches(a, b, 8000 + at * 3500, 2000);
        breaks += usize::from(one.is_err());
        for (n, here) in ["attic", "cellar"].iter().enumerate() {
            // It can be there twice, as the memory and as its copy.
            let mut own = d[n].bodies();
            own.dedup();
            own.retain(|body| body.ends_with(here));
            assert_eq!(own.len(), 8, "{here}, broken at step {at}");
        }
    }
    assert!(breaks > 8, "{breaks}");
}

fn message(value: &Value) -> PyValue {
    common::written::payload(&value.to_string())
}

/// The first two messages a caller that holds `key` sends, and what it
/// hears after them.
fn greet(end: &mut End, key: &DeviceKey, spoil: &str) -> PyValue {
    let own = key.public().to_hex();
    let nonce = "ab".repeat(32);
    wire::open(end).expect("open");
    wire::send(
        end,
        &message(&json!({"kind": "hello", "device": own, "nonce": nonce})),
    )
    .expect("sent");
    wire::opened(end).expect("opened");
    let hello = wire::receive(end, wire::MOST_BYTES).expect("heard");
    let hello: Value =
        serde_json::from_str(&canonical_payload(&hello).expect("json")).expect("json");
    let mut body = json!({"answerer": hello["device"], "answerer_nonce": hello["nonce"],
        "caller": own, "caller_nonce": nonce, "protocol": 1, "side": "caller"});
    if !spoil.is_empty() {
        body[spoil] = json!("answerer");
    }
    let proof = key.sign("exchange", &message(&body)).expect("signed");
    wire::send(
        end,
        &message(&json!({"kind": "devices", "proof": proof, "list": null, "today": "2001-02-03"})),
    )
    .expect("sent");
    wire::receive(end, wire::MOST_BYTES).expect("heard")
}

/// `store` answers whatever `caller` does at the other end.
fn against<T: Send>(store: &mut Paired, caller: impl FnOnce(&mut End) -> T + Send) -> (T, Ended) {
    let (mut one, mut other) = line(usize::MAX);
    std::thread::scope(|scope| {
        let called = scope.spawn(move || caller(&mut one));
        let mut clock = provider();
        let lent = &mut (&mut store.store, &mut clock as &mut dyn Provider);
        let ended = answer(lent, &mut other, LIMITS);
        drop(other);
        (called.join().expect("it calls"), ended)
    })
}

fn kind(message: &PyValue) -> Value {
    let text = canonical_payload(message).expect("json");
    serde_json::from_str::<Value>(&text).expect("json")["kind"].clone()
}

/// Naming a listed device's key is not enough: the caller has to sign what
/// was drawn for this exchange, as the caller.
#[test]
fn a_key_that_is_only_named_is_refused() {
    let mut d = owner("ex-proof", 2);
    let key = DeviceKey::from_seed(&[7; 32]);
    let list = d[0]
        .devices()
        .with(&d[0].key, "me", key.public())
        .expect("added");
    d[0].list_is(&list);
    let (heard, _) = against(&mut d[0], |end| greet(end, &key, ""));
    assert_eq!(kind(&heard), json!("devices"));
    for spoil in [
        "answerer",
        "answerer_nonce",
        "caller",
        "caller_nonce",
        "protocol",
        "side",
    ] {
        let (heard, ended) = against(&mut d[0], |end| greet(end, &key, spoil));
        assert_eq!(kind(&heard), json!("stop"), "{spoil}");
        assert_eq!(
            why(&ended),
            "the other device does not hold the key it names",
            "{spoil}"
        );
    }
    // The one that answers has to show its key as well.
    let (mut one, mut other) = line(usize::MAX);
    let named = d[1].key.public().to_hex();
    let ended = std::thread::scope(|scope| {
        scope.spawn(move || {
            wire::open(&mut other).expect("open");
            wire::opened(&mut other).expect("opened");
            wire::receive(&mut other, wire::MOST_BYTES).expect("heard");
            let hello = json!({"kind": "hello", "device": named, "nonce": "cd".repeat(32),
                "proof": "ab".repeat(64)});
            wire::send(&mut other, &message(&hello)).expect("sent");
            let heard = wire::receive(&mut other, wire::MOST_BYTES).expect("heard");
            assert_eq!(kind(&heard), json!("stop"));
        });
        let mut clock = provider();
        let lent = &mut (&mut d[0].store, &mut clock as &mut dyn Provider);
        call(lent, &mut one, LIMITS, &Allowed::default())
    });
    assert_eq!(
        why(&ended),
        "the other device does not hold the key it names"
    );
}

/// Whatever a listed device sends out of turn or out of shape, this one
/// stops, says so, and its store is as it was.
#[test]
fn what_is_no_message_stops_it() {
    let mut d = owner("ex-astray", 1);
    d[0].write(1, "the kettle");
    let key = DeviceKey::from_seed(&[7; 32]);
    let list = d[0]
        .devices()
        .with(&d[0].key, "me", key.public())
        .expect("added");
    d[0].list_is(&list);
    d[0].gives(&BTreeMap::new());
    let log = d[0].log();
    let wrong = [
        json!({"kind": "nothing"}),
        json!({"no": "kind"}),
        json!([1, 2]),
        json!({"kind": "hello"}),
        json!({"kind": "forget", "rows": 7, "want": []}),
        json!({"kind": "forget", "rows": [], "want": ["../../etc"]}),
        json!({"kind": "forget", "rows": [], "want": [7]}),
        json!({"kind": "memories", "memories": [], "want": {"a": "b"}}),
        json!({"kind": "took", "refused": [["x"]]}),
        json!({"kind": "took", "refused": [["not an id", "why"]]}),
    ];
    for sent in &wrong {
        let (heard, ended) = against(&mut d[0], |end| {
            greet(end, &key, "");
            wire::send(end, &message(sent)).expect("sent");
            wire::receive(end, wire::MOST_BYTES).expect("heard")
        });
        assert_eq!(kind(&heard), json!("stop"), "{sent}");
        assert!(why(&ended).contains("does not know"), "{sent}: {ended:?}");
    }
    // Rows and memories that are not are refused one by one.
    let (heard, ended) = against(&mut d[0], |end| {
        greet(end, &key, "");
        let rows = json!({"kind": "forget", "rows": [7, {"a": "b"}], "want": [m(9)]});
        wire::send(end, &message(&rows)).expect("sent");
        let first = wire::receive(end, wire::MOST_BYTES).expect("heard");
        let memories = json!({"kind": "memories", "want": [m(9)],
            "memories": [7, {"memory_id": "x"}, {"memory_id": m(5)}]});
        wire::send(end, &message(&memories)).expect("sent");
        let second = wire::receive(end, wire::MOST_BYTES).expect("heard");
        wire::send(
            end,
            &message(&json!({"kind": "done", "held_back": [], "same": false})),
        )
        .expect("sent");
        let last = wire::receive(end, wire::MOST_BYTES).expect("heard");
        [first, second, last].map(|m| canonical_payload(&m).expect("json"))
    });
    let first: Value = serde_json::from_str(&heard[0]).expect("json");
    let refused = first["refused"].as_array().expect("a list").len();
    assert_eq!((&first["rows"], refused), (&json!([]), 2), "{first}");
    assert!(
        heard[1].contains(&m(5)) && heard[1].contains(r#""looked":1"#),
        "{}",
        heard[1]
    );
    let report = ended.expect("well");
    assert_eq!(report.forgets_refused.len(), 2);
    assert_eq!(report.took.keys().collect::<Vec<_>>(), [&m(5)]);
    assert_eq!(d[0].log(), log);
    // The other's reason is shown on one line, and not at any length.
    let (_, ended) = against(&mut d[0], |end| {
        greet(end, &key, "");
        let why = format!("no\n\u{1b}[31m{}", "x".repeat(5000));
        wire::send(end, &message(&json!({"kind": "stop", "why": why}))).expect("sent");
    });
    let said = why(&ended);
    assert!(
        said.starts_with("the other device stopped: no  [31mxxx"),
        "{said}"
    );
    assert!(said.len() < 400 && !said.contains('\u{1b}'));
}

/// A message of very many rows that are nothing is refused as a whole. Each
/// would get its own answer otherwise, and those take many times the memory
/// that the message did.
#[test]
fn a_message_of_too_many_is_refused() {
    let mut d = owner("ex-many", 1);
    d[0].write(1, "the kettle");
    let key = DeviceKey::from_seed(&[7; 32]);
    let list = d[0]
        .devices()
        .with(&d[0].key, "me", key.public())
        .expect("added");
    d[0].list_is(&list);
    // What it is asked for has its versions first.
    d[0].gives(&BTreeMap::new());
    let log = d[0].log();
    let kinds = [
        ("forget", "rows", 1000),
        ("forget", "want", 1000),
        ("memories", "memories", 500),
        ("memories", "want", 500),
    ];
    for (kind, field, most) in kinds {
        for (more, says) in [(0, kind), (1, "stop")] {
            let (heard, ended) = against(&mut d[0], |end| {
                greet(end, &key, "");
                let mut sent = json!({"kind": kind, "want": [], "rows": [], "memories": []});
                sent[field] = match field {
                    "want" => (0..most + more).map(|n| m(n as u64)).collect(),
                    _ => vec![json!({}); most + more].into(),
                };
                wire::send(end, &message(&sent)).expect("sent");
                wire::receive(end, wire::MOST_BYTES).expect("heard")
            });
            assert_eq!(self::kind(&heard), json!(says), "{kind} {more}");
            if more == 1 {
                has(&why(&ended), "too much in one message");
            }
        }
    }
    // Nor is it read where even that takes too much, or where it is nested so
    // deep that the other build could not read it from the store.
    let empty = "{},".repeat(wire::MOST_VALUES / 2);
    let many = format!("{{\"kind\":\"forget\",\"want\":[],\"rows\":[{empty}{{}}]}}");
    let nested = |deep: usize| {
        let (open, close) = ("[".repeat(deep), "]".repeat(deep));
        format!("{{\"kind\":\"[[\\\"[[\",\"rows\":[],\"more\":{open}{close}}}")
    };
    let raws = [
        (many, "values is too much"),
        (nested(31), "does not know"),
        (nested(32), "a message is nested too deep"),
        (nested(100_000), "a message is nested too deep"),
    ];
    for (raw, what) in raws {
        let (_, ended) = against(&mut d[0], |end| {
            greet(end, &key, "");
            let length = (raw.len() as u32).to_be_bytes();
            end.write_all(&length).expect("written");
            end.write_all(raw.as_bytes()).expect("written");
            wire::receive(end, wire::MOST_BYTES).expect("heard")
        });
        has(&why(&ended), what);
    }
    assert_eq!(d[0].log(), log);
}

/// More than one message may hold of each still goes, in several.
#[test]
fn more_than_a_message_holds_goes_in_several() {
    for caller in [0, 1] {
        let mut d = owner(&format!("ex-more-{caller}"), 2);
        for n in 1..=501 {
            d[0].write(n, &format!("kettle {n}"));
        }
        let ids: Vec<String> = (10_000..11_001).map(m).collect();
        d[0].store
            .forget_missing_ok(&mut provider(), &ids, Relink::default(), None)
            .expect("forgotten");
        sync(&mut d, caller, 1 - caller);
        assert_eq!(d[0].all(), d[1].all());
        assert_eq!(d[1].texts("SELECT id FROM memories").len(), 501);
        assert_eq!(d[1].forgotten().len(), 1001);
    }
}

/// Values are counted where they are, and not in a text.
#[test]
fn values_are_counted_without_a_text() {
    for (text, count) in [
        ("[]", 1),
        ("7", 0),
        (r#"{"a":[1,2,3],"b":{}}"#, 6),
        (r#"["a,b,c[{","\\",1]"#, 3),
        (r#"["a\",b,c",2]"#, 2),
    ] {
        assert_eq!(wire::values(text), count, "{text}");
    }
}

/// Case 10, the older build, and something else at the other end.
#[test]
fn another_protocol_is_told_from_no_device() {
    let mut d = owner("ex-wire", 1);
    let mut says = |bytes: &[u8]| {
        let bytes = bytes.to_vec();
        let (_, ended) = against(&mut d[0], move |end| {
            end.write_all(&bytes).expect("written");
            // It hears this side's first line before it hangs up.
            let _ = end.read_exact(&mut [0; 20]);
        });
        why(&ended)
    };
    has(
        &says(b"bettermemory sync 2\n"),
        "newer bettermemory; update this one",
    );
    has(
        &says(b"bettermemory sync 0\n"),
        "older bettermemory; update it",
    );
    for other in [
        &b"Welcome to lab-hub\n"[..],
        b"bettermemory sync x\n",
        b"bettermemory sync \n",
        b"bettermemory sync 99999999999\n",
        &[0xff; 200],
    ] {
        has(&says(other), "did not answer as bettermemory");
    }
    has(&says(b""), "the connection was lost");
    let after = |bytes: &[u8]| [b"bettermemory sync 1\n", bytes].concat();
    has(&says(&after(&u32::MAX.to_be_bytes())), "too long");
    has(
        &says(&after(&[0, 0, 0, 9, b'{'])),
        "the connection was lost",
    );
    has(&says(&after(&[0, 0, 0, 1, b'{'])), "not JSON");
    has(&says(&after(&[0, 0, 0, 1, 0xff])), "not JSON");
    let deep = "[".repeat(200_000);
    let deep = [&(deep.len() as u32).to_be_bytes()[..], deep.as_bytes()].concat();
    has(&says(&after(&deep)), "nested too deep");
    // A message as long as may be is read back as it was sent.
    let mut line = Vec::new();
    let long = PyValue::str(&"x".repeat(wire::MOST_BYTES - 2));
    wire::send(&mut line, &long).expect("sent");
    assert_eq!(
        wire::receive(&mut &line[..], wire::MOST_BYTES).expect("read"),
        long
    );
    let over = PyValue::str(&"x".repeat(wire::MOST_BYTES - 1));
    assert!(matches!(
        wire::send(&mut line, &over),
        Err(WireError::TooLong(_))
    ));
}

/// Case 13: the first exchange of 5,000 memories, and one with nothing new.
#[test]
#[ignore = "a measurement"]
fn how_long_an_exchange_takes() {
    let mut d = owner("ex-time", 2);
    for n in 1..=5000 {
        d[0].write(
            n,
            &format!("memory {n}: {}", "a text of usual length ".repeat(12)),
        );
    }
    for what in ["first", "idle", "idle"] {
        let start = std::time::Instant::now();
        let (a, b) = two(&mut d, 0, 1);
        let [(one, asked), (other, said)] = sync_over(a, b, usize::MAX);
        println!(
            "{what}: {:?}, {} bytes",
            start.elapsed(),
            asked.len() + said.len()
        );
        assert!(one.expect("well").same && other.expect("well").same);
    }
}

/// The same for 20,000 memories, each in a project, a tenth of which were
/// opened: `cargo test --release -- --ignored how_long`.
#[test]
#[ignore = "a measurement"]
fn how_long_a_large_store_takes() {
    let mut d = owner("ex-large", 2);
    let project = json!({"id": "P901", "name": "quarry", "merged_into": null, "provisional": null,
        "parent": null, "tenant": null, "folder": 0, "boundary": 0, "minted": AT});
    d[0].put("project", &project);
    let meets = |d: &mut [Paired], what: &str| {
        let start = std::time::Instant::now();
        let ends = sync(d, 0, 1);
        println!("{what}: {:?}", start.elapsed());
        assert!(ends[0].same && ends[1].same);
    };
    // The clock of a store has so many readings.
    for some in 0..4 {
        let written = d[0].store.batch(&mut provider(), None, |tx| {
            for n in some * 5_000 + 1..=(some + 1) * 5_000 {
                let body = format!("memory {n}: {}", "a text of usual length ".repeat(12));
                let record = json!({"id": m(n), "body": body, "scopes": ["global"],
                    "confidence": "high", "source": "explicit-statement",
                    "created": "2001-01-01T00:00:00+00:00",
                    "updated": "2001-01-01T00:00:00+00:00"});
                tx.put_memory(&common::bulk::memory(&record), Put::default())?;
                let home = json!({"record_id": m(n), "kind": "memory", "project": "P901",
                    "checkout": null, "rule": "caller", "decided": AT});
                let PyValue::Dict(home) = &message(&home) else {
                    unreachable!("a row is a dict")
                };
                tx.put_membership(&cps("home"), home, None)?;
            }
            Ok::<_, RecordWriteError>(())
        });
        written.expect("written");
        meets(&mut d, "5,000 more");
    }
    for what in ["idle", "opened", "idle", "50 opened", "idle", "idle"] {
        let opened = match what {
            "opened" => 10..=2_000,
            "50 opened" => 2_001..=2_050,
            // No memory of this store.
            _ => 0..=0,
        };
        for n in opened {
            d[1].event("show", &json!({"id": m(n)}));
        }
        meets(&mut d, what);
    }
    // And moved, which an exchange looks through the log for.
    for (what, moved) in [("50 moved", 3_001..=3_050), ("2,000 moved", 4_001..=6_000)] {
        for n in moved {
            d[0].moves(&m(n), "global", &AT.replace(".5", ".6"));
        }
        meets(&mut d, what);
        meets(&mut d, "idle");
    }
}
