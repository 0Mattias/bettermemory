//! What a plausible wrong merge gets wrong, each held by a test of its own
//! beside the random histories of `sync_histories.rs`: an edit lost, a
//! second version kept where nothing would be lost without it, two devices
//! that answer differently, a forget that leaves another version of the
//! text, and versions from another device taken unchecked.

use std::collections::BTreeSet;

use bettermemory_core::sync::history::{edit_id, merge_id, split_id, Fault, History, Version};
use bettermemory_core::sync::merge::{is_taken, Merged, Side, Whose};

fn id(n: u128) -> String {
    edit_id(n.to_be_bytes())
}

const MEMORY: u128 = 1;

fn started(n: u128) -> History {
    History::started(&id(MEMORY), &id(n)).expect("a history")
}

fn side(history: &History, text: u8) -> Side<'_> {
    Side {
        history,
        text: [text; 32],
        removed: false,
        outside: false,
    }
}

fn gone(history: &History, text: u8) -> Side<'_> {
    Side {
        removed: true,
        ..side(history, text)
    }
}

fn merge(a: &Side<'_>, b: &Side<'_>) -> Result<Merged, Fault> {
    bettermemory_core::sync::merge::merge(a, b, &BTreeSet::new())
}

/// Both devices' answers, which must be one history and one text.
fn both(a: &Side<'_>, b: &Side<'_>) -> Merged {
    both_after(a, b, &[])
}

/// The same once both have forgotten `ids`.
fn both_after(a: &Side<'_>, b: &Side<'_>, ids: &[String]) -> Merged {
    let forgotten = ids.iter().cloned().collect();
    let merge = |a, b| bettermemory_core::sync::merge::merge(a, b, &forgotten).expect("merged");
    let (here, there) = (merge(a, b), merge(b, a));
    assert_eq!(here.history, there.history);
    let texts = |m: &Merged, ours: &Side<'_>, theirs: &Side<'_>| {
        let of = |w| {
            if w == Whose::Ours {
                ours.text
            } else {
                theirs.text
            }
        };
        (
            of(m.text),
            m.split.as_ref().map(|s| (s.history.clone(), of(s.text))),
        )
    };
    assert_eq!(texts(&here, a, b), texts(&there, b, a));
    here
}

fn version(id: &str, parents: &[&str]) -> Version {
    Version {
        id: id.to_owned(),
        parents: parents.iter().map(|p| (*p).to_owned()).collect(),
        split_from: Vec::new(),
        restates: false,
    }
}

#[test]
fn one_devices_edit_replaces_the_old_version_and_makes_none() {
    let old = started(10);
    let new = old.edited(&id(11)).expect("edited");
    let merged = both(&side(&old, 1), &side(&new, 2));
    assert_eq!((merged.text, merged.split), (Whose::Theirs, None));
    assert_eq!(merged.history, new);
}

/// One of the two stands on both devices, and the other is a memory of its
/// own under its version's id, whichever of the two won.
#[test]
fn two_edits_are_both_kept() {
    let old = started(10);
    let mut won = BTreeSet::new();
    for n in 20..40 {
        let a = old.edited(&id(n)).expect("edited");
        let b = old.edited(&id(n + 100)).expect("edited");
        let merged = both(&side(&a, 1), &side(&b, 2));
        let split = merged.split.expect("the other text");
        assert_ne!(split.text, merged.text);
        let lost = if split.text == Whose::Ours {
            n
        } else {
            n + 100
        };
        assert_eq!(split.history.memory_id(), id(lost));
        assert_eq!(split.history.split_from(), [id(MEMORY)]);
        won.insert(merged.text == Whose::Ours);
    }
    assert_eq!(won.len(), 2, "the same device won every time");
}

