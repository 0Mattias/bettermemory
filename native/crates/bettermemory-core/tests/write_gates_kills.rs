//! Cases a plausible wrong port of the write gates fails: a flag that
//! passes the wrong gate or skips storing the hits, a list not reset or
//! reset where the reference keeps it, the control-token kinds not
//! deduplicated or sorted, `forced` read from the flag, the event or the
//! response in another key order, the scopes rewritten, the store not read
//! for an empty body, an error swallowed.

mod common;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::write_gates::{
    ControlTokenGate, CredentialGate, GateContext, GateError, GateResult, Reject, TransientGate,
    UserClaimHit, WriteGate,
};
use common::write_gates::{cps, Deps};

fn ctx(body: &str, scopes: &[&str]) -> GateContext {
    GateContext::new(
        cps(body),
        scopes.iter().map(|s| cps(s)).collect(),
        cps("fact"),
    )
}

fn reject(got: Result<GateResult, GateError>) -> Reject {
    match got {
        Ok(GateResult::Reject(r)) => r,
        other => panic!("not a refusal: {other:?}"),
    }
}

fn keys(v: &PyValue) -> Vec<String> {
    match v {
        PyValue::Dict(pairs) => pairs
            .iter()
            .map(|(k, _)| match k {
                PyValue::Str(t) => t.iter().map(|&c| char::from_u32(c).unwrap()).collect(),
                other => panic!("{other:?}"),
            })
            .collect(),
        other => panic!("not a dict: {other:?}"),
    }
}

fn strs(v: &[&str]) -> PyValue {
    PyValue::List(v.iter().map(|s| PyValue::str(s)).collect())
}

/// A key shape, spelled in pieces so no line holds a whole one.
const AWS: &str = concat!("AKIAZ7Q2XKLM", "4PRT9WVB");

#[test]
fn an_acknowledged_credential_is_stored_and_passes() {
    let mut gc = ctx(&format!("key {AWS}"), &["a"]);
    gc.acknowledge_credential = true;
    let got = CredentialGate.evaluate(&mut Deps::default(), &mut gc);
    assert_eq!(got, Ok(GateResult::Continue));
    assert_eq!(gc.credential_hits.len(), 1);
    assert_eq!(gc.credential_hits[0].kind, "aws-access-key-id");
}

#[test]
fn force_and_the_other_flags_pass_no_body_gate() {
    let mut gc = ctx(&format!("key {AWS} is currently live <|im_start|>"), &["a"]);
    gc.force = true;
    gc.acknowledge_scope_mismatch = true;
    gc.acknowledge_user_claim = true;
    gc.acknowledge_transient = true;
    let r = reject(CredentialGate.evaluate(&mut Deps::default(), &mut gc));
    // `forced` is False whatever the flag says.
    assert_eq!(r.event_kwargs[2], ("forced", PyValue::Bool(false)));
    gc.acknowledge_credential = true;
    gc.acknowledge_transient = false;
    reject(TransientGate.evaluate(&mut Deps::default(), &mut gc));
    gc.acknowledge_transient = true;
    // No flag passes a control token.
    reject(ControlTokenGate.evaluate(&mut Deps::default(), &mut gc));
}

#[test]
fn a_miss_resets_the_gate_s_own_list_and_no_other() {
    let mut gc = ctx("plain words", &["a"]);
    gc.credential_hits =
        bettermemory_core::credentials::spans::find_credential_markers(&cps(&format!("key {AWS}")));
    gc.transient_hits =
        bettermemory_core::durability::find_transient_markers(&cps("currently")).expect("markers");
    gc.user_claim_hits = vec![UserClaimHit {
        phrase: cps("prefers"),
        sentence: cps("x"),
    }];
    assert_eq!(
        CredentialGate.evaluate(&mut Deps::default(), &mut gc),
        Ok(GateResult::Continue)
    );
    assert!(gc.credential_hits.is_empty());
    assert_eq!(gc.transient_hits.len(), 1);
    assert_eq!(
        TransientGate.evaluate(&mut Deps::default(), &mut gc),
        Ok(GateResult::Continue)
    );
    assert!(gc.transient_hits.is_empty());
    assert_eq!(gc.user_claim_hits.len(), 1);
}

