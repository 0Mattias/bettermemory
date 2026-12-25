//! A prune, and copies that a conflict made where the pruning device could not
//! hear of them: what stands on a device never goes without its owner's word.
#![cfg(unix)]
mod common;

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::store::exchange::Allowed;
use bettermemory_core::store::writers::Relink;
use common::brake::{here, meet};
use common::owner::{owner, send, two};
use common::paired::{m, provider, Paired, AT};

const MEM: &str = "SELECT id FROM memories ORDER BY id";
const DEAD: &str = "SELECT id FROM tombstones ORDER BY id";

impl Paired {
    fn removes(&mut self, id: &str) {
        self.store
            .tombstone(&mut provider(), id, "stale", None, None)
            .expect("removed");
    }
    fn restores(&mut self, id: &str) {
        self.store
            .restore(&mut provider(), id, None, Relink::default())
            .expect("restored");
    }
}

fn start(name: &str) -> (Vec<Paired>, String) {
    let no = Allowed::default();
    let mut d = owner(name, 3);
    d[0].write(1, "the kettle is in the hall");
    d[0].write(2, "the ladder");
    for b in [1, 2] {
        meet(&mut d, 0, b, AT, &no);
    }
    d[0].removes(&m(1));
    for b in [1, 2, 1, 2] {
        meet(&mut d, 0, b, AT, &no);
    }
    // Both others put it back and edit it apart, then meet.
    d[1].restores(&m(1));
    d[1].write(1, "the kettle is in the attic");
    d[2].restores(&m(1));
    d[2].write(1, "the kettle is in the cellar");
    meet(&mut d, 1, 2, AT, &no);
    let stand = d[2].texts(MEM);
    assert_eq!(stand.len(), 3, "{stand:?}");
    let copy = stand
        .into_iter()
        .find(|id| *id != m(1) && *id != m(2))
        .expect("a copy");
    (d, copy)
}

fn prunes(d: &mut [Paired]) {
    let done = d[0]
        .store
        .prune_everywhere(&mut provider(), -1_000_000, false, None)
        .expect("pruned");
    assert_eq!(done.ids, [m(1)]);
}

/// Straight from the device that pruned.
#[test]
fn a_prune_by_itself() {
    let (mut d, copy) = start("prune-copy-control");
    prunes(&mut d);
    meet(&mut d, 0, 2, AT, &Allowed::default());
    assert!(d[2].texts(MEM).contains(&copy));
    assert!(d[2].texts(MEM).contains(&m(1)));
}

/// The middle one had removed both (restorable).
#[test]
fn a_prune_by_way_of_a_device_that_removed_both() {
    let (mut d, copy) = start("prune-copy-removed");
    d[1].removes(&m(1));
    d[1].removes(&copy);
    prunes(&mut d);
    meet(&mut d, 0, 1, AT, &Allowed::default());
    meet(&mut d, 1, 2, AT, &Allowed::default());
    assert!(
        d[2].texts(MEM).contains(&copy),
        "the copy went from d2 with nobody asked"
    );
}

/// The middle one's owner said yes there.
#[test]
fn a_prune_by_way_of_a_device_with_a_yes() {
    let (mut d, copy) = start("prune-copy-yes");
    prunes(&mut d);
    let ends = meet(&mut d, 1, 0, AT, &Allowed::default());
    let yes = here(&ends[0].held_back);
    meet(&mut d, 1, 0, AT, &yes);
    assert_eq!(d[1].texts(MEM), [m(2)]);
    meet(&mut d, 1, 2, AT, &Allowed::default());
    assert!(
        d[2].texts(MEM).contains(&copy),
        "the copy went from d2 with nobody asked"
    );
}

/// A second sync is under way on the device where the prune arrives: the copy
/// comes just after the forget did.
#[test]
fn a_copy_that_arrives_after_the_prune_did() {
    let (mut d, copy) = start("prune-copy-late");
    prunes(&mut d);
    // What d2 had read to send before it was told of the forget.
    let (one, other) = two(&mut d, 0, 2);
    send(other, one);
    meet(&mut d, 0, 2, AT, &Allowed::default());
    assert!(
        d[2].texts(MEM).contains(&copy),
        "the copy went from d2 with nobody asked"
    );
}