/// The winner is edited on a device that has not heard of the merge: the
/// edit stands and the text already kept beside it is not kept again.
#[test]
fn an_edit_of_the_winner_is_no_new_conflict() {
    let old = started(10);
    let a = old.edited(&id(20)).expect("edited");
    let b = old.edited(&id(21)).expect("edited");
    let merged = both(&side(&a, 1), &side(&b, 2));
    let winner = if merged.text == Whose::Ours { a } else { b };
    let later = winner.edited(&id(30)).expect("edited");
    let next = both(&side(&merged.history, 1), &side(&later, 3));
    assert_eq!((next.text, next.split), (Whose::Theirs, None));
}

/// A merge of merges carries one edit's text, and a text that loses to
/// another device's edit is kept under that edit's id.
#[test]
fn a_merge_of_merges_still_names_the_edit_it_carries() {
    let old = started(10);
    let texts = [20, 21, 22].map(|n| old.edited(&id(n)).expect("edited"));
    let mut lost = 0;
    let first = both(&side(&texts[0], 7), &side(&texts[1], 7)).history;
    let twice = both(&side(&first, 7), &side(&texts[2], 7)).history;
    let carried = twice.text_of(twice.head()).to_owned();
    assert!([20, 21, 22].map(id).contains(&carried), "{carried}");
    for n in 50..70 {
        let other = old.edited(&id(n)).expect("edited");
        let split = both(&side(&twice, 7), &side(&other, 8))
            .split
            .expect("kept");
        if split.text == Whose::Ours {
            assert_eq!(split.history.memory_id(), carried);
            lost += 1;
        }
    }
    assert!(lost > 0, "the merge of merges never lost");
}

#[test]
fn the_same_edit_on_two_devices_is_one_version() {
    let old = started(10);
    let a = old.edited(&id(20)).expect("edited");
    let b = old.edited(&id(21)).expect("edited");
    assert_eq!(both(&side(&a, 7), &side(&b, 7)).split, None);
    // As are two stores that migrated the same folder.
    assert_eq!(
        both(&side(&started(40), 7), &side(&started(41), 7)).split,
        None
    );
}

/// An edit stands against a removal made without knowing of it, whatever
/// the ids are. What was removed is the text it was made from, so nothing
/// is kept beside it.
#[test]
fn an_edit_beats_an_undoable_removal() {
    let old = started(10);
    for n in 20..40 {
        let edit = old.edited(&id(n)).expect("edited");
        let removal = old.restated(&id(n + 100)).expect("removed");
        let merged = both(&side(&edit, 1), &gone(&removal, 2));
        assert_eq!((merged.text, merged.split), (Whose::Ours, None));
        // Nor is it when it was restored since, or removed again.
        let restored = removal.restated(&id(n + 200)).expect("restored");
        let merged = both(&side(&edit, 1), &side(&restored, 2));
        assert_eq!((merged.text, merged.split), (Whose::Ours, None));
    }
}

/// A text nobody else had, edited and then removed, is kept beside the edit
/// that beats it, under the edit that made it and not under the removal.
#[test]
fn a_text_that_was_removed_unseen_is_kept_once() {
    let old = started(10);
    let ours = old.edited(&id(20)).expect("edited");
    let removed = ours.restated(&id(21)).expect("removed");
    let theirs = old.edited(&id(22)).expect("edited");
    let merged = both(&side(&theirs, 1), &gone(&removed, 2));
    assert_eq!(merged.text, Whose::Ours);
    let copy = merged.split.expect("kept").history;
    assert_eq!(copy.memory_id(), id(20));
    // Another device settles the same text before it was removed. The two
    // copies are one memory with two first versions, and they merge into a
    // removed one.
    for n in 30..60 {
        let other = old.edited(&id(n)).expect("edited");
        let split = both(&side(&other, 3), &side(&ours, 2)).split.expect("kept");
        if split.text == Whose::Theirs {
            let there = split.history;
            assert_eq!(there.memory_id(), copy.memory_id());
            assert_ne!(there.head(), copy.head());
            let one = both(&side(&there, 2), &gone(&copy, 2));
            assert_eq!((one.text, one.split), (Whose::Theirs, None));
            assert_eq!(one.history.split_from(), [id(MEMORY)]);
            return;
        }
    }
    panic!("the text never lost");
}

