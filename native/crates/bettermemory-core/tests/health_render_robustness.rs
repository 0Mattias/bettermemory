//! Hostile reports for `health_render`: 100,000 rows in every bucket,
//! summaries of a million code points, every count at both ends of `i64`,
//! skipped values nested past the reference's recursion limit, an escape
//! that costs what its output bytes cost, and a cost linear in the rows
//! (`tests/timing`: 30,000 rows per bucket within `TENFOLD` times the time
//! of 3,000, the text and the JSON).

mod common;
mod timing;

use std::hint::black_box;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model as hm;
use bettermemory_core::health_render::{render_json, render_text, HealthRenderError};
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::store::journal::EpisodeVolume;
use bettermemory_core::unicode::cps;
use common::health_report::dt;
use serde_json::json;

fn d1() -> DateTime {
    dt(&json!([2026, 3, 1, 12, 0, 0, 0, 0]))
}

fn memory(i: usize, summary: &PyStr) -> hm::MemoryStats {
    hm::MemoryStats::new(
        cps(&format!("m{i}")),
        vec![cps("g")],
        summary.clone(),
        d1(),
        d1(),
    )
}

fn drift_row(i: usize) -> hm::CommitDriftRow {
    hm::CommitDriftRow::new(cps(&format!("r{i}")), vec![], cps(""), None, i as i64)
}

fn skip(i: usize) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::str("repo"), PyValue::str(&format!("c{i}"))),
        (PyValue::str("worktree_root"), PyValue::str("/w")),
        (PyValue::str("reason"), PyValue::str("missing")),
    ])
}

/// A report with `n` rows in every list it holds.
fn big(n: usize, summary: &PyStr) -> hm::HealthReport {
    let mut r = hm::HealthReport::new(d1(), 30, 0, 0, 0);
    let rows: Vec<_> = (0..n).map(|i| memory(i, summary)).collect();
    r.dead_weight = rows.clone();
    r.cold_memories = rows.clone();
    r.heavily_used = rows.clone();
    r.contradicted = rows.clone();
    r.marker_stats = (0..n)
        .map(|i| hm::MarkerStats {
            marker: cps(&format!("k{i}")),
            fire_count: i as i64,
            override_count: 1,
        })
        .collect();
    r.scope_health = (0..n)
        .map(|i| hm::ScopeHealth {
            scope: cps(&format!("s{i}")),
            active: i as i64,
            dead: 0,
            cold: 0,
            contradicted: 0,
            applied_total: 0,
        })
        .collect();
    r.rare_scopes = (0..n).map(|i| cps(&format!("t{i}"))).collect();
    r.actor_slices.declared = (0..n)
        .map(|i| hm::ActorSlice {
            client: Some(cps(&format!("a{i}"))),
            models: vec![(cps("z"), 1), (cps("a"), 1)],
            ..Default::default()
        })
        .collect();
    let mut v = hm::VerificationDebt::new(30);
    v.never_verified = rows.clone();
    v.never_verified_total = n as i64;
    v.stale = rows.clone();
    v.stale_total = n as i64;
    r.verification_debt = v;
    let mut c = hm::ColdEndorsementMemories::new(30);
    c.rows = rows;
    c.total = n as i64;
    r.cold_endorsement_memories = c;
    let mut d = hm::CommitDriftDebt::new(Some(cps("repo")), None);
    d.rows = (0..n).map(drift_row).collect();
    d.total_drifted = n as i64;
    d.unread = n as i64;
    d.unread_causes = (0..n).map(|i| (cps(&format!("c{i}")), 1)).collect();
    r.commit_drift_debt = Some(d);
    let groups = (0..n / 100)
        .map(|g| {
            let mut x = hm::CrossRepoDriftGroup::new(cps(&format!("g{g}")), cps("/w"));
            x.rows = (0..100).map(drift_row).collect();
            x.total_drifted = 100;
            x
        })
        .collect();
    r.cross_repo_drift = Some(hm::CrossRepoDrift {
        groups,
        skipped: (0..n).map(skip).collect(),
        total_drifted: n as i64,
        unanchorable: 0,
    });
    r
}

