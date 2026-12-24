//! What a plausible wrong merge gets wrong, each held by a test of its own
//! beside the random histories of `sync_histories.rs`: an edit lost, a
//! second version kept where nothing would be lost without it, two devices
//! that answer differently, a forget that leaves another version of the
//! text, and versions from another device taken unchecked.

use std::collections::BTreeSet;

use bettermemory_core::sync::history::{
    agree_id, edit_id, merge_id, split_id, Fault, History, Version,
};
use bettermemory_core::sync::merge::{is_taken, Merged, Side, Split, Whose};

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

/// The copy that a device makes which has none of the text yet.
fn copy_of(split: &Split) -> History {
    let mut copies = copies_beside(split, &[]);
    assert_eq!(copies.len(), 1);
    copies.remove(0)
}

/// The same with the memories `held` there, or forgotten.
fn copies_beside(split: &Split, held: &[&str]) -> Vec<History> {
    let kept = |id: &str| Ok::<_, Fault>(held.contains(&id));
    split.copies(kept).expect("the copies")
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
            m.split
                .as_ref()
                .map(|s| (copies_beside(s, &[]), of(s.text))),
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
        changes: 0,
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
        let copy = copy_of(&split);
        assert_eq!(copy.memory_id(), id(lost));
        assert_eq!(copy.split_from(), [id(MEMORY)]);
        assert_eq!(copies_beside(&split, &[&id(lost)]), []);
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

/// A device whose text lost elsewhere hears of it from one that has no copy
/// of that text. It is kept again, as the same memory, however far the
/// other has gone on, and also where it was removed here since.
#[test]
fn a_text_that_lost_elsewhere_is_kept() {
    let old = started(10);
    let a = old.edited(&id(20)).expect("edited");
    let b = old.edited(&id(21)).expect("edited");
    let merged = both(&side(&a, 1), &side(&b, 2));
    let split = copy_of(&merged.split.expect("a copy"));
    let (lost, won) = if merged.text == Whose::Ours {
        (b, a)
    } else {
        (a, b)
    };
    let later = merged.history.edited(&id(30)).expect("edited");
    for (theirs, text) in [(&merged.history, 1), (&later, 3)] {
        let heard = both(&side(&lost, 2), &side(theirs, text));
        let kept = heard.split.expect("a copy");
        assert_eq!((&copy_of(&kept), kept.text), (&split, Whose::Ours));
        assert!(kept.lost.iter().all(|lost| lost.before));
        assert_eq!(copies_beside(&kept, &[split.memory_id()]), []);
        // The winner's was not lost, nor was the text both came from.
        for known in [&won, &old] {
            assert_eq!(both(&side(known, 9), &side(theirs, text)).split, None);
        }
    }
    let removed = lost.restated(&id(31), true).expect("restated");
    let kept = both(&gone(&removed, 2), &side(&later, 3)).split;
    let kept = kept.expect("a copy");
    assert_eq!(copy_of(&kept).memory_id(), split.memory_id());
    assert_eq!(copies_beside(&kept, &[split.memory_id()]), []);
}

/// Somebody went on from the text, knowing it, before that lost: what is
/// kept is what they made of it.
#[test]
fn a_text_that_was_gone_on_from_is_not_kept() {
    let old = started(10);
    for n in 20..40 {
        let a = old.edited(&id(n)).expect("edited");
        let b = old.edited(&id(n + 100)).expect("edited");
        let on = b.edited(&id(n + 200)).expect("edited");
        let merged = both(&side(&a, 1), &side(&on, 2)).history;
        assert_eq!(both(&side(&b, 3), &side(&merged, 1)).split, None);
        // And where it lost first, and was gone on from beside that.
        let first = both(&side(&a, 1), &side(&b, 3));
        if first.text == Whose::Ours {
            let twice = both(&side(&first.history, 1), &side(&on, 2)).history;
            let split = both(&side(&b, 3), &side(&twice, 1)).split;
            let copies = [split, first.split].map(|s| s.map(|s| copy_of(&s)));
            assert_eq!(copies[0], copies[1]);
        }
    }
}

/// Two devices typed the same words. Whoever settles them loses nothing, and
/// a merge that says so tells the one that hears of it after an edit.
#[test]
fn a_text_that_was_typed_twice_is_not_kept() {
    let old = started(10);
    let a = old.edited(&id(20)).expect("edited");
    let b = old.edited(&id(21)).expect("edited");
    let same = both(&side(&a, 1), &side(&b, 1)).history;
    let ids = [agree_id, merge_id].map(|of| {
        let made = [(20, 21), (21, 20)].map(|(k, o)| of(&id(MEMORY), &id(k), &id(o)));
        made.iter().any(|id| same.head() == id)
    });
    assert_eq!(ids, [true, false]);
    let later = same.edited(&id(30)).expect("edited");
    for (typed, theirs) in [(&a, &later), (&b, &later), (&a, &same), (&b, &same)] {
        let text = if theirs.head() == same.head() { 1 } else { 3 };
        assert_eq!(both(&side(typed, 1), &side(theirs, text)).split, None);
    }
}

/// Their words then lost to a third edit. Each device keeps them as the one
/// memory that the device which settled that made, and is told all the ids
/// they can be forgotten under.
#[test]
fn words_typed_twice_that_lost_are_kept_once() {
    let old = started(10);
    let texts = [20, 21, 22].map(|n| old.edited(&id(n)).expect("edited"));
    let same = both(&side(&texts[0], 1), &side(&texts[1], 1)).history;
    let same = both(&side(&same, 1), &side(&texts[2], 1)).history;
    let mut lost = 0;
    for n in 30..50 {
        let other = old.edited(&id(n)).expect("edited");
        let merged = both(&side(&same, 1), &side(&other, 2));
        let later = merged.history.edited(&id(60)).expect("edited");
        let is_lost = merged.text == Whose::Theirs;
        lost += usize::from(is_lost);
        for typed in &texts {
            let kept = both(&side(typed, 1), &side(&later, 3)).split;
            assert_eq!(kept.is_some(), is_lost);
            let Some(kept) = kept else { continue };
            let of = copy_of(merged.split.as_ref().expect("a copy"));
            assert_eq!(copy_of(&kept).memory_id(), of.memory_id());
            assert_eq!(copies_beside(&kept, &[of.memory_id()]), []);
        }
    }
    assert!(0 < lost && lost < 20, "{lost}");
}

/// Somebody went on from the words that one of them typed, and that lost to
/// nothing: the other's words are not kept either.
#[test]
fn words_typed_twice_that_were_gone_on_from_are_not_kept() {
    let old = started(10);
    let mut won = 0;
    for n in 20..30 {
        let a = old.edited(&id(n)).expect("edited");
        let b = old.edited(&id(n + 100)).expect("edited");
        let same = both(&side(&a, 1), &side(&b, 1)).history;
        for (typed, other) in [(&a, &b), (&b, &a)] {
            let on = typed.edited(&id(n + 200)).expect("edited");
            let settled = both(&side(&same, 1), &side(&on, 2));
            if settled.text == Whose::Theirs {
                won += 1;
                assert_eq!(settled.split, None);
                let heard = both(&side(other, 1), &side(&settled.history, 2));
                assert_eq!(heard.split, None);
            }
        }
    }
    assert!(won > 10, "{won}");
}

/// One of two edits that said the same lost, and a device that knew only
/// that they were the same hears of it. The one that lost first has a copy
/// of its own already, which the copy made now does not stand for.
#[test]
fn words_that_lost_before_they_were_found_again_keep_their_copy() {
    let old = started(10);
    let mut lost = 0;
    for n in 20..60 {
        let [a, b, c] = [n, n + 100, n + 200].map(|n| old.edited(&id(n)).expect("edited"));
        let first = both(&side(&a, 1), &side(&c, 2));
        if first.text == Whose::Ours {
            continue;
        }
        let same = both(&side(&a, 1), &side(&b, 1)).history;
        let next = both(&side(&first.history, 2), &side(&same, 1));
        if next.text == Whose::Theirs {
            continue;
        }
        lost += 1;
        let split = next.split.expect("they lost");
        let of = |edit: u128| {
            split
                .lost
                .iter()
                .find(|lost| lost.kept_in.contains(&id(edit)))
        };
        let (a, b) = (of(n).expect("a"), of(n + 100).expect("b"));
        assert_eq!(
            (a.id.as_str(), a.before, b.before),
            (id(n).as_str(), true, false)
        );
        assert_eq!(a.kept_in, BTreeSet::from([id(n)]));
    }
    assert!(lost > 0);
}

/// Any number of devices held the memory from before they were paired. The
/// first edit after that replaces the text, and nothing is a conflict.
#[test]
fn a_text_that_many_devices_held_is_replaced_once() {
    for count in [2, 9, 70] {
        let mut all = started(100);
        for n in 1..count {
            all = both(&side(&started(100 + n), 1), &side(&all, 1)).history;
        }
        let later = all.edited(&id(30)).expect("edited");
        assert_eq!(both(&side(&all, 1), &side(&later, 2)).split, None);
        let one = started(100 + count / 2);
        assert_eq!(both(&side(&one, 1), &side(&later, 2)).split, None);
        // Where it loses instead, one copy keeps it for all of them.
        let mut splits = (10..30).filter_map(|n| {
            let merged = both(&side(&all, 1), &side(&started(n), 2));
            merged.split.filter(|_| merged.text == Whose::Theirs)
        });
        let lost = splits.next().expect("it lost to none").lost;
        assert_eq!(lost.len(), count as usize);
        assert!(lost.iter().all(|one| one.id == lost[0].id));
    }
}

/// Edits that said the same and each lost by itself, and then all lose at
/// once. Every one of them is asked for.
#[test]
fn of_many_edits_the_last_is_asked_for_too() {
    let old = started(10);
    for count in [12, 70] {
        all_but_one(&old, count);
    }
}

fn all_but_one(old: &History, count: u128) {
    let edits: Vec<History> = (0..count)
        .map(|n| old.edited(&id(100 + n)).expect("edited"))
        .collect();
    let mut all = edits[0].clone();
    for edit in &edits[1..] {
        all = both(&side(&all, 1), &side(edit, 1)).history;
    }
    let mut tried = 0;
    for n in 30..60 {
        let other = old.edited(&id(n)).expect("edited");
        let merged = both(&side(&all, 1), &side(&other, 2));
        if merged.text == Whose::Ours {
            continue;
        }
        tried += 1;
        let split = merged.split.expect("they lost");
        let ids: BTreeSet<&str> = split.lost.iter().map(|lost| lost.id.as_str()).collect();
        assert_eq!((split.lost.len(), ids.len()), (count as usize, 1));
        // One copy has them all, and is no copy of one of them.
        let name = copy_of(&split).memory_id().to_owned();
        assert_eq!(copies_beside(&split, &[&name]), []);
        // The copy of each of the others has only its own.
        let others: Vec<String> = (0..count).map(|n| id(100 + n)).collect();
        let others: Vec<&str> = others.iter().map(String::as_str).collect();
        assert_eq!(copies_beside(&split, &others), []);
        for left in 0..others.len() {
            let mut held = others.clone();
            held.remove(left);
            let made = copies_beside(&split, &held);
            let made: Vec<_> = made.iter().map(History::memory_id).collect();
            assert_eq!(made, [&name]);
        }
    }
    assert!(tried > 0);
}

/// Two devices typed the same words, and each edit lost by itself, to
/// another text. A device that knew they were the same hears of both, and of
/// neither copy. One copy can have been changed by now, so it makes both.
#[test]
fn edits_that_lost_apart_are_each_kept() {
    let old = started(10);
    let (a, b) = (old.edited(&id(20)), old.edited(&id(21)));
    let (a, b) = (a.expect("edited"), b.expect("edited"));
    let known = both(&side(&a, 1), &side(&b, 1)).history;
    let mut tried = 0;
    for n in 30..60 {
        let (c, d) = (old.edited(&id(n)), old.edited(&id(n + 100)));
        let c = both(&side(&a, 1), &side(&c.expect("edited"), 2));
        let d = both(&side(&b, 1), &side(&d.expect("edited"), 3));
        if [&c, &d].iter().any(|one| one.text == Whose::Ours) {
            continue;
        }
        tried += 1;
        let settled = both(&side(&c.history, 2), &side(&d.history, 3));
        let text = if settled.text == Whose::Ours { 2 } else { 3 };
        let heard = both(&side(&known, 1), &side(&settled.history, text));
        let split = heard.split.expect("both lost");
        let made = copies_beside(&split, &[]);
        let made: BTreeSet<&str> = made.iter().map(History::memory_id).collect();
        assert_eq!(made, BTreeSet::from([id(20).as_str(), id(21).as_str()]));
        assert_eq!(copies_beside(&split, &[&id(20)]).len(), 1);
        assert_eq!(copies_beside(&split, &[&id(20), &id(21)]), []);
    }
    assert!(tried > 0);
}

/// What was forgotten is found through every merge that says two edits said
/// the same, also where the one that names the merge was written again since.
#[test]
fn forgotten_words_are_found_through_every_agreement() {
    let old = started(10);
    let [t, o, f] = [20, 21, 22].map(|n| old.edited(&id(n)).expect("edited"));
    let again = t.edited(&id(23)).expect("edited").edited(&id(24));
    let again = again.expect("edited");
    let same = |a: &History, b: &History| both(&side(a, 1), &side(b, 1)).history;
    let all = same(&same(&same(&t, &o), &same(&o, &again)), &f);
    let mut tried = 0;
    for n in 30..60 {
        let other = old.edited(&id(n)).expect("edited");
        let merged = both_after(&side(&all, 1), &side(&other, 2), &[id(22)]);
        // Forgotten words lose, and are not kept.
        assert_eq!((merged.text, &merged.split), (Whose::Theirs, &None));
        tried += 1;
        // Those that were written again are not the first ones.
        let kept = both_after(&side(&again, 1), &side(&other, 2), &[id(20)]);
        assert!(kept.text == Whose::Ours || kept.split.is_some());
    }
    assert!(tried > 0);
}

/// A listed device can send a memory whose history is made to take long.
#[test]
fn a_history_made_to_take_long_does_not() {
    let started = std::time::Instant::now();
    let old = version(&id(1000), &[]);
    let mut all = vec![old.clone()];
    let put = |all: &mut Vec<Version>, id: String, parents: [&str; 2]| {
        all.push(version(&id, &parents));
        id
    };
    // 64 edits that said the same, one after another found to be so.
    let mut same = id(1000);
    let mut edits = Vec::new();
    for n in 0..64 {
        let edit = id(2000 + n);
        all.push(version(&edit, &[&old.id]));
        same = match edits.is_empty() {
            true => edit.clone(),
            false => {
                let made = agree_id(&id(MEMORY), &edit, &same);
                put(&mut all, made, [&edit, &same])
            }
        };
        edits.push(edit);
        // Each time they lose under another name.
        let other = id(5000 + n);
        all.push(version(&other, &[&old.id]));
        let made = merge_id(&id(MEMORY), &other, &same);
        put(&mut all, made, [&other, &same]);
    }
    // And one head for all, after a long line of edits.
    let parents: BTreeSet<String> = all.iter().flat_map(|v| v.parents.clone()).collect();
    let mut heads: Vec<String> = all.iter().map(|v| v.id.clone()).collect();
    heads.retain(|id| !parents.contains(id));
    let mut head = heads.remove(0);
    for other in heads {
        let made = merge_id(&id(MEMORY), &head, &other);
        head = put(&mut all, made, [&head, &other]);
    }
    for n in 0..2000 {
        let next = id(10_000 + n);
        all.push(version(&next, &[&head]));
        head = next;
    }
    let long = History::of(&id(MEMORY), all.clone()).expect("a history");
    // A device that stands at the words, and heard nothing else.
    let mut theirs = Vec::new();
    let mut next = vec![same.clone()];
    while let Some(at) = next.pop() {
        if theirs.iter().any(|v: &Version| v.id == at) {
            continue;
        }
        let at = all.iter().find(|v| v.id == at).expect("there").clone();
        next.extend(at.parents.clone());
        theirs.push(at);
    }
    let theirs = History::of(&id(MEMORY), theirs).expect("a history");
    let heard = both(&side(&theirs, 1), &side(&long, 2));
    assert_eq!(heard.split.expect("they lost").lost.len(), 64);
    // It took much longer when each name was looked up for each edit and
    // each merge.
    assert!(started.elapsed().as_secs() < 15, "{:?}", started.elapsed());
}

/// Nor one in which many edits said the same, and then many merges that found
/// nothing new, and all of them lost to each of a line of others.
#[test]
fn many_losses_of_many_edits_do_not_take_long() {
    let started = std::time::Instant::now();
    let mut next = 1000;
    let mut fresh = || {
        next += 1;
        id(next)
    };
    let mut head = fresh();
    let mut all = vec![version(&head, &[])];
    for n in 0..800 {
        // An edit, and later a version that says one of them again.
        let mut other = version(&fresh(), &[]);
        if n >= 600 {
            other = Version {
                restates: true,
                changes: 0,
                ..version(&other.id, &[&head])
            };
        }
        let made = agree_id(&id(MEMORY), &head, &other.id);
        all.push(other.clone());
        all.push(version(&made, &[&head, &other.id]));
        head = made;
    }
    let ours = History::of(&id(MEMORY), all.clone()).expect("a history");
    let mut at = fresh();
    all.push(version(&at, &[]));
    for _ in 0..1000 {
        let made = merge_id(&id(MEMORY), &at, &head);
        all.push(version(&made, &[&at, &head]));
        at = made;
    }
    let theirs = History::of(&id(MEMORY), all).expect("a history");
    let merged = both(&side(&ours, 1), &side(&theirs, 2));
    assert_eq!(merged.split.expect("they lost").lost.len(), 601);
    // It took six times as long when each loss was named by itself.
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
}

/// The winner's memory says the lost words again by now. That is another
/// edit, and the copy is made here as it was there.
#[test]
fn a_loss_is_seen_where_the_same_words_stand_again() {
    let old = started(10);
    let mut tried = 0;
    for n in 20..40 {
        let a = old.edited(&id(n)).expect("edited");
        let b = old.edited(&id(n + 100)).expect("edited");
        let merged = both(&side(&a, 1), &side(&b, 2));
        if merged.text == Whose::Ours {
            continue;
        }
        tried += 1;
        let again = merged.history.edited(&id(60)).expect("edited");
        let heard = both(&side(&a, 1), &side(&again, 1));
        assert_eq!(copy_of(&heard.split.expect("a copy")).memory_id(), id(n));
        assert_eq!(
            both(&side(&merged.history, 2), &side(&again, 1)).split,
            None
        );
    }
    assert!(tried > 0);
}

/// Words that one edit said are kept under its id, however many merges
/// passed them on. Those of several are kept under the first merge that
/// found all of them the same, also where it was found again since. No copy
/// of one of them alone has that id.
#[test]
fn a_copy_is_named_after_what_it_keeps() {
    let old = started(10);
    let texts = [20, 21, 22].map(|n| old.edited(&id(n)).expect("edited"));
    let same = |a: &History, b: &History| both(&side(a, 7), &side(b, 7)).history;
    let first = same(&texts[0], &texts[1]);
    let three = same(&first, &texts[2]);
    let labelled = texts[0].restated(&id(40), false).expect("restated");
    let later = first.restated(&id(41), false).expect("restated");
    for (words, name) in [
        (&texts[0], id(20)),
        (&labelled, id(20)),
        (&first, first.head().to_owned()),
        (&same(&first, &labelled), first.head().to_owned()),
        (&same(&later, &labelled), first.head().to_owned()),
        (&three, three.head().to_owned()),
        (&same(&three, &later), three.head().to_owned()),
    ] {
        let mut lost = 0;
        for n in 50..70 {
            let other = old.edited(&id(n)).expect("edited");
            let split = both(&side(words, 7), &side(&other, 8)).split;
            let split = split.expect("kept");
            if split.text == Whose::Ours {
                assert_eq!(copy_of(&split).memory_id(), name);
                lost += 1;
            }
        }
        assert!(lost > 0, "it never lost");
    }
}

/// One of two edits that said the same lost by itself, and its copy was
/// changed. Where the two lose together, the words are kept as another
/// memory, which that change does not reach.
#[test]
fn words_that_lost_together_are_no_copy_of_one_of_them() {
    let old = started(10);
    let (a, b) = (old.edited(&id(20)), old.edited(&id(21)));
    let (a, b) = (a.expect("edited"), b.expect("edited"));
    let known = both(&side(&a, 1), &side(&b, 1)).history;
    let mut tried = 0;
    for n in 30..60 {
        let c = old.edited(&id(n)).expect("edited");
        let [alone, joint] = [&a, &known].map(|words| both(&side(words, 1), &side(&c, 2)));
        if alone.text == Whose::Ours || joint.text == Whose::Ours {
            continue;
        }
        tried += 1;
        let copy = copy_of(&alone.split.expect("a copy"));
        assert_eq!(copy.memory_id(), id(20));
        let split = joint.split.expect("a copy");
        assert_eq!(copies_beside(&split, &[&id(20)]).len(), 1);
        assert_ne!(copy_of(&split).memory_id(), id(20));
        // Whoever heard of only one of the two hears of that copy as well.
        for one in [&a, &b] {
            let heard = both(&side(one, 1), &side(&joint.history, 2));
            let copy = copy_of(&heard.split.expect("a copy"));
            assert_eq!(copy.memory_id(), copy_of(&split).memory_id());
        }
        // And a forget of it is one of the words, unless said again since.
        let gone = [copy_of(&split).memory_id().to_owned()];
        for one in [&a, &b, &known] {
            let heard = both_after(&side(one, 1), &side(&joint.history, 2), &gone);
            assert_eq!(heard.split, None);
        }
    }
    assert!(tried > 0);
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
        let removal = old.restated(&id(n + 100), true).expect("removed");
        let merged = both(&side(&edit, 1), &gone(&removal, 2));
        assert_eq!((merged.text, merged.split), (Whose::Ours, None));
        // Nor is it when it was restored since, or removed again.
        let restored = removal.restated(&id(n + 200), false).expect("restored");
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
    let removed = ours.restated(&id(21), true).expect("removed");
    let theirs = old.edited(&id(22)).expect("edited");
    let merged = both(&side(&theirs, 1), &gone(&removed, 2));
    assert_eq!(merged.text, Whose::Ours);
    let copy = copy_of(&merged.split.expect("kept"));
    assert_eq!(copy.memory_id(), id(20));
    // Another device settles the same text before it was removed. The two
    // copies are one memory with two first versions, and they merge into a
    // removed one.
    for n in 30..60 {
        let other = old.edited(&id(n)).expect("edited");
        let split = both(&side(&other, 3), &side(&ours, 2)).split.expect("kept");
        if split.text == Whose::Theirs {
            let there = copy_of(&split);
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
    let a = old.restated(&id(20), true).expect("removed");
    let b = old.restated(&id(21), true).expect("removed");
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
    let split = |merged: Merged| copy_of(&merged.split.expect("split"));
    let first = split(both(&side(&a, 1), &side(&b, 2)));
    let c = first.edited(&id(30)).expect("edited");
    let d = first.edited(&id(31)).expect("edited");
    let second = split(both(&side(&c, 3), &side(&d, 4)));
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
    let copy = copy_of(&settled.split.expect("split"));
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
        let removed = other.restated(&id(n + 100), true).expect("removed");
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

/// A memory removed on one device, while another only labelled it or took a
/// link out, stays removed: nothing else was done to its text.
#[test]
fn a_removal_beats_what_leaves_the_text_alone() {
    let old = started(10);
    for n in 20..40 {
        let removed = old.restated(&id(n), true).expect("removed");
        let labelled = old.restated(&id(n + 100), false).expect("labelled");
        for text in [1, 2] {
            let merged = both(&gone(&removed, 1), &side(&labelled, text));
            assert_eq!((merged.text, merged.split), (Whose::Ours, None));
        }
        // Two stores that had it before they were paired.
        let first = Version {
            changes: 1,
            ..version(&id(n + 200), &[])
        };
        let apart = History::of(&id(MEMORY), [first]).expect("a history");
        let merged = both(&gone(&apart, 1), &side(&old, 1));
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
    // A copy of more memories than one is split through, by one version or
    // by all of them.
    let from = |ns: std::ops::Range<u128>| ns.map(id).collect::<Vec<_>>();
    let copies = |one, other| {
        let mut all = roots();
        (all[0].split_from, all[1].split_from) = (one, other);
        all.push(version(&merge_id(memory, &a, &b), &[&a, &b]));
        History::of(memory, all)
    };
    assert!(copies(from(100..116), from(100..116)).is_ok());
    assert_eq!(
        copies(from(100..116), from(116..117)),
        Err(Fault::Origins(17))
    );
    assert_eq!(
        copies(from(100..117), vec![]),
        Err(Fault::Misshapen(a.clone()))
    );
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

/// Two devices edit the newest copy each time, for longer than anybody does:
/// it is settled all the same, and the copy names the nearest it came of.
#[test]
fn conflicts_of_conflicts_have_no_end() {
    let mut at = started(10);
    let mut line = vec![at.memory_id().to_owned()];
    for n in 0..40 {
        let [a, b] = [100, 101].map(|k| at.edited(&id(k + 2 * n)).expect("edited"));
        let split = both(&side(&a, 1), &side(&b, 2)).split;
        at = copy_of(&split.expect("one of them"));
        let nearest = &line[line.len().saturating_sub(8)..];
        assert_eq!(at.split_from(), nearest);
        line.push(at.memory_id().to_owned());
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
    assert_eq!(
        agree_id(&id(1), &id(2), &id(3)),
        "5M0SWH8A1RQF33TDJYMK7YZAN4"
    );
    assert_eq!(
        split_id(&id(1), &id(2), 1, &[id(3)]),
        "1QD4GV0CWNJW712R0264992TCX"
    );
}
