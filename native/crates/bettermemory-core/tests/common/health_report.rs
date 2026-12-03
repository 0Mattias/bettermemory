//! The draws of `gen_health_model.py`'s report sweep, shared by the
//! golden tests that regenerate it: `golden_health_model_report.rs` (the
//! report model's own sweep) and `golden_health_recommend.rs` (the
//! recommendations over the same reports). `Draw` is the generator's
//! `_Draw`; each `draw_*` makes its draws in the order the generator's
//! statements read, over the pools of units 1 and 2 (`texts`, `BIG`,
//! `KINDS`, `CAUSES`). `COUNTS` and `count_slot` name `MemoryStats`'
//! counts for the readers too.

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model as hm;
use bettermemory_core::origin_history::HistoryUnread;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::Category;
use bettermemory_core::store::journal::EpisodeVolume;
use bettermemory_core::unicode;

pub const COUNTS: [&str; 10] = [
    "retrieval_count",
    "show_count",
    "applied_count",
    "auto_applied_count",
    "explicit_applied_count",
    "hook_applied_count",
    "model_applied_count",
    "ignored_count",
    "contradicted_count",
    "corrected_count",
];

pub fn count_slot<'a>(m: &'a mut hm::MemoryStats, name: &str) -> &'a mut i64 {
    match name {
        "retrieval_count" => &mut m.retrieval_count,
        "show_count" => &mut m.show_count,
        "applied_count" => &mut m.applied_count,
        "auto_applied_count" => &mut m.auto_applied_count,
        "explicit_applied_count" => &mut m.explicit_applied_count,
        "hook_applied_count" => &mut m.hook_applied_count,
        "model_applied_count" => &mut m.model_applied_count,
        "ignored_count" => &mut m.ignored_count,
        "contradicted_count" => &mut m.contradicted_count,
        "corrected_count" => &mut m.corrected_count,
        other => panic!("no count {other}"),
    }
}

pub fn cause(text: &str) -> HistoryUnread {
    HistoryUnread::from_value(text).expect("a cause")
}

pub struct Draw(pub u64);