#[test]
fn a_hundred_thousand_rows_per_bucket() {
    let n = 100_000;
    let r = big(n, &cps("s"));
    let t = render_text(&r).expect("a text");
    // Capped: dead weight and cold, twenty rows each. Whole: heavily used,
    // contradicted, markers, scopes, actors, rare scopes, never-verified,
    // stale, cold endorsements, drift rows, the groups' rows and skipped.
    assert_eq!(t.matches("\n  ... and 99980 more\n").count(), 2);
    assert_eq!(t.matches(" [applied=0 (auto=0 exp=0)] g: s\n").count(), n);
    assert_eq!(t.matches("\n  (skipped c").count(), n);
    assert_eq!(t.matches(" commits, verified=?] : \n").count(), 2 * n);
    assert!(t.contains("models=a,z\n"));
    let j = render_json(&r).expect("json");
    assert!(j.ends_with("}\n"));
}

#[test]
fn megabyte_summaries() {
    let summary: PyStr = std::iter::repeat_n(0x1b, 1_000_000).collect();
    let mut r = hm::HealthReport::new(d1(), 30, 0, 0, 0);
    r.dead_weight = vec![memory(0, &summary)];
    let mut c = hm::TelemetryCoverage::new(0, false, true);
    c.reason = Some(summary.clone());
    r.telemetry_coverage = Some(c);
    r.rare_scopes = vec![summary.clone()];
    let t = render_text(&r).expect("a text");
    let row = t.lines().find(|l| l.starts_with("  m0 ")).expect("the row");
    assert_eq!(row.len(), "  m0 [retrievals=0] g: ".len() + 4_000_000);
    // The row and the rare scope: with a row, no NOT MEASURED line.
    assert_eq!(t.matches("\\x1b").count(), 2_000_000);
    assert!(!t.contains("NOT MEASURED"));
    let j = render_json(&r).expect("json");
    // The summary, the coverage's reason and the rare scope.
    assert_eq!(j.matches("\\u001b").count(), 3_000_000);
}

/// A report whose summary, coverage reason and rare scope each hold
/// `summary`.
fn three_summaries(summary: &PyStr) -> hm::HealthReport {
    let mut r = hm::HealthReport::new(d1(), 30, 0, 0, 0);
    r.dead_weight = vec![memory(0, summary)];
    let mut c = hm::TelemetryCoverage::new(0, false, true);
    c.reason = Some(summary.clone());
    r.telemetry_coverage = Some(c);
    r.rare_scopes = vec![summary.clone()];
    r
}

/// An escape costs what a plain code point of the output costs: a million
/// U+001B per summary (six output bytes each, `\u001b`) within twice the
/// time of six million plain letters per summary, the same output. Each
/// escape once formatted a new string: 0.18 s, about twenty times the
/// reference's C encoder (0.009 s) and four times the plain report here.
/// Written in place, 0.029 s.
#[test]
fn an_escape_costs_what_its_bytes_cost() {
    let escaped = three_summaries(&std::iter::repeat_n(0x1b, 1_000_000).collect());
    let plain = three_summaries(&std::iter::repeat_n(u32::from(b'a'), 6_000_000).collect());
    let (e, p) = (
        render_json(&escaped).expect("json"),
        render_json(&plain).expect("json"),
    );
    assert_eq!(e.len(), p.len());
    timing::grows_within(
        "render_json over escapes against plain letters",
        2,
        &mut || timing::once(|| black_box(render_json(&plain))),
        &mut || timing::once(|| black_box(render_json(&escaped))),
    );
}

