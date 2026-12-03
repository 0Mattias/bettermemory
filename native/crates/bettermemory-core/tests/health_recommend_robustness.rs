//! `compute_recommendations` over hostile reports: no panic in debug or
//! release builds, and linear cost.
//!
//! - Every count at both ends of `i64`, in every bucket at once: the
//!   texts hold the count whole, and the unread total, a sum over the
//!   caller's debt and every group in `i128`, is declined past `i64`
//!   (`NotPorted`) and answered when it comes back under, however far
//!   the partial sums went; a total below `i64::MIN` recommends nothing.
//! - 100,000 groups of `i64::MAX` unread each: declined, no overflow.
//! - 100,000 rows in every list, 100,000 unread ids per bucket (all one
//!   id, all distinct) and 100,000 causes per bucket: ten times the
//!   input takes under `timing::TENFOLD` times the time. The reference
//!   tests each unread id against every id taken so far, so its cost
//!   grows with the square of the distinct ids; the port stops at the
//!   ten it answers.
//! - Texts of a million code points as ids, causes and scopes.

mod timing;

use std::hint::black_box;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model::{
    CommitDriftDebt, CommitDriftRow, CrossRepoDrift, CrossRepoDriftGroup, HealthReport,
    MemoryStats, ProvenanceDebt, ProvenanceRow, RECOMMENDATION_KINDS,
};
use bettermemory_core::health_recommend::{compute_recommendations, Error};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};

fn d1() -> DateTime {
    DateTime::new(2026, 3, 1, 12, 0, 0, 0, Some(0)).expect("a datetime")
}

fn id(j: usize) -> PyStr {
    cps(&format!("m{j}"))
}

fn memories(n: usize) -> Vec<MemoryStats> {
    (0..n)
        .map(|j| MemoryStats::new(id(j), vec![], vec![], d1(), d1()))
        .collect()
}

fn drift_rows(n: usize) -> Vec<CommitDriftRow> {
    (0..n)
        .map(|j| CommitDriftRow::new(id(j), vec![], vec![], None, 0))
        .collect()
}

fn causes(n: usize, count: i64) -> Vec<(PyStr, i64)> {
    (0..n).map(|j| (cps(&format!("c{j}")), count)).collect()
}

fn group(unread: i64) -> CrossRepoDriftGroup {
    let mut g = CrossRepoDriftGroup::new(cps("r"), cps("/w"));
    g.unread = unread;
    g
}

/// A report with `n` rows in every list and bucket, `n` unread ids per
/// bucket (distinct, or all one id) and `n` causes per bucket, over a debt
/// and two groups.
fn report_of(n: usize, distinct: bool) -> HealthReport {
    let mut r = HealthReport::new(d1(), 30, 0, 0, 0);
    r.dead_weight = memories(n);
    r.contradicted = memories(n);
    r.cold_endorsement_memories.rows = memories(n);
    r.cold_endorsement_memories.total = n as i64;
    let unread_ids: Vec<PyStr> = if distinct {
        (0..n).map(id).collect()
    } else {
        vec![id(0); n]
    };
    let mut d = CommitDriftDebt::new(None, None);
    d.rows = drift_rows(n);
    d.total_drifted = n as i64;
    d.unread = n as i64;
    d.unread_causes = causes(n, 1);
    d.unread_ids = unread_ids.clone();
    r.commit_drift_debt = Some(d);
    let groups = (0..2)
        .map(|_| {
            let mut g = group(n as i64);
            g.rows = drift_rows(n);
            g.unread_causes = causes(n, 2);
            g.unread_ids = unread_ids.clone();
            g
        })
        .collect();
    r.cross_repo_drift = Some(CrossRepoDrift {
        groups,
        ..Default::default()
    });
    let mut p = ProvenanceDebt::new(vec![], n as i64);
    p.unaccounted = (0..n)
        .map(|j| ProvenanceRow {
            id: id(j),
            scopes: vec![],
            summary: vec![],
            created: d1(),
        })
        .collect();
    r.provenance = Some(p);
    r.rare_scopes = (0..n).map(id).collect();
    r
}

fn kinds(r: &HealthReport) -> Vec<String> {
    let recs = compute_recommendations(r).expect("an answer");
    recs.iter()
        .map(|x| to_string(&x.kind).expect("text"))
        .collect()
}

#[test]
fn a_large_report_answers_every_kind_capped() {
    let r = report_of(100_000, true);
    let recs = compute_recommendations(&r).expect("an answer");
    assert_eq!(kinds(&r), RECOMMENDATION_KINDS);
    for x in &recs {
        assert!(x.memory_ids.len() <= 10);
    }
    let unread = &recs[4];
    assert_eq!(unread.count, 300_000);
    assert_eq!(unread.memory_ids, (0..10).map(id).collect::<Vec<_>>());
    let scope = recs[6].scope.as_ref().expect("a scope");
    let want: Vec<String> = (0..10).map(|j| format!("m{j}")).collect();
    assert_eq!(to_string(scope), Some(want.join(", ")));
}

