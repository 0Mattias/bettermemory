//! The merge rules where devices type the same few words again and again.
//! `sync_histories.rs` gives almost every edit a text of its own, so there
//! a text is one edit. Here it is asked of each edit whether its words are
//! still there: words that a device stood at go from it only where somebody
//! replaced them, or forgot them, or where the copy that kept them says
//! something else by now. That the same words were replaced or forgotten
//! before this edit was made is no reason.
//!
//! `BM_SAME_WORDS` sets how many histories it runs, `BM_SAME_WORDS_FROM` the
//! first.

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::sync::history::{edit_id, Fault, History};
use bettermemory_core::sync::merge::{asked, is_taken, merge, Side, Whose};
use bettermemory_core::sync::words::Words;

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
        let bytes = (u128::from(self.next()) << 64) | u128::from(self.next());
        edit_id(bytes.to_be_bytes())
    }
}

/// A memory on a device: its words are a number.
#[derive(Clone, Debug, PartialEq)]
struct Held {
    history: History,
    words: u8,
    removed: bool,
    outside: bool,
}

impl Held {
    fn side(&self) -> Side<'_> {
        Side {
            history: &self.history,
            text: [self.words; 32],
            removed: self.removed,
            outside: self.outside,
        }
    }
}

#[derive(Clone, Default, Debug, PartialEq)]
struct Device {
    memories: BTreeMap<String, Held>,
    forgotten: BTreeSet<String>,
}

/// The words of every version made, for the test's own account.
type Said = BTreeMap<String, u8>;

/// The versions of `history` made knowing `version`.
fn after(history: &History, version: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::from([version.to_owned()]);
    loop {
        let more: Vec<String> = history
            .versions()
            .filter(|v| !found.contains(&v.id) && v.parents.iter().any(|p| found.contains(p)))
            .map(|v| v.id.clone())
            .collect();
        if more.is_empty() {
            return found;
        }
        found.extend(more);
    }
}

impl Device {
    fn forget(&mut self, ids: &BTreeSet<String>) {
        self.forgotten.extend(ids.iter().cloned());
        let gone: Vec<String> = self
            .memories
            .iter()
            .filter(|(_, held)| is_taken(&held.history, &self.forgotten))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.memories.remove(&id);
            self.forgotten.insert(id);
        }
    }

    /// Take `theirs`, and say what became of this device's own words.
    fn take(&mut self, id: &str, theirs: &Held, said: &mut Said) {
        if is_taken(&theirs.history, &self.forgotten) {
            self.forgotten.insert(id.to_owned());
            return;
        }
        let Some(ours) = self.memories.get(id).cloned() else {
            self.memories.insert(id.to_owned(), theirs.clone());
            return;
        };
        // A store looks up only these.
        let forgotten: BTreeSet<String> = asked(&ours.history, &theirs.history)
            .intersection(&self.forgotten)
            .cloned()
            .collect();
        let merged = merge(&ours.side(), &theirs.side(), &forgotten).expect("merged");
        let there = merge(&theirs.side(), &ours.side(), &forgotten).expect("merged");
        assert_eq!(merged.history, there.history);
        let lost = [&merged, &there].map(|one| one.split.as_ref().map(|split| &split.lost));
        assert_eq!(lost[0], lost[1]);
        let of = |whose| match whose {
            Whose::Ours => &ours,
            Whose::Theirs => theirs,
        };
        if let Some(split) = &merged.split {
            let kept = |id: &str| {
                Ok::<_, Fault>(self.memories.contains_key(id) || self.forgotten.contains(id))
            };
            for copy in split.copies(kept).expect("the copies") {
                assert!(!is_taken(&copy, &self.forgotten), "a forgotten copy");
                let from = of(split.text);
                said.insert(copy.head().to_owned(), from.words);
                let id = copy.memory_id().to_owned();
                let held = Held {
                    history: copy,
                    ..from.clone()
                };
                assert_eq!(self.memories.insert(id, held), None);
            }
        }
        let stands = Held {
            history: merged.history,
            ..of(merged.text).clone()
        };
        self.memories.insert(id.to_owned(), stands.clone());
        if self.memories.values().all(|held| held.words != ours.words) {
            let history = &stands.history;
            assert!(self.may_go(&ours, history, said), "words were lost");
        }
    }

    /// May the words that `ours` stood at be gone from this device?
    fn may_go(&self, ours: &Held, settled: &History, said: &Said) -> bool {
        let edit = ours.history.text_of(ours.history.head());
        let first = settled
            .versions()
            .any(|v| v.id == edit && !v.split_from.is_empty());
        // The edits that said the same, but for those this one was made
        // after.
        let alike = Words::of(&[settled]).all_alike([edit]);
        let mut apart = alike
            .into_iter()
            .filter(|one| *one == edit || !after(settled, one).contains(edit));
        apart.any(|one| {
            let later = after(settled, one);
            let replaced = settled.versions().any(|v| {
                let [from] = v.parents.as_slice() else {
                    return false;
                };
                (first || later.contains(&v.id))
                    && said.get(settled.said_by(from)) == Some(&ours.words)
                    && said.get(&v.id).is_some_and(|words| *words != ours.words)
            });
            let copy = self.memories.get(one);
            replaced || self.forgotten.contains(one) || copy.is_some_and(|c| c.words != ours.words)
        })
    }
}

