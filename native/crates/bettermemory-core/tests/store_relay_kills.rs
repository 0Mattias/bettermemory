//! A text that loses a conflict on one device is still the only copy another
//! device has of its own edit. What reviews found of its way there through
//! devices that did not get, or did not take, the memory that keeps it.

mod common;

use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{answer, call, Report};
use bettermemory_core::store::received::{Limits, Took};
use bettermemory_core::store::writers::Relink;
use common::owner::{line, owner, two, Ended, LIMITS};
use common::paired::{m, provider, Paired};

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
        let said = call(lent, &mut one, limits[0]);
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
        // Which of two edits stands is drawn: try again.
        if d[0].stands(1) == HERS {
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
    assert_eq!(d[1].texts("SELECT body FROM tombstones"), [mine.clone()]);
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
