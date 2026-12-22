//! Random histories of one owner's devices, each a real store: they write,
//! edit, remove, restore and forget apart, and exchange two at a time. After
//! every exchange the two hold the same, and no byte of what is forgotten;
//! at the end all do, and no text is gone that nobody replaced or forgot.
//!
//! Each text has a word of its own, which the test looks for in every file
//! of a store. `BM_STORE_HISTORIES` sets how many histories, and
//! `BM_STORE_HISTORY` the one to run alone.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::store::writers::Relink;
use common::owner::{exchange, owner};
use common::paired::{m, provider, Paired};
use serde_json::{json, Value};

const DEVICES: usize = 4;
const STEPS: usize = 28;

/// What happens in a history that is run alone.
macro_rules! say {
    ($($part:tt)*) => {
        if std::env::var_os("BM_STORE_HISTORY").is_some() {
            println!($($part)*);
        }
    };
}

/// SplitMix64.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % sides as u64) as usize
    }
}

/// What the owner did, beside what the stores say.
#[derive(Default)]
struct Owner {
    words: usize,
    /// Every word a memory was seen with, on any device.
    seen: BTreeMap<String, BTreeSet<String>>,
    /// The word each edit replaced, on a device that showed it.
    made_from: BTreeMap<String, String>,
}

fn word_of(content: &str) -> String {
    let content: Value = serde_json::from_str(content).expect("json");
    let body = content["body"].as_str().expect("a body");
    body.split(' ').nth(1).expect("a word").to_owned()
}

impl Owner {
    fn text(&mut self) -> String {
        self.words += 1;
        format!("the zq{:04}zq is in the hall", self.words)
    }

    fn look(&mut self, device: &mut Paired) {
        for (id, content) in device.all() {
            self.seen.entry(id).or_default().insert(word_of(&content));
        }
    }

    /// The words no file of a device that forgot `ids` may hold.
    fn gone(&self, ids: &BTreeSet<String>) -> BTreeSet<&String> {
        ids.iter()
            .filter_map(|id| self.seen.get(id))
            .flatten()
            .collect()
    }
}

fn write(device: &mut Paired, id: &str, body: &str) {
    let record = json!({"id": id, "body": body, "scopes": ["global"], "confidence": "high",
        "source": "explicit-statement", "created": "2001-01-01T00:00:00+00:00",
        "updated": "2001-01-01T00:00:00+00:00"});
    device
        .store
        .put_memory(
            &mut provider(),
            &common::bulk::memory(&record),
            bettermemory_core::store::writers::Put::default(),
        )
        .expect("put");
}

fn act(device: &mut Paired, owner: &mut Owner, dice: &mut Dice, next: &mut u64) {
    let active = device.texts("SELECT id FROM memories ORDER BY id");
    let removed = device.texts("SELECT id FROM tombstones ORDER BY id");
    let one = |of: &[String], dice: &mut Dice| of[dice.roll(of.len())].clone();
    match dice.roll(12) {
        0..=2 => {
            *next += 1;
            let text = owner.text();
            say!("  writes {}: {text}", m(*next));
            write(device, &m(*next), &text);
        }
        3..=7 if !active.is_empty() => {
            let id = one(&active, dice);
            let body = device.texts(&format!("SELECT body FROM memories WHERE id = '{id}'"));
            let old = body[0].split(' ').nth(1).expect("a word").to_owned();
            let text = owner.text();
            let new = text.split(' ').nth(1).expect("a word").to_owned();
            owner.made_from.insert(new, old);
            say!("  edits {id}: {text}");
            write(device, &id, &text);
        }
        8 if !active.is_empty() => {
            let id = one(&active, dice);
            say!("  removes {id}");
            device
                .store
                .tombstone(&mut provider(), &id, "stale", None, None)
                .expect("removed");
        }
        9 if !removed.is_empty() => {
            let id = one(&removed, dice);
            say!("  restores {id}");
            device
                .store
                .restore(&mut provider(), &id, None, Relink::default())
                .expect("restored");
        }
        10..=11 => {
            let any: Vec<String> = active.into_iter().chain(removed).collect();
            if any.is_empty() {
                return;
            }
            // What it says now goes, whether or not another device saw it.
            device.gives(&BTreeMap::new());
            owner.look(device);
            let id = one(&any, dice);
            say!("  forgets {id}");
            device
                .store
                .forget(&mut provider(), &[id], Relink::default(), None)
                .expect("forgotten");
        }
        _ => {}
    }
}

fn check_two(devices: &mut [Paired], a: usize, b: usize, owner: &Owner, what: &str) {
    let forgotten = devices[a].forgotten();
    assert_eq!(forgotten, devices[b].forgotten(), "{what}: forgets");
    assert_eq!(devices[a].all(), devices[b].all(), "{what}: memories");
    assert_eq!(devices[a].heads(), devices[b].heads(), "{what}: versions");
    for word in owner.gone(&forgotten) {
        for at in [a, b] {
            assert_eq!(devices[at].holds(word), 0, "{what}: {word} on {at}");
        }
    }
}

fn history(seed: u64) {
    let mut dice = Dice(seed);
    let mut devices = owner(&format!("history-{seed}"), DEVICES);
    let mut owner = Owner::default();
    let mut next = 0;
    let meet = |devices: &mut Vec<Paired>, owner: &mut Owner, a: usize, b: usize, what: &str| {
        for at in [a, b] {
            devices[at].gives(&BTreeMap::new());
            owner.look(&mut devices[at]);
        }
        exchange(devices, a, b);
        say!("{what}: {a} and {b} meet");
        for (id, content) in devices[a].all() {
            let removed = if content.contains("\"removed\":null") {
                ""
            } else {
                " (removed)"
            };
            say!("    {id} {}{removed}", word_of(&content));
        }
        owner.look(&mut devices[a]);
        check_two(devices, a, b, owner, what);
    };
    for step in 0..STEPS {
        let what = format!("history {seed}, step {step}");
        if dice.roll(3) == 0 {
            let a = dice.roll(DEVICES - 1);
            let b = a + 1 + dice.roll(DEVICES - 1 - a);
            meet(&mut devices, &mut owner, a, b, &what);
        } else {
            let at = dice.roll(DEVICES);
            say!("{what}: device {at}");
            act(&mut devices[at], &mut owner, &mut dice, &mut next);
        }
    }
    for round in 0..3 {
        for b in 1..DEVICES {
            meet(
                &mut devices,
                &mut owner,
                0,
                b,
                &format!("history {seed}, round {round}"),
            );
        }
    }
    let all = devices[0].all();
    for device in &mut devices {
        assert_eq!(device.all(), all, "history {seed}");
        device.sound();
    }
    let held: BTreeSet<String> = all.values().map(|content| word_of(content)).collect();
    let forgotten = devices[0].forgotten();
    let gone = owner.gone(&forgotten);
    let replaced: BTreeSet<&String> = owner.made_from.values().collect();
    for n in 1..=owner.words {
        let word = format!("zq{n:04}zq");
        // An edit goes with a forgotten text it was made from.
        let made_from = std::iter::successors(Some(&word), |w| owner.made_from.get(*w));
        assert!(
            held.contains(&word)
                || replaced.contains(&word)
                || made_from.into_iter().any(|w| gone.contains(w)),
            "history {seed}: {word} is lost"
        );
    }
}

#[test]
fn devices_that_meet_hold_the_same_and_nothing_forgotten() {
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
    if let Some(seed) = number("BM_STORE_HISTORY") {
        return history(seed);
    }
    for seed in 0..number("BM_STORE_HISTORIES").unwrap_or(3) {
        history(seed);
    }
}
