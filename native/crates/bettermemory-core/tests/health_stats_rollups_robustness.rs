//! `health_stats`' rollups (units 1b and 3) over hostile input, with no
//! panic in debug or release:
//!
//! - 1,000,000 silent misses and audits fold within `TENFOLD` of 100,000
//!   (`tests/timing`), and the recent list of 1,000,000 survivors sorts
//!   and caps within it; a debug build runs the same claim at 100,000
//!   over 10,000, so the unoptimised suite stays quick;
//! - 100,000 declared actors slice and sort within `TENFOLD` of 10,000;
//! - 100,000 unaccounted ids over 100,000 memories join within `TENFOLD`
//!   of 10,000 (no scan of the memories per id);
//! - counts at `i64::MAX` and `i64::MIN`, caps at both ends, and bodies of
//!   1,000,000 code points answer without overflow or panic.

mod timing;

use std::collections::{BTreeSet, HashSet};
use std::convert::Infallible;
use std::hint::black_box;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model::PROVENANCE_ROW_CAP;
use bettermemory_core::health_stats::{
    build_actor_slices, count_post_cutoff, provenance_debt, recent_silent_misses,
    silent_miss_stats, ActorCensus, InsertionMap, OrderedCounts, ProvenanceStore, SilentMissEvent,
};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::records::{Confidence, Memory, RecordFields, Source};
use bettermemory_core::unicode::cps;

fn stamp(i: usize) -> DateTime {
    let text = format!(
        "2026-10-{:02}T{:02}:{:02}:00.{:06}+00:00",
        1 + i % 28,
        i % 24,
        i % 60,
        i % 1_000_000
    );
    DateTime::from_isoformat(&cps(&text)).expect("a datetime")
}

fn misses(n: usize) -> Vec<SilentMissEvent> {
    (0..n)
        .map(|i| SilentMissEvent {
            ts: (i % 11 != 0).then(|| stamp(i)),
            top_hit_id: (i % 13 != 0).then(|| cps(&format!("m{}", i % 5000))),
            event_id: Some(cps(&format!("e{i}"))),
            query_preview: Some(cps("q")),
        })
        .collect()
}

fn audited(n: usize) -> Vec<(Option<DateTime>, Option<PyStr>)> {
    (0..n)
        .map(|i| {
            let v = match i % 3 {
                0 => None,
                1 => Some(cps("no_signal")),
                _ => Some(cps("miss")),
            };
            ((i % 7 != 0).then(|| stamp(i)), v)
        })
        .collect()
}

/// The larger of the two miss lists: a million in an optimised build, a
/// tenth of that in a debug one, where building the input dominates.
#[cfg(not(debug_assertions))]
const MANY_MISSES: usize = 1_000_000;
#[cfg(debug_assertions)]
const MANY_MISSES: usize = 100_000;

#[test]
fn a_million_misses_fold_in_linear_time() {
    let tomb: HashSet<PyStr> = (0..100).map(|i| cps(&format!("m{i}"))).collect();
    let acked: BTreeSet<PyStr> = (0..1000).map(|i| cps(&format!("e{}", i * 7))).collect();
    let cutoff = stamp(5);
    let (sm, sa) = (misses(MANY_MISSES / 10), audited(MANY_MISSES / 10));
    let (lm, la) = (misses(MANY_MISSES), audited(MANY_MISSES));
    let st = silent_miss_stats(&la, &lm, Some(&cutoff), &tomb, Some(&acked)).unwrap();
    assert!(st.miss_total > 0 && st.miss_total < MANY_MISSES as i64);
    assert!(st.unique_miss_memories <= 5000);
    let rows = recent_silent_misses(&lm, None, &tomb, &acked, 10).unwrap();
    assert_eq!(rows.len(), 10);
    let stamps: Vec<Option<DateTime>> = lm.iter().map(|m| m.ts).collect();
    assert_eq!(count_post_cutoff(&stamps, None), Ok(MANY_MISSES as i64));
    timing::grows_within(
        "the silent-miss stats",
        timing::TENFOLD,
        &mut || {
            timing::once(|| {
                black_box(silent_miss_stats(
                    &sa,
                    &sm,
                    Some(&cutoff),
                    &tomb,
                    Some(&acked),
                ))
            })
        },
        &mut || {
            timing::once(|| {
                black_box(silent_miss_stats(
                    &la,
                    &lm,
                    Some(&cutoff),
                    &tomb,
                    Some(&acked),
                ))
            })
        },
    );
    timing::grows_within(
        "the recent silent misses",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(recent_silent_misses(&sm, None, &tomb, &acked, 10))),
        &mut || timing::once(|| black_box(recent_silent_misses(&lm, None, &tomb, &acked, 10))),
    );
}

#[test]
fn caps_at_either_end_and_an_empty_list() {
    let m = misses(50);
    let none: HashSet<PyStr> = HashSet::new();
    let no_acks = BTreeSet::new();
    for cap in [i64::MIN, -1_000_000, -1, 0, 1, 49, 50, 51, i64::MAX] {
        let rows = recent_silent_misses(&m, None, &none, &no_acks, cap).unwrap();
        let want = if cap >= 0 {
            (cap.min(50)) as usize
        } else {
            50usize.saturating_sub(cap.unsigned_abs().min(50) as usize)
        };
        assert_eq!(rows.len(), want, "cap {cap}");
    }
    assert!(recent_silent_misses(&[], None, &none, &no_acks, i64::MIN)
        .unwrap()
        .is_empty());
}

