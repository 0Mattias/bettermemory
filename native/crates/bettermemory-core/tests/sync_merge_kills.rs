//! What a plausible wrong merge gets wrong, each held by a test of its own
//! beside the random histories of `sync_histories.rs`: an edit lost, a
//! second version kept where nothing would be lost without it, two devices
//! that answer differently, a forget that leaves another version of the
//! text, and versions from another device taken unchecked.

use std::collections::BTreeSet;

use bettermemory_core::sync::history::{edit_id, merge_id, split_id, Fault, History, Version};
use bettermemory_core::sync::merge::{merge, taken, Merged, Side, Taken, Whose};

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
    }
}

fn gone(history: &History, text: u8) -> Side<'_> {
    Side {
        removed: true,
        ..side(history, text)
    }
}

/// Both devices' answers, which must be one history and one text.
fn both(a: &Side<'_>, b: &Side<'_>) -> Merged {
    let here = merge(a, b).expect("merged");
    let there = merge(b, a).expect("merged");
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
/// the ids are, and the removed text stays beside it.
#[test]
fn an_edit_beats_an_undoable_removal() {
    let old = started(10);
    for n in 20..40 {
        let edit = old.edited(&id(n)).expect("edited");
        let removal = old.edited(&id(n + 100)).expect("edited");
        let merged = both(&side(&edit, 1), &gone(&removal, 2));
        assert_eq!(merged.text, Whose::Ours);
        assert_eq!(merged.split.expect("kept").text, Whose::Theirs);
    }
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
        assert_eq!(taken(history, &forgot(&id(MEMORY))), Taken::Memory);
    }
    let kept = forgot(first.memory_id());
    assert_eq!(taken(&old, &kept), Taken::Nothing);
    for history in [&first, &second] {
        assert_eq!(taken(history, &kept), Taken::Memory);
    }
    assert_eq!(taken(&second, &forgot(&id(99))), Taken::Nothing);
}

/// A copy kept beside a memory is forgotten while the device that wrote its
/// text is away and still has the memory standing at it, edited since or
/// not. The text goes there too, and the memory comes back with the text
/// the others settled on, which is not taken.
#[test]
fn a_forgotten_copy_takes_its_text_where_the_memory_still_stands_at_it() {
    let old = started(10);
    let a = old.edited(&id(20)).expect("edited");
    let b = old.edited(&id(21)).expect("edited");
    let settled = both(&side(&a, 1), &side(&b, 2));
    let copy = settled.split.expect("split").history;
    let (won, lost) = if copy.memory_id() == id(20) {
        (b, a)
    } else {
        (a, b)
    };
    let forgotten = BTreeSet::from([copy.memory_id().to_owned()]);
    let since = lost.edited(&id(40)).expect("edited");
    assert_eq!(taken(&lost, &forgotten), Taken::Text);
    assert_eq!(taken(&since, &forgotten), Taken::Text);
    let later = settled.history.edited(&id(41)).expect("edited");
    for stands in [&old, &won, &settled.history, &later] {
        assert_eq!(taken(stands, &forgotten), Taken::Nothing);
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
    // A split that does not say so under its own id.
    let mut claims = version(&a, &[]);
    claims.split_from = vec![c.clone()];
    assert_eq!(of(vec![claims.clone()]), Fault::Misshapen(a.clone()));
    claims.id = split_id(memory);
    assert!(History::of(memory, [claims]).is_ok());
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
    assert_eq!(split_id(&id(1)), "3HAADVXJ1APRYJ3Q5R51SE488S");
}
