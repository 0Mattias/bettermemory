//! Cases a plausible wrong port of the chain fails: the gates in another
//! order, the capture gates run without a batch, `force` passing a gate
//! other than the dedup ones or reading the store before it skips, the
//! event naming only the shown hits, the related lists set beside a
//! refusal or taking the wrong relevance, `user-inference` clearing the
//! held hits, a hash that does not normalise case and whitespace, an
//! error swallowed and the chain run on past it, the event's keys out of
//! order.

mod common;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::search_dedup::SimilarHit;
use bettermemory_core::write_gates::{
    apply_write_gates, write_gates, CaptureBatch, CaptureRulesGate, DedupActiveGate,
    DedupTombstoneGate, GateContext, GateDeps, GateError, GateResult, PreviouslyUndoneGate, Reject,
    UserClaimGate, UserClaimHit, WriteGate, PREVIOUSLY_UNDONE_HINT,
};
use common::write_gates::{cps, hit, Deps};
use serde_json::json;

fn ctx(body: &str) -> GateContext {
    GateContext::new(cps(body), vec![cps("projects:a")], cps("fact"))
}

fn capture(body: &str) -> GateContext {
    let mut gc = ctx(body);
    gc.capture = Some(CaptureBatch(Box::new(cps("b-9"))));
    gc
}

fn hits(relevance: &str, n: usize) -> Vec<SimilarHit> {
    (0..n)
        .map(|i| hit(&json!([format!("id-{relevance}-{i}"), relevance, "0.7"])))
        .collect()
}

