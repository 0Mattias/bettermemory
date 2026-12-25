//! What two devices that hold different versions of a memory both end up
//! with.
//!
//! [`merge`] answers for one memory, from each side's history and what its
//! head's text is known by:
//!
//! - one side already knew the other's version: the newer one stands. The
//!   older text is kept beside it where it lost to another on some device
//!   ([`Words::lost`]): that device keeps it so too, but this one may not
//!   have heard of that, or not be able to take it;
//! - neither did: a merge version is made, whose text is one side's, and
//!   both go on from it. The side that knew the other's text wins. Of one
//!   text the side wins on which it was removed or restored more often, all
//!   in all ([`Words::changes`]): a removal or a restore comes after all that
//!   its device had heard of. Labelled on one side as outside input, it is
//!   labelled. Of two texts, one that was forgotten loses ([`merge`]'s
//!   `forgotten`), then one that is removed, on whatever device; otherwise a
//!   hash of the versions' ids decides, never a clock. The other side's text
//!   is kept beside it as a memory of its own ([`Split`]), unless it is the
//!   same text, the winner was made by going on from it, or that memory is
//!   forgotten. A removal is no text: an edit made knowing what was removed
//!   leaves nothing to keep.
//!
//! The answer is the same whichever device asks, so the two hold the same
//! history and text afterwards. Recording the outcome as a version is what
//! makes that last: a third device that settled the same versions another
//! way meets a version, and not two devices each sure the other is behind.
//!
//! How a memory is filed, by its scopes and links, is no text either: see
//! [`super::filing`].
//!
//! A forget is no version. It wins over every one of them, for good, and
//! takes what was split off the memory too ([`is_taken`]).

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};

use super::history::{agree_id, merge_id, Fault, History, Version, MOST_CHANGES, MOST_ORIGINS};
use super::words::{Lost, Words};

/// One device's side: its history, and its head's text by a hash of the
/// words ([`super::rows::apart`]). The hash stays on the two
/// devices: whoever has one could test a guess at the text.
#[derive(Clone, Copy, Debug)]
pub struct Side<'a> {
    pub history: &'a History,
    pub text: [u8; 32],
    /// Removed, and could be restored.
    pub removed: bool,
    /// Under the label of outside input, which its owner has not confirmed.
    pub outside: bool,
}

/// Whose text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whose {
    Ours,
    Theirs,
}

/// The text that did not win, where it lost to one made without it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Split {
    pub text: Whose,
    /// The version that said it, and how often it was removed or restored.
    said: String,
    changes: u32,
    /// Is it otherwise than after the last change that is known of it?
    is_old: bool,
    /// The memories a copy of it came from.
    from: Vec<String>,
    /// The edits that said it, one at least.
    pub lost: Vec<Lost>,
}

impl Split {
    /// The histories of the memories to keep the text as: one for all the
    /// edits that said it, or more where these lost apart. None for an edit
    /// that is kept already, by what `is_kept` answers of an id: a memory
    /// that is held, or was forgotten.
    pub fn copies<E: From<Fault>>(
        &self,
        mut is_kept: impl FnMut(&str) -> Result<bool, E>,
    ) -> Result<Vec<History>, E> {
        let mut copies: Vec<History> = Vec::new();
        for lost in &self.lost {
            let mut kept = false;
            for id in &lost.kept_in {
                kept = kept || copies.iter().any(|copy| copy.memory_id() == id) || is_kept(id)?;
            }
            if !kept {
                copies.push(self.copy(&lost.id)?);
            }
        }
        Ok(copies)
    }

    /// The history of the copy `id` of it. Where one is held that was made
    /// before, on another device, the two are merged: what was done to the
    /// text since then, a removal or a restore, was done to what the copy
    /// keeps, and it has not heard of it.
    pub fn copy(&self, id: &str) -> Result<History, Fault> {
        // Another device can have said that the memory came from there.
        let mut from = self.from.clone();
        from.retain(|origin| origin != id);
        History::split(id, &self.said, self.changes, from)
    }

    /// How often the text was removed or restored, by all that is known. Where
    /// the history of the [`Split::copy`] says one less, whoever makes or
    /// settles the copy does that last change to it, in a version of its own.
    pub fn last(&self) -> u32 {
        self.changes + u32::from(self.is_old)
    }

