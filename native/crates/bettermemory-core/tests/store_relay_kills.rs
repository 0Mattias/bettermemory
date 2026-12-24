//! A text that loses a conflict on one device is still the only copy another
//! device has of its own edit. What reviews found of its way there through
//! devices that did not get, or did not take, the memory that keeps it.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{answer, call, Allowed, Report};
use bettermemory_core::store::received::{Limits, Took};
use bettermemory_core::store::writers::{Put, Relink};
use common::owner::{line, owner, two, Ended, LIMITS};
use common::paired::{m, provider, Paired};
use serde_json::json;

const NOW: usize = usize::MAX;

/// `a` calls `b` over a line that carries `bytes`.
fn meet(d: &mut [Paired], a: usize, b: usize, bytes: usize, limits: [Limits; 2]) -> [Ended; 2] {
    let (left, right) = two(d, a.min(b), a.max(b));
    let (x, y) = if a < b { (left, right) } else { (right, left) };
    let (mut one, mut other) = line(bytes);
    std::thread::scope(|scope| {
        let heard = scope.spawn(move || {
            let mut clock = provider();
            let lent = &mut (&mut y.store, &mut clock as &mut dyn Provider);
            answer(lent, &mut other, limits[1])
        });
        let mut clock = provider();
        let lent = &mut (&mut x.store, &mut clock as &mut dyn Provider);
        let said = call(lent, &mut one, limits[0], &Allowed::default());
        drop(one);
        [said, heard.join().expect("answers")]
    })
}

fn well(ends: [Ended; 2]) -> [Report; 2] {
    ends.map(|end| end.expect("well"))
}

fn both(d: &mut [Paired], a: usize, b: usize) -> [Report; 2] {
    well(meet(d, a, b, NOW, [LIMITS; 2]))
}