/// The third device stands, under the memory's own id, at the text that the
/// second knows as a copy: a call was cut before it heard back. That text goes
/// from no device by the prune.
fn stands_at_the_text_of_a_copy(n: usize) -> Option<bool> {
    let no = Allowed::default();
    let mut d = owner(&format!("prune-copy-text-{n}"), 4);
    d[0].write(1, "the kettle is in the hall");
    for b in [1, 2, 3] {
        meet(&mut d, 0, b, AT, &no);
    }
    d[0].removes(&m(1));
    for b in [1, 2, 3, 1, 2, 3] {
        meet(&mut d, 0, b, AT, &no);
    }
    for (i, place) in [(1, "attic"), (2, "cellar"), (3, "loft")] {
        d[i].restores(&m(1));
        d[i].write(1, &format!("the kettle is in the {place} {n}"));
    }
    let (one, other) = two(&mut d, 1, 2);
    send(other, one);
    let copy = d[1].texts("SELECT id FROM memories WHERE body LIKE '%cellar%'");
    if copy == [m(1)] {
        return None;
    }
    d[1].removes(&m(1));
    d[1].removes(&copy[0]);
    let done = d[0]
        .store
        .prune_everywhere(&mut provider(), -1_000_000, false, None)
        .expect("pruned");
    assert_eq!(done.ids, [m(1)]);
    meet(&mut d, 0, 1, AT, &no);
    meet(&mut d, 1, 2, AT, &no);
    assert!(d[2].texts(MEM).contains(&m(1)));
    meet(&mut d, 2, 3, AT, &no);
    let cellar = "SELECT body FROM memories WHERE body LIKE '%cellar%'";
    Some(d[2..].iter().any(|one| !one.texts(cellar).is_empty()))
}

/// Which text becomes the copy is drawn.
#[test]
fn a_prune_asks_for_a_copys_text_that_stands_under_the_memory() {
    let kept: Vec<bool> = (0..20)
        .filter_map(stands_at_the_text_of_a_copy)
        .take(2)
        .collect();
    assert_eq!(kept, [true, true]);
}

const TEXTS: &str = "SELECT id || '|' || body FROM memories ORDER BY id";

struct Dice(u64);
impl Dice {
    fn n(&mut self, of: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % of as u64) as usize
    }
}

/// Random devices edit, remove, restore, prune and meet.
fn history(seed: u64) -> Result<(), String> {
    let mut r = Dice(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
    let n = 3 + r.n(2);
    let mut d: Vec<Paired> = owner(&format!("prune-h-{seed}"), n);
    let no = Allowed::default();
    d[0].write(1, "start one");
    d[0].write(2, "start two");
    for b in 1..n {
        meet(&mut d, 0, b, AT, &no);
    }
    let mut words = 0;
    let steps = 30 + r.n(20);
    for step in 0..steps {
        let at = r.n(n);
        let mem: Vec<String> = d[at].texts(MEM);
        let dead: Vec<String> = d[at].texts(DEAD);
        match r.n(9) {
            0 | 1 => {
                if mem.iter().any(|id| *id == m(1)) {
                    words += 1;
                    d[at].write(1, &format!("words number{words} on dev{at}"));
                } else if mem.iter().any(|id| *id == m(2)) {
                    words += 1;
                    d[at].write(2, &format!("words number{words} on dev{at}"));
                }
            }
            2 | 3 if !mem.is_empty() => {
                let id = mem[r.n(mem.len())].clone();
                d[at]
                    .store
                    .tombstone(&mut provider(), &id, "stale", None, None)
                    .expect("removed");
            }
            4 if !dead.is_empty() => {
                let id = dead[r.n(dead.len())].clone();
                d[at]
                    .store
                    .restore(&mut provider(), &id, None, Relink::default())
                    .expect("restored");
            }
            5 => {
                let before = d[at].texts(MEM);
                d[at]
                    .store
                    .prune_everywhere(&mut provider(), -1_000_000, false, None)
                    .expect("pruned");
                if d[at].texts(MEM) != before {
                    return Err(format!("{step}: a prune took an active one here"));
                }
            }
            _ => {
                let mut other = r.n(n);
                if other == at {
                    other = (at + 1) % n;
                }
                let before: BTreeMap<usize, Vec<String>> = [at, other]
                    .into_iter()
                    .map(|i| (i, d[i].texts(TEXTS)))
                    .collect();
                if r.n(4) == 0 {
                    // Cut before the one that was called says anything.
                    let (left, right) = two(&mut d, at.min(other), at.max(other));
                    match at < other {
                        true => send(left, right),
                        false => send(right, left),
                    };
                } else {
                    meet(&mut d, at, other, AT, &no);
                }
                for (i, was) in before {
                    let now: BTreeSet<String> = d[i]
                        .texts(MEM)
                        .into_iter()
                        .chain(d[i].texts(DEAD))
                        .collect();
                    for one in was {
                        let id = one.split('|').next().expect("an id").to_owned();
                        if !now.contains(&id) {
                            return Err(format!(
                                "{step}: d{i} lost {one} (with d{at}/d{other}); d{i} forgets {:?}",
                                d[i].texts("SELECT memory_id || ' ' || at FROM forgets")
                            ));
                        }
                    }
                }
            }
        }
    }
    for one in &d {
        one.sound();
    }
    Ok(())
}

#[test]
fn nothing_that_stands_goes() {
    let from: u64 = std::env::var("BM_PRUNE_FROM")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let many: u64 = std::env::var("BM_PRUNE_HISTORIES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(12);
    let mut bad = 0;
    for seed in from..from + many {
        if let Err(why) = history(seed) {
            println!("SEED {seed}: {why}");
            bad += 1;
        }
    }
    println!("{bad} of {many}");
    assert_eq!(bad, 0);
}