fn every_count(r: &mut hm::HealthReport, v: i64) {
    r.window_days = v;
    r.total_active_memories = v;
    r.total_events = v;
    r.distinct_sessions = v;
    r.orphan_use_events = v;
    r.episode_volume = Some(EpisodeVolume {
        sessions: v,
        episodes: v,
        bytes: v,
        prunable_sessions: v,
        ttl_days: v,
    });
    for m in r
        .dead_weight
        .iter_mut()
        .chain(r.cold_memories.iter_mut())
        .chain(r.heavily_used.iter_mut())
        .chain(r.contradicted.iter_mut())
    {
        m.retrieval_count = v;
        m.applied_count = v;
        m.auto_applied_count = v;
        m.explicit_applied_count = v;
        m.contradicted_count = v;
    }
    for m in &mut r.marker_stats {
        m.fire_count = v;
        m.override_count = v;
    }
    for s in &mut r.scope_health {
        (s.active, s.dead, s.cold, s.contradicted, s.applied_total) = (v, v, v, v, v);
    }
    for a in r.actor_slices.declared.iter_mut() {
        (
            a.memories,
            a.memories_in_window,
            a.events,
            a.searches,
            a.applies,
        ) = (v, v, v, v, v);
    }
    let vd = &mut r.verification_debt;
    vd.stale_after_days = v;
    vd.never_verified_total = v;
    vd.stale_total = v;
    vd.fresh_count = v;
    vd.never_verified_checkable = v;
    vd.stale_checkable = v;
    r.cold_endorsement_memories.min_retrievals = v;
    r.cold_endorsement_memories.total = v;
    r.silent_misses = hm::SilentMissStats {
        audited_total: v,
        miss_total: v,
        unique_miss_memories: v,
        no_signal_total: v,
    };
    if let Some(d) = r.commit_drift_debt.as_mut() {
        d.total_drifted = v;
        d.unread = v;
        d.unread_causes = vec![(cps("timeout"), v)];
        for row in &mut d.rows {
            row.commits_since_verify = v;
        }
    }
    if let Some(x) = r.cross_repo_drift.as_mut() {
        x.total_drifted = v;
        x.unanchorable = v;
        for g in &mut x.groups {
            (g.total_drifted, g.candidates, g.unread) = (v, v, v);
        }
    }
}

#[test]
fn every_count_at_both_ends_of_i64() {
    for v in [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX] {
        let mut r = big(3, &cps("s"));
        every_count(&mut r, v);
        let t = render_text(&r).expect("a text");
        assert!(t.contains(&format!("Active memories: {v}\n")), "{v}");
        render_json(&r).expect("json");
    }
    // The miss rate at the top: one division, finite.
    let mut r = big(0, &cps(""));
    every_count(&mut r, i64::MAX);
    r.silent_misses.miss_total = i64::MIN;
    let t = render_text(&r).expect("a text");
    assert!(t.contains("(rate=-100.0%)"), "{t}");
}

#[test]
fn skipped_values_nested_past_the_recursion_limit() {
    let mut deep = PyValue::None;
    for _ in 0..100_000 {
        deep = PyValue::List(vec![deep]);
    }
    let mut r = hm::HealthReport::new(d1(), 30, 0, 0, 0);
    r.cross_repo_drift = Some(hm::CrossRepoDrift {
        skipped: vec![PyValue::Dict(vec![
            (PyValue::str("repo"), deep),
            (PyValue::str("worktree_root"), PyValue::str("/w")),
            (PyValue::str("reason"), PyValue::str("r")),
        ])],
        ..Default::default()
    });
    assert_eq!(
        render_text(&r),
        Err(HealthRenderError::Py(PyError::RecursionError))
    );
    assert!(render_json(&r).is_err());
}

#[test]
fn the_cost_is_linear_in_the_rows() {
    let s = cps("summary");
    let (small, large) = (big(3_000, &s), big(30_000, &s));
    timing::grows_within(
        "render_text over the rows",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(render_text(&small))),
        &mut || timing::once(|| black_box(render_text(&large))),
    );
    timing::grows_within(
        "render_json over the rows",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(render_json(&small))),
        &mut || timing::once(|| black_box(render_json(&large))),
    );
}