    /// The copies that may be held.
    pub fn kept_in(&self) -> BTreeSet<&str> {
        let kept = self.lost.iter().flat_map(|lost| &lost.kept_in);
        kept.map(String::as_str).collect()
    }
}

/// What both devices hold afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged {
    pub history: History,
    pub text: Whose,
    pub split: Option<Split>,
    /// What neither side says of the text that stands, and both together do.
    /// The device that settles them says it in one more version.
    pub restate: Restate,
    /// Neither side knew the other's version, and no copy keeps the one that
    /// lost, so the memory is to be filed as both did it
    /// ([`super::filing`]).
    pub is_filed_apart: bool,
}

/// What a text has to become after a merge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Restate {
    /// It was removed on some device while it lost to another text, which
    /// was removed as well by now.
    pub removed: bool,
    /// The side that was removed or restored last had not heard that it is
    /// outside input.
    pub outside: bool,
}

/// How well a side stands for what is known of its text, which was removed
/// or restored `changes` times. The higher one is to stand.
fn standing(side: &Side<'_>, changes: u32) -> u8 {
    match (side.removed, changes % 2 == 1) {
        (false, false) => 3,
        (true, true) => 2,
        // It was restored since, where it is kept as a copy.
        (true, false) => 1,
        // The removal would be undone.
        (false, true) => 0,
    }
}

/// The ids to look for among the forgotten ones before `ours` and `theirs`
/// are settled: of every version that says the words either stands at.
pub fn asked(ours: &History, theirs: &History) -> BTreeSet<String> {
    let words = Words::of(&[ours, theirs]);
    let alike = words.all_alike([ours.head(), theirs.head()]);
    let texts = [ours, theirs].map(|one| one.text_id(one.head()));
    alike.into_iter().chain(texts).map(str::to_owned).collect()
}

