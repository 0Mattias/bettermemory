//! Cases a plausible wrong port of `health_render.py` fails, each answer
//! read from the reference (CPython 3.13.13): padding by UTF-8 bytes, the
//! cap of twenty read as more than twenty, the comma separator missing on a
//! negative count, round half up, the miss rate divided as two doubles
//! past 2**53, the final `printable` pass skipped, `(none)` printed for a
//! bucket with rows, the NOT MEASURED line without suppression, the models
//! unsorted or sorted by UTF-16, `or` read as `is None`, `if n:` read as
//! `if n > 0:`, the skipped entry's keys read in another order or with a
//! default, and the JSON items separated by `", "`.

mod common;

use bettermemory_core::health_model as hm;
use bettermemory_core::health_render::{render_json, render_text, HealthRenderError};
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::store::journal::EpisodeVolume;
use bettermemory_core::unicode::cps;
use common::health_report::dt;
use serde_json::json;

fn report() -> hm::HealthReport {
    hm::HealthReport::new(dt(&json!([2026, 3, 1, 12, 0, 0, 0, 0])), 30, 0, 0, 0)
}

fn memory(id: &str) -> hm::MemoryStats {
    let d = dt(&json!([2026, 3, 1, 12, 0, 0, 0, 0]));
    hm::MemoryStats::new(cps(id), vec![], cps(""), d, d)
}

fn text(r: &hm::HealthReport) -> String {
    render_text(r).expect("a text")
}

fn lines(r: &hm::HealthReport) -> Vec<String> {
    text(r).lines().map(str::to_owned).collect()
}

fn has(r: &hm::HealthReport, line: &str) -> bool {
    lines(r).iter().any(|l| l == line)
}

fn marker(name: &str, fires: i64, overrides: i64) -> hm::MarkerStats {
    hm::MarkerStats {
        marker: cps(name),
        fire_count: fires,
        override_count: overrides,
    }
}

fn silent(audited: i64, miss: i64, unique: i64) -> hm::HealthReport {
    let mut r = report();
    r.silent_misses = hm::SilentMissStats {
        audited_total: audited,
        miss_total: miss,
        unique_miss_memories: unique,
        no_signal_total: 0,
    };
    r
}

fn skip(pairs: &[(&str, PyValue)]) -> PyValue {
    PyValue::Dict(
        pairs
            .iter()
            .map(|(k, v)| (PyValue::str(k), v.clone()))
            .collect(),
    )
}

fn with_skipped(skipped: Vec<PyValue>) -> hm::HealthReport {
    let mut r = report();
    r.cross_repo_drift = Some(hm::CrossRepoDrift {
        skipped,
        ..Default::default()
    });
    r
}

#[test]
fn pads_by_code_points_not_bytes() {
    let mut r = report();
    r.marker_stats = vec![marker("\u{e9}\u{1f600}", 1, 0)];
    let want = format!(
        "  \u{e9}\u{1f600}{} fires=1  overrides=0  rate=0.0%",
        " ".repeat(22)
    );
    assert!(has(&r, &want), "{}", text(&r));
}

#[test]
fn pads_the_escaped_text_and_never_cuts() {
    let mut r = report();
    r.marker_stats = vec![marker("\u{1b}", 1, 0), marker(&"x".repeat(30), 1, 0)];
    let escaped = format!("  \\x1b{} fires=1  overrides=0  rate=0.0%", " ".repeat(20));
    assert!(has(&r, &escaped), "{}", text(&r));
    let wide = format!("  {} fires=1  overrides=0  rate=0.0%", "x".repeat(30));
    assert!(has(&r, &wide), "{}", text(&r));
}

#[test]
fn twenty_rows_have_no_more_line_and_twenty_one_have_one() {
    let mut r = report();
    r.dead_weight = (0..20).map(|i| memory(&format!("m{i}"))).collect();
    r.cold_memories = r.dead_weight.clone();
    assert!(!text(&r).contains("... and"), "{}", text(&r));
    r.dead_weight.push(memory("m20"));
    r.cold_memories.push(memory("m20"));
    let t = text(&r);
    assert_eq!(t.matches("  ... and 1 more\n").count(), 2, "{t}");
    assert!(
        !t.contains(" m20 "),
        "the twenty-first row is not printed: {t}"
    );
}

