//! Cases a plausible wrong `health_stats` rollup (units 1b and 3) fails:
//! actor keys taken from the memory counter alone, a client present only
//! with an empty model counter dropped, the undeclared bucket sorted among
//! the clients or left out when empty, the declared slices sorted
//! ascending or by a case-folded client, models re-sorted, `-memories`
//! negated past `i64::MIN`; a cutoff compared strictly, by fields, or
//! counting a missing stamp; the no_signal split read on a missing
//! verdict, the tombstone and ack filters read on a missing id, the
//! default ack set, a None top hit counted as a memory, the cutoff asked
//! after the tombstone; the recent list sorted by its text, an unstamped
//! miss sorted first, equal instants reordered, a negative cap read as
//! zero or wrapped, a mixed sort let through; and a provenance bucket
//! answered without a key, a total capped, the first of two memories read,
//! the cap counted over the ids rather than the rows, and a read error
//! swallowed or the reads taken out of order.

use std::collections::{BTreeSet, HashSet};

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model::PROVENANCE_ROW_CAP;
use bettermemory_core::health_model::{ActorSlices, RecentSilentMiss};
use bettermemory_core::health_stats::{
    build_actor_slices, count_post_cutoff, provenance_debt, recent_silent_misses,
    silent_miss_stats, ActorCensus, HealthStatsError, InsertionMap, OrderedCounts, ProvenanceStore,
    SilentMissEvent,
};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::records::{Confidence, Memory, RecordFields, Source};
use bettermemory_core::unicode::{cps, to_string};

fn dt(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).expect("an isoformat")
}

fn counts(pairs: &[(Option<&str>, i64)]) -> OrderedCounts<Option<PyStr>> {
    let mut out = InsertionMap::default();
    for (k, n) in pairs {
        out.insert(k.map(cps), *n);
    }
    out
}

type Census = InsertionMap<Option<PyStr>, OrderedCounts<PyStr>>;

/// A client and its `(name, count)` pairs.
type Row<'a> = (Option<&'a str>, &'a [(&'a str, i64)]);