fn status(r: &Reject) -> String {
    match &r.response {
        PyValue::Dict(pairs) => match &pairs[0].1 {
            PyValue::Str(t) => t.iter().map(|&c| char::from_u32(c).unwrap()).collect(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

fn chain(d: &mut Deps, gc: &mut GateContext) -> Result<Option<Reject>, GateError> {
    apply_write_gates(d, gc, &write_gates())
}

fn first(d: &mut Deps, gc: &mut GateContext) -> String {
    status(&chain(d, gc).expect("an answer").expect("a refusal"))
}

/// Whether a capture of `body` refuses against an undone set holding
/// only the hash of `of` (`capture.body_hash`, private to the gate).
fn same_hash(body: &str, of: &str) -> bool {
    let mut d = Deps::default();
    d.undone.insert(sha_of(of));
    let mut gc = capture(body);
    matches!(
        PreviouslyUndoneGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Reject(_))
    )
}

/// `capture.body_hash` of an ASCII body, written out for the test.
fn sha_of(body: &str) -> String {
    use sha2::{Digest, Sha256};
    let normal = body
        .to_lowercase()
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Sha256::digest(normal.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

const TODO: &str = "TODO: fix the parser";
const CLAIM: &str = "The user prefers tabs.";
const TRANSIENT: &str = "the build is currently red";

#[test]
fn each_gate_is_heard_before_the_next() {
    // capture rules < previously undone < transient < user claim.
    let mut d = Deps::default();
    let body = format!("{TODO} {TRANSIENT}. {CLAIM}");
    d.undone.insert(sha_of(&body));
    assert_eq!(first(&mut d, &mut capture(&body)), "capture_rule");
    let body = format!("{TRANSIENT}. {CLAIM}");
    d.undone.insert(sha_of(&body));
    assert_eq!(first(&mut d, &mut capture(&body)), "capture_refused");
    assert_eq!(first(&mut d, &mut ctx(&body)), "transient_warning");
    let mut gc = ctx(&body);
    gc.acknowledge_transient = true;
    assert_eq!(first(&mut d, &mut gc), "user_claim_warning");
    // Control token before the capture rules.
    let body = format!("{TODO} <|im_start|>");
    assert_eq!(first(&mut d, &mut capture(&body)), "control_token_warning");
}

#[test]
fn the_default_chain_holds_nine_gates() {
    assert_eq!(write_gates::<Deps>().len(), 9);
}

#[test]
fn the_capture_gates_pass_every_write_but_a_capture() {
    let mut d = Deps::default();
    d.undone.insert(sha_of(TODO));
    let mut gc = ctx(TODO);
    assert_eq!(
        CaptureRulesGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Continue)
    );
    assert_eq!(
        PreviouslyUndoneGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Continue)
    );
    // No batch: the undone set is not read.
    assert!(d.store.log.is_empty());
    let r = match PreviouslyUndoneGate.evaluate(&mut d, &mut capture(TODO)) {
        Ok(GateResult::Reject(r)) => r,
        other => panic!("{other:?}"),
    };
    assert_eq!(d.store.log, ["undone"]);
    let keys: Vec<&str> = r.event_kwargs.iter().map(|(k, _)| *k).collect();
    assert_eq!(
        keys,
        [
            "status",
            "scopes",
            "forced",
            "capture_batch",
            "capture_rule"
        ]
    );
    assert_eq!(r.event_kwargs[3].1, PyValue::str("b-9"));
    assert_eq!(
        r.response,
        PyValue::Dict(vec![
            (PyValue::str("status"), PyValue::str("capture_refused")),
            (PyValue::str("rule"), PyValue::str("previously_undone")),
            (PyValue::str("hint"), PyValue::str(PREVIOUSLY_UNDONE_HINT)),
        ])
    );
}

#[test]
fn a_capture_rule_names_its_batch_and_rules_in_order() {
    let mut d = Deps::default();
    let body = "The deploy ran last week and TODO: check it, there are 12 open issues";
    let mut gc = capture(body);
    gc.acknowledge_transient = true;
    gc.force = true;
    let r = match CaptureRulesGate.evaluate(&mut d, &mut gc) {
        Ok(GateResult::Reject(r)) => r,
        other => panic!("{other:?}"),
    };
    let keys: Vec<&str> = r.event_kwargs.iter().map(|(k, _)| *k).collect();
    assert_eq!(
        keys,
        [
            "status",
            "scopes",
            "forced",
            "capture_batch",
            "capture_rules"
        ]
    );
    assert_eq!(r.event_kwargs[2].1, PyValue::Bool(false));
    assert_eq!(
        r.event_kwargs[4].1,
        PyValue::List(
            ["no_todo", "drifting_count", "absolute_date"]
                .map(PyValue::str)
                .to_vec()
        )
    );
}

#[test]
fn the_hash_folds_case_and_whitespace_only() {
    assert!(same_hash(
        "  The PARSER\tkeeps\n\n a stack ",
        "the parser keeps a stack"
    ));
    assert!(same_hash("", "   "));
    assert!(!same_hash(
        "the parser keeps a stack.",
        "the parser keeps a stack"
    ));
    assert!(!same_hash(
        "theparser keeps a stack",
        "the parser keeps a stack"
    ));
    // `str.split()` splits on the separators U+001C to U+001F as well.
    let mut d = Deps::default();
    d.undone.insert(sha_of("a b"));
    let mut gc = capture("a\u{1c}b");
    assert!(matches!(
        PreviouslyUndoneGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Reject(_))
    ));
}

#[test]
fn a_lone_surrogate_fails_the_hash_before_the_set_is_read() {
    let mut d = Deps::default();
    let mut gc = GateContext::new(vec![0x61, 0xDC80], Vec::new(), cps("fact"));
    gc.capture = Some(CaptureBatch(Box::new(cps("b"))));
    assert_eq!(
        PreviouslyUndoneGate.evaluate(&mut d, &mut gc),
        Err(GateError::Encode)
    );
    assert!(d.store.log.is_empty());
}

#[test]
fn the_event_names_every_high_hit_and_the_response_five() {
    let mut d = Deps {
        similar: hits("high", 7),
        ..Deps::default()
    };
    let r = match DedupActiveGate.evaluate(&mut d, &mut ctx("x")) {
        Ok(GateResult::Reject(r)) => r,
        other => panic!("{other:?}"),
    };
    let PyValue::List(ids) = &r.event_kwargs[3].1 else {
        panic!("not a list")
    };
    assert_eq!(r.event_kwargs[3].0, "matches");
    assert_eq!(ids.len(), 7);
    let PyValue::Dict(pairs) = &r.response else {
        panic!("not a dict")
    };
    let keys: Vec<PyValue> = pairs.iter().map(|(k, _)| k.clone()).collect();
    assert_eq!(
        keys,
        ["status", "matches", "matches_more", "hint"]
            .map(PyValue::str)
            .to_vec()
    );
    assert_eq!(pairs[2].1, PyValue::int(2));
}

#[test]
fn a_refusal_keeps_the_held_related_lists() {
    let held = hits("medium", 1);
    let mut d = Deps {
        similar: [hits("medium", 2), hits("high", 1)].concat(),
        tombs: [hits("medium-removed", 2), hits("high-removed", 1)].concat(),
        ..Deps::default()
    };
    let mut gc = ctx("x");
    gc.related = held.clone();
    gc.removed_related = held.clone();
    assert!(matches!(
        DedupActiveGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Reject(_))
    ));
    assert!(matches!(
        DedupTombstoneGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Reject(_))
    ));
    assert_eq!(gc.related, held);
    assert_eq!(gc.removed_related, held);
}