/// Two removals of one text, made apart, are one.
#[test]
fn two_removals_leave_no_copy() {
    let old = started(10);
    let a = old.restated(&id(20)).expect("removed");
    let b = old.restated(&id(21)).expect("removed");
    let merged = both(&gone(&a, 1), &gone(&b, 1));
    assert_eq!(merged.split, None);
    assert_eq!(merged.history.text_of(merged.history.head()), id(10));
}

/// Forgetting a memory takes every version kept beside it, and one kept
/// beside that; forgetting the kept one leaves the memory.
#[test]
fn a_forget_takes_what_was_split_off() {
    let old = started(10);
    let a = old.edited(&id(20)).expect("edited");
    let b = old.edited(&id(21)).expect("edited");
    let first = both(&side(&a, 1), &side(&b, 2))
        .split
        .expect("split")
        .history;
    let c = first.edited(&id(30)).expect("edited");
    let d = first.edited(&id(31)).expect("edited");
    let second = both(&side(&c, 3), &side(&d, 4))
        .split
        .expect("split")
        .history;
    assert_eq!(
        second.split_from(),
        [id(MEMORY), first.memory_id().to_owned()]
    );

    let forgot = |of: &str| BTreeSet::from([of.to_owned()]);
    for history in [&old, &first, &second] {
        assert!(is_taken(history, &forgot(&id(MEMORY))));
    }
    let kept = forgot(first.memory_id());
    assert!(!is_taken(&old, &kept));
    for history in [&first, &second] {
        assert!(is_taken(history, &kept));
    }
    assert!(!is_taken(&second, &forgot(&id(99))));
}

/// A copy kept beside a memory is forgotten while the device that wrote its
/// text is away and still has the memory standing at it, edited since or
/// not. Nobody forgot the memory, so it stays.
#[test]
fn a_forgotten_copy_takes_no_memory() {
    let old = started(10);
    let a = old.edited(&id(20)).expect("edited");
    let b = old.edited(&id(21)).expect("edited");
    let settled = both(&side(&a, 1), &side(&b, 2));
    let copy = settled.split.expect("split").history;
    let forgotten = BTreeSet::from([copy.memory_id().to_owned()]);
    assert!(is_taken(&copy, &forgotten));
    let since = a.edited(&id(40)).expect("edited");
    for stands in [&old, &a, &b, &since, &settled.history] {
        assert!(!is_taken(stands, &forgotten));
    }
}

/// A text whose copy was forgotten loses to another, whatever the ids are,
/// and is not kept again. An edit made from it is another text.
#[test]
fn a_forgotten_text_is_not_kept_again() {
    let old = started(10);
    let forgotten = old.edited(&id(20)).expect("edited");
    let since = forgotten.edited(&id(500)).expect("edited");
    let ids = [id(20)];
    for n in 21..41 {
        let other = old.edited(&id(n)).expect("edited");
        let merged = both_after(&side(&forgotten, 1), &side(&other, 2), &ids);
        assert_eq!((merged.text, merged.split), (Whose::Theirs, None));
        // Removed on the other side, too: a removal can be undone.
        let removed = other.restated(&id(n + 100)).expect("removed");
        let merged = both_after(&side(&forgotten, 1), &gone(&removed, 2), &ids);
        assert_eq!((merged.text, merged.split), (Whose::Theirs, None));
        let merged = both_after(&side(&since, 1), &side(&other, 2), &ids);
        assert!(merged.split.is_some());
        // Of one text typed twice, the version with the forgotten id stands.
        let merged = both_after(&side(&forgotten, 2), &side(&other, 2), &ids);
        assert_eq!((merged.text, merged.split), (Whose::Ours, None));
        assert_eq!(merged.history.text_of(merged.history.head()), id(20));
    }
}

