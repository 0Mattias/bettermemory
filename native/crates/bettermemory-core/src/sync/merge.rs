//! What two devices that hold different versions of a memory both end up
//! with.
//!
//! [`merge`] answers for one memory, from each side's history and what its
//! head's text is known by:
//!
//! - one side already knew the other's version: the newer one stands. The
//!   older text is kept beside it where it lost to another on some device
//!   ([`History::lost`]): that device keeps it so too, but this one may not
//!   have heard of that, or not be able to take it;
//! - neither did: a merge version is made, whose text is one side's, and
//!   both go on from it. The side that knew the other's text wins. Of one
//!   text, removed on one side, the removal stands, since nothing else was
//!   done to it, and labelled on one side as outside input, the label. Of two
//!   texts, one that was forgotten loses ([`merge`]'s `forgotten`), then one
//!   that is removed; otherwise a hash of the versions' ids decides, never a
//!   clock. The other side's text is kept beside it as a memory of its own
//!   ([`Split`]), unless it is the same text, the winner was made by going
//!   on from it, or that memory is forgotten. A removal is no text: an edit made knowing what was removed
//!   leaves nothing to keep.
//!
//! The answer is the same whichever device asks, so the two hold the same
//! history and text afterwards. Recording the outcome as a version is what
//! makes that last: a third device that settled the same versions another
//! way meets a version, and not two devices each sure the other is behind.
//!
//! A forget is no version. It wins over every one of them, for good, and
//! takes what was split off the memory too ([`is_taken`]).

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};

use super::history::{agree_id, merge_id, Fault, History, Version};

/// One device's side: its history, and its head's text by a hash of all of
/// the memory that travels but its state. The hash stays on the two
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

/// The text that did not win, as a memory of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Split {
    pub history: History,
    pub text: Whose,
    /// The text lost before, on another device, and nothing is lost now.
    /// Then these are the ids of the copies it can be kept in already, or
    /// can have been forgotten in. Empty where it is lost now.
    pub before: BTreeSet<String>,
}

/// What both devices hold afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged {
    pub history: History,
    pub text: Whose,
    pub split: Option<Split>,
}

/// Settle `ours` against `theirs`, two histories of one memory. A side's
/// unsent edits are versions before this is asked. `forgotten` are the
/// memories both have forgotten: a text that was split off under one of
/// those ids is no text to keep. Of a text that lost before, the caller asks
/// that itself ([`Split::before`]).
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
    if ours.history.holds(them) {
        let history = ours.history.with(theirs.history.versions().cloned())?;
        let split = lost_before(&history, ours, theirs, Whose::Theirs)?;
        return Ok(Merged {
            history,
            text: Whose::Ours,
            split,
        });
    }
    if theirs.history.holds(us) {
        let history = theirs.history.with(ours.history.versions().cloned())?;
        let split = lost_before(&history, theirs, ours, Whose::Ours)?;
        return Ok(Merged {
            history,
            text: Whose::Theirs,
            split,
        });
    }

    let our_text = ours.history.text_id(us);
    let their_text = theirs.history.text_id(them);
    // Each side may have been made knowing the other's text: then it was
    // edited since, or already kept beside this memory.
    let they_knew = theirs.history.knows(our_text);
    let we_knew = ours.history.knows(their_text);
    let same = ours.text == theirs.text || our_text == their_text;
    let (we_forgot, they_forgot) = (forgotten.contains(our_text), forgotten.contains(their_text));
    let we_win = if they_knew != we_knew {
        we_knew
    } else if same && ours.removed != theirs.removed {
        ours.removed
    } else if same && ours.outside != theirs.outside {
        ours.outside
    } else if we_forgot != they_forgot {
        // Of one text said twice, the id that was forgotten stands: by it
        // the text is erased once the memory moves on.
        we_forgot == same
    } else if ours.removed != theirs.removed {
        theirs.removed
    } else {
        rank(us) > rank(them)
    };
    let (text, kept, other) = if we_win {
        (Whose::Ours, us, them)
    } else {
        (Whose::Theirs, them, us)
    };
    let memory_id = ours.history.memory_id();
    let made = if same { agree_id } else { merge_id };
    let settled = Version {
        id: made(memory_id, kept, other),
        parents: vec![kept.to_owned(), other.to_owned()],
        split_from: Vec::new(),
        restates: false,
    };
    let more = theirs.history.versions().cloned().chain([settled]);
    let history = ours.history.with(more)?;
    let (winner, loser, whose) = if we_win {
        (ours, theirs, Whose::Theirs)
    } else {
        (theirs, ours, Whose::Ours)
    };
    let split = if they_knew || we_knew {
        lost_before(&history, winner, loser, whose)?
    } else if same || forgotten.contains(loser.history.text_id(other)) {
        None
    } else {
        Some(kept_beside(
            &history,
            loser,
            loser.history.text_id(other),
            whose,
        )?)
    };
    Ok(Merged {
        history,
        text,
        split,
    })
}

/// The text `loser` stands at, as the memory `under` that keeps it.
/// `settled` is the history of both.
fn kept_beside(
    settled: &History,
    loser: &Side<'_>,
    under: &str,
    text: Whose,
) -> Result<Split, Fault> {
    let mut from = settled.split_from().to_vec();
    from.push(settled.memory_id().to_owned());
    let said = loser.history.said_by(loser.history.head());
    Ok(Split {
        history: History::split(under, said, from)?,
        text,
        before: BTreeSet::new(),
    })
}

/// The same, where `winner` knew the text and it was not gone on from, but
/// lost to another.
fn lost_before(
    settled: &History,
    winner: &Side<'_>,
    loser: &Side<'_>,
    whose: Whose,
) -> Result<Option<Split>, Fault> {
    let text = loser.history.text_id(loser.history.head());
    if winner.text == loser.text {
        return Ok(None);
    }
    let Some(lost) = winner.history.lost(text) else {
        return Ok(None);
    };
    let split = kept_beside(settled, loser, &lost.under, whose)?;
    Ok(Some(Split {
        before: lost.same,
        ..split
    }))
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
    let from = history.split_from().iter().map(String::as_str);
    from.chain([history.memory_id()])
        .any(|id| forgotten.contains(id))
}
