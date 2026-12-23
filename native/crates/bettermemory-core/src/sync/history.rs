//! The versions of one memory.
//!
//! A version is an id and the ids of the versions it was made from; it
//! holds none of the memory's text. Three things make one:
//!
//! - **an edit** (the first version too) has at most one parent and an id
//!   drawn at random. The id carries no clock, so a device whose clock is
//!   wrong neither wins nor loses by it. An edit that leaves the text as it
//!   was, a removal or a restore, *restates* its parent: it is a version,
//!   and no text of its own that could be lost;
//! - **a merge** has two, the heads two devices held, and is the version
//!   both go on from. Its first parent is the one whose text it carries.
//!   Its id is derived from them ([`merge_id`]), so two devices that settle
//!   the same pair apart from each other make the same version. Where both
//!   said the same it is derived another way ([`agree_id`]): then no text
//!   was lost, and every device that hears of it later can tell;
//! - **a split** starts the history of a second version kept beside the
//!   first as a memory of its own. That memory's id is the id of the edit
//!   that made the text, its first version's id is derived from that and
//!   from the version it keeps ([`split_id`]), and that version names every
//!   memory the text came from, so forgetting one of them takes it too.
//!
//! A history always has one head, the version the memory stands at:
//! [`crate::sync::merge`] settles two before anything else is done. What
//! another device sends is checked as it is added ([`Fault`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use sha2::{Digest, Sha256};

use crate::machine::CROCKFORD;
use crate::records::is_valid_ulid;
use crate::unicode;

/// More memories than a chain of conflicts ever splits one text through.
const MOST_SPLIT: usize = 256;

/// Of how many edits that lost with the same words it is asked whether
/// somebody went on from them. As many devices typed those words.
const MOST_SAID: usize = 16;

/// Why a version or a history is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// An id that is no record's.
    NotAnId(String),
    /// Two versions under one id with different parents.
    TwoUnderOneId(String),
    /// A version names a parent the history does not hold.
    UnknownParent(String),
    /// More than two parents, or a merge or a split whose id is not the one
    /// derived for it.
    Misshapen(String),
    /// The versions descend from each other in a circle.
    Circular,
    /// No head, or more than one.
    Heads(usize),
    /// Two devices hold one version with different texts.
    TwoTexts(String),
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::NotAnId(id) => write!(f, "not an id: {id:?}"),
            Fault::TwoUnderOneId(id) => write!(f, "two versions under the id {id}"),
            Fault::UnknownParent(id) => write!(f, "a version names a parent not sent: {id}"),
            Fault::Misshapen(id) => write!(f, "version {id} is not one a device makes"),
            Fault::Circular => write!(f, "the versions descend from each other"),
            Fault::Heads(n) => write!(f, "a history has one head, not {n}"),
            Fault::TwoTexts(id) => write!(f, "version {id} has two texts"),
        }
    }
}

impl std::error::Error for Fault {}

/// One version (the module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub id: String,
    pub parents: Vec<String>,
    /// A split's first version: the memories the text came from, the
    /// oldest first. Empty for every other version.
    pub split_from: Vec<String>,
    /// Its text is its one parent's, or that less a link to a forgotten
    /// memory. Not said by the row itself, but by the two rows' commitments
    /// or by its id ([`super::rows::Rows::of`]).
    pub restates: bool,
}

/// An id as records have them, from 16 bytes.
fn id_of(bytes: [u8; 16]) -> String {
    let n = u128::from_be_bytes(bytes);
    (0..26)
        .rev()
        .map(|i| char::from(CROCKFORD[(n >> (5 * i)) as usize & 31]))
        .collect()
}

/// The id of an edit, from 16 bytes of the system's randomness.
pub fn edit_id(random: [u8; 16]) -> String {
    id_of(random)
}