fn many_actors(n: usize) -> [OrderedCounts<Option<PyStr>>; 2] {
    let mut memories = InsertionMap::default();
    let mut events = InsertionMap::default();
    for i in 0..n {
        memories.insert(Some(cps(&format!("c{i}"))), (i % 97) as i64);
        events.insert(Some(cps(&format!("e{i}"))), 1);
    }
    memories.insert(None, 3);
    [memories, events]
}

fn slice_all(c: &[OrderedCounts<Option<PyStr>>; 2]) -> usize {
    let empty = InsertionMap::default();
    let no_census: InsertionMap<Option<PyStr>, OrderedCounts<PyStr>> = InsertionMap::default();
    build_actor_slices(&ActorCensus {
        memories: &c[0],
        memories_in_window: &empty,
        models: &no_census,
        principals: &no_census,
        events: &c[1],
        searches: &empty,
        applies: &empty,
    })
    .declared
    .len()
}

#[test]
fn a_hundred_thousand_actors_slice_in_n_log_n() {
    let small = many_actors(10_000);
    let large = many_actors(100_000);
    assert_eq!(slice_all(&large), 200_000);
    timing::grows_within(
        "the actor slices",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(slice_all(&small))),
        &mut || timing::once(|| black_box(slice_all(&large))),
    );
}

#[test]
fn counts_at_the_ends_of_i64() {
    let mut memories = InsertionMap::default();
    memories.insert(Some(cps("a")), i64::MIN);
    memories.insert(Some(cps("b")), i64::MAX);
    memories.insert(None, i64::MIN);
    let mut models: InsertionMap<Option<PyStr>, OrderedCounts<PyStr>> = InsertionMap::default();
    let mut inner = InsertionMap::default();
    inner.insert(cps("m"), i64::MAX);
    models.insert(Some(cps("a")), inner);
    let s = build_actor_slices(&ActorCensus {
        memories: &memories,
        memories_in_window: &memories,
        models: &models,
        principals: &models,
        events: &memories,
        searches: &memories,
        applies: &memories,
    });
    assert_eq!(s.declared[0].memories, i64::MAX);
    assert_eq!(s.declared[1].memories, i64::MIN);
    assert_eq!(s.undeclared.applies, i64::MIN);
}

struct Store {
    ids: Vec<PyStr>,
}

impl ProvenanceStore for Store {
    type Error = Infallible;
    fn has_key(&mut self) -> bool {
        true
    }
    fn provenance_counts(&mut self) -> Result<Vec<(PyStr, i64)>, Infallible> {
        Ok(vec![(cps("unaccounted"), self.ids.len() as i64)])
    }
    fn unaccounted_ids(&mut self) -> Result<Vec<PyStr>, Infallible> {
        Ok(self.ids.clone())
    }
}

fn memory(id: PyStr, body: PyStr) -> Memory {
    let at = DateTime::from_isoformat(&cps("2026-10-01T00:00:00+00:00")).expect("a datetime");
    Memory {
        fields: RecordFields {
            id,
            created: at,
            updated: at,
            scopes: vec![cps("global")],
            confidence: Confidence::MEMBERS[0].1,
            source: Source::MEMBERS[0].1,
            body,
            origin: None,
            actor: None,
            last_verified_at: None,
            category: None,
            verified_paths: Vec::new(),
            verified_commits: Vec::new(),
            verified_versions: Vec::new(),
            verified_absent_paths: Vec::new(),
            verified_path_targets: None,
            verified_absent_path_targets: None,
            claims: Vec::new(),
            verified_head: None,
            verified_blobs: None,
            valid_until: None,
        },
        links: Vec::new(),
        corroborations: "0".to_owned(),
        last_corroborated: None,
    }
}

/// `n` ids, every one unknown but the last 20, over `n` memories.
fn store_and_memories(n: usize) -> (Store, Vec<Memory>) {
    let mut ids: Vec<PyStr> = (0..n).map(|i| cps(&format!("gone{i}"))).collect();
    ids.extend((0..20).map(|i| cps(&format!("m{i}"))));
    let memories = (0..n)
        .map(|i| memory(cps(&format!("m{i}")), cps("Body.")))
        .collect();
    (Store { ids }, memories)
}

#[test]
fn a_hundred_thousand_ids_join_in_linear_time() {
    let (mut small, sm) = store_and_memories(10_000);
    let (mut large, lm) = store_and_memories(100_000);
    let debt = provenance_debt(&mut large, &lm).unwrap().unwrap();
    assert_eq!(debt.unaccounted_total, 100_020);
    assert_eq!(debt.unaccounted.len(), PROVENANCE_ROW_CAP);
    timing::grows_within(
        "the provenance join",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(provenance_debt(&mut small, &sm))),
        &mut || timing::once(|| black_box(provenance_debt(&mut large, &lm))),
    );
}

#[test]
fn a_body_of_a_million_code_points() {
    let body: PyStr = std::iter::repeat_n(u32::from(b'x'), 1_000_000).collect();
    let mut store = Store {
        ids: vec![cps("a")],
    };
    let debt = provenance_debt(&mut store, &[memory(cps("a"), body)])
        .unwrap()
        .unwrap();
    // Eighty code points and an ellipsis, as the reference answers it.
    let summary = &debt.unaccounted[0].summary;
    assert_eq!(summary.len(), 83);
    assert_eq!(summary[80..], cps("...")[..]);
}
