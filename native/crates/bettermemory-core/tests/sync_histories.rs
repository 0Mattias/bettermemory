//! The merge rules over random histories of several devices that write,
//! edit, remove, restore and forget apart from each other and sync in any
//! order, two at a time. After every sync the two hold the same; once
//! everyone has synced, all do; no text is lost that nobody replaced, on any
//! one device either; and nothing forgotten is anywhere, its other versions
//! included. Some of what one device sends another never arrives, or is not
//! taken there.
//!
//! `BM_SYNC_HISTORIES` sets how many histories each test runs.

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::sync::history::{edit_id, Fault, History};
use bettermemory_core::sync::merge::{is_taken, merge, Merged, Side, Whose};
use bettermemory_core::sync::words::Words;
use sha2::{Digest, Sha256};

/// SplitMix64: the same histories on every run and platform.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn id(&mut self) -> String {
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&self.next().to_be_bytes());
        bytes[8..].copy_from_slice(&self.next().to_be_bytes());
        edit_id(bytes)
    }
    fn pick<T: Clone>(&mut self, of: &[T]) -> Option<T> {
        (!of.is_empty()).then(|| of[self.below(of.len())].clone())
    }
}

/// A memory on a device. `sent` is the text and state its head stands for;
/// an edit since then has no version until the next sync.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Held {
    history: Option<History>,
    text: String,
    removed: bool,
    sent: (String, bool),
}

impl Held {
    fn new(history: Option<History>, text: &str, removed: bool) -> Held {
        Held {
            history,
            text: text.to_owned(),
            removed,
            sent: (text.to_owned(), removed),
        }
    }
    fn side(&self) -> Side<'_> {
        Side {
            history: self.history.as_ref().expect("stamped"),
            text: Sha256::digest(self.text.as_bytes()).into(),
            removed: self.removed,
            outside: false,
        }
    }
}

#[derive(Clone, Default, Debug)]
struct Device {
    memories: BTreeMap<String, Held>,
    forgotten: BTreeSet<String>,
    /// The texts this device erased, for the test's own account.
    erased: BTreeSet<String>,
    /// How often each text was removed or restored, by all this device has
    /// heard of, kept apart from what the versions say of it.
    changes: BTreeMap<String, u32>,
}

/// Two devices are the same by what they hold.
impl PartialEq for Device {
    fn eq(&self, other: &Device) -> bool {
        self.memories == other.memories && self.forgotten == other.forgotten
    }
}

impl Device {
    fn texts(&self) -> BTreeSet<String> {
        self.memories
            .values()
            .map(|held| held.text.clone())
            .collect()
    }

    /// How often the text each memory stands at was removed or restored, by
    /// the other memories that say it: a copy, or the one it was split off.
    fn known_elsewhere(&self) -> BTreeMap<String, u32> {
        let mut known = BTreeMap::new();
        for (id, held) in &self.memories {
            let Some(history) = &held.history else {
                continue;
            };
            let text = history.text_id(history.head());
            let of = |id: &str| self.memories.get(id).and_then(|m| m.history.as_ref());
            let most = if text == id {
                let origins = history.origins().filter_map(of);
                let said = origins.filter(|origin| origin.holds(text));
                said.map(|origin| Words::of(&[origin]).changes_alike(text))
                    .max()
            } else {
                let alike = Words::of(&[history]).all_alike([text]);
                let copies = alike.into_iter().filter_map(of);
                let still = copies.filter(|copy| copy.text_id(copy.head()) == copy.memory_id());
                still.map(History::changes).max()
            };
            known.insert(id.clone(), most.unwrap_or(0));
        }
        known
    }

    /// Versions are made when devices sync, not when a memory is edited.
    fn stamp(&mut self, rng: &mut Rng) {
        let known = self.known_elsewhere();
        for (id, held) in &mut self.memories {
            let now = (held.text.clone(), held.removed);
            // One that was removed since is that as well.
            let gone = |history: History, rng: &mut Rng| match now.1 {
                true => history.restated(&rng.id(), true).expect("removed"),
                false => history,
            };
            held.history = Some(match held.history.take() {
                None => gone(History::started(id, &rng.id()).expect("started"), rng),
                Some(h) if held.sent == now => h,
                Some(h) if held.sent.0 == now.0 => {
                    let known = known.get(id).copied().unwrap_or(0);
                    let restated = h.restated_knowing(&rng.id(), now.1, known);
                    restated.expect("restated")
                }
                Some(h) => gone(h.edited(&rng.id()).expect("edited"), rng),
            });
            let changes = self.changes.entry(held.text.clone()).or_default();
            if held.sent.0 != now.0 || held.sent.1 != now.1 {
                *changes += u32::from((*changes % 2 == 1) != held.removed);
            }
            held.sent = now;
        }
    }