/// The first 16 bytes of a SHA-256 over `parts`, each under its length.
fn derived(what: &str, parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in std::iter::once(&what).chain(parts) {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    let digest = hash.finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    id_of(bytes)
}

/// The id of the merge of `kept` and `other`, two versions of `memory_id`,
/// that carries the text of `kept`.
pub fn merge_id(memory_id: &str, kept: &str, other: &str) -> String {
    derived("bettermemory sync merge 1", &[memory_id, kept, other])
}

/// The id of such a merge where the two said the same. The device that says
/// so is believed. One that says it of two texts makes one of them go, as it
/// can with an edit.
pub fn agree_id(memory_id: &str, kept: &str, other: &str) -> String {
    derived("bettermemory sync agree 1", &[memory_id, kept, other])
}

/// The id of the first version of `memory_id`, a memory split off another
/// that stands at `version`. Two devices that split the text off where one
/// had it removed and the other had not make two, which then merge.
pub fn split_id(memory_id: &str, version: &str) -> String {
    derived("bettermemory sync split 1", &[memory_id, version])
}

/// The id of the version of `memory_id` made at `parent` by taking the links
/// to a forgotten memory out of its text, `commitment` being the row's.
/// The device that forgot it did not edit the memory, and this is how every
/// other one sees that ([`super::rows::Rows::unlinked`]).
pub fn unlink_id(memory_id: &str, parent: &str, commitment: &str) -> String {
    derived(
        "bettermemory sync unlink 1",
        &[memory_id, parent, commitment],
    )
}

/// A text that lost ([`History::lost`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lost {
    /// The edit that did, which names the memory that keeps the text.
    pub under: String,
    /// Every edit that said the same words, and that one. Where one of them
    /// is kept or forgotten, the words are.
    pub same: BTreeSet<String>,
}

/// The versions of one memory: a set that only grows, closed under parents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    memory_id: String,
    versions: BTreeMap<String, Version>,
}

impl History {
    /// The history of a memory whose first version is `version_id`.
    pub fn started(memory_id: &str, version_id: &str) -> Result<History, Fault> {
        let first = Version {
            id: version_id.to_owned(),
            parents: Vec::new(),
            split_from: Vec::new(),
            restates: false,
        };
        History::of(memory_id, [first])
    }

    /// The history a split starts: `memory_id` is the edit whose text is
    /// kept, `version` the one that says it, and `split_from` the memories
    /// it came from, the oldest first.
    pub fn split(
        memory_id: &str,
        version: &str,
        split_from: Vec<String>,
    ) -> Result<History, Fault> {
        let first = Version {
            id: split_id(memory_id, version),
            parents: Vec::new(),
            split_from,
            restates: false,
        };
        History::of(memory_id, [first])
    }

    /// A history as a store or another device has it, checked: every
    /// version is one a device makes, every parent is there, none descends
    /// from itself, and there is one head.
    pub fn of(
        memory_id: &str,
        versions: impl IntoIterator<Item = Version>,
    ) -> Result<History, Fault> {
        check_id(memory_id)?;
        let mut history = History {
            memory_id: memory_id.to_owned(),
            versions: BTreeMap::new(),
        };
        for version in versions {
            history.insert(version)?;
        }
        history.check_whole()?;
        match history.heads().len() {
            1 => Ok(history),
            n => Err(Fault::Heads(n)),
        }
    }

    fn insert(&mut self, version: Version) -> Result<(), Fault> {
        check_id(&version.id)?;
        for id in version.parents.iter().chain(&version.split_from) {
            check_id(id)?;
        }
        if version.split_from.len() > MOST_SPLIT {
            return Err(Fault::Misshapen(version.id));
        }
        let as_made = match version.parents.as_slice() {
            [] => !version.split_from.contains(&self.memory_id),
            [_] => version.split_from.is_empty(),
            [kept, other] => {
                let as_made = [merge_id, agree_id].map(|id| id(&self.memory_id, kept, other));
                version.split_from.is_empty() && as_made.contains(&version.id)
            }
            _ => false,
        };
        if !as_made || (version.restates && version.parents.len() != 1) {
            return Err(Fault::Misshapen(version.id));
        }
        match self.versions.get(&version.id) {
            Some(held) if *held != version => Err(Fault::TwoUnderOneId(version.id)),
            Some(_) => Ok(()),
            None => {
                self.versions.insert(version.id.clone(), version);
                Ok(())
            }
        }
    }

