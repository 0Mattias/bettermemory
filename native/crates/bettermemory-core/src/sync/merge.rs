//! What two devices that hold different versions of a memory both end up
//! with.
//!
//! [`merge`] answers for one memory, from each side's history and what its
//! head's text is known by:
//!
//! - one side already knew the other's version: the newer one stands;
//! - neither did: a merge version is made, whose text is one side's, and
//!   both go on from it. An edit beats an undoable removal; otherwise a
//!   hash of the versions' ids decides, never a clock. The other side's
//!   text is kept beside it as a memory of its own ([`Split`]), unless it is
//!   the same text or the winner was made knowing it. A removal is no text:
//!   an edit made knowing what was removed leaves nothing to keep.
//!
//! The answer is the same whichever device asks, so the two hold the same
//! history and text afterwards. Recording the outcome as a version is what
//! makes that last: a third device that settled the same versions another
//! way meets a version, and not two devices each sure the other is behind.
//!
//! A forget is no version. It wins over every one of them, for good, and
//! takes what was split off the memory too, and the text of a copy that was
//! split off wherever a device still stands at it ([`taken`]).

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};

use super::history::{merge_id, Fault, History, Version};

/// One device's side: its history, and its head's text by a hash of all of
/// the memory that travels but its state. The hash stays on the two
/// devices: whoever has one could test a guess at the text.
#[derive(Clone, Copy, Debug)]
pub struct Side<'a> {
    pub history: &'a History,
    pub text: [u8; 32],
    /// Removed, and could be restored.
    pub removed: bool,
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
}

/// What both devices hold afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged {
    pub history: History,
    pub text: Whose,
    pub split: Option<Split>,
}

/// Settle `ours` against `theirs`, two histories of one memory. A side's
/// unsent edits are versions before this is asked.
pub fn merge(ours: &Side<'_>, theirs: &Side<'_>) -> Result<Merged, Fault> {
    if ours.history.memory_id() != theirs.history.memory_id() {
        return Err(Fault::Misshapen(theirs.history.head().to_owned()));
    }
    let (us, them) = (ours.history.head(), theirs.history.head());
    let stands = |history: &History, text| Merged {
        history: history.clone(),
        text,
        split: None,
    };
    if us == them && (ours.text, ours.removed) != (theirs.text, theirs.removed) {
        return Err(Fault::TwoTexts(us.to_owned()));
    }
    if ours.history.holds(them) {
        let history = ours.history.with(theirs.history.versions().cloned())?;
        return Ok(stands(&history, Whose::Ours));
    }
    if theirs.history.holds(us) {
        let history = theirs.history.with(ours.history.versions().cloned())?;
        return Ok(stands(&history, Whose::Theirs));
    }

    let our_text = ours.history.text_of(us);
    let their_text = theirs.history.text_of(them);
    // Each side may have been made knowing the other's text: then it was
    // edited since, or already kept beside this memory.
    let they_knew = theirs.history.holds(our_text);
    let we_knew = ours.history.holds(their_text);
    let same = ours.text == theirs.text;
    let we_win = if they_knew != we_knew {
        we_knew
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
    let settled = Version {
        id: merge_id(memory_id, kept, other),
        parents: vec![kept.to_owned(), other.to_owned()],
        split_from: Vec::new(),
        restates: false,
    };
    let more = theirs.history.versions().cloned().chain([settled]);
    let history = ours.history.with(more)?;
    let split = if same || they_knew || we_knew {
        None
    } else {
        let (lost, said, text) = if we_win {
            (their_text, theirs.history.said_by(them), Whose::Theirs)
        } else {
            (our_text, ours.history.said_by(us), Whose::Ours)
        };
        let mut from = history.split_from().to_vec();
        from.push(memory_id.to_owned());
        Some(Split {
            history: History::split(lost, said, from)?,
            text,
        })
    };
    Ok(Merged {
        history,
        text,
        split,
    })
}

/// An order of versions that no clock and no device decides.
fn rank(version: &str) -> [u8; 32] {
    Sha256::digest(version.as_bytes()).into()
}

/// What a set of forgotten memories takes of one a device holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    Nothing,
    /// The memory, for good: it is forgotten, or a memory its text was
    /// split off is. Its own id is forgotten with it.
    Memory,
    /// The text it stands at, and not the memory: another device settled a
    /// conflict, kept this text beside the memory, and that copy was
    /// forgotten. This device lets the memory go without a word of it, and
    /// takes the text the others settled on.
    Text,
}

/// The versions of `history` whose text was made from a `forgotten` one,
/// without those that are forgotten themselves. Where one of them is kept as
/// a memory of its own, it goes too, as an edit goes with what it was made
/// from.
pub fn taken_versions<'a>(history: &'a History, forgotten: &BTreeSet<String>) -> BTreeSet<&'a str> {
    history
        .versions()
        .map(|version| version.id.as_str())
        .filter(|id| {
            !forgotten.contains(*id) && history.texts_of(id).any(|v| forgotten.contains(v))
        })
        .collect()
}

/// What `forgotten` takes of the memory of `history`. An edit of a text
/// goes with the text, as an edit of a memory goes with the memory.
pub fn taken(history: &History, forgotten: &BTreeSet<String>) -> Taken {
    if forgotten.contains(history.memory_id())
        || history.split_from().iter().any(|id| forgotten.contains(id))
    {
        Taken::Memory
    } else if history.texts().any(|version| forgotten.contains(version)) {
        Taken::Text
    } else {
        Taken::Nothing
    }
}