    fn doubled(&self) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let texts = self.memories.values().map(|held| held.text.clone());
        texts.filter(|text| !seen.insert(text.clone())).collect()
    }

    fn hear(&mut self, known: &BTreeMap<String, u32>) {
        for (text, changes) in known {
            let own = self.changes.entry(text.clone()).or_default();
            *own = (*own).max(*changes);
        }
    }

    /// Erase what `forgotten` takes, and remember each memory it took.
    fn erase(&mut self) {
        let goes = |(id, held): &(&String, &Held)| match &held.history {
            Some(history) => is_taken(history, &self.forgotten),
            None => self.forgotten.contains(*id),
        };
        let gone: Vec<String> = self
            .memories
            .iter()
            .filter(goes)
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.erased
                .extend(self.memories.remove(&id).map(|held| held.text));
            self.forgotten.insert(id);
        }
    }

    /// What was done last to the text of the copy `id` is done to it.
    fn do_last(&mut self, id: &str, last: u32, rng: &mut Rng) {
        let held = self.memories.get_mut(id).expect("held");
        let history = held.history.clone().expect("stamped");
        let removed = last % 2 == 1;
        if held.removed != removed && history.changes() < last {
            let history = history.restated(&rng.id(), removed).expect("restated");
            *held = Held::new(Some(history), &held.text, removed);
        }
    }

    fn take(&mut self, id: &str, merged: &Merged, ours: &Held, theirs: &Held, rng: &mut Rng) {
        let from = |whose| match whose {
            Whose::Ours => ours,
            Whose::Theirs => theirs,
        };
        let stands = from(merged.text);
        let (mut history, mut removed) = (merged.history.clone(), stands.removed);
        if merged.restate.removed {
            removed = true;
            history = history.restated(&rng.id(), true).expect("restated");
        }
        let stands = Held::new(Some(history), &stands.text, removed);
        self.memories.insert(id.to_owned(), stands);
        let Some(split) = &merged.split else { return };
        let kept = |id: &str| {
            Ok::<_, Fault>(self.memories.contains_key(id) || self.forgotten.contains(id))
        };
        // None where it is kept already.
        for copy in split.copies(kept).expect("the copies") {
            assert!(!is_taken(&copy, &self.forgotten));
            let kept = from(split.text);
            let key = copy.memory_id().to_owned();
            let old = self
                .memories
                .insert(key.clone(), Held::new(Some(copy), &kept.text, kept.removed));
            assert!(old.is_none());
            self.do_last(&key, split.last(), rng);
        }
        // One that is held hears what was done to the text since.
        for id in split.kept_in() {
            let Some(held) = self.memories.get(id).cloned() else {
                continue;
            };
            let history = held.side().history;
            let copy = split.copy(id).expect("a copy");
            let of = from(split.text);
            if history.text_id(history.head()) == id && split.last() > history.changes() {
                let there = Held::new(Some(copy), &of.text, of.removed);
                assert_eq!(held.text, there.text);
                let merged = merge(&held.side(), &there.side(), &self.forgotten);
                let merged = merged.expect("settled");
                assert_eq!(merged.split, None);
                self.take(id, &merged, &held, &there, rng);
                self.do_last(id, split.last(), rng);
            }
        }
    }
}

/// Forgets first, both ways; then every memory; then what was split.
fn sync(a: &mut Device, b: &mut Device, rng: &mut Rng) -> Result<(), Fault> {
    a.stamp(rng);
    b.stamp(rng);
    for _ in 0..2 {
        let all: BTreeSet<String> = a.forgotten.union(&b.forgotten).cloned().collect();
        for device in [&mut *a, &mut *b] {
            device.forgotten.clone_from(&all);
            device.erase();
        }
    }
    for device in [&mut *a, &mut *b] {
        let is_kept = |held: &Held| held.history.is_some();
        assert!(device.memories.values().all(is_kept));
    }
    let known = [&*a, &*b].map(|device| device.changes.clone());
    for (device, known) in [(&mut *a, &known[1]), (&mut *b, &known[0])] {
        device.hear(known);
    }
    // Again: what the first pass split off may be held by both already, and
    // each may have said what the other had not.
    for _ in 0..4 {
        let ids: BTreeSet<String> = a
            .memories
            .keys()
            .chain(b.memories.keys())
            .cloned()
            .collect();
        for id in ids {
            match (a.memories.get(&id).cloned(), b.memories.get(&id).cloned()) {
                (Some(ours), Some(theirs)) => {
                    let here = merge(&ours.side(), &theirs.side(), &a.forgotten)?;
                    let there = merge(&theirs.side(), &ours.side(), &b.forgotten)?;
                    a.take(&id, &here, &ours, &theirs, rng);
                    b.take(&id, &there, &theirs, &ours, rng);
                }
                (Some(held), None) => drop(b.memories.insert(id, held)),
                (None, Some(held)) => drop(a.memories.insert(id, held)),
                (None, None) => {}
            }
        }
    }
    assert_eq!(a, b, "two devices that just synced differ");
    Ok(())
}

