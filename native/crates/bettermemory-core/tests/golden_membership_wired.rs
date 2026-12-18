//! Every case of `membership_wired.jsonl` (not gated): the cases of
//! `membership_resolve.jsonl` run through `Membership::on_host`, where
//! `_subproject`, `prefetch_declared`, `_shared_remint`,
//! `membership_alias.rejoin` and `membership_alias.planned` are the
//! native ones, as the reference ran them with its own. `_token_read`
//! is the case's `disk` and `view_path` its `spellings`. The answer, the
//! `declared` map after, the store, reader and stub calls in order and
//! the declared folders read are compared; the drawn row's 1,000
//! locations are drawn anew and compared by count and SHA-256.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_observe_cases;
mod membership_resolve_cases;
#[path = "common/membership_rung.rs"]
mod rung;
#[path = "membership_sight_cases/mod.rs"]
mod sight;

use bettermemory_core::pyvalue::PyValue;
use common::membership_rows::{field, int, lines, name, same, Lcg};
use common::parity::Ledger;
use membership_resolve_cases::{drawn, on_machine_case, run_on_machine, run_wired};

const FILE: &str = "membership_wired.jsonl";

#[test]
fn membership_wired_every_case() {
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "n")), "header");
    let bases = field(header, "base");
    let mut ledger = Ledger::new("membership_wired_every_case", FILE);
    let (mut cases, mut checks, mut digests) = (0, 0, 0);
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = heal::expand(raw, bases);
        let n = name(field(&case, "n"));
        if n == "drawn" && case.get("sha256").is_some() {
            let count = int(field(&case, "count")) as usize;
            let mut rng = Lcg(int(field(&case, "seed")) as u64);
            let answers = (0..count)
                .map(|_| {
                    let ran = run_wired(&drawn(&mut rng, bases));
                    PyValue::List(vec![ran.o, ran.calls])
                })
                .collect::<Vec<_>>();
            let got = ladder::digest(answers);
            checks += 1;
            assert!(
                !ledger.differs_fatally(
                    format!("row {i} drawn"),
                    got == name(field(&case, "sha256"))
                ),
                "row {i}: the drawn locations' digest {got} differs"
            );
            digests += 1;
            continue;
        }
        let label = format!("row {i} {n}");
        let ran = run_wired(&case);
        let kept = ran.kept.unwrap_or(PyValue::None);
        let want_kept = case.get("kept").cloned().unwrap_or(PyValue::None);
        for (what, got, want) in [
            ("o", &ran.o, field(&case, "o")),
            ("kept", &kept, &want_kept),
            ("calls", &ran.calls, field(&case, "calls")),
            ("viewed", &ran.viewed, field(&case, "viewed")),
        ] {
            checks += 1;
            assert!(
                !ledger.differs_fatally(format!("{label} {what}"), same(got, want)),
                "{label} {what}: got {got:?}, want {want:?}"
            );
        }
        cases += 1;
    }
    assert!(cases > 0);
    assert_eq!(digests, 1);
    assert_eq!(cases + digests, all.len() - 1);
    ledger.finish(checks);
}

/// The cases `CallerModel::resolve` can answer as the generator ran
/// them, through `membership::caller::OnMachine`: the generator's
/// `attempt` notes left out of the calls.
#[test]
fn membership_wired_through_the_caller_model() {
    let all = lines(FILE);
    let bases = field(&all[0], "base");
    let mut ledger = Ledger::new("membership_wired_through_the_caller_model", FILE);
    let (mut cases, mut checks) = (0, 0);
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = heal::expand(raw, bases);
        let n = name(field(&case, "n"));
        if case.get("sha256").is_some() || !on_machine_case(&case) {
            continue;
        }
        let ran = run_on_machine(&case);
        let PyValue::List(calls) = field(&case, "calls") else {
            panic!("the calls")
        };
        let attempt = PyValue::str("attempt");
        let want_calls = PyValue::List(
            calls
                .iter()
                .filter(|c| !matches!(c, PyValue::List(e) if e.first() == Some(&attempt)))
                .cloned()
                .collect(),
        );
        let label = format!("row {i} {n}");
        for (what, got, want) in [
            ("o", &ran.o, field(&case, "o")),
            ("calls", &ran.calls, &want_calls),
            ("viewed", &ran.viewed, field(&case, "viewed")),
        ] {
            checks += 1;
            assert!(
                !ledger.differs_fatally(format!("{label} {what}"), same(got, want)),
                "{label} {what}: got {got:?}, want {want:?}"
            );
        }
        cases += 1;
    }
    assert!(cases >= 40, "{cases} cases reach the caller's model");
    ledger.finish(checks);
}