/// Settle `ours` against `theirs`, two histories of one memory. A side's
/// unsent edits are versions before this is asked. `forgotten` are the
/// memories both have forgotten, or those of them that are [`asked`] for: a
/// text that was split off under one of those ids is no text to keep.
pub fn merge(
    ours: &Side<'_>,
    theirs: &Side<'_>,
    forgotten: &BTreeSet<String>,
) -> Result<Merged, Fault> {
    if ours.history.memory_id() != theirs.history.memory_id() {
        return Err(Fault::Misshapen(theirs.history.head().to_owned()));
    }
    let (us, them) = (ours.history.head(), theirs.history.head());
    if us == them && (ours.text, ours.removed) != (theirs.text, theirs.removed) {
        return Err(Fault::TwoTexts(us.to_owned()));
    }
    let our_text = ours.history.text_id(us);
    let their_text = theirs.history.text_id(them);
    let words = Words::of(&[ours.history, theirs.history]);
    let kept_beside = |history: &History, text: Whose, made: Option<&str>| {
        let loser = match text {
            Whose::Ours => ours,
            Whose::Theirs => theirs,
        };
        let head = loser.history.head();
        if words.are_forgotten(head, forgotten) {
            return None;
        }
        let of = Words::of(&[history]);
        let lost = of.lost(head, made);
        let mut from = history.split_from().to_vec();
        from.push(history.memory_id().to_owned());
        // The nearest of them. Devices that knew other parts of a long line
        // of conflicts name others, and all of those have to fit.
        from.drain(..from.len().saturating_sub(MOST_ORIGINS / 2));
        let said = loser.history.said_by(head);
        // The device that said it can have heard of less than is known now.
        // Where this side stands otherwise than after the last change that is
        // known, the copy starts as it stands, and that change is made to it
        // ([`Split::last`]).
        let known = of.changes(head);
        let is_old = (known % 2 == 1) != loser.removed;
        let changes = known.saturating_sub(u32::from(is_old));
        let is_removed = u32::from(loser.removed);
        (!lost.is_empty()).then(|| Split {
            text,
            said: said.to_owned(),
            // A higher one is as good as the most, and must stop no split.
            changes: changes.clamp(is_removed, MOST_CHANGES + is_removed),
            is_old,
            from,
            lost,
        })
    };

    if ours.history.holds(them) {
        let history = ours.history.with(theirs.history.versions().cloned())?;
        let split = kept_beside(&history, Whose::Theirs, None);
        return Ok(Merged {
            history,
            text: Whose::Ours,
            split,
            restate: Restate::default(),
            is_filed_apart: false,
        });
    }
    if theirs.history.holds(us) {
        let history = theirs.history.with(ours.history.versions().cloned())?;
        let split = kept_beside(&history, Whose::Ours, None);
        return Ok(Merged {
            history,
            text: Whose::Theirs,
            split,
            restate: Restate::default(),
            is_filed_apart: false,
        });
    }

    // Each side may have been made knowing the other's text: then it was
    // edited since, or already kept beside this memory. Not where the text
    // it stands at is the same one, under the id of another edit.
    let one_edit = our_text == their_text || words.are_same(us, them);
    let they_knew = !one_edit && theirs.history.knows(our_text);
    let we_knew = !one_edit && ours.history.knows(their_text);
    let same = one_edit || ours.text == theirs.text;
    let (mut our_changes, mut their_changes) = (words.changes(us), words.changes(them));
    if same {
        our_changes = our_changes.max(their_changes);
        their_changes = our_changes;
    }
    let (we_stand, they_stand) = (standing(ours, our_changes), standing(theirs, their_changes));
    // Of one text only that counts which says what was done last.
    let as_known = |side: &Side<'_>| side.removed == (our_changes % 2 == 1);
    let (we_forgot, they_forgot) = if same {
        // Of one text said twice, the id that was forgotten stands: by it
        // the text is erased once the memory moves on.
        (
            !forgotten.contains(our_text),
            !forgotten.contains(their_text),
        )
    } else {
        (
            words.are_forgotten(us, forgotten),
            words.are_forgotten(them, forgotten),
        )
    };
    let we_win = if they_knew != we_knew {
        we_knew
    } else if same && ours.removed != theirs.removed {
        as_known(ours)
    } else if same && ours.outside != theirs.outside {
        ours.outside
    } else if we_forgot != they_forgot {
        they_forgot
    } else if !same && we_stand != they_stand {
        we_stand > they_stand
    } else {
        rank(us) > rank(them)
    };
    let (text, kept, other) = if we_win {
        (Whose::Ours, us, them)
    } else {
        (Whose::Theirs, them, us)
    };
    let (winner, loser, changes) = if we_win {
        (ours, theirs, our_changes)
    } else {
        (theirs, ours, their_changes)
    };
    let restate = Restate {
        removed: !winner.removed && changes % 2 == 1,
        outside: same && loser.outside && !winner.outside,
    };
    let memory_id = ours.history.memory_id();
    let made = if same { agree_id } else { merge_id };
    let settled = Version {
        id: made(memory_id, kept, other),
        parents: vec![kept.to_owned(), other.to_owned()],
        split_from: Vec::new(),
        restates: false,
        changes: 0,
    };
    let made = settled.id.clone();
    let more = theirs.history.versions().cloned().chain([settled]);
    let history = ours.history.with(more)?;
    let split = if same {
        None
    } else {
        let whose = if we_win { Whose::Theirs } else { Whose::Ours };
        kept_beside(&history, whose, Some(&made))
    };
    let loser = if we_win { them } else { us };
    let is_forgotten = !same && words.are_forgotten(loser, forgotten);
    Ok(Merged {
        is_filed_apart: split.is_none() && !is_forgotten,
        history,
        text,
        split,
        restate,
    })
}

/// An order of versions that no clock and no device decides.
fn rank(version: &str) -> [u8; 32] {
    Sha256::digest(version.as_bytes()).into()
}

/// Does a memory go with the `forgotten` ones? It does when it is one, and
/// when its text was split off one: forgetting a memory takes its copies.
/// No text is a reason. A memory that stands at the text of a forgotten copy
/// was not forgotten.
pub fn is_taken(history: &History, forgotten: &BTreeSet<String>) -> bool {
    let from = history.origins();
    from.chain([history.memory_id()])
        .any(|id| forgotten.contains(id))
}
