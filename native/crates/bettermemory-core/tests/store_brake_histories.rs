//! Random histories of three devices with a limit of two a day on what the
//! others may erase: they write, edit, remove and forget, some of it many at
//! once, and exchange over lines that can break, with a yes now and then to
//! some of what was held back.
//!
//! What each exchange took from a store is counted from outside, by the
//! memories that are gone and the texts its log has no more. In a day it is
//! never more than the limit and the yes, where the yes is to the memory as it
//! stood. What goes with an owner's own edit is of a memory that was counted
//! before, or that they allowed or forgot something of. In the end every owner
//! says yes, and all hold the same.
//!
//! `BM_BRAKE_HISTORIES` sets how many, `BM_BRAKE_FROM` the first one.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::store::brake::{Loss, Shown};
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{run, Allowed, Part};
use bettermemory_core::store::received::Limits;
use bettermemory_core::store::writers::Relink;
use common::bulk::Replay;
use common::owner::{line, owner, two, Ended, LIMITS};
use common::paired::{provider, Paired};
use common::written::instant;

const MOST: usize = 2;

fn number(name: &str, or: u64) -> u64 {
    let set = std::env::var(name).ok();
    set.map_or(or, |text| text.parse().expect("a number"))
}

/// SplitMix64.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % sides as u64) as usize
    }
}

/// `hours` after the histories begin.
fn at(hours: usize) -> String {
    let (day, hour) = (hours / 24, hours % 24);
    let (month, day) = (2 + day / 28, 1 + day % 28);
    format!("2001-{month:02}-{day:02}T{hour:02}:00:00+00:00")
}

/// How two devices meet.
struct Meeting {
    hours: usize,
    yes: Allowed,
    /// The line breaks after so many.
    bytes: usize,
    batch: usize,
}

fn meet(d: &mut [Paired], caller: usize, other: usize, how: &Meeting) -> [Ended; 2] {
    let limits = Limits {
        max_forgotten: MOST as i64,
        ..LIMITS
    };
    let (left, right) = two(d, caller.min(other), caller.max(other));
    let (a, b) = if caller < other {
        (left, right)
    } else {
        (right, left)
    };
    let (mut one, mut two) = line(how.bytes);
    let clock = || Replay::setup(instant(&at(how.hours)));
    std::thread::scope(|scope| {
        let answers = scope.spawn(move || {
            let mut clock = clock();
            let lent = &mut (&mut b.store, &mut clock as &mut dyn Provider);
            let nobody = Allowed::default();
            let ended = run(lent, &mut two, limits, Part::Answerer, &nobody, how.batch);
            drop(two);
            ended
        });
        let mut clock = clock();
        let lent = &mut (&mut a.store, &mut clock as &mut dyn Provider);
        let ended = run(lent, &mut one, limits, Part::Caller, &how.yes, how.batch);
        drop(one);
        [ended, answers.join().expect("it answers")]
    })
}

/// What a store has: of each memory the text it stands at, and those its log
/// has.
type Has = BTreeMap<String, (String, BTreeSet<String>)>;

fn has(of: &Paired) -> Has {
    let mut out = Has::new();
    for table in ["memories", "tombstones"] {
        for row in of.texts(&format!("SELECT id || ' ' || body FROM {table}")) {
            let (id, body) = row.split_once(' ').expect("two");
            out.insert(id.to_owned(), (body.to_owned(), BTreeSet::new()));
        }
    }
    for what in ["memory", "tombstone"] {
        let rows = of.texts(&format!(
            "SELECT json_extract(payload, '$.{what}.id') || ' ' || \
             json_extract(payload, '$.{what}.body') FROM log WHERE kind = '{what}_put' \
             AND json_extract(payload, '$.{what}.body') IS NOT NULL"
        ));
        for row in rows {
            let (id, body) = row.split_once(' ').expect("two");
            if let Some((_, texts)) = out.get_mut(id) {
                texts.insert(body.to_owned());
            }
        }
    }
    out
}

/// What went between `before` and `after`, and what of each.
fn lost(before: &Has, after: &Has) -> BTreeMap<String, Loss> {
    let mut out = BTreeMap::new();
    for (id, (stood, texts)) in before {
        let loss = match after.get(id) {
            None => Loss::Whole,
            Some((_, now)) if !now.contains(stood) => Loss::Current,
            Some((_, now)) if !texts.is_subset(now) => Loss::Earlier,
            Some(_) => continue,
        };
        out.insert(id.clone(), loss);
    }
    out
}

