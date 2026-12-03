//! Hostile input for `response_counts`: 10,000 hits stamped in time
//! linear in their number, with and without a resume point; rows whose
//! `verification` is not a dict, lacks its status or nests deep; counts at
//! the integer bounds; an id holding a lone surrogate. Nothing panics.

mod response_counts_double;
mod timing;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::commit_legs::{CommitLegUnchecked, Leg};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::origin_history::HistoryUnread;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::records::summaries::MemoryHit;
use bettermemory_core::records::Confidence;
use bettermemory_core::response_counts::{
    apply_commit_drift_unchecked, apply_commit_drift_unread, attach_commit_drift_counts,
    stamp_hit_drift,
};
use bettermemory_core::response_reason::Raised;
use bettermemory_core::response_trust::{get, Row};
use bettermemory_core::unicode;
use bettermemory_core::verdict::{Resolved, VerdictMemory};
use bettermemory_core::verify::status::ResolvedCommitDrift;
use response_counts_double::{open, record, Log, Script};

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn stamp() -> DateTime {
    DateTime::from_isoformat(&unicode::cps("2026-03-04T05:06:07+00:00")).unwrap()
}

fn hit(id: Vec<u32>) -> MemoryHit {
    let mut h = MemoryHit::new(
        id,
        vec![],
        Confidence::High,
        unicode::cps("s"),
        1.0,
        stamp(),
        stamp(),
    );
    h.last_verified_at = Some(stamp());
    h
}

fn row() -> Row {
    vec![
        (s("staleness_verdict"), s("fresh")),
        (
            s("verification"),
            PyValue::Dict(vec![(s("status"), s("fresh"))]),
        ),
    ]
}

fn drift(count: i64, checked: i64) -> Leg {
    Resolved::Drift(ResolvedCommitDrift {
        count,
        claims_checked: checked,
        claims_drifted: vec![],
        basis: "author-date".to_owned(),
    })
}

/// `n` hits over `n` records on ten roots, each leg in turn resolved,
/// unread, unchecked and not applying.
/// Each record's tag, root and leg.
type Legs = Vec<(String, String, Leg)>;

fn world(n: usize) -> (Vec<MemoryHit>, Vec<VerdictMemory>, Legs) {
    let hits = (0..n)
        .map(|i| hit(unicode::cps(&format!("m{i}"))))
        .collect();
    let mems = (0..n)
        .map(|i| record(&format!("m{i}"), &format!("t{i}")))
        .collect();
    let script = (0..n)
        .map(|i| {
            let leg = match i % 4 {
                0 => drift(i as i64, 1),
                1 => Resolved::Unread(HistoryUnread::Shallow),
                2 => Resolved::Unchecked(CommitLegUnchecked::new("no_home")),
                _ => Resolved::None,
            };
            (format!("t{i}"), format!("/r/{}", i % 10), leg)
        })
        .collect();
    (hits, mems, script)
}

fn timed(n: usize, resume: bool) -> impl FnMut() {
    let (hits, mems, legs) = world(n);
    let rows = vec![row(); n];
    move || {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let mut sc = Script::new(&log);
        for (t, root, leg) in &legs {
            sc.roots.insert(t.clone(), root.clone());
            sc.legs.insert(t.clone(), leg.clone());
        }
        if resume {
            sc.resume("/r/5", true);
        }
        let mut out = rows.clone();
        attach_commit_drift_counts(&mut out, &hits, &mems, || open(sc)).unwrap();
        assert_eq!(out.len(), n);
    }
}

#[test]
fn ten_thousand_hits_are_stamped_in_linear_time() {
    for resume in [false, true] {
        let mut small = timed(1_000, resume);
        let mut large = timed(10_000, resume);
        timing::grows_within(
            "attach_commit_drift_counts: 1,000 and 10,000 hits",
            timing::TENFOLD,
            &mut || timing::once(&mut small),
            &mut || timing::once(&mut large),
        );
    }
}

#[test]
fn hostile_rows_answer_the_reference_class() {
    let h = hit(unicode::cps("m"));
    let hostile: Vec<(Row, Result<(), Raised>)> = vec![
        (vec![], Err(Raised::KeyError)),
        (
            vec![(s("verification"), s("fresh"))],
            Err(Raised::TypeError),
        ),
        (
            vec![(s("verification"), PyValue::None)],
            Err(Raised::TypeError),
        ),
        (
            vec![(s("verification"), PyValue::Dict(vec![]))],
            Err(Raised::KeyError),
        ),
        (
            vec![(
                s("verification"),
                PyValue::Dict(vec![(
                    s("status"),
                    PyValue::Int("99999999999999999999999".into()),
                )]),
            )],
            Ok(()),
        ),
    ];
    for (r, want) in hostile {
        let mut got = r.clone();
        assert_eq!(stamp_hit_drift(&mut got, &h, &drift(0, 0)), want, "{r:?}");
        let mut got = r.clone();
        apply_commit_drift_unread(&mut got, HistoryUnread::Error);
        assert_eq!(get(&got, "commit_drift_unread"), Some(&PyValue::Bool(true)));
        let mut got = r;
        let _ = apply_commit_drift_unchecked(&mut got, &CommitLegUnchecked::new("no_home"));
    }
}

#[test]
fn a_deeply_nested_verification_is_neither_walked_nor_copied() {
    let mut deep = PyValue::List(vec![]);
    for _ in 0..100_000 {
        deep = PyValue::List(vec![deep]);
    }
    let mut r = row();
    if let PyValue::Dict(v) = &mut r[1].1 {
        v.push((s("deep"), deep));
    }
    let h = hit(unicode::cps("m"));
    assert_eq!(stamp_hit_drift(&mut r, &h, &drift(1, 0)), Ok(()));
    apply_commit_drift_unread(&mut r, HistoryUnread::Timeout);
    // `PyValue`'s own drop takes the 100,000 levels apart without
    // recursing.
    drop(r);
}

#[test]
fn counts_at_the_integer_bounds() {
    let h = hit(unicode::cps("m"));
    for (count, checked) in [(i64::MAX, i64::MIN), (i64::MIN, i64::MAX), (0, i64::MIN)] {
        let mut r = row();
        stamp_hit_drift(&mut r, &h, &drift(count, checked)).unwrap();
        assert_eq!(
            get(&r, "commit_drift_count"),
            Some(&PyValue::int(count.into()))
        );
        let verdict = if count > 0 {
            "spot_check_recommended"
        } else {
            "fresh"
        };
        assert_eq!(get(&r, "staleness_verdict"), Some(&s(verdict)));
    }
}

#[test]
fn a_lone_surrogate_id_is_primed_and_matched() {
    let id = vec![0x6d, 0xd800];
    let hits = vec![hit(id.clone())];
    let mems = vec![record("m\u{fffd}", "t")];
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let sc = Script::new(&log);
    let mut out = vec![row()];
    attach_commit_drift_counts(&mut out, &hits, &mems, || open(sc)).unwrap();
    let log = log.borrow();
    assert_eq!(log[1][1][0], "m\u{fffd}");
    // The record's id is text; the hit's holds a surrogate: no match.
    assert!(log.iter().all(|e| e[0] != "lookup"));
}