fn nested(rows: &[Row<'_>]) -> Census {
    let mut out = InsertionMap::default();
    for (k, inner) in rows {
        let mut c = InsertionMap::default();
        for (name, n) in *inner {
            c.insert(cps(name), *n);
        }
        out.insert(k.map(cps), c);
    }
    out
}

#[derive(Default)]
struct Input {
    memories: OrderedCounts<Option<PyStr>>,
    in_window: OrderedCounts<Option<PyStr>>,
    models: Census,
    principals: Census,
    events: OrderedCounts<Option<PyStr>>,
    searches: OrderedCounts<Option<PyStr>>,
    applies: OrderedCounts<Option<PyStr>>,
}

fn slices(i: &Input) -> ActorSlices {
    build_actor_slices(&ActorCensus {
        memories: &i.memories,
        memories_in_window: &i.in_window,
        models: &i.models,
        principals: &i.principals,
        events: &i.events,
        searches: &i.searches,
        applies: &i.applies,
    })
}

fn clients(s: &ActorSlices) -> Vec<String> {
    s.declared
        .iter()
        .map(|a| to_string(a.client.as_ref().expect("declared")).expect("a text"))
        .collect()
}

#[test]
fn an_actor_that_only_searched_is_sliced() {
    let s = slices(&Input {
        memories: counts(&[(Some("w"), 1)]),
        searches: counts(&[(Some("s"), 3)]),
        applies: counts(&[(Some("p"), 1)]),
        ..Input::default()
    });
    assert_eq!(clients(&s), ["w", "p", "s"]);
    assert_eq!(s.declared[2].searches, 3);
}

#[test]
fn a_client_with_an_empty_model_counter_is_sliced() {
    let s = slices(&Input {
        models: nested(&[(Some("ghost"), &[])]),
        ..Input::default()
    });
    assert_eq!(clients(&s), ["ghost"]);
    assert!(s.declared[0].models.is_empty());
}

#[test]
fn the_undeclared_bucket_is_apart_and_always_present() {
    let s = slices(&Input::default());
    assert!(s.declared.is_empty());
    assert_eq!(s.undeclared.client, None);
    let s = slices(&Input {
        memories: counts(&[(None, 99), (Some("a"), 1)]),
        models: nested(&[(None, &[("m", 2)])]),
        ..Input::default()
    });
    assert_eq!(clients(&s), ["a"]);
    assert_eq!(s.undeclared.memories, 99);
    assert_eq!(s.undeclared.models, vec![(cps("m"), 2)]);
}

#[test]
fn declared_slices_by_memories_descending_then_code_point() {
    let s = slices(&Input {
        memories: counts(&[
            (Some("b"), 2),
            (Some("a"), 2),
            (Some("Z"), 2),
            (Some("c"), 5),
            (Some(""), 2),
            (Some("n"), -1),
        ]),
        ..Input::default()
    });
    assert_eq!(clients(&s), ["c", "", "Z", "a", "b", "n"]);
}

#[test]
fn memories_at_i64_min_sort_last_without_overflow() {
    let s = slices(&Input {
        memories: counts(&[(Some("a"), i64::MIN), (Some("b"), i64::MAX), (Some("c"), 0)]),
        ..Input::default()
    });
    assert_eq!(clients(&s), ["b", "c", "a"]);
}

#[test]
fn models_and_principals_keep_insertion_order() {
    let s = slices(&Input {
        memories: counts(&[(Some("a"), 1)]),
        models: nested(&[(Some("a"), &[("zeta", 1), ("alpha", 2)])]),
        principals: nested(&[(Some("a"), &[("q", 3), ("b", 0)])]),
        ..Input::default()
    });
    assert_eq!(
        s.declared[0].models,
        vec![(cps("zeta"), 1), (cps("alpha"), 2)]
    );
    assert_eq!(s.declared[0].principals, vec![(cps("q"), 3), (cps("b"), 0)]);
}

// ---------------------------------------------------------------------------
// _count_post_cutoff
// ---------------------------------------------------------------------------

#[test]
fn the_cutoff_keeps_an_equal_instant_at_another_offset() {
    let stamps = [
        Some(dt("2026-10-05T02:00:00+02:00")),
        Some(dt("2026-10-05T01:00:00+02:00")),
        Some(dt("2026-10-05T00:00:00+00:00")),
        None,
    ];
    let cutoff = dt("2026-10-05T00:00:00+00:00");
    assert_eq!(count_post_cutoff(&stamps, Some(&cutoff)), Ok(2));
    assert_eq!(count_post_cutoff(&stamps, None), Ok(4));
}

#[test]
fn a_naive_stamp_against_an_aware_cutoff_is_type_error() {
    let cutoff = dt("2026-10-05T00:00:00+00:00");
    let stamps = [Some(dt("2026-10-06T00:00:00"))];
    assert_eq!(
        count_post_cutoff(&stamps, Some(&cutoff)),
        Err(HealthStatsError::TypeError)
    );
    assert_eq!(count_post_cutoff(&stamps, None), Ok(1));
    assert_eq!(
        count_post_cutoff(&[None], Some(&dt("2026-10-05T00:00:00"))),
        Ok(0)
    );
}

// ---------------------------------------------------------------------------
// _silent_miss_stats
// ---------------------------------------------------------------------------

fn miss(ts: Option<&str>, top: Option<&str>, eid: Option<&str>) -> SilentMissEvent {
    SilentMissEvent {
        ts: ts.map(dt),
        top_hit_id: top.map(cps),
        event_id: eid.map(cps),
        query_preview: Some(cps("q")),
    }
}

fn set(ids: &[&str]) -> HashSet<PyStr> {
    ids.iter().map(|i| cps(i)).collect()
}

fn tree(ids: &[&str]) -> BTreeSet<PyStr> {
    ids.iter().map(|i| cps(i)).collect()
}

const T5: &str = "2026-10-05T00:00:00+00:00";
const T6: &str = "2026-10-06T00:00:00+00:00";

#[test]
fn a_missing_verdict_is_miss_capable() {
    let audited = vec![
        (Some(dt(T5)), None),
        (Some(dt(T5)), Some(cps("no_signal"))),
        (Some(dt(T5)), Some(cps("No_signal"))),
    ];
    let st = silent_miss_stats(&audited, &[], None, &set(&[]), None).unwrap();
    assert_eq!((st.audited_total, st.no_signal_total), (2, 1));
}

#[test]
fn the_cutoff_applies_to_both_audit_buckets() {
    let audited = vec![
        (
            Some(dt("2026-10-04T00:00:00+00:00")),
            Some(cps("no_signal")),
        ),
        (None, Some(cps("no_signal"))),
        (Some(dt(T6)), Some(cps("no_signal"))),
        (None, None),
    ];
    let cutoff = dt(T5);
    let st = silent_miss_stats(&audited, &[], Some(&cutoff), &set(&[]), None).unwrap();
    assert_eq!((st.audited_total, st.no_signal_total), (0, 1));
}

#[test]
fn missing_ids_fall_through_the_tombstone_and_ack_filters() {
    let misses = vec![
        miss(Some(T5), None, Some("e1")),
        miss(Some(T5), Some("a"), None),
        miss(Some(T5), Some("t"), Some("e2")),
        miss(Some(T5), Some("b"), Some("e3")),
    ];
    let st =
        silent_miss_stats(&[], &misses, None, &set(&["t"]), Some(&tree(&["e3", "e1"]))).unwrap();
    // e1 is acked even with no top hit; the None-id miss survives.
    assert_eq!((st.miss_total, st.unique_miss_memories), (1, 1));
    let st = silent_miss_stats(&[], &misses, None, &set(&["t"]), None).unwrap();
    assert_eq!((st.miss_total, st.unique_miss_memories), (3, 2));
}

#[test]
fn a_none_top_hit_is_no_memory() {
    let misses = vec![miss(Some(T5), None, None), miss(Some(T5), None, None)];
    let st = silent_miss_stats(&[], &misses, None, &set(&[]), None).unwrap();
    assert_eq!((st.miss_total, st.unique_miss_memories), (2, 0));
}

#[test]
fn the_cutoff_is_asked_before_the_tombstone() {
    let misses = vec![miss(Some("2026-10-06T00:00:00"), Some("t"), None)];
    let cutoff = dt(T5);
    assert_eq!(
        silent_miss_stats(&[], &misses, Some(&cutoff), &set(&["t"]), None),
        Err(HealthStatsError::TypeError)
    );
}

// ---------------------------------------------------------------------------
// _build_recent_silent_misses
// ---------------------------------------------------------------------------

fn recent(misses: &[SilentMissEvent], cap: i64) -> Result<Vec<RecentSilentMiss>, HealthStatsError> {
    recent_silent_misses(misses, None, &set(&[]), &tree(&[]), cap)
}

fn eids(rows: &[RecentSilentMiss]) -> Vec<PyStr> {
    rows.iter().map(|r| r.event_id.clone().unwrap()).collect()
}

fn e(ids: &[&str]) -> Vec<PyStr> {
    ids.iter().map(|i| cps(i)).collect()
}

#[test]
fn a_fraction_in_the_same_second_sorts_by_datetime_not_text() {
    let misses = vec![
        miss(Some("2026-10-05T00:00:00.500000+00:00"), None, Some("half")),
        miss(Some(T5), None, Some("whole")),
    ];
    let rows = recent(&misses, 1).unwrap();
    assert_eq!(eids(&rows), e(&["half"]));
    assert_eq!(rows[0].ts, Some(cps("2026-10-05T00:00:00.500000Z")));
}

#[test]
fn an_unstamped_miss_sorts_last_in_its_given_order() {
    let misses = vec![
        miss(None, None, Some("n1")),
        miss(Some(T5), None, Some("a")),
        miss(None, None, Some("n2")),
    ];
    assert_eq!(eids(&recent(&misses, 10).unwrap()), e(&["a", "n1", "n2"]));
}

#[test]
fn equal_instants_keep_the_order_given() {
    let misses = vec![
        miss(Some("2026-10-05T02:00:00+02:00"), None, Some("x")),
        miss(Some(T5), None, Some("y")),
        miss(Some(T6), None, Some("z")),
        miss(Some("2026-10-04T22:00:00-02:00"), None, Some("w")),
    ];
    let rows = recent(&misses, 10).unwrap();
    assert_eq!(eids(&rows), e(&["z", "x", "y", "w"]));
    assert_eq!(rows[1].ts, Some(cps("2026-10-05T02:00:00+02:00")));
}

#[test]
fn a_negative_cap_slices_from_the_end() {
    let misses: Vec<SilentMissEvent> = (1..=5)
        .map(|d| {
            let ts = format!("2026-10-0{d}T00:00:00+00:00");
            let eid = format!("e{d}");
            miss(Some(&ts), None, Some(&eid))
        })
        .collect();
    assert_eq!(eids(&recent(&misses, -2).unwrap()), e(&["e5", "e4", "e3"]));
    assert!(recent(&misses, -5).unwrap().is_empty());
    assert!(recent(&misses, i64::MIN).unwrap().is_empty());
    assert_eq!(recent(&misses, i64::MAX).unwrap().len(), 5);
    assert!(recent(&misses, 0).unwrap().is_empty());
}

#[test]
fn a_mixed_sort_is_type_error_and_one_row_is_not() {
    let naive = miss(Some("2026-10-06T00:00:00"), None, Some("n"));
    assert_eq!(
        recent(&[naive.clone(), miss(None, None, Some("u"))], 10),
        Err(HealthStatsError::TypeError)
    );
    assert_eq!(
        recent(&[miss(Some(T5), None, Some("a")), naive.clone()], 10),
        Err(HealthStatsError::TypeError)
    );
    assert_eq!(
        eids(&recent(std::slice::from_ref(&naive), 10).unwrap()),
        e(&["n"])
    );
    // The cap applies after the sort: a mix still raises under cap 0.
    assert_eq!(
        recent(&[naive, miss(Some(T5), None, Some("a"))], 0),
        Err(HealthStatsError::TypeError)
    );
}

#[test]
fn a_stamp_before_the_floor_sorts_after_the_unstamped() {
    let misses = vec![
        miss(Some("0001-01-01T00:30:00+01:00"), None, Some("early")),
        miss(None, None, Some("none")),
    ];
    assert_eq!(eids(&recent(&misses, 10).unwrap()), e(&["none", "early"]));
}

#[test]
fn the_floor_is_the_first_microsecond_of_year_one_at_utc() {
    // A floor any later (year 2, or one microsecond on) would sort an
    // unstamped miss after these; the reference sorts it before them.
    for later in [
        "0001-06-01T00:00:00+00:00",
        "0001-01-01T00:00:00.000001+00:00",
    ] {
        let misses = vec![
            miss(None, None, Some("none")),
            miss(Some(later), None, Some("later")),
        ];
        assert_eq!(
            eids(&recent(&misses, 10).unwrap()),
            e(&["later", "none"]),
            "{later}"
        );
    }
}

#[test]
fn a_stamp_that_ties_the_floor_keeps_its_place_before_the_unstamped() {
    let misses = vec![
        miss(Some("0001-01-01T00:00:00+00:00"), None, Some("tied")),
        miss(None, None, Some("none")),
    ];
    assert_eq!(eids(&recent(&misses, 10).unwrap()), e(&["tied", "none"]));
}

#[test]
fn the_recent_filters_match_the_stats() {
    let misses = vec![
        miss(Some("2026-10-04T00:00:00+00:00"), Some("a"), Some("old")),
        miss(None, Some("a"), Some("none")),
        miss(Some(T6), Some("t"), Some("tomb")),
        miss(Some(T6), Some("a"), Some("acked")),
        miss(Some(T6), Some("a"), Some("kept")),
    ];
    let cutoff = dt(T5);
    let rows =
        recent_silent_misses(&misses, Some(&cutoff), &set(&["t"]), &tree(&["acked"]), 10).unwrap();
    assert_eq!(eids(&rows), e(&["kept"]));
}

// ---------------------------------------------------------------------------
// provenance_debt
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Store {
    has_key: bool,
    counts: Vec<(PyStr, i64)>,
    ids: Vec<PyStr>,
    fail_counts: bool,
    fail_ids: bool,
    reads: Vec<&'static str>,
}

impl ProvenanceStore for Store {
    type Error = &'static str;
    fn has_key(&mut self) -> bool {
        self.reads.push("has_key");
        self.has_key
    }
    fn provenance_counts(&mut self) -> Result<Vec<(PyStr, i64)>, &'static str> {
        self.reads.push("counts");
        if self.fail_counts {
            return Err("counts");
        }
        Ok(self.counts.clone())
    }
    fn unaccounted_ids(&mut self) -> Result<Vec<PyStr>, &'static str> {
        self.reads.push("ids");
        if self.fail_ids {
            return Err("ids");
        }
        Ok(self.ids.clone())
    }
}