    /// Every parent is there, and an order exists in which each version
    /// follows its parents.
    fn check_whole(&self) -> Result<(), Fault> {
        let mut waiting: BTreeMap<&str, usize> = BTreeMap::new();
        let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for version in self.versions.values() {
            waiting.insert(&version.id, version.parents.len());
            for parent in &version.parents {
                if !self.versions.contains_key(parent) {
                    return Err(Fault::UnknownParent(parent.clone()));
                }
                children.entry(parent).or_default().push(&version.id);
            }
        }
        let mut ready: Vec<&str> = waiting
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(id, _)| *id)
            .collect();
        let mut placed = 0;
        while let Some(id) = ready.pop() {
            placed += 1;
            for child in children.get(id).into_iter().flatten() {
                if let Some(n) = waiting.get_mut(child) {
                    *n -= 1;
                    if *n == 0 {
                        ready.push(child);
                    }
                }
            }
        }
        if placed == self.versions.len() {
            Ok(())
        } else {
            Err(Fault::Circular)
        }
    }

    pub fn memory_id(&self) -> &str {
        &self.memory_id
    }

    pub fn versions(&self) -> impl Iterator<Item = &Version> {
        self.versions.values()
    }

    /// The memories this one's text came from, the oldest first: empty but
    /// for a split.
    pub fn split_from(&self) -> &[String] {
        self.versions
            .values()
            .map(|version| version.split_from.as_slice())
            .find(|from| !from.is_empty())
            .unwrap_or_default()
    }

    fn heads(&self) -> Vec<&str> {
        let parents: BTreeSet<&str> = self
            .versions
            .values()
            .flat_map(|v| v.parents.iter().map(String::as_str))
            .collect();
        self.versions
            .keys()
            .map(String::as_str)
            .filter(|id| !parents.contains(id))
            .collect()
    }

    /// The version the memory stands at.
    pub fn head(&self) -> &str {
        // One, by every constructor.
        self.heads().first().copied().unwrap_or_default()
    }

    /// The version that says what `version` stands at: a merge says what
    /// its first parent does, and every other version is its own.
    pub fn said_by<'a>(&'a self, version: &'a str) -> &'a str {
        let mut at = version;
        while let Some([kept, _]) = self.versions.get(at).map(|v| v.parents.as_slice()) {
            at = kept;
        }
        at
    }

    /// The version whose text `version` says again: what a merge kept, or
    /// what a removal, a restore or a link less was made of.
    fn says_again(&self, version: &str) -> Option<&str> {
        let version = self.versions.get(version)?;
        let again = version.restates || version.parents.len() == 2;
        version
            .parents
            .first()
            .filter(|_| again)
            .map(String::as_str)
    }

    /// The edit that made the text `version` stands at.
    pub fn text_of<'a>(&'a self, version: &'a str) -> &'a str {
        let mut at = version;
        while let Some(before) = self.says_again(at) {
            at = before;
        }
        at
    }

    /// [`History::text_of`] every version, in one pass: one at a time, a
    /// long history takes a walk of its length for each.
    pub fn texts(&self) -> BTreeMap<&str, &str> {
        ends(self.versions.keys().map(String::as_str), |id| {
            self.says_again(id)
        })
    }

    /// What names the text `version` stands at: the edit that made it, or
    /// for the text a memory was split off with, the memory, whose id is
    /// that edit's. It is one text however many times it was split off.
    pub fn text_id<'a>(&'a self, version: &'a str) -> &'a str {
        let edit = self.text_of(version);
        match self.versions.get(edit) {
            Some(first) if !first.split_from.is_empty() => &self.memory_id,
            _ => edit,
        }
    }

    /// Was the memory's head made knowing `text` ([`History::text_id`])?
    pub fn knows(&self, text: &str) -> bool {
        self.holds(text) || (text == self.memory_id && !self.split_from().is_empty())
    }

    /// Did the text of the edit `text` lose to one that was made without
    /// knowing it? It did under the id of that edit, or of another that said
    /// the same words, and the device that settled the two kept it beside
    /// this memory as a memory of that id. An edit that somebody went on from
    /// has not lost by that. None where it did not lose.
    pub fn lost(&self, text: &str) -> Option<Lost> {
        let texts = self.texts();
        let (mut agreed, mut settled) = (Vec::new(), Vec::new());
        for version in self.versions.values() {
            let [kept, other] = version.parents.as_slice() else {
                continue;
            };
            let of = |version: &str| texts.get(version).copied().unwrap_or_default();
            if version.id == merge_id(&self.memory_id, kept, other) {
                settled.push((kept.as_str(), of(other)));
            } else {
                agreed.extend([(of(kept), of(other)), (of(other), of(kept))]);
            }
        }
        // All that say the same words, by one merge after another.
        let same = reached(text, agreed);
        let mut lost: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (kept, other) in settled {
            if same.contains(other) {
                lost.entry(other).or_default().push(kept);
            }
        }
        let under = lost.into_iter().take(MOST_SAID).find(|(id, kept)| {
            let made_from = self.versions.values().flat_map(|version| {
                let parents = version.parents.iter().map(String::as_str);
                parents.map(|parent| (parent, version.id.as_str()))
            });
            let after = reached(id, made_from);
            kept.iter().any(|kept| !after.contains(kept))
        });
        under.map(|(under, _)| Lost {
            under: under.to_owned(),
            same: same.into_iter().map(str::to_owned).collect(),
        })
    }

    /// Is `version` in the history? With one head, the head was made
    /// knowing every version that is.
    pub fn holds(&self, version: &str) -> bool {
        self.versions.contains_key(version)
    }

    /// The history with an edit made at its head, under the drawn `id`.
    pub fn edited(&self, id: &str) -> Result<History, Fault> {
        self.next(id, false)
    }

    /// The history with a removal or a restore made at its head.
    pub fn restated(&self, id: &str) -> Result<History, Fault> {
        self.next(id, true)
    }

    fn next(&self, id: &str, restates: bool) -> Result<History, Fault> {
        if self.versions.contains_key(id) {
            return Err(Fault::TwoUnderOneId(id.to_owned()));
        }
        let edit = Version {
            id: id.to_owned(),
            parents: vec![self.head().to_owned()],
            split_from: Vec::new(),
            restates,
        };
        self.with([edit])
    }

    /// The history with `more` in it, checked as [`History::of`] checks.
    pub(super) fn with(&self, more: impl IntoIterator<Item = Version>) -> Result<History, Fault> {
        History::of(&self.memory_id, self.versions.values().cloned().chain(more))
    }
}