/// `to` hears of everything `from` forgot, and takes some of its memories.
fn part(from: &mut Device, to: &mut Device, rng: &mut Rng) -> Result<(), Fault> {
    from.stamp(rng);
    to.stamp(rng);
    to.forgotten.extend(from.forgotten.iter().cloned());
    to.erase();
    for (id, theirs) in &from.memories {
        if rng.below(2) == 0 || is_taken(theirs.side().history, &to.forgotten) {
            continue;
        }
        match to.memories.get(id).cloned() {
            Some(ours) => {
                let merged = merge(&ours.side(), &theirs.side(), &to.forgotten)?;
                to.take(id, &merged, &ours, theirs, rng);
            }
            None => drop(to.memories.insert(id.clone(), theirs.clone())),
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Meet {
    /// Everyone syncs with device 1 alone, as the lab's boards do.
    Hub,
    /// Any two.
    Any,
}

/// What else happens.
#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    /// Some of what is sent does not arrive.
    Parts,
    /// The same, and a device is put back to its backup.
    Backups,
    /// Neither, and a text is removed and restored more often.
    States,
}

struct Told {
    devices: Vec<Device>,
    /// Texts somebody replaced, or removed for good.
    replaced: BTreeSet<String>,
    /// Every text written, with the memory it was first written in.
    written: BTreeMap<String, String>,
    /// The ids a user forgot by hand.
    forgot: BTreeSet<String>,
    splits: usize,
    /// Texts two memories had at once.
    doubled: BTreeSet<String>,
}

/// One random history, then everybody through device 1 until all agree.
fn tell(seed: u64, meet: Meet, how: How, steps: usize) -> Result<Told, Fault> {
    let rng = &mut Rng(seed);
    let mut devices = vec![Device::default(); 4];
    let mut backups: Vec<Option<Device>> = vec![None; 4];
    let mut told = Told {
        devices: Vec::new(),
        replaced: BTreeSet::new(),
        written: BTreeMap::new(),
        forgot: BTreeSet::new(),
        splits: 0,
        doubled: BTreeSet::new(),
    };
    let mut count = 0;
    for _ in 0..steps {
        let at = rng.below(4);
        let ids: Vec<String> = devices[at].memories.keys().cloned().collect();
        let roll = rng.below(100);
        match roll {
            0..=19 => {
                count += 1;
                let (id, text) = (rng.id(), format!("t{count}"));
                told.written.insert(text.clone(), id.clone());
                devices[at]
                    .memories
                    .insert(id, Held::new(None, &text, false));
            }
            20..=47 => {
                let Some(id) = rng.pick(&ids) else { continue };
                count += 1;
                // One edit in eight says what another device's edit says too.
                let text = if rng.below(8) == 0 {
                    format!("same for {id}")
                } else {
                    format!("t{count}")
                };
                let held = devices[at].memories.get_mut(&id).expect("held");
                if !held.removed && held.text != text {
                    told.written.insert(text.clone(), id);
                    told.replaced
                        .insert(std::mem::replace(&mut held.text, text));
                }
            }
            48..=55 | 65..=74 if how == How::States || roll < 56 => {
                let Some(id) = rng.pick(&ids) else { continue };
                let held = devices[at].memories.get_mut(&id).expect("held");
                held.removed = !held.removed;
            }
            56..=61 => {
                let Some(id) = rng.pick(&ids) else { continue };
                told.forgot.insert(id.clone());
                let before = devices[at].clone();
                devices[at].forgotten.insert(id.clone());
                devices[at].erase();
                // It takes copies of it, and no other memory.
                for (other, held) in &before.memories {
                    let copy = held
                        .history
                        .as_ref()
                        .is_some_and(|h| h.split_from().contains(&id));
                    let stays = devices[at].memories.contains_key(other);
                    assert_eq!(stays, *other != id && !copy, "seed {seed}: {other}");
                }
            }
            62..=64 if how == How::Backups => backups[at] = Some(devices[at].clone()),
            65..=67 if how == How::Backups => {
                if let Some(old) = &backups[at] {
                    devices[at] = old.clone();
                }
            }
            _ => {
                let with = if meet == Meet::Hub { 1 } else { rng.below(4) };
                if with != at {
                    let had = [at, with].map(|one| (one, devices[one].texts()));
                    if how != How::States && rng.below(3) == 0 {
                        let mut from = devices[at].clone();
                        part(&mut from, &mut devices[with], rng)?;
                        devices[at] = from;
                    } else {
                        let (low, high) = (at.min(with), at.max(with));
                        let (left, right) = devices.split_at_mut(high);
                        sync(&mut left[low], &mut right[0], rng)?;
                        told.doubled.extend(devices[at].doubled());
                    }
                    for (one, had) in had {
                        for text in had.difference(&devices[one].texts()) {
                            assert!(
                                told.replaced.contains(text)
                                    || devices.iter().any(|d| d.erased.contains(text)),
                                "seed {seed}: {one} lost {text}"
                            );
                        }
                    }
                }
            }
        }
    }
    // Twice, and once more where the last of them told something new.
    for round in 0..3 {
        if round == 2 && devices[1..].iter().all(|device| *device == devices[0]) {
            break;
        }
        for other in [0, 2, 3] {
            let (low, high) = (other.min(1), other.max(1));
            let (left, right) = devices.split_at_mut(high);
            sync(&mut left[low], &mut right[0], rng)?;
        }
    }
    told.splits = devices[0]
        .memories
        .values()
        .filter(|h| !h.side().history.split_from().is_empty())
        .count();
    told.devices = devices;
    Ok(told)
}

fn histories() -> u64 {
    std::env::var("BM_SYNC_HISTORIES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(250)
}

/// Every device holds the same, and nothing a forget takes.
fn check_ends(told: &Told, seed: u64) {
    let first = &told.devices[0];
    for device in &told.devices {
        assert_eq!(device, first, "seed {seed}: devices differ at the end");
        for (id, held) in &device.memories {
            assert!(
                !is_taken(held.side().history, &device.forgotten),
                "seed {seed}: {id} is forgotten and held"
            );
        }
    }
}

#[test]
fn devices_that_meet_in_any_order_end_up_the_same_and_lose_nothing() {
    let mut splits = 0;
    let mut forgot = 0;
    for meet in [Meet::Hub, Meet::Any] {
        for seed in 0..histories() {
            let told = tell(seed, meet, How::Parts, 60).expect("no fault");
            check_ends(&told, seed);
            let end = &told.devices[0];
            assert!(told.forgot.is_subset(&end.forgotten), "seed {seed}");
            let texts: BTreeSet<&str> = end.memories.values().map(|h| h.text.as_str()).collect();
            for (text, id) in &told.written {
                let excused = told.replaced.contains(text)
                    || end.forgotten.contains(id)
                    || told.devices.iter().any(|d| d.erased.contains(text));
                assert!(
                    excused || texts.contains(text.as_str()),
                    "seed {seed}: {text} was lost"
                );
            }
            splits += told.splits;
            forgot += told.forgot.len();
        }
    }
    // The histories do hold what they are about.
    assert!(
        splits > 20 && forgot > 100,
        "{splits} splits, {forgot} forgets"
    );
}

/// An old backup put back on any device, the hub too, brings back what was
/// forgotten since on that device alone, until its next sync.
#[test]
fn a_restored_backup_brings_nothing_forgotten_back() {
    for meet in [Meet::Hub, Meet::Any] {
        for seed in 0..histories() {
            let told = tell(seed, meet, How::Backups, 60).expect("no fault");
            check_ends(&told, seed);
        }
    }
}

/// What was done last to a text stands, a removal or a restore, whatever
/// became of its memory meanwhile: replaced on another device, kept as a copy,
/// or settled by two others. Of what two devices did apart, that of the one
/// which had heard of more.
#[test]
fn what_was_done_last_to_a_text_stands() {
    let (mut removed, mut restored, mut doubled) = (0, 0, 0);
    for meet in [Meet::Hub, Meet::Any] {
        for seed in 0..histories() {
            let told = tell(seed, meet, How::States, 80).expect("no fault");
            check_ends(&told, seed);
            let end = &told.devices[0];
            let mut twice = told.doubled.clone();
            twice.extend(end.doubled());
            for (id, held) in &end.memories {
                if held.text.starts_with("same") {
                    continue;
                }
                if twice.contains(&held.text) {
                    doubled += 1;
                    continue;
                }
                let changes = end.changes[&held.text];
                assert_eq!(
                    held.removed,
                    changes % 2 == 1,
                    "seed {seed}: {id} says {} ({changes})",
                    held.text
                );
                removed += usize::from(held.removed);
                restored += usize::from(!held.removed && changes > 0);
            }
        }
    }
    assert!(
        removed > 100 && restored > 100 && doubled < removed / 4,
        "{removed} removed, {restored} restored, {doubled} twice"
    );
}