#[test]
fn groups_thousands_on_negative_counts() {
    let mut r = report();
    r.episode_volume = Some(EpisodeVolume {
        sessions: 1,
        episodes: 2,
        bytes: -1_234_567,
        prunable_sessions: 0,
        ttl_days: 30,
    });
    assert!(
        has(&r, "Episodes:        2 in 1 session, -1,234,567 bytes"),
        "{}",
        text(&r)
    );
    r.episode_volume.as_mut().expect("volume").bytes = i64::MIN;
    r.episode_volume.as_mut().expect("volume").prunable_sessions = -1;
    let want = "Episodes:        2 in 1 session, -9,223,372,036,854,775,808 bytes \u{2014} \
                -1 sessions past the 30-day TTL, run `bettermemory episodes prune`";
    assert!(has(&r, want), "{}", text(&r));
}

#[test]
fn rounds_half_to_even_on_the_double() {
    let mut r = report();
    // 1/16 is 6.25 exactly: half to even gives 6.2, half up 6.3.
    r.marker_stats = vec![marker("m", 15, 1), marker("n", 13, 3)];
    let t = text(&r);
    assert!(t.contains("rate=6.2%"), "{t}");
    assert!(t.contains("rate=18.8%"), "{t}");
}

#[test]
fn the_rate_of_a_negative_tiny_share_is_negative_zero() {
    let mut r = report();
    r.marker_stats = vec![marker("m", (1 << 53) + 2, -1)];
    assert!(text(&r).contains("rate=-0.0%"), "{}", text(&r));
}

#[test]
fn divides_the_miss_rate_once_past_2_pow_53() {
    let r = silent(3, (1 << 53) + 1, 1);
    let want = "  9007199254740993 of 3 audited turns flagged a miss \
                (rate=3.002399751580331e+17%) across 1 distinct memory";
    assert!(has(&r, want), "{}", text(&r));
    assert!(!text(&r).contains("3.00239975158033e+17%"));
}

#[test]
fn the_final_pass_escapes_the_reason_and_the_causes() {
    let mut r = report();
    let mut c = hm::TelemetryCoverage::new(0, false, true);
    c.reason = Some(cps("a\u{1b}b\nc"));
    r.telemetry_coverage = Some(c);
    let mut d = hm::CommitDriftDebt::new(Some(cps("repo")), None);
    d.unread = 1;
    d.unread_causes = vec![(cps("e\u{85}"), 1)];
    r.commit_drift_debt = Some(d);
    assert!(has(&r, "  NOT MEASURED: a\\x1bb\\nc"), "{}", text(&r));
    assert!(
        has(
            &r,
            "  unread (1: e\\x85 1): the commit history was not read; spot-check them"
        ),
        "{}",
        text(&r)
    );
}

#[test]
fn none_only_for_an_empty_bucket() {
    let mut r = report();
    r.dead_weight = vec![memory("m")];
    let l = lines(&r);
    let at = l
        .iter()
        .position(|x| x.starts_with("Dead weight (1)"))
        .expect("header");
    assert_eq!(l[at + 1], "  m [retrievals=0] : ");
    r.dead_weight.clear();
    let l = lines(&r);
    let at = l
        .iter()
        .position(|x| x.starts_with("Dead weight (0)"))
        .expect("header");
    assert_eq!(l[at + 1], "  (none)");
}

#[test]
fn not_measured_only_when_suppressed_and_empty() {
    let mut r = report();
    r.telemetry_coverage = Some(hm::TelemetryCoverage::new(0, false, false));
    assert!(!text(&r).contains("NOT MEASURED"));
    let mut c = hm::TelemetryCoverage::new(0, false, true);
    c.reason = None;
    r.telemetry_coverage = Some(c);
    assert!(has(&r, "  NOT MEASURED: None"), "{}", text(&r));
    r.dead_weight = vec![memory("m")];
    assert!(!text(&r).contains("NOT MEASURED"));
}

#[test]
fn models_sorted_by_code_point() {
    let mut r = report();
    r.actor_slices.declared = vec![hm::ActorSlice {
        client: Some(cps("c")),
        models: vec![
            (cps("b"), 1),
            (cps("\u{1f600}"), 1),
            (cps("\u{ffff}"), 1),
            (cps("a"), 2),
        ],
        principals: vec![(cps("z"), 1), (cps("y"), 1)],
        ..Default::default()
    }];
    let t = text(&r);
    assert!(
        t.contains("  models=a,b,\u{ffff},\u{1f600}  principals=y,z\n"),
        "{t}"
    );
}

