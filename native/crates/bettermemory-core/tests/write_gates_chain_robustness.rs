//! Hostile input through the chain's gates: a million code points to the
//! hash, ten thousand dedup hits, a body of lone surrogates, many claims
//! and capture rules at once. No panic, and the hash and the dedup gate
//! grow within the timing helper's bound for ten times the input.

mod common;
mod timing;

use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::search_dedup::SimilarHit;
use bettermemory_core::write_gates::{
    apply_write_gates, write_gates, CaptureBatch, CaptureRulesGate, DedupActiveGate, GateContext,
    GateError, GateResult, PreviouslyUndoneGate, UserClaimGate, WriteGate,
};
use common::write_gates::{cps, hit, Deps};
use serde_json::json;

fn capture(body: PyStr) -> GateContext {
    let mut gc = GateContext::new(body, vec![cps("projects:a")], cps("fact"));
    gc.capture = Some(CaptureBatch(Box::new(cps("b"))));
    gc
}

fn repeat(piece: &str, n: usize) -> PyStr {
    cps(&piece.repeat(n))
}

fn highs(n: usize) -> Vec<SimilarHit> {
    (0..n)
        .map(|i| hit(&json!([format!("id-{i}"), "high", "0.9"])))
        .collect()
}

#[test]
fn a_million_code_points_hash_and_pass() {
    let body = repeat(
        " The  PARSER\tkeeps\u{1c}a stack\u{e9}\u{df} ",
        1_000_000 / 32,
    );
    let mut d = Deps::default();
    assert_eq!(
        PreviouslyUndoneGate.evaluate(&mut d, &mut capture(body)),
        Ok(GateResult::Continue)
    );
}

#[test]
fn the_hash_is_linear() {
    let small = repeat("Word  word\tWORD ", 10_000);
    let large = repeat("Word  word\tWORD ", 100_000);
    let run = |b: &PyStr| {
        let mut gc = capture(b.clone());
        timing::once(|| PreviouslyUndoneGate.evaluate(&mut Deps::default(), &mut gc))
    };
    timing::grows_within(
        "body hash",
        timing::TENFOLD,
        &mut || run(&small),
        &mut || run(&large),
    );
}

#[test]
fn ten_thousand_high_hits_name_every_id_and_show_five() {
    let mut d = Deps {
        similar: highs(10_000),
        ..Deps::default()
    };
    let mut gc = GateContext::new(cps("x"), Vec::new(), cps("fact"));
    let r = match DedupActiveGate.evaluate(&mut d, &mut gc) {
        Ok(GateResult::Reject(r)) => r,
        other => panic!("{other:?}"),
    };
    let PyValue::List(ids) = &r.event_kwargs[3].1 else {
        panic!("not a list")
    };
    assert_eq!(ids.len(), 10_000);
    let PyValue::Dict(pairs) = &r.response else {
        panic!("not a dict")
    };
    assert_eq!(pairs[2].1, PyValue::int(9_995));
}

#[test]
fn the_dedup_gate_is_linear_in_its_hits() {
    let small = highs(2_000);
    let large = highs(20_000);
    let run = |h: &Vec<SimilarHit>| {
        let mut d = Deps {
            similar: h.clone(),
            ..Deps::default()
        };
        let mut gc = GateContext::new(cps("x"), Vec::new(), cps("fact"));
        timing::once(|| DedupActiveGate.evaluate(&mut d, &mut gc))
    };
    timing::grows_within(
        "dedup hits",
        timing::TENFOLD,
        &mut || run(&small),
        &mut || run(&large),
    );
}

#[test]
fn a_body_of_lone_surrogates_fails_the_encode_only() {
    let body: PyStr = (0xD800..0xE000).collect();
    let mut gc = capture(body);
    let mut d = Deps::default();
    assert_eq!(
        apply_write_gates(&mut d, &mut gc, &write_gates()),
        Err(GateError::Encode)
    );
}

#[test]
fn many_claims_and_rules_answer_without_panic() {
    let claims = repeat("The user prefers tabs. ", 2_000);
    let mut gc = GateContext::new(claims, Vec::new(), cps("fact"));
    let got = UserClaimGate.evaluate(&mut Deps::default(), &mut gc);
    assert!(matches!(got, Ok(GateResult::Reject(_))));
    assert_eq!(gc.user_claim_hits.len(), 2_000);
    let rules = repeat("TODO: fix it, there are 12 open issues last week. ", 2_000);
    let got = CaptureRulesGate.evaluate(&mut Deps::default(), &mut capture(rules));
    assert!(matches!(got, Ok(GateResult::Reject(_))));
}