impl Draw {
    pub fn nxt(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    pub fn pick(&mut self, n: u64) -> u64 {
        self.nxt() % n
    }

    pub fn pick_i(&mut self, n: u64) -> i64 {
        self.pick(n) as i64
    }

    pub fn pick_u(&mut self, n: usize) -> usize {
        self.pick(n as u64) as usize
    }
}

pub const BIG: [i64; 7] = [(1 << 53) + 1, i64::MAX, -1, i64::MIN, 1 << 53, 1999, 3];
pub const KINDS: [&str; 4] = ["update", "verify", "contradicted", "corrected"];
pub const CAUSES: [&str; 6] = [
    "timeout",
    "over_budget",
    "shallow",
    "error",
    "unconfirmed_cut",
    "call_budget",
];

pub fn texts() -> Vec<PyStr> {
    let mut v: Vec<PyStr> = [
        "",
        "a",
        "global",
        "projects:x",
        "caf\u{e9}",
        "\u{2014}",
        "\u{1f600}",
    ]
    .iter()
    .map(|s| unicode::cps(s))
    .collect();
    v.push(vec![u32::from(b's'), 0xD800]);
    v.push(unicode::cps("q\"\\\n"));
    v
}

pub fn draw_dt(d: &mut Draw, naive_ok: bool) -> DateTime {
    let year = 1 + d.pick_i(9999);
    let month = 1 + d.pick(12) as u32;
    let day = 1 + d.pick(28) as u32;
    let hour = d.pick(24) as u32;
    let minute = d.pick(60) as u32;
    let second = d.pick(60) as u32;
    let micro = if d.pick(2) != 0 {
        d.pick(1_000_000) as u32
    } else {
        0
    };
    let offset = match d.pick(8) {
        0 => (!naive_ok).then_some(0),
        1 => Some(0),
        2..=5 => Some((d.pick_i(2879) - 1439) * 60_000_000),
        6 => Some((d.pick_i(172_799) - 86_399) * 1_000_000),
        _ => Some(d.pick_i(1 << 31) - (1 << 30)),
    };
    DateTime::new(year, month, day, hour, minute, second, micro, offset).expect("a datetime")
}

pub fn draw_count(d: &mut Draw) -> i64 {
    if d.pick(4) != 0 {
        return d.pick_i(6);
    }
    BIG[d.pick_u(BIG.len())]
}

pub fn draw_opt_dt(d: &mut Draw, naive_ok: bool) -> Option<DateTime> {
    if d.pick(3) == 0 {
        return None;
    }
    Some(draw_dt(d, naive_ok))
}

pub fn draw_text(d: &mut Draw, t: &[PyStr]) -> PyStr {
    t[d.pick_u(t.len())].clone()
}

pub fn draw_opt_text(d: &mut Draw, t: &[PyStr]) -> Option<PyStr> {
    if d.pick(3) == 0 {
        return None;
    }
    Some(draw_text(d, t))
}

/// Unit 1's `draw_memory`.
pub fn draw_memory(d: &mut Draw, i: usize, t: &[PyStr]) -> hm::MemoryStats {
    let naive = d.pick(16) == 0;
    let id = unicode::cps(&format!("m{i}"));
    let n = d.pick(4);
    let scopes = (0..n).map(|_| draw_text(d, t)).collect();
    let summary = draw_text(d, t);
    let created = draw_dt(d, naive);
    let updated = draw_dt(d, naive);
    let mut m = hm::MemoryStats::new(id, scopes, summary, created, updated);
    for name in COUNTS {
        *count_slot(&mut m, name) = draw_count(d);
    }
    m.last_used_at = draw_opt_dt(d, naive);
    m.last_contradicted_at = draw_opt_dt(d, naive);
    m.last_verified_at = draw_opt_dt(d, naive);
    m.last_corroborated = draw_opt_dt(d, naive);
    let cat = d.pick_u(4);
    m.category = (cat != 0).then(|| Category::MEMBERS[cat - 1].1);
    for _ in 0..d.pick(3) {
        let kind = PyValue::str(KINDS[d.pick_u(4)]);
        let ts = PyValue::str(&draw_dt(d, false).isoformat());
        let note = if d.pick(2) != 0 {
            PyValue::None
        } else {
            PyValue::Str(draw_text(d, t))
        };
        m.resolution_timeline.push(PyValue::Dict(vec![
            (PyValue::str("kind"), kind),
            (PyValue::str("ts"), ts),
            (PyValue::str("note"), note),
        ]));
    }
    m
}

pub fn draw_memories(d: &mut Draw, i: usize, t: &[PyStr]) -> Vec<hm::MemoryStats> {
    (0..d.pick(3)).map(|_| draw_memory(d, i, t)).collect()
}

pub fn draw_census(d: &mut Draw, names: &[PyStr]) -> Vec<(PyStr, i64)> {
    let n = d.pick_u(3);
    let start = d.pick_u(names.len());
    (0..n)
        .map(|j| (names[(start + j) % names.len()].clone(), draw_count(d)))
        .collect()
}

pub fn draw_actor(d: &mut Draw, undeclared: bool, t: &[PyStr]) -> hm::ActorSlice {
    let client = if undeclared {
        None
    } else {
        draw_opt_text(d, t)
    };
    hm::ActorSlice {
        client,
        memories: draw_count(d),
        memories_in_window: draw_count(d),
        events: draw_count(d),
        searches: draw_count(d),
        applies: draw_count(d),
        models: draw_census(d, t),
        principals: draw_census(d, t),
    }
}

pub fn draw_drift_row(d: &mut Draw, t: &[PyStr]) -> hm::CommitDriftRow {
    let id = draw_text(d, t);
    let scopes = (0..d.pick(3)).map(|_| draw_text(d, t)).collect();
    let summary = draw_text(d, t);
    let verified = draw_opt_dt(d, true);
    let commits = draw_count(d);
    let mut row = hm::CommitDriftRow::new(id, scopes, summary, verified, commits);
    match d.pick(3) {
        1 => row.basis = unicode::cps("reachability"),
        2 => row.basis = draw_text(d, t),
        _ => {}
    }
    row
}

pub fn draw_drift_rows(d: &mut Draw, t: &[PyStr]) -> Vec<hm::CommitDriftRow> {
    (0..d.pick(3)).map(|_| draw_drift_row(d, t)).collect()
}

pub fn draw_unread(d: &mut Draw, t: &[PyStr]) -> hm::UnreadFields {
    if d.pick(2) != 0 {
        let n = d.pick(26);
        let m: Vec<(PyStr, HistoryUnread)> = (0..n)
            .map(|j| {
                let id = unicode::cps(&format!("u{}", n - j));
                (id, cause(CAUSES[d.pick_u(6)]))
            })
            .collect();
        return hm::unread_fields(&m);
    }
    let unread = draw_count(d);
    let names: Vec<PyStr> = CAUSES.iter().map(|c| unicode::cps(c)).collect();
    let unread_causes = draw_census(d, &names);
    let unread_ids = (0..d.pick(3)).map(|_| draw_text(d, t)).collect();
    hm::UnreadFields {
        unread,
        unread_causes,
        unread_ids,
    }
}

pub fn draw_group(d: &mut Draw, t: &[PyStr]) -> hm::CrossRepoDriftGroup {
    let repo = draw_text(d, t);
    let root = draw_text(d, t);
    let mut g = hm::CrossRepoDriftGroup::new(repo, root);
    g.rows = draw_drift_rows(d, t);
    g.total_drifted = draw_count(d);
    g.candidates = draw_count(d);
    let u = draw_unread(d, t);
    g.unread = u.unread;
    g.unread_causes = u.unread_causes;
    g.unread_ids = u.unread_ids;
    g.last_checked_at = draw_opt_dt(d, true);
    g
}

// Unit 3's draws, in the generator's order.

/// Unit 1's `draw_marker`.
pub fn draw_marker(d: &mut Draw, t: &[PyStr]) -> hm::MarkerStats {
    let marker = draw_text(d, t);
    let fire_count = draw_count(d);
    let override_count = draw_count(d);
    hm::MarkerStats {
        marker,
        fire_count,
        override_count,
    }
}

pub fn draw_prov_row(d: &mut Draw, t: &[PyStr]) -> hm::ProvenanceRow {
    let id = draw_text(d, t);
    let scopes = (0..d.pick(3)).map(|_| draw_text(d, t)).collect();
    let summary = draw_text(d, t);
    let created = draw_dt(d, true);
    hm::ProvenanceRow {
        id,
        scopes,
        summary,
        created,
    }
}

pub fn draw_rec(d: &mut Draw, t: &[PyStr]) -> hm::Recommendation {
    let kind = unicode::cps(hm::RECOMMENDATION_KINDS[d.pick_u(hm::RECOMMENDATION_KINDS.len())]);
    let summary = draw_text(d, t);
    let action = draw_text(d, t);
    let mut r = hm::Recommendation::new(kind, summary, action, draw_count(d));
    r.memory_ids = (0..d.pick(3)).map(|_| draw_text(d, t)).collect();
    r.scope = draw_opt_text(d, t);
    r
}

/// The generator's `draw_report`.
pub fn draw_report(d: &mut Draw, i: usize, t: &[PyStr]) -> hm::HealthReport {
    let generated_at = draw_dt(d, true);
    let mut r = hm::HealthReport::new(
        generated_at,
        draw_count(d),
        draw_count(d),
        draw_count(d),
        draw_count(d),
    );
    r.dead_weight = draw_memories(d, i, t);
    r.cold_memories = draw_memories(d, i, t);
    r.heavily_used = draw_memories(d, i, t);
    r.contradicted = draw_memories(d, i, t);
    r.marker_stats = (0..d.pick(3)).map(|_| draw_marker(d, t)).collect();
    r.scope_distribution = draw_census(d, t);
    for _ in 0..d.pick(3) {
        let scope = draw_text(d, t);
        r.scope_health.push(hm::ScopeHealth {
            scope,
            active: draw_count(d),
            dead: draw_count(d),
            cold: draw_count(d),
            contradicted: draw_count(d),
            applied_total: draw_count(d),
        });
    }
    r.rare_scopes = (0..d.pick(3)).map(|_| draw_text(d, t)).collect();
    if d.pick(2) != 0 {
        let declared = (0..d.pick(3)).map(|_| draw_actor(d, false, t)).collect();
        r.actor_slices = hm::ActorSlices {
            declared,
            undeclared: draw_actor(d, true, t),
        };
    }
    r.orphan_use_events = draw_count(d);
    if d.pick(2) != 0 {
        let mut v = hm::VerificationDebt::new(draw_count(d));
        v.never_verified = draw_memories(d, i, t);
        v.never_verified_total = draw_count(d);
        v.stale = draw_memories(d, i, t);
        v.stale_total = draw_count(d);
        v.fresh_count = draw_count(d);
        v.never_verified_checkable = draw_count(d);
        v.stale_checkable = draw_count(d);
        r.verification_debt = v;
    }
    if d.pick(2) != 0 {
        let repo = draw_opt_text(d, t);
        let cwd = draw_opt_text(d, t);
        let mut c = hm::CommitDriftDebt::new(repo, cwd);
        c.rows = draw_drift_rows(d, t);
        c.total_drifted = draw_count(d);
        c.unconfirmed = draw_count(d);
        let u = draw_unread(d, t);
        c.unread = u.unread;
        c.unread_causes = u.unread_causes;
        c.unread_ids = u.unread_ids;
        r.commit_drift_debt = Some(c);
    }
    if d.pick(2) != 0 {
        let groups = (0..d.pick(3)).map(|_| draw_group(d, t)).collect();
        let skipped = (0..d.pick(3))
            .map(|_| {
                let repo = PyValue::Str(draw_text(d, t));
                let reason = PyValue::Str(draw_text(d, t));
                PyValue::Dict(vec![
                    (PyValue::str("repo"), repo),
                    (PyValue::str("reason"), reason),
                ])
            })
            .collect();
        r.cross_repo_drift = Some(hm::CrossRepoDrift {
            groups,
            skipped,
            total_drifted: draw_count(d),
            unanchorable: draw_count(d),
        });
    }
    if d.pick(2) != 0 {
        let counts = draw_census(d, t);
        let mut p = hm::ProvenanceDebt::new(counts, draw_count(d));
        p.unaccounted = (0..d.pick(3)).map(|_| draw_prov_row(d, t)).collect();
        r.provenance = Some(p);
    }
    if d.pick(2) != 0 {
        r.silent_misses = hm::SilentMissStats {
            audited_total: draw_count(d),
            miss_total: draw_count(d),
            unique_miss_memories: draw_count(d),
            no_signal_total: draw_count(d),
        };
    }
    for _ in 0..d.pick(3) {
        r.recent_silent_misses.push(hm::RecentSilentMiss {
            event_id: draw_opt_text(d, t),
            top_hit_id: draw_opt_text(d, t),
            query_preview: draw_opt_text(d, t),
            ts: draw_opt_text(d, t),
        });
    }
    if d.pick(2) != 0 {
        let mut c = hm::ColdEndorsementMemories::new(draw_count(d));
        c.rows = draw_memories(d, i, t);
        c.total = draw_count(d);
        r.cold_endorsement_memories = c;
    }
    r.recommendations = (0..d.pick(3)).map(|_| draw_rec(d, t)).collect();
    if d.pick(2) != 0 {
        let events = draw_count(d);
        let covered = d.pick(2) != 0;
        let dead = d.pick(2) != 0;
        let mut c = hm::TelemetryCoverage::new(events, covered, dead);
        c.cold_endorsement_suppressed = d.pick(2) != 0;
        c.reason = draw_opt_text(d, t);
        r.telemetry_coverage = Some(c);
    }
    if d.pick(2) != 0 {
        r.episode_volume = Some(EpisodeVolume {
            sessions: draw_count(d),
            episodes: draw_count(d),
            bytes: draw_count(d),
            prunable_sessions: draw_count(d),
            ttl_days: draw_count(d),
        });
    }
    r
}