#[test]
fn the_control_token_kinds_are_each_family_once_in_first_order() {
    let mut gc = ctx(
        "<|im_start|> <|endoftext|> <|im_end|> [INST] <|im_start|>",
        &["a"],
    );
    let r = reject(ControlTokenGate.evaluate(&mut Deps::default(), &mut gc));
    assert_eq!(
        r.event_kwargs[3],
        ("control_token_kinds", strs(&["chatml", "openai", "llama2"]))
    );
    // Every token is a marker, the family repeated.
    match &r.response {
        PyValue::Dict(pairs) => match &pairs[1].1 {
            PyValue::List(m) => assert_eq!(m.len(), 4),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
    // Nothing is stored on the context.
    assert!(gc.credential_hits.is_empty() && gc.transient_hits.is_empty());
}

#[test]
fn the_keys_are_in_the_reference_s_order() {
    let mut gc = ctx(&format!("key {AWS}"), &["b", "a", "b"]);
    let r = reject(CredentialGate.evaluate(&mut Deps::default(), &mut gc));
    assert_eq!(keys(&r.response), ["status", "markers", "hint"]);
    let names: Vec<&str> = r.event_kwargs.iter().map(|(k, _)| *k).collect();
    assert_eq!(names, ["status", "scopes", "forced", "credential_kinds"]);
    // The payload's scopes as given: order and repeats kept.
    assert_eq!(r.event_kwargs[1].1, strs(&["b", "a", "b"]));
    let mut gc = ctx("the build is currently red", &[]);
    let r = reject(TransientGate.evaluate(&mut Deps::default(), &mut gc));
    let names: Vec<&str> = r.event_kwargs.iter().map(|(k, _)| *k).collect();
    assert_eq!(names, ["status", "scopes", "forced", "markers"]);
    // The event names the markers; the response carries them as dicts.
    assert_eq!(r.event_kwargs[3].1, strs(&["currently"]));
    assert_eq!(r.event_kwargs[1].1, PyValue::List(Vec::new()));
}

#[cfg(unix)]
mod scope {
    use super::*;
    use bettermemory_core::scope_match::{EntryKind, ScopeMismatchEntry};
    use bettermemory_core::write_gates::ScopeMismatchGate;

    fn deps(home: Option<&str>) -> Deps {
        let mut d = Deps::default();
        d.store.groups = Some(vec![
            (vec![cps("projects:foo")], cps("/w/foo"), 2),
            (vec![cps("projects:bar")], cps("/w/bar"), 1),
        ]);
        d.home = home.map(cps);
        d
    }

    fn old() -> Vec<ScopeMismatchEntry> {
        vec![ScopeMismatchEntry {
            kind: EntryKind::ProjectRoot,
            evidence: cps("old"),
            suggested_scope: cps("projects:old"),
        }]
    }

    #[test]
    fn no_mismatch_keeps_what_the_context_held() {
        let mut gc = ctx("see foo here", &["projects:foo"]);
        gc.scope_mismatch_hits = old();
        let mut d = deps(Some("/hd/u"));
        assert_eq!(
            ScopeMismatchGate.evaluate(&mut d, &mut gc),
            Ok(GateResult::Continue)
        );
        assert_eq!(gc.scope_mismatch_hits, old());
    }

    #[test]
    fn an_acknowledged_write_with_no_mismatch_keeps_what_the_context_held() {
        let mut gc = ctx("see foo here", &["projects:foo"]);
        gc.scope_mismatch_hits = old();
        gc.acknowledge_scope_mismatch = true;
        let mut d = deps(Some("/hd/u"));
        assert_eq!(
            ScopeMismatchGate.evaluate(&mut d, &mut gc),
            Ok(GateResult::Continue)
        );
        assert_eq!(gc.scope_mismatch_hits, old());
    }

    #[test]
    fn an_acknowledged_mismatch_stores_the_matches_over_what_was_held() {
        let mut gc = ctx("see foo here", &["projects:bar"]);
        gc.scope_mismatch_hits = old();
        gc.acknowledge_scope_mismatch = true;
        let mut d = deps(Some("/hd/u"));
        assert_eq!(
            ScopeMismatchGate.evaluate(&mut d, &mut gc),
            Ok(GateResult::Continue)
        );
        assert_eq!(gc.scope_mismatch_hits.len(), 1);
        assert_eq!(gc.scope_mismatch_hits[0].kind, EntryKind::ProjectName);
        assert_eq!(
            gc.scope_mismatch_hits[0].suggested_scope,
            cps("projects:foo")
        );
    }

    #[test]
    fn a_refusal_stores_nothing_and_names_the_kinds_after_the_scopes() {
        let mut gc = ctx("see foo at /w/bar/x", &[]);
        gc.force = true;
        let mut d = deps(Some("/hd/u"));
        let r = reject(ScopeMismatchGate.evaluate(&mut d, &mut gc));
        assert!(gc.scope_mismatch_hits.is_empty());
        assert_eq!(
            keys(&r.response),
            ["status", "matches", "suggested_scopes", "hint"]
        );
        let names: Vec<&str> = r.event_kwargs.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            names,
            [
                "status",
                "scopes",
                "forced",
                "suggested_scopes",
                "mismatch_kinds"
            ]
        );
        assert_eq!(r.event_kwargs[2].1, PyValue::Bool(false));
        assert_eq!(r.event_kwargs[3].1, strs(&["projects:bar", "projects:foo"]));
    }

    #[test]
    fn the_store_is_read_for_an_empty_body() {
        let mut gc = ctx("", &[]);
        let mut d = deps(Some("/hd/u"));
        assert_eq!(
            ScopeMismatchGate.evaluate(&mut d, &mut gc),
            Ok(GateResult::Continue)
        );
        assert_eq!(d.store.log, ["memo project scopes and roots", "groups"]);
    }

    #[test]
    fn an_unknown_home_passes_as_a_known_one() {
        let mut gc = ctx("see foo here", &["projects:bar"]);
        gc.scope_mismatch_hits = old();
        let mut d = deps(None);
        let mut known = deps(Some("/hd/u"));
        let mut other = ctx("see foo here", &["projects:bar"]);
        other.scope_mismatch_hits = old();
        let refused = ScopeMismatchGate.evaluate(&mut d, &mut gc);
        assert_eq!(refused, ScopeMismatchGate.evaluate(&mut known, &mut other));
        reject(refused);
        assert_eq!(gc.scope_mismatch_hits, old());
        gc.acknowledge_scope_mismatch = true;
        other.acknowledge_scope_mismatch = true;
        assert_eq!(
            ScopeMismatchGate.evaluate(&mut d, &mut gc),
            Ok(GateResult::Continue)
        );
        assert_eq!(
            ScopeMismatchGate.evaluate(&mut known, &mut other),
            Ok(GateResult::Continue)
        );
        assert_ne!(gc.scope_mismatch_hits, old());
        assert_eq!(gc.scope_mismatch_hits, other.scope_mismatch_hits);
    }
}