impl Paired {
    fn bodies(&self) -> Vec<String> {
        self.texts("SELECT body FROM memories ORDER BY body")
    }
    fn says(&self, body: &str) -> bool {
        self.bodies().iter().any(|b| b == body)
    }
    fn stands(&self, n: u64) -> String {
        self.texts(&format!("SELECT body FROM memories WHERE id = '{}'", m(n)))
            .concat()
    }
    fn write_id(&mut self, id: &str, body: &str) {
        let record = json!({"id": id, "body": body, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement",
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        let record = common::bulk::memory(&record);
        self.store
            .put_memory(&mut provider(), &record, Put::default())
            .expect("put");
    }
    /// A label is a version of the memory, and no text of its own.
    fn label(&mut self, n: u64) {
        let label = json!({"door": "x", "id": m(n), "tools": ["web"], "owner_lines": []});
        self.event("outside_input", &label);
    }
    fn forget(&mut self, id: &str) {
        self.store
            .forget_missing_ok(&mut provider(), &[id.to_owned()], Relink::default(), None)
            .expect("forgotten");
    }
}

const HERS: &str = "the edit made on d0";

/// The first device stands at its own edit and has the second's as a copy,
/// from the fourth. The second has heard nothing.
fn apart(name: &str, mine: &str) -> Vec<Paired> {
    for n in 0.. {
        let mut d = owner(&format!("{name}-{n}"), 4);
        d[0].write(1, "the kettle is in the hall");
        both(&mut d, 0, 1);
        both(&mut d, 0, 3);
        d[1].write(1, mine);
        both(&mut d, 1, 3);
        d[0].write(1, HERS);
        both(&mut d, 0, 3);
        // Which of two edits stands is drawn, and with it the copy's id. It is
        // to come after every other here: try again.
        let copy = d[0].texts("SELECT max(id) FROM memories").concat();
        if d[0].stands(1) == HERS && copy > m(8) {
            assert!(d[0].says(mine) && d[1].bodies().len() == 1);
            return d;
        }
    }
    unreachable!()
}

/// The one between them takes no text that long, and refuses the copy.
#[test]
fn an_edit_outlives_a_device_that_refuses_its_copy() {
    let mine = format!("the edit made on d1 {}", "word ".repeat(100));
    let mut d = apart("rl-low", &mine);
    let low = Limits {
        max_content_bytes: 200,
        ..LIMITS
    };
    let ends = well(meet(&mut d, 0, 2, NOW, [LIMITS, low]));
    assert_eq!(ends[0].refused_there.len(), 1);
    for _ in 0..2 {
        well(meet(&mut d, 1, 2, NOW, [LIMITS, low]));
        assert!(d[1].says(&mine) && d[1].stands(1) == HERS);
        d[1].sound();
    }
    // It is the same copy that the others have.
    for _ in 0..2 {
        both(&mut d, 1, 0);
    }
    assert!(both(&mut d, 1, 0)[0].same);
    assert_eq!(d[0].all(), d[1].all());
    assert_eq!(d[0].bodies().len(), 2);
}

/// The one between them is new, and its first exchange broke off after the
/// memory and before the copy.
#[test]
fn an_edit_outlives_an_exchange_that_broke() {
    let mine = "the edit made on d1";
    let mut d = apart("rl-cut", mine);
    for n in 2..8 {
        d[0].write(n, &format!("filler {n} {}", "x".repeat(400_000)));
    }
    let large = Limits {
        max_content_bytes: 1_000_000,
        ..LIMITS
    };
    assert!(meet(&mut d, 0, 2, 1_300_000, [large; 2])[0].is_err());
    assert!(d[2].stands(1) == HERS && !d[2].says(mine));
    well(meet(&mut d, 1, 2, NOW, [large; 2]));
    assert!(d[1].says(mine));
    well(meet(&mut d, 1, 0, NOW, [large; 2]));
    well(meet(&mut d, 2, 0, NOW, [large; 2]));
    assert_eq!(d[0].all(), d[1].all());
    assert_eq!(d[0].all(), d[2].all());
}

/// It was removed there meanwhile: the copy is what it was, removed.
#[test]
fn a_removed_edit_outlives_it_too() {
    let mine = format!("the edit made on d1 {}", "word ".repeat(100));
    let mut d = apart("rl-gone", &mine);
    let low = Limits {
        max_content_bytes: 200,
        ..LIMITS
    };
    well(meet(&mut d, 0, 2, NOW, [LIMITS, low]));
    d[1].store
        .tombstone(&mut provider(), &m(1), "stale", None, None)
        .expect("removed");
    well(meet(&mut d, 1, 2, NOW, [LIMITS, low]));
    assert_eq!(d[1].stands(1), HERS);
    assert_eq!(d[1].texts("SELECT body FROM tombstones"), [mine.as_str()]);
    for _ in 0..2 {
        both(&mut d, 1, 0);
    }
    assert!(both(&mut d, 1, 0)[0].same);
    assert_eq!(d[0].all(), d[1].all());
    d[1].sound();
}

/// Its owner forgot the copy, and the one between them says so: nothing is
/// kept, and nothing is left of it.
#[test]
fn an_edit_that_was_forgotten_is_not_kept() {
    let mine = "the edit made on d1 zqminezq";
    let mut d = apart("rl-forgot", mine);
    let copy = d[0].texts(&format!("SELECT id FROM memories WHERE body = '{mine}'"));
    d[0].store
        .forget_missing_ok(&mut provider(), &copy, Relink::default(), None)
        .expect("forgotten");
    both(&mut d, 0, 2);
    both(&mut d, 1, 2);
    assert_eq!(d[1].bodies(), [HERS]);
    assert_eq!(d[1].holds("zqminezq"), 0);
    d[1].sound();
}

/// Two devices typed the same words, and a third settled that and went on.
/// No device has a copy of what both said.
#[test]
fn words_typed_twice_leave_no_copy() {
    let mut d = owner("rl-same", 4);
    d[0].write(1, "the kettle is in the hall");
    for b in 1..4 {
        both(&mut d, 0, b);
    }
    d[0].write(1, "the kettle is in the attic");
    d[1].write(1, "the kettle is in the attic");
    both(&mut d, 0, 3);
    both(&mut d, 1, 3);
    d[3].write(1, "the kettle is gone");
    both(&mut d, 2, 3);
    for a in [0, 1] {
        both(&mut d, a, 2);
        assert_eq!(d[a].bodies(), ["the kettle is gone"]);
    }
}

/// The copy came first, as it does, and is not said to be a conflict again
/// once its owner has seen to it.
#[test]
fn a_copy_that_is_here_is_left_as_it_is() {
    let mine = "the edit made on d1";
    let mut d = apart("rl-here", mine);
    let ends = both(&mut d, 1, 0);
    let settled = |took: &Took| matches!(took, Took::Settled { .. });
    assert!(!ends[0].took.values().any(settled), "{ends:?}");
    assert_eq!(d[1].texts("SELECT id FROM conflicts").len(), 1);
    assert_eq!(d[0].all(), d[1].all());
}

const WORDS: &str = "the kettle is in the attic zqwordzq";
const THIRD: &str = "the kettle is in the cellar";

impl Paired {
    fn times(&self, body: &str) -> usize {
        self.bodies().iter().filter(|b| *b == body).count()
    }
}

/// The first two typed the same words, the third heard both, and the edit
/// of the fourth then stood over them. The second has heard nothing, and the
/// others keep the words under the first one's edit, whose id this gives.
fn typed_twice(name: &str) -> (Vec<Paired>, String) {
    for n in 0.. {
        let mut d = owner(&format!("{name}-{n}"), 4);
        d[0].write(1, "the kettle is in the hall");
        for b in 1..4 {
            both(&mut d, 0, b);
        }
        d[0].write(1, WORDS);
        d[1].write(1, WORDS);
        d[3].write(1, THIRD);
        both(&mut d, 1, 2);
        let own = d[1].heads()[&m(1)].clone();
        both(&mut d, 0, 2);
        assert_eq!(d[2].bodies(), [WORDS]);
        both(&mut d, 2, 3);
        let copy = d[2]
            .texts(&format!("SELECT id FROM memories WHERE body = '{WORDS}'"))
            .concat();
        // Which stands, and under which id the words are kept, is drawn.
        if d[2].stands(1) == THIRD && copy != own {
            assert_eq!(d[1].bodies(), [WORDS]);
            return (d, copy);
        }
    }
    unreachable!()
}

/// One copy of the words is enough, also for the device that typed them
/// under another id.
#[test]
fn words_typed_twice_that_lost_are_kept_once() {
    let (mut d, _) = typed_twice("rl-once");
    for (a, b) in [(1, 2), (0, 1), (1, 3), (0, 2)] {
        both(&mut d, a, b);
        assert_eq!((d[a].times(WORDS), d[b].times(WORDS)), (1, 1));
    }
    assert_eq!(d[1].texts("SELECT id FROM conflicts").len(), 1);
}

/// And once they are forgotten, they are for that device too.
#[test]
fn words_typed_twice_and_forgotten_stay_so() {
    let (mut d, copy) = typed_twice("rl-gone-twice");
    d[2].store
        .forget_missing_ok(&mut provider(), &[copy], Relink::default(), None)
        .expect("forgotten");
    for (a, b) in [(0, 2), (2, 3), (1, 2), (0, 2), (2, 3)] {
        both(&mut d, a, b);
    }
    for (at, one) in d.iter().enumerate() {
        assert_eq!(one.holds("zqwordzq"), 0, "{at}");
        assert_eq!(one.bodies(), [THIRD]);
    }
}

/// Somebody went on from those words, so nobody keeps them.
#[test]
fn words_typed_twice_and_gone_on_from_leave_no_copy() {
    for n in 0..6 {
        let mut d = owner(&format!("rl-on-{n}"), 4);
        d[0].write(1, "the kettle is in the hall");
        for b in 1..4 {
            both(&mut d, 0, b);
        }
        d[0].write(1, WORDS);
        d[1].write(1, WORDS);
        both(&mut d, 1, 3);
        both(&mut d, 0, 2);
        d[0].write(1, "the kettle is gone");
        both(&mut d, 2, 3);
        both(&mut d, 0, 2);
        let there = d[2].times(WORDS);
        both(&mut d, 1, 2);
        assert_eq!((d[1].times(WORDS), d[2].times(WORDS)), (there, there));
    }
}

/// Four devices held the same memories before they were paired, and one had
/// gone on from them. Each old text is kept once, and forgotten for all.
#[test]
fn a_text_from_before_the_pairing_is_kept_once() {
    let old = |n: u64| format!("the kettle {n} is in the hall");
    let mut d = owner("rl-before", 4);
    for one in &mut d {
        for n in 1..=12 {
            one.write(n, &old(n));
        }
    }
    for n in 1..=12 {
        d[3].write(n, &format!("moved {n}"));
    }
    for (a, b) in [(1, 2), (0, 2), (0, 3)] {
        both(&mut d, a, b);
    }
    let moved: Vec<u64> = (1..=12)
        .filter(|n| d[0].stands(*n).starts_with("moved"))
        .collect();
    let (gone, kept) = moved.split_at(moved.len() / 2);
    for n in gone {
        let copy = format!("SELECT id FROM memories WHERE body = '{}'", old(*n));
        let copy = d[0].texts(&copy);
        assert_eq!(copy.len(), 1);
        d[0].store
            .forget_missing_ok(&mut provider(), &copy, Relink::default(), None)
            .expect("forgotten");
    }
    for (a, b) in [(0, 3), (0, 1), (1, 2), (1, 3), (0, 1)] {
        both(&mut d, a, b);
    }
    for one in &d {
        assert!(gone.iter().all(|n| one.times(&old(*n)) == 0));
        assert!(kept.iter().all(|n| one.times(&old(*n)) == 1));
    }
}

/// The first two typed the same words. The second has heard both edits from
/// the third and stands at them, and the first lost its own to the fourth's
/// and keeps it as a copy, whose id this gives.
fn knows_both(name: &str) -> (Vec<Paired>, String) {
    for n in 0.. {
        let mut d = owner(&format!("{name}-{n}"), 4);
        d[0].write(1, "the kettle is in the hall");
        for b in 1..4 {
            both(&mut d, 0, b);
        }
        d[0].write(1, WORDS);
        d[1].write(1, WORDS);
        d[3].write(1, THIRD);
        both(&mut d, 0, 2);
        d[1].gives(&BTreeMap::new());
        let own = d[1].heads()[&m(1)].clone();
        both(&mut d, 1, 2);
        let agreed = d[1].heads()[&m(1)].clone();
        let keeps = d[1].texts(&format!(
            "SELECT id FROM versions WHERE id = '{agreed}' AND parents_json LIKE '[\"{own}\"%'"
        ));
        both(&mut d, 0, 3);
        // Which stands is drawn, twice.
        if d[0].stands(1) == THIRD && !keeps.is_empty() {
            assert_eq!(d[1].bodies(), [WORDS]);
            let copy = d[0].texts(&format!("SELECT id FROM memories WHERE body = '{WORDS}'"));
            return (d, copy.concat());
        }
    }
    unreachable!()
}

/// The words lose once more, now those of the other edit, which no copy has:
/// the one there is can be changed on a device that never heard of these.
#[test]
fn words_typed_apart_that_lose_apart_are_each_kept() {
    let mut won = BTreeSet::new();
    for n in 0..6 {
        let (mut d, copy) = knows_both(&format!("rl-two-{n}"));
        for (a, b) in [(0, 1), (0, 2), (0, 3), (0, 1)] {
            both(&mut d, a, b);
        }
        let stands = d[0].stands(1);
        for one in &d {
            // The copy, and the memory at them or a copy of the other edit.
            assert_eq!(one.times(WORDS), 2);
            let kept = one.texts(&format!("SELECT body FROM memories WHERE id = '{copy}'"));
            assert_eq!(kept, [WORDS]);
        }
        won.insert(stands);
        if won.len() == 2 {
            return;
        }
    }
}

/// They were forgotten under one of them: they lose, and are nowhere.
#[test]
fn words_forgotten_under_one_id_are_under_the_other() {
    for n in 0..3 {
        let (mut d, copy) = knows_both(&format!("rl-back-{n}"));
        d[0].store
            .forget_missing_ok(&mut provider(), &[copy], Relink::default(), None)
            .expect("forgotten");
        for (a, b) in [(0, 1), (0, 2), (0, 3), (0, 1)] {
            both(&mut d, a, b);
        }
        for one in &d {
            assert_eq!(one.bodies(), [THIRD]);
            assert_eq!(one.holds("zqwordzq"), 0);
        }
    }
}

/// A device that heard of the forget alone still stands at them, and nothing
/// is left once its owner replaces them.
#[test]
fn words_forgotten_under_one_id_go_when_they_are_replaced() {
    let (mut d, copy) = knows_both("rl-trace");
    d[0].store
        .forget_missing_ok(&mut provider(), &[copy], Relink::default(), None)
        .expect("forgotten");
    let mut sent = d[0].gives(&BTreeMap::new());
    sent.memories.clear();
    d[1].takes(&sent);
    assert_eq!(d[1].bodies(), [WORDS]);
    d[1].write(1, "the kettle is gone");
    d[1].gives(&BTreeMap::new());
    d[1].store.clear_residue();
    assert_eq!(d[1].holds("zqwordzq"), 0);
    d[1].sound();
}

/// A copy made apart on two devices has two first versions. Its words were
/// put back once and then replaced, which is no conflict that they lost.
#[test]
fn the_first_text_of_a_copy_that_was_replaced_is_not_kept() {
    for n in 0.. {
        let mut d = owner(&format!("rl-root-{n}"), 5);
        d[0].write(1, "the kettle is in the hall");
        for b in 1..5 {
            both(&mut d, 0, b);
        }
        d[1].write(1, WORDS);
        both(&mut d, 1, 2);
        // The third labels it, which is a version and no text of its own.
        d[2].label(1);
        d[0].write(1, THIRD);
        both(&mut d, 0, 3);
        both(&mut d, 0, 1);
        if d[0].stands(1) != THIRD {
            continue;
        }
        both(&mut d, 2, 3);
        if d[2].stands(1) != THIRD || d[3].times(WORDS) != 1 {
            continue;
        }
        let copy = d[0]
            .texts(&format!("SELECT id FROM memories WHERE body = '{WORDS}'"))
            .concat();
        let write = |one: &mut Paired, body: &str| one.write_id(&copy, body);
        both(&mut d, 0, 4);
        write(&mut d[2], "another text");
        both(&mut d, 2, 3);
        write(&mut d[2], WORDS);
        both(&mut d, 2, 4);
        both(&mut d, 0, 3);
        both(&mut d, 0, 4);
        assert_eq!(d[0].times(WORDS), 1);
        write(&mut d[4], "replaced on purpose");
        for (a, b) in [(2, 4), (0, 2), (0, 1), (0, 3), (0, 4)] {
            both(&mut d, a, b);
        }
        for one in &d {
            assert_eq!(one.times(WORDS), 0, "{:?}", one.bodies());
        }
        return;
    }
}

/// What the third device has that heard none of the rest, besides the words
/// under the first one's edit.
#[derive(Clone, Copy, Debug)]
enum Away {
    /// A label on them.
    Labelled,
    /// An edit of its own that says the same, which the fourth device found
    /// to be so.
    Typed,
}

/// The first device's words lost to the second's text, and are the copy that
/// this names. The third one is away.
fn lost_while_away(name: &str, away: Away) -> (Vec<Paired>, String) {
    for n in 0.. {
        let mut d = owner(&format!("{name}-{away:?}-{n}"), 4);
        d[0].write(1, "the kettle is in the hall");
        for b in 1..4 {
            both(&mut d, 0, b);
        }
        d[0].write(1, WORDS);
        d[1].write(1, THIRD);
        match away {
            Away::Labelled => {
                both(&mut d, 0, 2);
                d[2].label(1);
            }
            Away::Typed => {
                d[2].write(1, WORDS);
                both(&mut d, 0, 3);
                both(&mut d, 2, 3);
            }
        }
        both(&mut d, 0, 1);
        // Which stands is drawn.
        if d[0].stands(1) == THIRD {
            let copy = d[0].texts(&format!("SELECT id FROM memories WHERE body = '{WORDS}'"));
            return (d, copy.concat());
        }
    }
    unreachable!()
}

/// The words are written again, and lose again. The copy of the first time
/// was changed since, so it does not keep them.
#[test]
fn words_written_again_are_not_kept_by_a_copy_that_was_changed() {
    for (n, away) in (0..3).flat_map(|n| [(n, Away::Labelled), (n, Away::Typed)]) {
        let (mut d, copy) = lost_while_away(&format!("rl-again-{n}"), away);
        d[0].write_id(&copy, "the copy says this now");
        both(&mut d, 0, 1);
        d[0].write(1, WORDS);
        d[1].write(1, "a text made without them");
        both(&mut d, 0, 2);
        assert_eq!(d[0].stands(1), WORDS);
        for (a, b) in [(0, 1), (0, 2), (0, 3), (0, 1)] {
            both(&mut d, a, b);
        }
        for one in &d {
            assert!(one.says(WORDS), "{away:?} {:?}", one.bodies());
            assert!(one.says("the copy says this now"));
        }
    }
}

/// The same words of a device that had not heard of the copy.
#[test]
fn words_typed_apart_are_not_kept_by_a_copy_that_was_changed() {
    for n in 0..4 {
        let (mut d, copy) = lost_while_away(&format!("rl-apart-{n}"), Away::Typed);
        d[0].write_id(&copy, "the copy says this now");
        for (a, b) in [(0, 2), (0, 1), (0, 3), (0, 2), (0, 1)] {
            both(&mut d, a, b);
        }
        for one in &d {
            assert!(one.says(WORDS), "{:?}", one.bodies());
        }
    }
}

/// The copy is forgotten, and then the words are written again: those are
/// not the forgotten ones, also where a device still has the first.
#[test]
fn words_written_after_a_forget_are_kept() {
    for (n, away) in (0..3).flat_map(|n| [(n, Away::Labelled), (n, Away::Typed)]) {
        let (mut d, copy) = lost_while_away(&format!("rl-after-{n}"), away);
        d[0].forget(&copy);
        both(&mut d, 0, 1);
        d[0].write(1, WORDS);
        d[1].write(1, "a text made without them");
        both(&mut d, 0, 2);
        assert_eq!(d[0].stands(1), WORDS);
        for (a, b) in [(0, 1), (0, 2), (0, 3), (0, 1)] {
            both(&mut d, a, b);
        }
        for one in &d {
            assert!(one.says(WORDS), "{away:?} {:?}", one.bodies());
        }
    }
}

/// A copy of one of the two edits was changed, by a device that never heard
/// of the other. The two lose together: their words are still there on every
/// device, whichever memory of the two arrives first.
#[test]
fn words_that_lost_together_outlive_the_copy_of_one() {
    let mut told = 0;
    for n in 0..20 {
        let mut d = owner(&format!("rl-joint-{n}"), 5);
        d[0].write(1, "the kettle is in the hall");
        for b in 1..5 {
            both(&mut d, 0, b);
        }
        d[0].write(1, WORDS);
        d[1].write(1, WORDS);
        d[3].write(1, THIRD);
        // The third finds the two the same, and the fourth has only one.
        both(&mut d, 0, 2);
        both(&mut d, 0, 3);
        both(&mut d, 1, 2);
        both(&mut d, 1, 0);
        d[4].write(1, "a text made without them");
        if d[0].stands(1) != THIRD || d[2].stands(1) != WORDS {
            continue;
        }
        let copy = d[3].texts(&format!("SELECT id FROM memories WHERE body = '{WORDS}'"));
        d[3].write_id(&copy.concat(), "the copy says this now");
        both(&mut d, 2, 4);
        told += 1;
        for (a, b) in [
            (3, 4),
            (0, 3),
            (0, 1),
            (0, 2),
            (0, 4),
            (0, 3),
            (0, 1),
            (0, 2),
        ] {
            both(&mut d, a, b);
        }
        for one in &d {
            assert!(one.says(WORDS), "{:?}", one.bodies());
        }
        if told == 3 {
            return;
        }
    }
    assert!(told > 0);
}