#[test]
fn counts_at_both_ends_of_i64() {
    for n in [i64::MAX, i64::MIN, 0, -1] {
        let mut r = HealthReport::new(d1(), 30, 0, 0, 0);
        r.cold_endorsement_memories.total = n;
        r.cold_endorsement_memories.min_retrievals = n;
        let mut d = CommitDriftDebt::new(None, None);
        d.total_drifted = n;
        d.unread = n;
        d.unread_causes = vec![(cps("timeout"), n)];
        r.commit_drift_debt = Some(d);
        r.provenance = Some(ProvenanceDebt::new(vec![], n));
        let got = compute_recommendations(&r).expect("an answer");
        let fires = n >= 3;
        assert_eq!(got.len(), if fires { 4 } else { 0 }, "at {n}");
        for x in &got {
            assert_eq!(x.count, n);
            let summary = to_string(&x.summary).expect("text");
            assert!(summary.starts_with(&format!("{n} memories")), "{summary}");
        }
    }
}

#[test]
fn unread_sums_past_i64_decline_or_come_back() {
    let mut r = HealthReport::new(d1(), 30, 0, 0, 0);
    r.commit_drift_debt = Some(CommitDriftDebt::new(None, None));
    let groups = (0..100_000).map(|_| group(i64::MAX)).collect();
    r.cross_repo_drift = Some(CrossRepoDrift {
        groups,
        ..Default::default()
    });
    assert_eq!(compute_recommendations(&r), Err(Error::NotPorted));
    let x = r.cross_repo_drift.as_mut().expect("groups");
    x.groups.extend((0..100_000).map(|_| group(i64::MIN)));
    x.groups.push(group(100_001));
    let got = compute_recommendations(&r).expect("an answer");
    assert_eq!(
        got[0].count, 1,
        "back under the top: 100,000 times -1, plus 100,001"
    );
    let x = r.cross_repo_drift.as_mut().expect("groups");
    x.groups = (0..100_000).map(|_| group(i64::MIN)).collect();
    assert!(compute_recommendations(&r).expect("an answer").is_empty());
}

#[test]
fn cause_sums_past_i64_are_written_whole() {
    let mut r = HealthReport::new(d1(), 30, 0, 0, 0);
    let groups = (0..10_000)
        .map(|_| {
            let mut g = group(0);
            g.unread_causes = vec![(cps("timeout"), i64::MAX)];
            g
        })
        .collect();
    r.cross_repo_drift = Some(CrossRepoDrift {
        groups,
        ..Default::default()
    });
    let mut d = CommitDriftDebt::new(None, None);
    d.unread = 1;
    r.commit_drift_debt = Some(d);
    let got = compute_recommendations(&r).expect("an answer");
    let want = i128::from(i64::MAX) * 10_000;
    let summary = to_string(&got[0].summary).expect("text");
    assert!(summary.contains(&format!("(timeout {want})")), "{summary}");
}

#[test]
fn texts_of_a_million_code_points() {
    let long: PyStr = vec![0x1F600; 1_000_000];
    let mut r = HealthReport::new(d1(), 30, 0, 0, 0);
    r.rare_scopes = vec![long.clone(); 12];
    let mut d = CommitDriftDebt::new(None, None);
    d.unread = 1;
    d.unread_causes = vec![(long.clone(), 1), (vec![0xD800; 1_000_000], 2)];
    d.unread_ids = vec![long.clone(); 3];
    r.commit_drift_debt = Some(d);
    let got = compute_recommendations(&r).expect("an answer");
    assert_eq!(got[0].memory_ids, vec![long.clone()]);
    assert!(got[0].summary.len() > 2_000_000);
    assert_eq!(
        got[1].scope.as_ref().map(Vec::len),
        Some(10 * 1_000_000 + 9 * 2)
    );
}

#[test]
fn the_cost_is_linear_in_the_rows() {
    for distinct in [true, false] {
        let (small, big) = (report_of(10_000, distinct), report_of(100_000, distinct));
        timing::grows_within(
            "compute_recommendations over the rows",
            timing::TENFOLD,
            &mut || timing::once(|| black_box(compute_recommendations(&small))),
            &mut || timing::once(|| black_box(compute_recommendations(&big))),
        );
    }
}

#[test]
fn the_cost_is_linear_in_the_groups() {
    let groups_of = |n: usize| {
        let mut r = HealthReport::new(d1(), 30, 0, 0, 0);
        let groups = (0..n)
            .map(|j| {
                let mut g = group(1);
                g.unread_causes = vec![(cps(&format!("c{}", j % 7)), 1)];
                g.unread_ids = vec![id(j % 5)];
                g
            })
            .collect();
        r.cross_repo_drift = Some(CrossRepoDrift {
            groups,
            ..Default::default()
        });
        r
    };
    let (small, big) = (groups_of(10_000), groups_of(100_000));
    timing::grows_within(
        "compute_recommendations over the groups",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(compute_recommendations(&small))),
        &mut || timing::once(|| black_box(compute_recommendations(&big))),
    );
}
