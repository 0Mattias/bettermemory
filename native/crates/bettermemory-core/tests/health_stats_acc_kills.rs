//! Cases a plausible wrong `health_stats::StatsAccumulator` fails: actor
//! counters kept sorted instead of in insertion order, ids counted per id
//! instead of once per event, a stamp compared by its fields instead of
//! its instant (or replaced on a tie) in each of the four comparisons, a
//! cutoff that can shrink, the repeat early-out taken before the coverage
//! count, the admin exclusion applied past the session tally, the session
//! fallback read on any falsy value but not on a truthy non-`str`, an
//! empty session hashed by the admin check, a write's non-`str` key read as
//! TypeError, a repeated seed key keeping its first value, an empty id
//! counted, an offset under one second kept where 3.13.13 reads UTC, and a
//! count that wraps or saturates at `i64::MAX`.

use std::collections::HashSet;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model::MemoryStats;
use bettermemory_core::health_stats::{AccumulatorRollups, HealthStatsError, StatsAccumulator};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn d(pairs: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(pairs.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn ids(items: &[&str]) -> PyValue {
    PyValue::List(items.iter().map(|i| s(i)).collect())
}

fn dt(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).expect("an isoformat")
}

fn stats(id: &str) -> MemoryStats {
    let at = dt("2026-10-01T00:00:00+00:00");
    MemoryStats::new(cps(id), vec![cps("global")], cps("s"), at, at)
}

fn table(keys: &[&str]) -> Vec<(PyStr, MemoryStats)> {
    keys.iter().map(|k| (cps(k), stats(k))).collect()
}

fn walk_over(
    by_id: Vec<(PyStr, MemoryStats)>,
    events: &[PyValue],
) -> (Vec<(PyStr, MemoryStats)>, AccumulatorRollups) {
    let tombstoned: HashSet<PyStr> = [cps("t")].into_iter().collect();
    let mut acc = StatsAccumulator::new(by_id, tombstoned);
    for ev in events {
        acc.handle_event(ev).expect("walks");
    }
    acc.rollups()
}

fn walk(events: &[PyValue]) -> (Vec<(PyStr, MemoryStats)>, AccumulatorRollups) {
    walk_over(table(&["a", "b"]), events)
}

fn iso(dt: Option<&DateTime>) -> Option<String> {
    dt.map(DateTime::isoformat)
}

#[test]
fn actor_counters_keep_insertion_order() {
    let (_, r) = walk(&[
        d(vec![
            ("kind", s("search")),
            ("actor", d(vec![("client", s("zz"))])),
        ]),
        d(vec![("kind", s("x"))]),
        d(vec![
            ("kind", s("search")),
            ("actor", d(vec![("client", s("aa"))])),
        ]),
        d(vec![("kind", s("search"))]),
    ]);
    let keys: Vec<Option<PyStr>> = r
        .actor_events
        .items()
        .iter()
        .map(|(k, _)| k.clone())
        .collect();
    assert_eq!(keys, vec![Some(cps("zz")), None, Some(cps("aa"))]);
    let searches: Vec<(Option<PyStr>, i64)> = r.actor_searches.items().to_vec();
    assert_eq!(
        searches,
        vec![(Some(cps("zz")), 1), (Some(cps("aa")), 1), (None, 1)]
    );
}

#[test]
fn ids_count_once_per_event_in_a_use_but_not_in_a_search() {
    let (by_id, r) = walk(&[
        d(vec![
            ("kind", s("use")),
            ("outcome", s("applied")),
            ("ids", ids(&["a", "a", "z", "z", "t"])),
        ]),
        d(vec![("kind", s("search")), ("returned", ids(&["b", "b"]))]),
    ]);
    assert_eq!(by_id[0].1.applied_count, 1);
    assert_eq!(by_id[0].1.model_applied_count, 1);
    assert_eq!(r.orphan_use_events, 1);
    assert_eq!(by_id[1].1.retrieval_count, 2);
    assert_eq!(r.actor_applies.items(), &[(None, 1)]);
}

#[test]
fn earliest_retrieval_by_instant_first_kept_on_a_tie() {
    let search = |id: &str, ts: &str| {
        d(vec![
            ("kind", s("search")),
            ("returned", ids(&[id])),
            ("ts", s(ts)),
        ])
    };
    let (_, r) = walk(&[
        // Later fields, earlier instant: replaces.
        search("a", "2026-10-05T01:00:00+00:00"),
        search("a", "2026-10-05T02:00:00+02:00"),
        // The same instant at another offset: kept.
        search("a", "2026-10-05T00:00:00Z"),
        // Earlier fields, later instant: kept.
        search("b", "2026-10-05T00:00:00Z"),
        search("b", "2026-10-04T23:00:00-02:00"),
    ]);
    let got: Vec<(PyStr, String)> = r
        .earliest_retrieval_by_id
        .items()
        .iter()
        .map(|(k, v)| (k.clone(), v.isoformat()))
        .collect();
    assert_eq!(
        got,
        vec![
            (cps("a"), "2026-10-05T02:00:00+02:00".to_owned()),
            (cps("b"), "2026-10-05T00:00:00+00:00".to_owned()),
        ]
    );
}

#[test]
fn last_used_and_last_contradicted_by_instant_first_kept_on_a_tie() {
    let used = |outcome: &str, ts: &str| {
        d(vec![
            ("kind", s("use")),
            ("outcome", s(outcome)),
            ("ids", ids(&["a"])),
            ("ts", s(ts)),
        ])
    };
    let (by_id, _) = walk(&[
        used("contradicted", "2026-10-05T02:00:00+02:00"),
        // Earlier fields, later instant: replaces.
        used("contradicted", "2026-10-05T01:00:00Z"),
        // The same instant at another offset: kept.
        used("contradicted", "2026-10-05T03:00:00+02:00"),
        // Later fields, earlier instant: kept.
        used("contradicted", "2026-10-05T02:30:00+02:00"),
    ]);
    let a = &by_id[0].1;
    assert_eq!(a.contradicted_count, 4);
    assert_eq!(
        iso(a.last_contradicted_at.as_ref()).as_deref(),
        Some("2026-10-05T01:00:00+00:00")
    );
    assert_eq!(
        iso(a.last_used_at.as_ref()).as_deref(),
        Some("2026-10-05T01:00:00+00:00")
    );
}

#[test]
fn a_seeded_stamp_is_kept_on_a_tie_and_a_naive_one_is_type_error() {
    let mut seeded = table(&["a"]);
    seeded[0].1.last_used_at = Some(dt("2026-10-05T00:00:00+00:00"));
    let ev = d(vec![
        ("kind", s("use")),
        ("outcome", s("applied")),
        ("ids", ids(&["a"])),
        ("ts", s("2026-10-05T02:00:00+02:00")),
    ]);
    let (by_id, _) = walk_over(seeded.clone(), std::slice::from_ref(&ev));
    assert_eq!(
        iso(by_id[0].1.last_used_at.as_ref()).as_deref(),
        Some("2026-10-05T00:00:00+00:00")
    );
    seeded[0].1.last_used_at = Some(dt("2026-10-05T00:00:00"));
    let mut acc = StatsAccumulator::new(seeded, HashSet::new());
    assert_eq!(acc.handle_event(&ev), Err(HealthStatsError::TypeError));
}

#[test]
fn the_cutoff_only_extends_by_instant() {
    let cut = |ts: &str| {
        d(vec![
            ("kind", s("silent_miss_cutoff")),
            ("cutoff_ts", s(ts)),
        ])
    };
    let (_, r) = walk(&[
        cut("2026-10-05T02:00:00+02:00"),
        // The same instant: kept.
        cut("2026-10-05T00:00:00Z"),
        // Earlier fields, later instant: replaces.
        cut("2026-10-05T01:00:00Z"),
        // Later fields, earlier instant, and older: kept.
        cut("2026-10-05T02:30:00+02:00"),
        cut("2026-10-01T00:00:00Z"),
    ]);
    assert_eq!(
        iso(r.latest_miss_cutoff.as_ref()).as_deref(),
        Some("2026-10-05T01:00:00+00:00")
    );
}

#[test]
fn a_repeat_audit_counts_coverage_then_stops() {
    let (_, r) = walk(&[
        d(vec![
            ("kind", s("turn_audited")),
            ("triggered_from", s("stop_hook")),
            ("repeat", PyValue::Bool(true)),
        ]),
        d(vec![
            ("kind", s("turn_audited")),
            ("repeat", PyValue::int(0)),
            ("verdict", PyValue::int(5)),
        ]),
    ]);
    assert_eq!(r.hook_telemetry_events, 1);
    assert_eq!(r.silent_miss_audited, vec![(None, None)]);
}

#[test]
fn admin_rows_leave_the_session_tally_only() {
    let (by_id, r) = walk(&[
        d(vec![
            ("kind", s("use")),
            ("outcome", s("applied")),
            ("attribution", s("cli_restore")),
            ("session", s("admin")),
            ("ids", ids(&["a"])),
        ]),
        d(vec![
            ("kind", s("silent_miss_cutoff")),
            ("session", s("admin2")),
        ]),
        d(vec![
            ("kind", s("x")),
            ("session", s("s1")),
            ("attribution", s("cli")),
        ]),
    ]);
    assert_eq!(by_id[0].1.applied_count, 1);
    assert_eq!(r.actor_applies.items(), &[(None, 1)]);
    assert_eq!(
        r.sessions.iter().cloned().collect::<Vec<_>>(),
        vec![cps("s1")]
    );
    assert_eq!(r.total_events, 3);
}

#[test]
fn the_session_fallback_follows_truthiness() {
    let (_, r) = walk(&[
        d(vec![
            ("kind", s("x")),
            ("session", PyValue::int(0)),
            ("session_id", s("s1")),
        ]),
        d(vec![
            ("kind", s("x")),
            ("session", PyValue::int(5)),
            ("session_id", s("s2")),
        ]),
        d(vec![
            ("kind", s("x")),
            ("session", s("")),
            ("session_id", s("s3")),
        ]),
    ]);
    assert_eq!(
        r.sessions.iter().cloned().collect::<Vec<_>>(),
        vec![cps("s1"), cps("s3")]
    );
}

#[test]
fn an_unhashable_kind_raises_only_with_a_session() {
    let mut acc = StatsAccumulator::new(table(&["a"]), HashSet::new());
    let quiet = d(vec![("kind", ids(&["use"])), ("ids", ids(&["a"]))]);
    assert_eq!(acc.handle_event(&quiet), Ok(()));
    // An empty `str` session is read and found empty before the admin
    // check, so the kind is never hashed.
    let empty = d(vec![
        ("kind", ids(&["use"])),
        ("session", s("")),
        ("session_id", s("")),
    ]);
    assert_eq!(acc.handle_event(&empty), Ok(()));
    let empty_id = d(vec![("kind", ids(&[])), ("session_id", s(""))]);
    assert_eq!(acc.handle_event(&empty_id), Ok(()));
    let loud = d(vec![("kind", ids(&["use"])), ("session", s("s1"))]);
    assert_eq!(acc.handle_event(&loud), Err(HealthStatsError::TypeError));
    assert_eq!(acc.handle_event(&s("use")), Err(HealthStatsError::NotADict));
}

#[test]
fn a_write_with_a_key_that_is_not_a_str_is_attribute_error() {
    // `is_audit_row` calls `str.endswith` on every key of a write.
    let mut acc = StatsAccumulator::new(table(&["a"]), HashSet::new());
    let ev = PyValue::Dict(vec![
        (s("kind"), s("write")),
        (s("status"), s("ok")),
        (PyValue::int(1), PyValue::Bool(true)),
    ]);
    let got = acc.handle_event(&ev);
    assert_eq!(got, Err(HealthStatsError::AttributeError));
    assert_eq!(got.unwrap_err().name(), "AttributeError");
}

#[test]
fn a_repeated_seed_key_keeps_its_first_place_and_last_value() {
    let mut later = stats("a");
    later.retrieval_count = 5;
    let acc = StatsAccumulator::new(
        vec![
            (cps("a"), stats("a")),
            (cps("b"), stats("b")),
            (cps("a"), later),
        ],
        HashSet::new(),
    );
    let keys: Vec<&PyStr> = acc.by_id().iter().map(|(k, _)| k).collect();
    assert_eq!(keys, [&cps("a"), &cps("b")]);
    assert_eq!(acc.by_id()[0].1.retrieval_count, 5);
}

#[test]
fn an_empty_id_is_never_shown_updated_or_verified() {
    let (by_id, r) = walk_over(
        table(&["", "a"]),
        &[
            d(vec![("kind", s("show")), ("id", s(""))]),
            d(vec![("kind", s("update")), ("id", s(""))]),
            d(vec![("kind", s("verify")), ("id", s(""))]),
            d(vec![("kind", s("show")), ("id", s("a"))]),
        ],
    );
    assert_eq!(by_id[0].1.show_count, 0);
    assert_eq!(by_id[1].1.show_count, 1);
    assert_eq!(r.resolution_events_by_id[0].0, cps(""));
    assert!(r.resolution_events_by_id[0].1.is_empty());
}

#[test]
fn an_offset_under_one_second_reads_as_utc() {
    // CPython 3.13.13 reads `+00:00:00.5` as UTC with the fraction
    // dropped; the crate's reader keeps it (datetime D1). Each pair is
    // ordered so that the kept offset would pick the other stamp.
    let (by_id, r) = walk(&[
        d(vec![
            ("kind", s("use")),
            ("outcome", s("contradicted")),
            ("ids", ids(&["a"])),
            ("ts", s("2026-10-11T23:59:59.75Z")),
        ]),
        d(vec![
            ("kind", s("use")),
            ("outcome", s("contradicted")),
            ("ids", ids(&["a"])),
            ("ts", s("2026-10-12T00:00:00+00:00:00.5")),
        ]),
        d(vec![
            ("kind", s("search")),
            ("returned", ids(&["b"])),
            ("ts", s("2026-10-12T00:00:00.25Z")),
        ]),
        d(vec![
            ("kind", s("search")),
            ("returned", ids(&["b"])),
            ("ts", s("2026-10-12T00:00:00-000000.5")),
        ]),
        d(vec![
            ("kind", s("silent_miss_cutoff")),
            ("cutoff_ts", s("2026-10-11T23:59:59.75Z")),
        ]),
        d(vec![
            ("kind", s("silent_miss_cutoff")),
            ("cutoff_ts", s("2026-10-12T00:00:00+00:00:00.000001")),
        ]),
        d(vec![
            ("kind", s("turn_audited")),
            ("ts", s("2026-10-12T00:00:00-00:00:00,25")),
            ("verdict", s("miss")),
        ]),
        d(vec![
            ("kind", s("search_miss")),
            ("ts", s("2026-10-12T00:00:00+00:00:01.5")),
        ]),
        d(vec![
            ("kind", s("turn_audited")),
            ("ts", s("2026-10-12T00:00:00-00:00:01")),
            ("verdict", s("miss")),
        ]),
    ]);
    let utc = Some("2026-10-12T00:00:00+00:00".to_owned());
    assert_eq!(iso(by_id[0].1.last_used_at.as_ref()), utc);
    assert_eq!(iso(by_id[0].1.last_contradicted_at.as_ref()), utc);
    assert_eq!(iso(r.earliest_retrieval_by_id.get(&cps("b"))), utc);
    assert_eq!(iso(r.latest_miss_cutoff.as_ref()), utc);
    assert_eq!(iso(r.silent_miss_audited[0].0.as_ref()), utc);
    // An offset of a second or more keeps its fraction in every release.
    assert_eq!(
        iso(r.silent_miss_events[0].ts.as_ref()),
        Some("2026-10-12T00:00:00+00:00:01.500000".to_owned())
    );
    assert_eq!(
        iso(r.silent_miss_audited[1].0.as_ref()),
        Some("2026-10-12T00:00:00-00:00:01".to_owned())
    );
}

#[test]
fn a_count_declines_past_i64_max() {
    let mut seeded = table(&["a"]);
    seeded[0].1.retrieval_count = i64::MAX;
    let mut acc = StatsAccumulator::new(seeded, HashSet::new());
    let ev = d(vec![("kind", s("search")), ("returned", ids(&["a"]))]);
    assert_eq!(acc.handle_event(&ev), Err(HealthStatsError::CountOverflow));
    assert_eq!(acc.by_id()[0].1.retrieval_count, i64::MAX);
    assert_eq!(HealthStatsError::CountOverflow.name(), "CountOverflow");
}

#[test]
fn only_an_audit_write_counts_its_markers() {
    let (_, r) = walk(&[
        d(vec![
            ("kind", s("write")),
            ("markers", ids(&["sha:874b0b0"])),
        ]),
        d(vec![
            ("kind", s("write")),
            ("status", s("duplicate")),
            ("markers", ids(&["sha:874b0b0", "sha:1234567"])),
            ("markers_acknowledged", s("sha:abcdef0")),
        ]),
    ]);
    assert_eq!(r.marker_fires.items(), &[(cps("sha:<commit>"), 2)]);
    assert_eq!(r.marker_overrides.items(), &[(cps("sha:<commit>"), 1)]);
}
