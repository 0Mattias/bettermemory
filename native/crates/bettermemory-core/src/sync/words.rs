//! The words a memory stands at, and which of its versions said them.
//!
//! An *edit* is a version that gave the memory a new text. Two devices can
//! type the same words in two edits, and a merge that finds that out says so
//! ([`super::history::agree_id`]). From there on the two are one text. What
//! follows from that is asked here, of the history of one device or of two:
//!
//! - which edits lost their words to a text that was made without them, and
//!   the ids of the memories that keep them ([`Words::lost`]). Each edit is
//!   asked by itself. Another edit that said the same is no reason to let
//!   one go: its copy may say something else by now, or say so on another
//!   device;
//! - how often the words were removed or restored ([`Words::changes`]), and
//!   whether two versions stand at the same ones ([`Words::are_same`]);
//! - whether the words were forgotten ([`Words::are_forgotten`]). There the
//!   other edits do count, but not one that this text was made after: words
//!   that somebody writes again are new.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::history::{ends, merge_id, History, Version};

/// How many edits that said the same words, and how many merges they lost in,
/// are looked at closely. An owner has fewer devices than that. A merge past
/// it is taken to be a conflict that no copy was made of, and a copy too many
/// is the worst of that.
const MOST_SAID: usize = 64;

/// How many versions it is asked of who said their words, to name copies.
/// Past it a merge names itself, which again is a copy too many at worst.
const MOST_NAMED: usize = 128;

/// An edit whose words lost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lost {
    /// The memory to keep them as.
    pub id: String,
    /// The memories that kept these words when they were made, and that one.
    /// Where one of them is held, whatever it says now, or was forgotten,
    /// the words are not to be kept again.
    pub kept_in: BTreeSet<String>,
    /// They lost before, on some other device.
    pub before: bool,
}

/// A merge, by the versions it was made of: the one whose text it kept, and
/// the one whose text lost.
struct Loss<'a> {
    merge: &'a str,
    kept: &'a str,
    other: &'a str,
}

/// What was found out while copies were named.
#[derive(Default)]
struct Known<'a> {
    names: BTreeMap<&'a str, &'a str>,
    /// The edits that each version stands at the words of
    /// ([`Words::last_said`]), of [`MOST_NAMED`] versions.
    said: BTreeMap<&'a str, Rc<BTreeSet<&'a str>>>,
}

impl<'a> Known<'a> {
    fn said(&mut self, words: &Words<'a>, version: &'a str) -> Option<Rc<BTreeSet<&'a str>>> {
        if self.said.len() >= MOST_NAMED && !self.said.contains_key(version) {
            return None;
        }
        let said = || Rc::new(words.last_said(version));
        Some(self.said.entry(version).or_insert_with(said).clone())
    }
}

/// The versions of one memory, from one history of it or from two.
pub struct Words<'a> {
    memory_id: &'a str,
    versions: BTreeMap<&'a str, &'a Version>,
    children: BTreeMap<&'a str, Vec<&'a Version>>,
    /// The edit that made the text of each version.
    texts: BTreeMap<&'a str, &'a str>,
}