#[test]
fn or_reads_truthiness() {
    let mut r = report();
    r.commit_drift_debt = Some(hm::CommitDriftDebt::new(Some(PyStr::new()), None));
    r.actor_slices.declared = vec![hm::ActorSlice {
        client: Some(PyStr::new()),
        ..Default::default()
    }];
    r.cross_repo_drift = Some(hm::CrossRepoDrift {
        skipped: vec![
            skip(&[
                ("repo", PyValue::str("a")),
                ("worktree_root", PyValue::str("/w")),
                ("reason", PyValue::str("r")),
                ("last_checked_at", PyValue::str("")),
            ]),
            skip(&[
                ("repo", PyValue::str("a")),
                ("worktree_root", PyValue::str("/w")),
                ("reason", PyValue::str("r")),
                ("last_checked_at", PyValue::int(0)),
            ]),
        ],
        ..Default::default()
    });
    let t = text(&r);
    assert!(
        t.contains("Commit drift \u{2014} anchor=?  drifted=0:\n"),
        "{t}"
    );
    assert!(
        t.contains(&format!("\n  {} memories=0", " ".repeat(20))),
        "{t}"
    );
    assert_eq!(
        t.matches("  (skipped a [/w]: r; last checked=unknown)\n")
            .count(),
        2,
        "{t}"
    );
}

#[test]
fn a_bare_if_reads_nonzero() {
    let mut r = report();
    r.orphan_use_events = -1;
    let mut d = hm::CommitDriftDebt::new(Some(cps("r")), None);
    d.unread = -2;
    r.commit_drift_debt = Some(d);
    let t = text(&r);
    assert!(t.contains("\nOrphan use events: -1 \u{2014} "), "{t}");
    assert!(t.contains("\n  unread (-2): the commit history"), "{t}");
    assert!(!t.contains("caught up with HEAD"), "{t}");
}

#[test]
fn skipped_keys_raise_in_order() {
    let full = || {
        vec![
            ("repo", PyValue::str("a")),
            ("worktree_root", PyValue::str("/w")),
            ("reason", PyValue::str("r")),
        ]
    };
    for missing in ["repo", "worktree_root", "reason"] {
        let pairs: Vec<_> = full().into_iter().filter(|(k, _)| *k != missing).collect();
        let r = with_skipped(vec![skip(&pairs)]);
        assert_eq!(
            render_text(&r),
            Err(HealthRenderError::KeyError),
            "{missing}"
        );
    }
    let r = with_skipped(vec![PyValue::str("repo")]);
    assert_eq!(
        render_text(&r),
        Err(HealthRenderError::Py(PyError::TypeError))
    );
    // A missing key is met before a value whose `str()` raises later on.
    let mut pairs = vec![("repo", PyValue::str("a"))];
    pairs.push(("reason", PyValue::Int("1".repeat(4301))));
    let r = with_skipped(vec![skip(&pairs)]);
    assert_eq!(render_text(&r), Err(HealthRenderError::KeyError));
    // `str()` of the repo raises before the worktree root is looked up.
    let r = with_skipped(vec![skip(&[("repo", PyValue::Int("1".repeat(4301)))])]);
    assert_eq!(
        render_text(&r),
        Err(HealthRenderError::Py(PyError::ValueError))
    );
}

#[test]
fn skipped_values_through_str() {
    let r = with_skipped(vec![skip(&[
        (
            "repo",
            PyValue::List(vec![PyValue::str("a"), PyValue::int(1), PyValue::None]),
        ),
        ("worktree_root", PyValue::None),
        ("reason", PyValue::Bool(false)),
        ("last_checked_at", PyValue::Float(1e300)),
    ])]);
    assert!(
        has(
            &r,
            "  (skipped ['a', 1, None] [None]: False; last checked=1e+300)"
        ),
        "{}",
        text(&r)
    );
}

#[test]
fn json_items_end_with_a_bare_comma() {
    let r = report();
    let j = render_json(&r).expect("json");
    assert!(
        j.starts_with("{\n  \"generated_at\": \"2026-03-01T12:00:00Z\",\n  \"window_days\": 30,\n")
    );
    assert!(!j.contains(", \n"));
    assert!(j.ends_with("}\n"));
}

#[test]
fn plurals_follow_exactly_one() {
    let mut r = silent(5, 1, 1);
    r.episode_volume = Some(EpisodeVolume {
        sessions: 0,
        episodes: 0,
        bytes: 999,
        prunable_sessions: 1,
        ttl_days: 7,
    });
    let t = text(&r);
    assert!(
        t.contains("0 in 0 sessions, 999 bytes \u{2014} 1 session past the 7-day TTL"),
        "{t}"
    );
    assert!(t.contains("(rate=20.0%) across 1 distinct memory\n"), "{t}");
    let t = text(&silent(5, 1, -1));
    assert!(t.contains("across -1 distinct memories\n"), "{t}");
}
