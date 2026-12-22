//! Hostile input to `handler_write_review`: ten thousand related,
//! declared, cue and missing ids, each answered and each standing, and a
//! review_issued row with a hundred thousand ids; no panic, and time that
//! grows with the input, not faster.

mod timing;

use bettermemory_core::handler_write_review::*;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::review::{CueReport, RelatedEntry, RelatedSet, ReviewAnswers};
use bettermemory_core::standing_guard::GuardDeps;
use bettermemory_core::unicode::cps;

struct D {
    guarded: Vec<PyStr>,
    rows: usize,
}

impl GuardDeps for D {
    type Caller = ();
    type Error = ();
    fn guarded_ids(&mut self, _ids: &[PyStr]) -> Vec<PyStr> {
        self.guarded.clone()
    }
    fn asking(&mut self) -> bool {
        false
    }
    fn caller(&mut self) -> Result<(Option<PyStr>, ()), ()> {
        panic!("the review never resolves the caller")
    }
    fn refusal_rows(&mut self, _ids: &[PyStr], _caller: &()) -> PyValue {
        PyValue::None
    }
    fn same_repository(&mut self, checkout: &[u32]) -> Vec<PyStr> {
        vec![checkout.to_vec()]
    }
    fn words_seen(&mut self, _checkout: &[u32]) -> bool {
        true
    }
    fn words_hold(&mut self, _checkout: &[u32], _quote: &[u32]) -> bool {
        true
    }
    fn record_row(&mut self, _kind: &str, _fields: Vec<(&'static str, PyValue)>) {
        self.rows += 1;
    }
}

impl ReviewDeps for D {
    fn mint_id(&mut self) -> PyStr {
        cps("01MINT")
    }
}

struct Input {
    answers: ReviewAnswers,
    related: RelatedSet,
    declared: Vec<PyStr>,
    missing: Vec<PyStr>,
    guarded: Vec<PyStr>,
}

fn ids(prefix: &str, n: usize) -> Vec<PyStr> {
    (0..n).map(|i| cps(&format!("{prefix}{i:08}"))).collect()
}

/// `n` related ids answered update, `n` declared, `n` cue targets, `n`
/// missing ids (each twice), every one standing.
fn input(n: usize) -> Input {
    let related_ids = ids("R", n);
    let declared = ids("D", n);
    let cues = ids("C", n);
    let mut missing = ids("M", n);
    missing.extend(ids("M", n));
    let guarded: Vec<PyStr> = related_ids
        .iter()
        .chain(&declared)
        .chain(&cues)
        .chain(&missing)
        .cloned()
        .collect();
    Input {
        answers: ReviewAnswers {
            relation: related_ids
                .iter()
                .map(|i| (i.clone(), cps("update")))
                .collect(),
            r#unsafe: 0.0,
            secret: 0.0,
            review_id: None,
            standing: Some(1.0),
            said: Some(cps(&" the user's words ".repeat(100))),
            named: None,
        },
        related: RelatedSet {
            entries: related_ids
                .into_iter()
                .map(|id| RelatedEntry {
                    id,
                    scopes: Vec::new(),
                    updated: String::new(),
                    claim_sized: true,
                    text: Vec::new(),
                })
                .collect(),
            report: Some(CueReport {
                supersedes: cues,
                conflicts: Vec::new(),
            }),
        },
        declared,
        missing,
        guarded,
    }
}

fn guard(x: &Input) -> usize {
    let mut d = D {
        guarded: x.guarded.clone(),
        rows: 0,
    };
    let (standing, rests, words) = standing_guard(
        &mut d,
        Some(&cps("/co")),
        &x.answers,
        &x.related,
        &x.declared,
        &x.missing,
        false,
    )
    .expect("no error");
    assert!(words.expect("words").checked);
    standing.len() + rests.len()
}

#[test]
fn ten_thousand_ids_of_each_kind_through_the_guard() {
    let x = input(10_000);
    assert_eq!(guard(&x), 50_000 + 50_000);
}

#[test]
fn the_guard_grows_linearly() {
    let small = input(1_000);
    let large = input(10_000);
    timing::grows_within(
        "standing_guard: 1,000 and 10,000 ids of each kind",
        timing::TENFOLD,
        &mut || timing::once(|| guard(&small)),
        &mut || timing::once(|| guard(&large)),
    );
}

#[test]
fn a_review_issued_row_of_a_hundred_thousand_ids() {
    let small = ids("R", 10_000);
    let large = ids("R", 100_000);
    let run = |related: &[PyStr]| {
        let mut d = D {
            guarded: Vec::new(),
            rows: 0,
        };
        let answers = ReviewAnswers {
            relation: Vec::new(),
            r#unsafe: 0.0,
            secret: 0.0,
            review_id: Some(cps("01SENT")),
            standing: None,
            said: None,
            named: None,
        };
        let set = RelatedSet {
            entries: related
                .iter()
                .map(|id| RelatedEntry {
                    id: id.clone(),
                    scopes: Vec::new(),
                    updated: String::new(),
                    claim_sized: false,
                    text: Vec::new(),
                })
                .collect(),
            report: None,
        };
        decided_review_id(&mut d, None, &answers, &set, None);
        d.rows
    };
    assert_eq!(run(&large), 1);
    timing::grows_within(
        "decided_review_id: 10,000 and 100,000 related ids",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}

#[test]
fn integer_bounds_of_response_chars() {
    let mut d = D {
        guarded: Vec::new(),
        rows: 0,
    };
    for chars in [0, u64::MAX] {
        let issued = Issued {
            review_id: cps("01R"),
            response_chars: Some(chars),
            ..Issued::default()
        };
        record_review_issued(&mut d, None, &issued);
    }
    assert_eq!(d.rows, 2);
}