/// A memory removed on one device, while another only labelled it, restored
/// it or took a link out, stays removed: nothing else was done to its text.
#[test]
fn a_removal_beats_what_leaves_the_text_alone() {
    let old = started(10);
    for n in 20..40 {
        let removed = old.restated(&id(n)).expect("removed");
        let labelled = old.restated(&id(n + 100)).expect("labelled");
        for text in [1, 2] {
            let merged = both(&gone(&removed, 1), &side(&labelled, text));
            assert_eq!((merged.text, merged.split), (Whose::Ours, None));
        }
        // Two stores that had it before they were paired.
        let apart = started(n + 200);
        let merged = both(&gone(&old, 1), &side(&apart, 1));
        assert_eq!((merged.text, merged.split), (Whose::Ours, None));
    }
}

/// One version with two texts is a damaged store or a forged one.
#[test]
fn one_version_with_two_texts_is_refused() {
    let one = started(10);
    let fault = merge(&side(&one, 1), &side(&one, 2));
    assert_eq!(fault, Err(Fault::TwoTexts(id(10))));
    assert!(merge(&side(&one, 1), &gone(&one, 1)).is_err());
}

#[test]
fn versions_no_device_makes_are_refused() {
    let memory = &id(MEMORY);
    let (a, b, c) = (id(10), id(11), id(12));
    let of = |versions: Vec<Version>| History::of(memory, versions).expect_err("refused");
    assert_eq!(of(vec![]), Fault::Heads(0));
    assert_eq!(
        of(vec![version(&a, &[]), version(&b, &[])]),
        Fault::Heads(2)
    );
    assert_eq!(
        of(vec![version(&b, &[&a])]),
        Fault::UnknownParent(a.clone())
    );
    assert_eq!(
        of(vec![version(&a, &[&b]), version(&b, &[&a])]),
        Fault::Circular
    );
    assert_eq!(
        of(vec![version(&a, &[]), version(&b, &[&a]), version(&b, &[])]),
        Fault::TwoUnderOneId(b.clone())
    );
    // A merge under an id that was not derived for it, or for its parents
    // the other way round, and one of three.
    let roots = || vec![version(&a, &[]), version(&b, &[])];
    for wrong in [c.clone(), merge_id(memory, &b, &a), merge_id(&c, &a, &b)] {
        let mut versions = roots();
        versions.push(version(&wrong, &[&a, &b]));
        assert_eq!(of(versions), Fault::Misshapen(wrong));
    }
    let mut versions = roots();
    versions.push(version(&c, &[&a, &b, &a]));
    assert_eq!(of(versions), Fault::Misshapen(c.clone()));
    // A copy of itself, a first version that restates another, and a merge
    // that does.
    let mut claims = version(&a, &[]);
    claims.split_from = vec![c.clone()];
    assert!(History::of(memory, [claims.clone()]).is_ok());
    claims.split_from = vec![memory.clone()];
    assert_eq!(of(vec![claims]), Fault::Misshapen(a.clone()));
    let mut claims = version(&a, &[]);
    claims.restates = true;
    assert_eq!(of(vec![claims]), Fault::Misshapen(a.clone()));
    let mut versions = roots();
    versions.push(version(&merge_id(memory, &a, &b), &[&a, &b]));
    assert!(History::of(memory, versions.clone()).is_ok());
    versions[2].restates = true;
    assert_eq!(
        of(versions.clone()),
        Fault::Misshapen(versions[2].id.clone())
    );
    for text in ["", "x", &a.to_lowercase()] {
        assert_eq!(
            of(vec![version(text, &[])]),
            Fault::NotAnId(text.to_owned())
        );
        assert!(History::started(text, &a).is_err());
    }
}

/// The derived ids are part of the format: a build that derived another
/// would make a second version of every merge.
#[test]
fn the_derived_ids_are_these() {
    assert_eq!(id(1), "00000000000000000000000001");
    assert_eq!(
        merge_id(&id(1), &id(2), &id(3)),
        "6AD0E3437HRTACTW8WE32G9HFK"
    );
    assert_eq!(split_id(&id(1), &id(2)), "6KZA6W7V7BCFXVVFCX6AGVJWJZ");
}