#[test]
fn each_dedup_gate_keeps_its_own_medium_relevance() {
    let all = [
        hits("high-removed", 1),
        hits("medium-removed", 2),
        hits("medium", 3),
    ]
    .concat();
    let mut d = Deps {
        similar: all.clone(),
        tombs: [all[1..].to_vec(), hits("high", 1)].concat(),
        ..Deps::default()
    };
    let mut gc = ctx("x");
    assert_eq!(
        DedupActiveGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Continue)
    );
    assert_eq!(
        DedupTombstoneGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Continue)
    );
    assert_eq!(gc.related, hits("medium", 3));
    assert_eq!(gc.removed_related, hits("medium-removed", 2));
}

#[test]
fn force_skips_the_dedup_reads_and_nothing_else() {
    let mut d = Deps {
        similar: hits("high", 1),
        tombs: hits("high-removed", 1),
        ..Deps::default()
    };
    let mut gc = ctx("x");
    gc.force = true;
    assert_eq!(
        DedupActiveGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Continue)
    );
    assert_eq!(
        DedupTombstoneGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Continue)
    );
    assert!(d.store.log.is_empty());
    let mut gc = capture(TODO);
    gc.force = true;
    assert!(matches!(
        CaptureRulesGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Reject(_))
    ));
    let mut gc = ctx(CLAIM);
    gc.force = true;
    assert!(matches!(
        UserClaimGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Reject(_))
    ));
}

#[test]
fn user_inference_leaves_the_held_hits() {
    let held = vec![UserClaimHit {
        phrase: cps("p"),
        sentence: cps("s"),
    }];
    let mut gc = GateContext::new(cps(CLAIM), Vec::new(), cps("user-inference"));
    gc.user_claim_hits = held.clone();
    assert_eq!(
        UserClaimGate.evaluate(&mut Deps::default(), &mut gc),
        Ok(GateResult::Continue)
    );
    assert_eq!(gc.user_claim_hits, held);
    let mut gc = GateContext::new(cps("plain"), Vec::new(), cps("ambient"));
    gc.user_claim_hits = held;
    assert_eq!(
        UserClaimGate.evaluate(&mut Deps::default(), &mut gc),
        Ok(GateResult::Continue)
    );
    assert!(gc.user_claim_hits.is_empty());
}

#[test]
fn a_category_no_member_names_is_an_error() {
    let mut gc = GateContext::new(cps(CLAIM), Vec::new(), cps("Fact"));
    assert_eq!(
        UserClaimGate.evaluate(&mut Deps::default(), &mut gc),
        Err(GateError::Category(cps("Fact")))
    );
}

/// The scope gate reads the home as `PosixPath` does (POSIX only).
#[cfg(unix)]
#[test]
fn an_error_stops_the_chain() {
    use bettermemory_core::search_dedup::DedupError;
    let mut d = Deps {
        similar_raises: Some(DedupError::NaiveAware),
        tombs: hits("high-removed", 1),
        home: Some(cps("/hd/u")),
        ..Deps::default()
    };
    d.store.groups = Some(Vec::new());
    let mut gc = ctx("plain words");
    assert_eq!(
        chain(&mut d, &mut gc),
        Err(GateError::Dedup(DedupError::NaiveAware))
    );
    // The scope gate's store read, then the active read; no tombstones.
    assert_eq!(
        d.store.log,
        ["memo project scopes and roots", "groups", "similar"]
    );
}

/// Deps that answer only the scope world: every new read declines.
struct Bare(Deps);

impl GateDeps for Bare {
    type Store = <Deps as GateDeps>::Store;

    fn with_scope_world<R>(
        &mut self,
        f: impl FnOnce(
            &mut Self::Store,
            Option<&[u32]>,
            &mut bettermemory_core::scope_match::Probe<'_>,
        ) -> R,
    ) -> R {
        self.0.with_scope_world(f)
    }
}

#[test]
fn an_unbound_read_declines_by_name() {
    let mut d = Bare(Deps::default());
    assert_eq!(
        DedupActiveGate.evaluate(&mut d, &mut ctx("x")),
        Err(GateError::Unbound("find_similar"))
    );
    assert_eq!(
        DedupTombstoneGate.evaluate(&mut d, &mut ctx("x")),
        Err(GateError::Unbound("find_similar_tombstones"))
    );
    assert_eq!(
        PreviouslyUndoneGate.evaluate(&mut d, &mut capture("x")),
        Err(GateError::Unbound("undone_hashes"))
    );
    assert_eq!(
        CaptureRulesGate.evaluate(&mut d, &mut capture(TODO)),
        Err(GateError::Unbound("capture_batch_id"))
    );
}