/// All that a way of `steps` leads to from `start`, and itself.
fn reached<'a>(
    start: &'a str,
    steps: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> BTreeSet<&'a str> {
    let mut from: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (a, b) in steps {
        from.entry(a).or_default().push(b);
    }
    let mut found = BTreeSet::from([start]);
    let mut next = vec![start];
    while let Some(at) = next.pop() {
        for to in from.get(at).into_iter().flatten() {
            if found.insert(to) {
                next.push(to);
            }
        }
    }
    found
}

/// Where following `next` from each of `ids` ends, each step taken once. In
/// a circle it ends somewhere.
pub(super) fn ends<'a>(
    ids: impl Iterator<Item = &'a str>,
    next: impl Fn(&str) -> Option<&'a str>,
) -> BTreeMap<&'a str, &'a str> {
    let mut ends: BTreeMap<&str, &str> = BTreeMap::new();
    for id in ids {
        let (mut at, mut path) = (id, BTreeSet::new());
        let end = loop {
            if let Some(end) = ends.get(at) {
                break *end;
            }
            if !path.insert(at) {
                break at;
            }
            match next(at) {
                Some(before) => at = before,
                None => break at,
            }
        };
        ends.extend(path.into_iter().map(|one| (one, end)));
    }
    ends
}

fn check_id(id: &str) -> Result<(), Fault> {
    if is_valid_ulid(&unicode::cps(id)) {
        Ok(())
    } else {
        Err(Fault::NotAnId(id.to_owned()))
    }
}
