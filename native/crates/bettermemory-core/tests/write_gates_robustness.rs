//! Hostile bodies through the write gates: a million code points, tens of
//! thousands of tokens, markers and secrets, a store of many scopes. No
//! panic, and each gate's time grows within the timing helper's bound for
//! ten times the input (the detectors are linear).

mod common;
mod timing;

use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::write_gates::{
    ControlTokenGate, CredentialGate, GateContext, GateResult, TransientGate, WriteGate,
};
use common::write_gates::{cps, Deps};

fn ctx(body: PyStr) -> GateContext {
    GateContext::new(body, vec![cps("projects:a")], cps("fact"))
}

fn repeat(piece: &str, n: usize) -> PyStr {
    cps(&piece.repeat(n))
}

#[test]
fn a_million_plain_code_points_pass_every_body_gate() {
    let body = repeat("plain words and \u{e9}t\u{e9} ", 1_000_000 / 21);
    let mut d = Deps::default();
    let mut gc = ctx(body);
    assert_eq!(
        CredentialGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Continue)
    );
    assert_eq!(
        ControlTokenGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Continue)
    );
    assert_eq!(
        TransientGate.evaluate(&mut d, &mut gc),
        Ok(GateResult::Continue)
    );
}

#[test]
fn many_tokens_name_each_family_once() {
    let body = repeat("<|im_start|> [INST] <|endoftext|> ", 20_000);
    let mut gc = ctx(body);
    match ControlTokenGate.evaluate(&mut Deps::default(), &mut gc) {
        Ok(GateResult::Reject(r)) => {
            assert_eq!(r.event_kwargs[3].0, "control_token_kinds");
            assert_eq!(
                r.event_kwargs[3].1,
                bettermemory_core::pyvalue::PyValue::List(vec![
                    bettermemory_core::pyvalue::PyValue::str("chatml"),
                    bettermemory_core::pyvalue::PyValue::str("llama2"),
                    bettermemory_core::pyvalue::PyValue::str("openai"),
                ])
            );
        }
        other => panic!("not a refusal: {other:?}"),
    }
}

#[test]
fn the_control_token_gate_is_linear() {
    let small = repeat("<|im_start|> x [INST] y ", 2_000);
    let large = repeat("<|im_start|> x [INST] y ", 20_000);
    let run = |b: &PyStr| {
        let mut gc = ctx(b.clone());
        timing::once(|| ControlTokenGate.evaluate(&mut Deps::default(), &mut gc))
    };
    timing::grows_within(
        "control tokens",
        timing::TENFOLD,
        &mut || run(&small),
        &mut || run(&large),
    );
}

#[test]
fn the_credential_gate_is_linear() {
    let small = repeat(concat!("key AKIAZ7Q2XKLM", "4PRT9WVB and more "), 1_000);
    let large = repeat(concat!("key AKIAZ7Q2XKLM", "4PRT9WVB and more "), 10_000);
    let run = |b: &PyStr| {
        let mut gc = ctx(b.clone());
        timing::once(|| CredentialGate.evaluate(&mut Deps::default(), &mut gc))
    };
    timing::grows_within(
        "credentials",
        timing::TENFOLD,
        &mut || run(&small),
        &mut || run(&large),
    );
}

#[test]
fn the_transient_gate_is_linear() {
    let small = repeat("the build is currently red. ", 1_000);
    let large = repeat("the build is currently red. ", 10_000);
    let run = |b: &PyStr| {
        let mut gc = ctx(b.clone());
        timing::once(|| TransientGate.evaluate(&mut Deps::default(), &mut gc))
    };
    timing::grows_within(
        "transient markers",
        timing::TENFOLD,
        &mut || run(&small),
        &mut || run(&large),
    );
}

#[cfg(unix)]
#[test]
fn the_scope_gate_over_a_store_of_many_scopes() {
    use bettermemory_core::write_gates::ScopeMismatchGate;
    let groups = |n: usize| -> Vec<(Vec<PyStr>, PyStr, u64)> {
        (0..n)
            .map(|i| {
                (
                    vec![cps(&format!("projects:name{i}"))],
                    cps(&format!("/w/r{i}")),
                    1,
                )
            })
            .collect()
    };
    let body = cps("see name7 and /w/r9/x and nothing else");
    let run = |n: usize| {
        let mut d = Deps::default();
        d.store.groups = Some(groups(n));
        d.home = Some(cps("/hd/u"));
        let mut gc = ctx(body.clone());
        timing::once(|| {
            let got = ScopeMismatchGate.evaluate(&mut d, &mut gc);
            assert!(matches!(got, Ok(GateResult::Reject(_))));
        })
    };
    timing::grows_within(
        "scope gate, store",
        timing::TENFOLD,
        &mut || run(300),
        &mut || run(3_000),
    );
}
