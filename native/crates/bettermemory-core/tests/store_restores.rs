//! Removals and restores that two devices of one owner make apart from an
//! edit, a forget or each other: the later one of what was known to its
//! device stands, on every device and wherever the text went meanwhile.
//!
//! Of two edits made apart, which one stands is drawn from the versions'
//! ids. So a history runs several times, and a failure says in how many of
//! them it went wrong.

mod common;

use std::collections::BTreeMap;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::received::Limits;
use bettermemory_core::store::writers::{Put, Relink};
use common::owner::{owner, sync, two, under, LIMITS};
use common::paired::{m, provider, Paired};
use serde_json::{json, Value};

/// How often a history runs, and one that ends in several ways.
const FEW: usize = 3;
const MANY: usize = 20;
const HALL: &str = "the kettle is in the hall";
const ATTIC: &str = "the kettle is in the attic";
const CELLAR: &str = "the kettle is in the cellar";
const SHELF: &str = "the kettle is on the shelf";

/// The devices.
const A: usize = 0;
const B: usize = 1;
const C: usize = 2;
const D: usize = 3;

impl Paired {
    fn says(&mut self, id: &str, body: &str, links: &Value) {
        let record = json!({"id": id, "body": body, "scopes": ["global"], "confidence": "high",
            "source": "explicit-statement", "links": links,
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        let memory = common::bulk::memory(&record);
        self.store
            .put_memory(&mut provider(), &memory, Put::default())
            .expect("put");
    }

    fn removes(&mut self, id: &str) {
        self.store
            .tombstone(&mut provider(), id, "stale", None, None)
            .expect("removed");
        self.tracks();
    }

    fn restores(&mut self, id: &str) {
        self.store
            .restore(&mut provider(), id, None, Relink::default())
            .expect("restored");
        self.tracks();
    }

    fn forgets(&mut self, id: &str) {
        self.store
            .forget(&mut provider(), &[id.to_owned()], Relink::default(), None)
            .expect("forgotten");
        self.tracks();
    }

    /// Give what was just done a version of its own.
    fn tracks(&mut self) {
        self.gives(&BTreeMap::new());
    }

    /// The text of every memory, and whether it is removed.
    fn bodies(&self) -> Vec<String> {
        self.texts(
            "SELECT body FROM memories \
             UNION ALL SELECT body || ' (removed)' FROM tombstones ORDER BY 1",
        )
    }

    /// Does the memory `id` say `body`?
    fn stands_at(&self, id: &str, body: &str) -> bool {
        let sql = format!(
            "SELECT id FROM (SELECT id, body FROM memories UNION ALL SELECT id, body \
             FROM tombstones) WHERE id = '{id}' AND body = '{body}'"
        );
        !self.texts(&sql).is_empty()
    }

    fn is_removed(&self, id: &str) -> bool {
        let sql = format!("SELECT id FROM tombstones WHERE id = '{id}'");
        !self.texts(&sql).is_empty()
    }

    fn conflicts(&self) -> Vec<String> {
        self.texts("SELECT a_id || ' ' || b_id || ' ' || status FROM conflicts ORDER BY 1")
    }
}

fn removed(body: &str) -> String {
    format!("{body} (removed)")
}

fn bodies<const N: usize>(of: [&str; N]) -> Vec<String> {
    of.map(str::to_owned).to_vec()
}

/// Everyone syncs with everyone, twice.
fn around(d: &mut [Paired]) {
    for _ in 0..2 {
        for a in 0..d.len() {
            for b in a + 1..d.len() {
                sync(d, a, b);
            }
        }
    }
}

/// What all of them hold once they have [`around`].
fn settled(d: &mut [Paired]) -> Vec<String> {
    around(d);
    let (first, heads, bodies) = (d[0].all(), d[0].heads(), d[0].bodies());
    for one in &mut *d {
        assert_eq!(one.all(), first);
        assert_eq!(one.heads(), heads);
        assert_eq!(one.bodies(), bodies);
        one.sound();
    }
    bodies
}

/// `n` devices that hold memory 1 at the hall.
fn at_the_hall(name: &str, n: usize) -> Vec<Paired> {
    let mut d = owner(&format!("restores-{name}"), n);
    d[A].write(1, HALL);
    for other in 1..n {
        sync(&mut d, A, other);
    }
    d
}

/// Run `history` until it came out `runs` times. It says what came out and
/// what was to, or nothing where the draw went the other way.
fn each(
    name: &str,
    (n, runs): (usize, usize),
    history: impl Fn(&mut [Paired]) -> Option<(Vec<String>, Vec<String>)>,
) {
    let (mut met, mut wrong) = (0, Vec::new());
    for run in 0.. {
        assert!(run < 20 * runs, "the draw never goes this way");
        let mut d = at_the_hall(&format!("{name}-{run}"), n);
        let Some((is, meant)) = history(&mut d) else {
            continue;
        };
        met += 1;
        if is != meant {
            wrong.push(is);
        }
        if met == runs {
            break;
        }
    }
    assert!(wrong.is_empty(), "{} of {met}: {wrong:#?}", wrong.len());
}

/// Two devices with memory 1, which links to memory 2. The first removes
/// it where `is_removed`, and both know.
fn linked(name: &str, is_removed: bool) -> Vec<Paired> {
    let mut d = owner(&format!("restores-{name}"), 2);
    d[A].write(2, "the ladder");
    let link = json!([{"type": "extends", "target_id": m(2), "note": "see there"}]);
    d[A].says(&m(1), HALL, &link);
    sync(&mut d, A, B);
    if is_removed {
        d[A].removes(&m(1));
        sync(&mut d, A, B);
    }
    d
}

#[test]
fn a_restore_stands_after_a_forgotten_link() {
    let mut d = linked("forget-restore", true);
    d[A].forgets(&m(2));
    d[A].restores(&m(1));
    assert_eq!(settled(&mut d), bodies([HALL]));
}

#[test]
fn a_restore_stands_before_a_forgotten_link() {
    let mut d = linked("restore-forget", true);
    d[A].restores(&m(1));
    d[A].forgets(&m(2));
    assert_eq!(settled(&mut d), bodies([HALL]));
}

#[test]
fn a_removal_stands_around_a_forgotten_link() {
    for forget_first in [true, false] {
        let mut d = linked(&format!("remove-{forget_first}"), false);
        if forget_first {
            d[A].forgets(&m(2));
        }
        d[A].removes(&m(1));
        if !forget_first {
            d[A].forgets(&m(2));
        }
        assert_eq!(settled(&mut d), [removed(HALL)]);
    }
}

/// B restored knowing every removal, and no removal knew of C's restore.
#[test]
fn a_restore_stands_over_the_removal_it_knew() {
    each("restored", (3, FEW), |d| {
        d[A].removes(&m(1));
        around(d);
        d[A].restores(&m(1));
        d[A].removes(&m(1));
        sync(d, A, B);
        d[B].restores(&m(1));
        d[C].restores(&m(1));
        sync(d, C, A);
        sync(d, A, B);
        Some((settled(d), bodies([HALL])))
    });
}

#[test]
fn a_removal_stands_over_the_restore_it_knew() {
    each("removed", (3, FEW), |d| {
        d[A].removes(&m(1));
        d[A].restores(&m(1));
        sync(d, A, B);
        d[B].removes(&m(1));
        d[C].removes(&m(1));
        sync(d, C, A);
        sync(d, A, B);
        Some((settled(d), vec![removed(HALL)]))
    });
}

/// A and B edit memory 1 apart, C has A's text, and A then does `more`.
/// C and B settle the two without knowing it. Did A's text stand there?
fn settled_without(d: &mut [Paired], more: impl Fn(&mut Paired)) -> bool {
    d[A].write(1, ATTIC);
    d[B].write(1, CELLAR);
    sync(d, A, C);
    more(&mut d[A]);
    sync(d, C, B);
    d[C].stands_at(&m(1), ATTIC)
}

#[test]
fn a_removal_reaches_the_copy_of_its_text() {
    each("copy", (3, FEW), |d| {
        if settled_without(d, |a| a.removes(&m(1))) {
            return None;
        }
        assert_eq!(d[C].bodies(), bodies([ATTIC, CELLAR]));
        sync(d, A, B);
        Some((settled(d), vec![removed(ATTIC), CELLAR.to_owned()]))
    });
}

#[test]
fn a_removal_stands_where_its_text_won() {
    each("winner", (3, FEW), |d| {
        if !settled_without(d, |a| a.removes(&m(1))) {
            return None;
        }
        assert_eq!(d[C].bodies(), bodies([ATTIC, CELLAR]));
        sync(d, A, B);
        Some((settled(d), vec![removed(ATTIC), CELLAR.to_owned()]))
    });
}

/// C removes the text, restores it and removes it again, and the copy hears
/// only of the first two. D removes it once. C's and D's meet before the
/// copy hears of either, and whichever of them stands, the last removal is
/// known.
#[test]
fn a_removal_reaches_the_copy_when_it_met_an_older_one() {
    each("two-removals", (4, 10), |d| {
        d[A].write(1, ATTIC);
        d[B].write(1, CELLAR);
        sync(d, A, C);
        sync(d, A, D);
        d[C].removes(&m(1));
        d[C].restores(&m(1));
        sync(d, A, C);
        sync(d, A, B);
        if d[A].stands_at(&m(1), ATTIC) {
            return None;
        }
        assert_eq!(d[A].bodies(), bodies([ATTIC, CELLAR]));
        d[C].removes(&m(1));
        d[D].removes(&m(1));
        sync(d, C, D);
        Some((settled(d), vec![removed(ATTIC), CELLAR.to_owned()]))
    });
}

/// D stands at A's text as it was long ago, while the text was removed or
/// restored since and then replaced. What D says of it is old, and no copy
/// that heard of more follows it.
#[test]
fn a_device_that_was_away_undoes_no_later_restore() {
    each("away-restored", (4, 6), |d| {
        d[A].write(1, ATTIC);
        d[A].removes(&m(1));
        sync(d, A, D);
        d[A].restores(&m(1));
        d[B].write(1, CELLAR);
        sync(d, A, C);
        sync(d, B, C);
        if d[C].stands_at(&m(1), ATTIC) {
            return None;
        }
        d[A].removes(&m(1));
        d[A].restores(&m(1));
        d[A].write(1, SHELF);
        sync(d, A, C);
        sync(d, C, D);
        Some((settled(d), bodies([ATTIC, CELLAR, SHELF])))
    });
}

#[test]
fn a_device_that_was_away_undoes_no_later_removal() {
    each("away-removed", (4, 6), |d| {
        d[A].write(1, ATTIC);
        sync(d, A, D);
        d[A].removes(&m(1));
        d[B].write(1, CELLAR);
        sync(d, A, C);
        sync(d, B, C);
        d[A].restores(&m(1));
        d[A].removes(&m(1));
        // Without a version that says so.
        d[A].store
            .restore(&mut provider(), &m(1), None, Relink::default())
            .expect("restored");
        d[A].write(1, SHELF);
        sync(d, A, C);
        sync(d, C, D);
        let is = vec![removed(ATTIC), CELLAR.to_owned(), SHELF.to_owned()];
        Some((settled(d), is))
    });
}

/// A removed text never stands against one that is not, so there is one way.
/// C holds the attic as a copy that heard less than C knows, D stands at it as
/// an earlier removal or restore left it. The copy hears the last one, and not
/// what D says.
fn a_copy_hears_the_last(name: &str, last_removed: bool) {
    each(name, (4, FEW), |d| {
        d[A].write(1, ATTIC);
        d[B].write(1, CELLAR);
        if last_removed {
            d[A].removes(&m(1));
            sync(d, A, C);
            d[A].restores(&m(1));
            sync(d, A, D);
            d[A].removes(&m(1));
            sync(d, B, C);
            // The next version says this restore and the edit at once.
            d[A].store
                .restore(&mut provider(), &m(1), None, Relink::default())
                .expect("restored");
        } else {
            sync(d, A, C);
            d[A].removes(&m(1));
            sync(d, A, D);
            d[A].restores(&m(1));
            sync(d, B, C);
            if d[C].stands_at(&m(1), ATTIC) {
                return None;
            }
        }
        d[A].write(1, SHELF);
        sync(d, A, C);
        let attic = |mut of: Vec<String>| {
            of.retain(|body| body.starts_with(ATTIC));
            of
        };
        let before = attic(d[C].bodies());
        sync(d, C, D);
        assert_eq!(attic(d[C].bodies()), before);
        Some((attic(settled(d)), before))
    });
}

#[test]
fn an_old_removal_does_not_reach_a_copy_that_heard_less() {
    a_copy_hears_the_last("less-removed", false);
}

#[test]
fn an_old_restore_does_not_reach_a_copy_that_heard_less() {
    a_copy_hears_the_last("less-restored", true);
}

/// C has the attic as a copy, and hears with the shelf what was done to it in
/// memory 1 meanwhile. What its owner does to the copy then is done after all
/// that, though the copy itself had heard of none of it: D, which was away,
/// does not undo it.
fn the_last_word(d: &mut [Paired]) -> Option<(Vec<String>, Vec<String>)> {
    sync(d, B, C);
    if d[C].stands_at(&m(1), ATTIC) {
        return None;
    }
    if !d[A].bodies().contains(&ATTIC.to_owned()) {
        // The next version says this restore and the edit at once.
        d[A].store
            .restore(&mut provider(), &m(1), None, Relink::default())
            .expect("restored");
    }
    d[A].write(1, SHELF);
    sync(d, A, C);
    let attic = |mut of: Vec<String>| {
        of.retain(|body| body.starts_with(ATTIC));
        of
    };
    let sql = |table: &str| format!("SELECT id FROM {table} WHERE body = '{ATTIC}'");
    let meant = if let [copy] = &d[C].texts(&sql("memories"))[..] {
        d[C].removes(copy);
        vec![removed(ATTIC)]
    } else {
        let copy = d[C].texts(&sql("tombstones")).remove(0);
        d[C].restores(&copy);
        vec![ATTIC.to_owned()]
    };
    assert_eq!(attic(d[C].bodies()), meant);
    sync(d, C, D);
    Some((attic(settled(d)), meant))
}

#[test]
fn a_removed_copy_does_not_come_back_from_an_older_removal() {
    each("word-removed", (4, FEW), |d| {
        d[A].write(1, ATTIC);
        d[B].write(1, CELLAR);
        sync(d, A, C);
        d[A].removes(&m(1));
        sync(d, A, D);
        d[A].restores(&m(1));
        the_last_word(d)
    });
}

#[test]
fn a_removed_copy_does_not_come_back_from_an_older_restore() {
    each("word-restored", (4, FEW), |d| {
        d[A].write(1, ATTIC);
        d[B].write(1, CELLAR);
        sync(d, A, C);
        d[A].removes(&m(1));
        d[A].restores(&m(1));
        sync(d, A, D);
        the_last_word(d)
    });
}

#[test]
fn a_restored_copy_does_not_go_with_an_older_restore() {
    each("word-in-force", (4, FEW), |d| {
        d[A].write(1, ATTIC);
        d[B].write(1, CELLAR);
        d[A].removes(&m(1));
        sync(d, A, C);
        d[A].restores(&m(1));
        sync(d, A, D);
        d[A].removes(&m(1));
        the_last_word(d)
    });
}

/// The line breaks once D has `id` of what C sends, or whoever `from` is.
fn only(d: &mut [Paired], from: usize, id: &str) {
    let mut sent = d[from].gives(&d[D].heads());
    let is_it = |row: &PyValue| row.get("memory_id") == Some(&PyValue::str(id));
    sent.memories.retain(is_it);
    assert_eq!(sent.memories.len(), 1);
    d[D].takes(&sent);
}

/// The id of the copy that `at` made of the attic, where it did.
fn copy_at(at: &Paired) -> Option<String> {
    let sql = format!("SELECT id FROM memories WHERE body = '{ATTIC}'");
    at.texts(&sql).into_iter().find(|id| *id != m(1))
}

/// A and E wrote the same words, and E removed and restored its own. The copy
/// is of A's, and its owner on D has heard of what E did.
#[test]
fn a_removed_copy_stays_removed_where_two_wrote_its_text() {
    const E: usize = 4;
    each("twins", (5, FEW), |d| {
        d[A].write(1, ATTIC);
        sync(d, A, C);
        d[E].write(1, ATTIC);
        d[E].tracks();
        d[E].removes(&m(1));
        d[E].restores(&m(1));
        d[B].write(1, CELLAR);
        sync(d, A, B);
        let copy = copy_at(&d[A])?;
        only(d, A, &copy);
        sync(d, C, E);
        sync(d, B, C);
        if d[C].stands_at(&m(1), ATTIC) {
            return None;
        }
        only(d, C, &m(1));
        d[D].removes(&copy);
        sync(d, C, D);
        assert!(d[D].bodies().contains(&removed(ATTIC)));
        around(d);
        Some((
            vec![d[D].is_removed(&copy).to_string()],
            vec!["true".to_owned()],
        ))
    });
}

/// D has the copy of the attic, removed and restored since, and stands at the
/// attic in memory 1 as well, which lost to the cellar elsewhere. Its owner
/// does `acts` to memory 1 and the copy, some with no exchange between them.
/// Is the attic in force on all of them in the end?
fn one_text_twice(name: &str, acts: impl Fn(&mut Paired, &str), in_force: bool) {
    each(name, (4, FEW), |d| {
        d[A].write(9, "a room");
        let link = json!([{"type": "extends", "target_id": m(9), "note": "n"}]);
        d[A].says(&m(1), ATTIC, &link);
        sync(d, A, D);
        d[B].write(1, CELLAR);
        sync(d, A, B);
        let copy = copy_at(&d[A])?;
        d[A].removes(&copy);
        d[A].restores(&copy);
        only(d, A, &copy);
        acts(&mut d[D], &copy);
        let is = |d: &Paired| d.bodies().contains(&ATTIC.to_owned());
        sync(d, A, D);
        assert_eq!(is(&d[D]), in_force);
        settled(d);
        let ends = d.iter().map(|one| is(one).to_string()).collect();
        Some((ends, vec![in_force.to_string(); 4]))
    });
}

/// Before the next version is made.
fn removes_only(d: &mut Paired, id: &str) {
    d.store
        .tombstone(&mut provider(), id, "stale", None, None)
        .expect("removed");
}

fn restores_only(d: &mut Paired, id: &str) {
    d.store
        .restore(&mut provider(), id, None, Relink::default())
        .expect("restored");
}

/// They are one text, and it was removed.
#[test]
fn a_text_that_stands_twice_is_removed_once() {
    one_text_twice("once-memory", |d, _| d.removes(&m(1)), false);
    one_text_twice("once-copy", Paired::removes, false);
}

#[test]
fn a_text_that_stands_twice_goes_when_both_are_removed() {
    let one_by_one = |d: &mut Paired, copy: &str| {
        d.removes(&m(1));
        d.removes(copy);
    };
    one_text_twice("both", one_by_one, false);
    let at_once = |d: &mut Paired, copy: &str| {
        removes_only(d, copy);
        removes_only(d, &m(1));
        d.tracks();
    };
    one_text_twice("both-at-once", at_once, false);
}

#[test]
fn a_text_that_was_restored_in_one_place_stands() {
    // The next exchange gives them their versions, or a forget before it.
    for way in ["next", "forget"] {
        let versions = |d: &mut Paired| match way {
            "forget" => d.forgets(&m(9)),
            _ => d.tracks(),
        };
        let the_copy = |d: &mut Paired, copy: &str| {
            d.removes(copy);
            removes_only(d, &m(1));
            restores_only(d, copy);
            versions(d);
        };
        one_text_twice(&format!("swap-copy-{way}"), the_copy, true);
        let the_memory = |d: &mut Paired, copy: &str| {
            d.removes(&m(1));
            restores_only(d, &m(1));
            removes_only(d, copy);
            versions(d);
        };
        one_text_twice(&format!("swap-memory-{way}"), the_memory, true);
    }
}

/// The copy came to D removed, and a line that broke left memory 1 as it was.
/// Its owner restores that after the copy was heard of.
#[test]
fn a_restore_is_done_after_all_that_was_done_to_the_copy() {
    each("after-restore", (4, FEW), |d| {
        d[A].write(1, ATTIC);
        sync(d, A, D);
        d[D].removes(&m(1));
        d[B].write(1, CELLAR);
        sync(d, A, B);
        let copy = copy_at(&d[A])?;
        d[A].removes(&copy);
        d[A].restores(&copy);
        d[A].removes(&copy);
        only(d, A, &copy);
        d[D].restores(&m(1));
        sync(d, A, D);
        let mut is = settled(d);
        is.retain(|body| body.starts_with(ATTIC));
        is.dedup();
        Some((is, vec![ATTIC.to_owned()]))
    });
}

/// D and E stand alike, and read one message in two orders.
#[test]
fn a_copy_that_comes_before_its_memory_hears_the_last() {
    const E: usize = 4;
    each("order", (5, FEW), |d| {
        d[A].write(1, ATTIC);
        d[B].write(1, CELLAR);
        for other in [C, D, E] {
            sync(d, A, other);
        }
        sync(d, B, C);
        if d[C].stands_at(&m(1), ATTIC) {
            return None;
        }
        d[A].removes(&m(1));
        d[A].store
            .restore(&mut provider(), &m(1), None, Relink::default())
            .expect("restored");
        d[A].write(1, SHELF);
        sync(d, A, C);
        let heads = d[D].heads();
        let mut sent = d[C].gives(&heads);
        d[D].takes(&sent);
        sent.memories.reverse();
        d[E].takes(&sent);
        Some((d[D].bodies(), d[E].bodies()))
    });
}

#[test]
fn a_restore_reaches_the_removed_copy_of_its_text() {
    each("removed-copy", (3, FEW), |d| {
        d[A].write(1, ATTIC);
        d[A].removes(&m(1));
        d[B].write(1, CELLAR);
        sync(d, A, C);
        d[A].restores(&m(1));
        sync(d, C, B);
        assert_eq!(d[C].bodies(), [removed(ATTIC), CELLAR.to_owned()]);
        sync(d, A, B);
        Some((settled(d), bodies([ATTIC, CELLAR])))
    });
}

/// C kept A's text as a copy before it heard that A replaced it. The copy is
/// a memory of its own by then, listed as a conflict, and could have been
/// edited: no edit of another takes it away. So the old text stays beside the
/// new one, for its owner to remove.
#[test]
fn a_replaced_text_stays_where_it_was_kept() {
    each("old-copy", (3, FEW), |d| {
        if settled_without(d, |a| a.write(1, SHELF)) {
            return None;
        }
        sync(d, A, B);
        Some((settled(d), bodies([ATTIC, CELLAR, SHELF])))
    });
}

#[test]
fn a_replaced_text_does_not_come_back_where_it_won() {
    each("old-winner", (3, FEW), |d| {
        if !settled_without(d, |a| a.write(1, SHELF)) {
            return None;
        }
        sync(d, A, B);
        Some((settled(d), bodies([CELLAR, SHELF])))
    });
}

/// Two pairs settle the same two edits, one of them knowing of a removal.
/// Each may keep another text at the memory and the rest as a copy, and then
/// one text ends as two memories. Neither is lost, the removal is not undone,
/// and the two are listed as a conflict.
#[test]
fn a_removal_stands_when_two_pairs_settled_its_text() {
    each("twice", (4, MANY), |d| {
        d[A].write(1, ATTIC);
        d[B].write(1, CELLAR);
        sync(d, A, D);
        sync(d, B, C);
        d[C].removes(&m(1));
        sync(d, C, D);
        sync(d, A, B);
        let mut is = settled(d);
        is.dedup();
        Some((is, vec![ATTIC.to_owned(), removed(CELLAR)]))
    });
}

/// The copy reaches C before the memory it was split off, which C still has
/// as removed then.
#[test]
fn a_device_that_removed_a_memory_lists_its_conflict() {
    each("listed", (3, FEW), |d| {
        d[C].removes(&m(1));
        d[A].write(1, ATTIC);
        d[B].write(1, CELLAR);
        sync(d, A, B);
        sync(d, C, A);
        for one in [A, C] {
            assert_eq!(d[one].bodies(), bodies([ATTIC, CELLAR]));
        }
        assert_eq!(d[A].conflicts().len(), 1);
        settled(d);
        Some((d[C].conflicts(), d[A].conflicts()))
    });
}

/// B takes no text as long as A's, so the two never hold the same. A can take
/// B's.
fn edit_of_a_low_limit(name: &str, b_calls: bool) {
    let low = Limits {
        max_content_bytes: 100,
        ..LIMITS
    };
    each(name, (2, FEW), |d| {
        d[A].write(1, &"the attic ".repeat(20));
        d[B].write(1, CELLAR);
        for _ in 0..3 {
            let (a, b) = two(d, A, B);
            let ends = if b_calls {
                under(b, a, usize::MAX, 1 << 20, [low, LIMITS])
            } else {
                under(a, b, usize::MAX, 1 << 20, [LIMITS, low])
            };
            assert!(ends.iter().all(|(ended, _)| ended.is_ok()), "{ends:?}");
        }
        let mut is = d[A].bodies();
        is.retain(|body| body == CELLAR);
        Some((is, bodies([CELLAR])))
    });
}

#[test]
fn an_edit_arrives_when_a_device_with_a_lower_limit_calls() {
    edit_of_a_low_limit("low-calls", true);
}

#[test]
fn an_edit_arrives_when_a_device_with_a_lower_limit_is_called() {
    edit_of_a_low_limit("low-called", false);
}

/// The label says where the text came from, and a rule is only enforced where
/// it was not another device. Who removes or restores a memory wrote nothing.
#[test]
fn a_restore_elsewhere_leaves_the_label_of_its_writer() {
    let mut d = owner("label", 3);
    let label = |d: &Paired| {
        d.texts("SELECT provenance FROM memories UNION ALL SELECT provenance FROM tombstones")
    };
    d[A].write(1, ATTIC);
    sync(&mut d, A, B);
    d[B].removes(&m(1));
    sync(&mut d, A, B);
    assert_eq!([label(&d[A]), label(&d[B])], [["local"], ["synced"]]);
    // A restore is this store's own word, as in a store that is not paired.
    d[B].restores(&m(1));
    sync(&mut d, B, C);
    sync(&mut d, C, A);
    assert_eq!(
        [A, B, C].map(|n| label(&d[n]).concat()),
        ["local", "local", "synced"]
    );
    d[B].write(1, CELLAR);
    sync(&mut d, A, B);
    assert_eq!([label(&d[A]), label(&d[B])], [["synced"], ["local"]]);
}

/// The device that restores a copy lists it beside its memory, as those do
/// that hear of it.
#[test]
fn a_restored_copy_is_listed_where_it_was_restored() {
    let mut d = owner("listed", 2);
    d[A].write(1, ATTIC);
    sync(&mut d, A, B);
    d[A].write(1, SHELF);
    d[B].write(1, CELLAR);
    sync(&mut d, A, B);
    let ids = d[A].texts("SELECT id FROM memories");
    let copy = ids.into_iter().find(|id| *id != m(1)).expect("a copy");
    for (at, id) in [(A, copy.clone()), (B, m(1))] {
        for one in &mut d {
            one.store
                .connection()
                .execute("DELETE FROM conflicts", [])
                .expect("none");
        }
        d[at].removes(&id);
        assert_eq!(d[at].conflicts(), Vec::<String>::new());
        d[at].restores(&id);
        assert_eq!(d[at].conflicts().len(), 1, "{id}");
    }
}