fn memory(id: &str, body: &str) -> Memory {
    let at = dt("2026-10-01T00:00:00+00:00");
    Memory {
        fields: RecordFields {
            id: cps(id),
            created: at,
            updated: at,
            scopes: vec![cps("global")],
            confidence: Confidence::MEMBERS[0].1,
            source: Source::MEMBERS[0].1,
            body: cps(body),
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

#[test]
fn no_key_is_none_and_reads_nothing_more() {
    let mut store = Store {
        counts: vec![(cps("signed"), 1)],
        ..Store::default()
    };
    assert_eq!(provenance_debt(&mut store, &[]), Ok(None));
    assert_eq!(store.reads, ["has_key"]);
}

#[test]
fn the_reads_in_order_and_their_errors_passed_up() {
    let mut store = Store {
        has_key: true,
        fail_counts: true,
        ..Store::default()
    };
    assert_eq!(provenance_debt(&mut store, &[]), Err("counts"));
    assert_eq!(store.reads, ["has_key", "counts"]);
    let mut store = Store {
        has_key: true,
        fail_ids: true,
        ..Store::default()
    };
    assert_eq!(provenance_debt(&mut store, &[]), Err("ids"));
    assert_eq!(store.reads, ["has_key", "counts", "ids"]);
}

#[test]
fn the_cap_counts_rows_and_the_total_counts_every_id() {
    let mut ids: Vec<PyStr> = (0..10).map(|i| cps(&format!("gone{i}"))).collect();
    ids.extend((0..30).map(|i| cps(&format!("m{i:02}"))));
    let memories: Vec<Memory> = (0..30).map(|i| memory(&format!("m{i:02}"), "B.")).collect();
    let mut store = Store {
        has_key: true,
        counts: vec![(cps("unaccounted"), 40), (cps("signed"), 2)],
        ids,
        ..Store::default()
    };
    let debt = provenance_debt(&mut store, &memories).unwrap().unwrap();
    assert_eq!(debt.unaccounted_total, 40);
    assert_eq!(debt.unaccounted.len(), PROVENANCE_ROW_CAP);
    assert_eq!(debt.unaccounted[0].id, cps("m00"));
    assert_eq!(
        debt.counts,
        vec![(cps("unaccounted"), 40), (cps("signed"), 2)]
    );
}

#[test]
fn of_two_memories_with_one_id_the_last_is_read() {
    let mut store = Store {
        has_key: true,
        ids: vec![cps("a")],
        ..Store::default()
    };
    let memories = [
        memory("a", "First one. More."),
        memory("a", "Last one. More."),
    ];
    let debt = provenance_debt(&mut store, &memories).unwrap().unwrap();
    assert_eq!(debt.unaccounted[0].summary, cps("Last one"));
}