/// Both ways, until the two hold the same.
fn sync(devices: &mut [Device], a: usize, b: usize, said: &mut Said) {
    for _ in 0..6 {
        for _ in 0..2 {
            let both = &devices[a].forgotten | &devices[b].forgotten;
            devices[a].forget(&both);
            devices[b].forget(&both);
        }
        if devices[a] == devices[b] {
            return;
        }
        for (from, to) in [(a, b), (b, a)] {
            for (id, held) in devices[from].memories.clone() {
                devices[to].take(&id, &held, said);
            }
        }
    }
    panic!("{a} and {b} do not end up the same");
}

fn tell(seed: u64) {
    let rng = &mut Rng(seed);
    let mut said = Said::new();
    let (root, first) = (rng.id(), rng.id());
    said.insert(first.clone(), 0);
    let held = Held {
        history: History::started(&root, &first).expect("started"),
        words: 0,
        removed: false,
        outside: false,
    };
    let count = 2 + rng.below(4);
    let words = 3 + rng.below(3);
    let mut devices = vec![Device::default(); count];
    for device in &mut devices {
        device.memories.insert(root.clone(), held.clone());
    }
    for _ in 0..40 {
        let at = rng.below(count);
        let with = (at + 1 + rng.below(count - 1)) % count;
        let ids: Vec<String> = devices[at].memories.keys().cloned().collect();
        let id = match rng.below(ids.len() + 2) {
            n if n < ids.len() => ids[n].clone(),
            _ => root.clone(),
        };
        let held = devices[at].memories.get_mut(&id).expect("held");
        match rng.below(20) {
            0..=7 => {
                let text = rng.below(words) as u8;
                if !held.removed && held.words != text {
                    let edit = rng.id();
                    held.history = held.history.edited(&edit).expect("edited");
                    held.words = text;
                    said.insert(edit, text);
                }
            }
            8 => {
                let again = rng.id();
                if rng.below(2) == 0 {
                    held.removed = !held.removed;
                } else {
                    held.outside = !held.outside;
                }
                let is_removed = held.removed;
                held.history = held.history.restated(&again, is_removed).expect("restated");
                said.insert(again, held.words);
            }
            9 if id != root => devices[at].forget(&[id].into()),
            // Some of it, one way.
            10..=12 => {
                let from = devices[at].clone();
                devices[with].forget(&from.forgotten);
                for (id, held) in &from.memories {
                    if rng.below(3) > 0 {
                        devices[with].take(id, held, &mut said);
                    }
                }
            }
            _ => sync(&mut devices, at, with, &mut said),
        }
    }
    // A copy can still be made in the second round.
    for _ in 0..3 {
        for other in 1..count {
            sync(&mut devices, 0, other, &mut said);
        }
    }
    assert!(devices.iter().all(|device| *device == devices[0]));
}

fn set(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

#[test]
fn no_edit_loses_its_words_to_another_that_said_the_same() {
    let from = set("BM_SAME_WORDS_FROM").unwrap_or(0);
    for seed in from..from + set("BM_SAME_WORDS").unwrap_or(200) {
        let told = std::panic::catch_unwind(|| tell(seed));
        assert!(told.is_ok(), "seed {seed}");
    }
}