/// The memories that the store itself counted lately.
fn counted(of: &Paired) -> Vec<String> {
    of.texts(
        "SELECT json_extract(one.value, '$[0]') FROM meta, \
         json_each(json_extract(meta.value, '$.taken')) AS one WHERE meta.key = 'sync_brake'",
    )
}

/// The memories that a forget of `id` can take a text of, now or with their
/// next edit.
fn around(of: &Paired, id: &str) -> Vec<String> {
    of.texts(&format!(
        "WITH named(id) AS (SELECT '{id}' UNION SELECT memory_id FROM versions WHERE id = '{id}') \
         SELECT id FROM named UNION SELECT origin.value FROM versions, \
         json_each(split_from_json) AS origin WHERE memory_id IN named"
    ))
}

#[derive(Default)]
struct Seen {
    exchanges: usize,
    broke: usize,
    held: usize,
    lost: usize,
    texts: usize,
    allowed: usize,
    later: usize,
}

/// Something its owner does on a device. The memories they forgot, or forgot
/// a text of.
fn change(d: &mut Paired, dice: &mut Dice, next: &mut u64, hours: usize) -> Vec<String> {
    let mut own = Vec::new();
    let active = d.texts("SELECT id FROM memories ORDER BY id");
    let Some(id) = active.get(dice.roll(active.len().max(1))).cloned() else {
        *next += 1;
        d.write(*next, &format!("text{next}"));
        return own;
    };
    match dice.roll(8) {
        0..=1 => {
            *next += 1;
            d.write(*next, &format!("text{next}"));
        }
        2..=4 => {
            *next += 1;
            let row = serde_json::json!({"id": id, "body": format!("edit{next}"),
                "scopes": ["global"], "confidence": "high", "source": "explicit-statement",
                "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
            d.store
                .put_memory(
                    &mut provider(),
                    &common::bulk::memory(&row),
                    Default::default(),
                )
                .expect("edited");
        }
        5 => {
            d.store
                .tombstone(&mut provider(), &id, "stale", None, None)
                .expect("removed");
        }
        _ => {
            // Some by the ids of their versions, which can name a text.
            for _ in 0..=dice.roll(4) {
                let mut ids = d.texts("SELECT id FROM memories UNION SELECT id FROM tombstones");
                if dice.roll(3) == 0 {
                    ids = d.texts("SELECT id FROM versions");
                }
                let Some(id) = ids.get(dice.roll(ids.len().max(1))) else {
                    break;
                };
                let ids = d.with_copies(std::slice::from_ref(id));
                own.extend(ids.iter().flat_map(|id| around(d, id)));
                let mut clock = Replay::setup(instant(&at(hours)));
                d.store
                    .forget_missing_ok(&mut clock, &ids, Relink::default(), None)
                    .expect("forgotten");
            }
        }
    }
    own
}

fn history(seed: u64, seen: &mut Seen) {
    let mut dice = Dice(seed);
    let mut d = owner(&format!("brake-{seed}"), 3);
    let (mut next, mut hours) = (8, 0);
    for n in 1..=next {
        d[0].write(n, &format!("text{n}"));
    }
    // When each device last lost something of a memory, unasked.
    let mut taken: [BTreeMap<String, usize>; 3] = Default::default();
    let mut shown: [Shown; 3] = Default::default();
    // What each device may lose of with an edit of its owner's: what was
    // counted, or allowed, or forgotten there.
    let mut later: [BTreeSet<String>; 3] = Default::default();
    for step in 0..60 {
        let who = dice.roll(3);
        if dice.roll(3) > 0 {
            later[who].extend(change(&mut d[who], &mut dice, &mut next, hours));
            continue;
        }
        hours += dice.roll(16);
        let other = (who + 1 + dice.roll(2)) % 3;
        let mut yes = Allowed::default();
        if dice.roll(3) == 0 {
            for (id, loss, at) in shown[who].iter() {
                if dice.roll(3) == 0 {
                    yes.here.insert(id.clone(), loss, at.clone());
                }
            }
            for (id, loss, at) in shown[other].iter() {
                if dice.roll(3) == 0 {
                    yes.there.insert(id.clone(), loss, at.clone());
                }
            }
        }
        let how = Meeting {
            hours,
            yes,
            bytes: match dice.roll(4) {
                0 => 800 + dice.roll(12_000),
                _ => usize::MAX,
            },
            batch: [1, 600, 1 << 20][dice.roll(3)],
        };
        // What its owner did there takes effect first: an edit of a text
        // that was forgotten here lets go of it.
        for at in [who, other] {
            let before = has(&d[at]);
            d[at]
                .store
                .track_versions(&mut provider(), None)
                .expect("tracked");
            let lost = lost(&before, &has(&d[at]));
            seen.later += lost.len();
            for id in lost.keys() {
                assert!(
                    later[at].contains(id),
                    "history {seed} step {step} device {at}: {id} lost a text, uncounted"
                );
            }
        }
        // What each yes is to, where the memory stands as it was shown.
        let still = |of: &Paired, yes: &Shown| -> BTreeMap<String, Loss> {
            let now = of.whole(yes.memories());
            let now: BTreeSet<_> = now.iter().map(|(id, _, at)| (id, at)).collect();
            let all = yes.iter().filter(|(id, _, at)| now.contains(&(*id, *at)));
            all.map(|(id, loss, _)| (id.clone(), loss)).collect()
        };
        let may = [
            still(&d[who], &how.yes.here),
            match who {
                0 => still(&d[other], &how.yes.there),
                _ => BTreeMap::new(),
            },
        ];
        let before: Vec<Has> = d.iter().map(has).collect();
        let ends = meet(&mut d, who, other, &how);
        seen.exchanges += 1;
        for (at, me) in [who, other].into_iter().enumerate() {
            let what = format!("history {seed} step {step} device {me} end {at}");
            d[me].sound();
            let after = has(&d[me]);
            let lost = lost(&before[me], &after);
            let may = &may[at];
            // Nor is it the other device's doing where the owner forgot a
            // text here, and the memory moves on from it by an edit there.
            let own = |id: &String, loss: &Loss| *loss < Loss::Whole && later[me].contains(id);
            let unasked = lost
                .iter()
                .filter(|(id, loss)| may.get(*id) < Some(*loss) && !own(id, loss));
            let unasked: Vec<&String> = unasked.map(|(id, _)| id).collect();
            seen.lost += lost.len();
            seen.texts += lost.values().filter(|loss| **loss < Loss::Whole).count();
            seen.allowed += lost.len() - unasked.len();
            taken[me].extend(unasked.iter().map(|id| ((*id).clone(), hours)));
            later[me].extend(counted(&d[me]));
            later[me].extend(may.keys().cloned());
            let lately = taken[me].values().filter(|then| **then + 24 > hours);
            assert!(
                lately.count() <= MOST,
                "{what}: {:?} at {hours}, allowed {may:?}",
                taken[me]
            );
            let report = match &ends[at] {
                Ok(report) => report,
                Err(broken) => &broken.report,
            };
            seen.broke += usize::from(ends[at].is_err());
            let held = &report.held_back;
            seen.held += usize::from(!held.is_empty());
            let forgets = &report.forgets_held_back;
            if !forgets.is_empty() {
                assert!(!report.same, "{what}");
                assert!(forgets.is_disjoint(&d[me].forgotten()), "{what}");
                assert!(!held.is_empty(), "{what}");
            }
            shown[me].extend(held.clone());
        }
    }
    // Everyone says yes to everything.
    for round in 0..3 {
        for (a, b) in [(0, 1), (0, 2), (1, 2), (2, 1), (1, 0), (2, 0)] {
            let ids: BTreeSet<String> = d.iter().flat_map(|one| has(one).into_keys()).collect();
            let how = Meeting {
                hours,
                yes: Allowed {
                    here: d[a].whole(ids.clone()),
                    there: d[b].whole(ids),
                },
                bytes: usize::MAX,
                batch: 1 << 20,
            };
            let ends = meet(&mut d, a, b, &how);
            if round == 2 {
                let same = |end: &Ended| end.as_ref().is_ok_and(|report| report.same);
                assert!(ends.iter().all(same), "history {seed}: {ends:?}");
            }
        }
    }
    let all = d[0].all();
    let forgotten = d[0].forgotten();
    for one in &mut d {
        assert_eq!(one.all(), all, "history {seed}");
        assert_eq!(one.forgotten(), forgotten, "history {seed}");
        one.sound();
    }
    assert!(all.keys().all(|id| !forgotten.contains(id)));
}

#[test]
fn no_exchange_takes_more_than_it_may() {
    let from = number("BM_BRAKE_FROM", 1);
    let mut seen = Seen::default();
    for seed in from..from + number("BM_BRAKE_HISTORIES", 3) {
        history(seed, &mut seen);
    }
    let Seen {
        exchanges,
        broke,
        held,
        lost,
        texts,
        allowed,
        later,
    } = seen;
    println!(
        "{exchanges} exchanges, {broke} ends broke off, {held} held something back; \
         {lost} memories lost something, {texts} of them a text, {allowed} by a yes; \
         {later} lost something with an edit of their owner"
    );
}