impl<'a> Words<'a> {
    pub fn of(histories: &[&'a History]) -> Words<'a> {
        let versions: BTreeMap<&str, &Version> = histories
            .iter()
            .flat_map(|history| history.versions())
            .map(|version| (version.id.as_str(), version))
            .collect();
        let mut children: BTreeMap<&str, Vec<&Version>> = BTreeMap::new();
        for version in versions.values() {
            for parent in &version.parents {
                children.entry(parent).or_default().push(version);
            }
        }
        let texts = ends(versions.keys().copied(), |id| {
            let version = versions.get(id)?;
            let again = version.restates || version.parents.len() == 2;
            let before = version.parents.first().filter(|_| again);
            before.map(String::as_str)
        });
        Words {
            memory_id: histories.first().map_or("", |one| one.memory_id()),
            versions,
            children,
            texts,
        }
    }

    /// Does the merge `version` say that both sides said the same?
    fn agrees(&self, version: &Version) -> bool {
        match version.parents.as_slice() {
            [kept, other] => version.id != merge_id(self.memory_id, kept, other),
            _ => false,
        }
    }

    /// The versions whose words `version` says.
    fn again(&self, version: &'a Version) -> &'a [String] {
        match version.parents.len() {
            1 if version.restates => &version.parents,
            2 if self.agrees(version) => &version.parents,
            2 => &version.parents[..1],
            _ => &[],
        }
    }

    /// `start` and all that `step` leads to from there.
    fn walk<'b, I: IntoIterator<Item = &'a str>>(
        &'b self,
        start: impl IntoIterator<Item = &'a str>,
        step: impl Fn(&'a str, &'b Self) -> I,
    ) -> BTreeSet<&'a str> {
        let mut found: BTreeSet<&str> = start.into_iter().collect();
        let mut next: Vec<&str> = found.iter().copied().collect();
        while let Some(at) = next.pop() {
            for to in step(at, self) {
                if found.insert(to) {
                    next.push(to);
                }
            }
        }
        found
    }

    /// The edits whose words `version` stands at.
    fn said(&self, version: &'a str) -> BTreeSet<&'a str> {
        let all = self.walk([version], |at, words| {
            let version = words.versions.get(at);
            let again = version.map_or(&[][..], |version| words.again(version));
            again.iter().map(String::as_str).collect::<Vec<_>>()
        });
        all.into_iter()
            .filter(|at| self.texts.get(at) == Some(at))
            .collect()
    }

    /// The versions that `edits` were made after.
    fn before(&self, edits: &BTreeSet<&'a str>) -> BTreeSet<&'a str> {
        let parents = |at: &str| {
            let version = self.versions.get(at);
            let parents = version.into_iter().flat_map(|version| &version.parents);
            parents.map(String::as_str).collect::<Vec<&'a str>>()
        };
        let start: Vec<&str> = edits.iter().flat_map(|edit| parents(edit)).collect();
        self.walk(start, |at, _| parents(at))
    }

    /// Do two versions stand at words that one edit said?
    pub fn are_same(&self, one: &'a str, other: &'a str) -> bool {
        !self.said(one).is_disjoint(&self.said(other))
    }

    /// How often the words `version` stands at were removed or restored, by
    /// the version that knows of most of it.
    pub fn changes(&self, version: &'a str) -> u32 {
        let passed_on = self.passed_on(self.said(version));
        let changes = passed_on
            .iter()
            .filter_map(|id| self.versions.get(id))
            .map(|version| version.changes);
        changes.max().unwrap_or(0)
    }

    /// Those of [`Words::said`] that can lose. Not one that another of them
    /// was made after, which said the words again. Nor the first text of a
    /// copy: whoever has the copy knew that, however many first versions
    /// there are.
    fn last_said(&self, version: &'a str) -> BTreeSet<&'a str> {
        let mut said = self.said(version);
        if said.len() > 1 {
            let before = self.before(&said);
            said.retain(|edit| !before.contains(edit));
        }
        said.retain(|edit| self.is_edit(edit));
        said
    }

    fn is_edit(&self, id: &str) -> bool {
        self.versions
            .get(id)
            .is_some_and(|version| version.split_from.is_empty())
    }

    /// The versions made knowing `version`, and that.
    fn after(&self, version: &'a str) -> BTreeSet<&'a str> {
        self.walk([version], |at, words| {
            let children = words.children.get(at).into_iter().flatten();
            children
                .map(|child| child.id.as_str())
                .collect::<Vec<&'a str>>()
        })
    }

    /// The versions that stand at the words of `edits`, on every way they
    /// were passed on.
    fn passed_on(&self, edits: impl IntoIterator<Item = &'a str>) -> BTreeSet<&'a str> {
        self.walk(edits, |at, words| {
            let children = words.children.get(at).into_iter().flatten();
            children
                .filter(|child| words.again(child).iter().any(|parent| parent == at))
                .map(|child| child.id.as_str())
                .collect::<Vec<&'a str>>()
        })
    }

    /// Did the text that lost do so to one made from it, by one edit after
    /// another? Then somebody replaced it.
    fn is_replaced(&self, loss: &Loss<'a>) -> bool {
        let line = self.walk([loss.kept], |at, words| {
            let from =
                words
                    .versions
                    .get(at)
                    .map_or(&[][..], |version| match version.parents.len() {
                        1 => &version.parents,
                        _ => words.again(version),
                    });
            from.iter().map(String::as_str).collect::<Vec<_>>()
        });
        self.last_said(loss.other)
            .iter()
            .any(|edit| line.contains(edit))
    }

    /// The merges that kept one of two texts.
    fn settled(&self) -> impl Iterator<Item = Loss<'a>> + '_ {
        self.versions.values().filter_map(|version| {
            let [kept, other] = version.parents.as_slice() else {
                return None;
            };
            let merge = version.id.as_str();
            (!self.agrees(version)).then_some(Loss { merge, kept, other })
        })
    }

    /// The losses of what was `passed_on`, each with the name of the copy
    /// made of it. Not those by which somebody replaced it.
    fn losses(&self, passed_on: &BTreeSet<&str>) -> Vec<(Loss<'a>, &'a str)> {
        let mut known = Known::default();
        self.settled()
            .filter(|loss| passed_on.contains(loss.other))
            .enumerate()
            .filter(|(at, loss)| *at >= MOST_SAID || !self.is_replaced(loss))
            .map(|(_, loss)| {
                let name = self.name(loss.other, &mut known);
                (loss, name)
            })
            .collect()
    }

    /// The id of the copy that keeps the words `version` stands at. For the
    /// words of one edit it is that edit. For those of more it is the first
    /// merge that found all of them the same: a copy of one of them alone is
    /// another memory, and may say something else by now. Both are versions
    /// of this memory, so a forget of the copy finds it.
    fn name(&self, version: &'a str, known: &mut Known<'a>) -> &'a str {
        let mut on_the_way = Vec::new();
        let mut at = version;
        let name = loop {
            if let Some(name) = known.names.get(at) {
                break *name;
            }
            on_the_way.push(at);
            let again = self
                .versions
                .get(at)
                .map_or(&[][..], |made| self.again(made));
            let from = match again {
                [] => break at,
                [from] => Some(from),
                _ => {
                    let all = known.said(self, at);
                    match all.as_deref() {
                        None => break at,
                        Some(all) if all.len() == 1 => break all.first().unwrap_or(&at),
                        Some(all) => again
                            .iter()
                            .find(|one| known.said(self, one).as_deref() == Some(all)),
                    }
                }
            };
            match from {
                Some(from) => at = from,
                None => break at,
            }
        };
        // Each on the way has the same name: a history can have thousands of
        // losses, each with as long a way.
        known
            .names
            .extend(on_the_way.into_iter().map(|at| (at, name)));
        name
    }

    /// The edits whose words `version` stands at and that lost to a text
    /// made without them, here by the merge `made` or before. The device
    /// that settled it kept the words as a memory of the id that names them
    /// there.
    ///
    /// An edit that somebody went on from has not lost by that. Where two
    /// were found to be the same words, going on from one is going on from
    /// both.
    pub fn lost(&self, version: &'a str, made: Option<&str>) -> Vec<Lost> {
        let said = self.last_said(version);
        let losses = self.losses(&self.passed_on(said.iter().copied()));
        if losses.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for edit in said.iter().take(MOST_SAID) {
            out.extend(self.lost_edit(edit, &losses, made));
        }
        // Of the rest it is only asked which copies were made of them.
        let mut rest: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        if said.len() > MOST_SAID {
            for (loss, name) in losses.iter().take(MOST_NAMED) {
                let of = self.last_said(loss.other);
                for edit in said.iter().skip(MOST_SAID).filter(|one| of.contains(*one)) {
                    rest.entry(edit).or_default().insert(name);
                }
            }
        }
        out.extend(rest.into_iter().map(|(edit, names)| Lost {
            id: names.first().unwrap_or(&edit).to_string(),
            kept_in: names.into_iter().chain([edit]).map(str::to_owned).collect(),
            before: false,
        }));
        out
    }

    fn lost_edit(
        &self,
        edit: &'a str,
        losses: &[(Loss<'a>, &'a str)],
        made: Option<&str>,
    ) -> Option<Lost> {
        let (passed_on, after) = (self.passed_on([edit]), self.after(edit));
        // The name of each copy that was made of it, by whether only `made`
        // makes that one.
        let mut names: BTreeMap<&str, bool> = BTreeMap::new();
        for (loss, name) in losses {
            if passed_on.contains(loss.other) && !after.contains(loss.kept) {
                *names.entry(name).or_insert(true) &= made == Some(loss.merge);
            }
        }
        // An earlier one first: others have that.
        let (id, _) = names.iter().min_by_key(|(name, only)| (**only, **name))?;
        let mut kept_in = BTreeSet::from([edit.to_owned()]);
        kept_in.extend(names.keys().map(|name| (*name).to_owned()));
        Some(Lost {
            id: (*id).to_owned(),
            kept_in,
            before: names.values().any(|only| !only),
        })
    }

    /// Every version that says the words `versions` do, by the merges that
    /// say so, and those. The versions `but`, and what only they join, are
    /// left out.
    fn alike(
        &self,
        versions: impl IntoIterator<Item = &'a str>,
        but: &BTreeSet<&'a str>,
    ) -> BTreeSet<&'a str> {
        self.walk(versions, |at, words| {
            let version = words.versions.get(at);
            let from = version.map_or(&[][..], |version| words.again(version));
            let children = words.children.get(at).into_iter().flatten();
            let to = children.filter(|child| words.again(child).iter().any(|from| from == at));
            let both = from.iter().chain(to.map(|child| &child.id));
            both.map(String::as_str)
                .filter(|version| !but.contains(version))
                .collect::<Vec<&'a str>>()
        })
    }

    /// Every version that says the words of one of `versions`. The words
    /// were forgotten where a memory was that has the id of one of them.
    pub fn all_alike(&self, versions: impl IntoIterator<Item = &'a str>) -> BTreeSet<&'a str> {
        self.alike(versions, &BTreeSet::new())
    }

    /// How often the words of the edit `text` were removed or restored, by
    /// whichever version that says them knows of most of it.
    pub fn changes_alike(&self, text: &'a str) -> u32 {
        let alike = self.all_alike([text]);
        let versions = alike.iter().filter_map(|id| self.versions.get(id));
        versions.map(|version| version.changes).max().unwrap_or(0)
    }

    /// Were the words `version` stands at `forgotten`? They were where a copy
    /// was of an edit that said them, or of several, unless they were written again after that
    /// one.
    pub fn are_forgotten(&self, version: &'a str, forgotten: &BTreeSet<String>) -> bool {
        let said = self.said(version);
        let before = self.before(&said);
        let last = said.into_iter().filter(|edit| !before.contains(edit));
        let alike = self.alike(last, &before);
        alike.into_iter().any(|version| forgotten.contains(version))
    }
}
