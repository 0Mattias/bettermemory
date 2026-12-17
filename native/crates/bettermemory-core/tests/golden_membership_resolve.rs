//! Every case of `membership_resolve.jsonl` (not gated) against the
//! ladder's entry: `resolve`, `_resolve`, `_caller` and
//! `_resolve_repository` over the native `Membership` on the generator's
//! recording store, every rung they reach the native one, with the stub
//! `_subproject`, `prefetch_declared`, `_token_read`, `_shared_remint`,
//! `rejoin` and `planned` and the reader the case gives. The answer, the
//! `declared` map after and the store, reader and stub calls in order are
//! compared; the drawn row's 1,000 locations are drawn anew and compared by
//! count and SHA-256.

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
use membership_resolve_cases::{drawn, run};

const FILE: &str = "membership_resolve.jsonl";

#[test]
fn membership_resolve_every_case() {
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "n")), "header");
    let bases = field(header, "base");
    let mut ledger = Ledger::new("membership_resolve_every_case", FILE);
    let (mut cases, mut checks, mut digests) = (0, 0, 0);
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = heal::expand(raw, bases);
        let n = name(field(&case, "n"));
        if n == "drawn" && case.get("sha256").is_some() {
            let count = int(field(&case, "count")) as usize;
            let mut rng = Lcg(int(field(&case, "seed")) as u64);
            let answers = (0..count)
                .map(|_| {
                    let ran = run(&drawn(&mut rng, bases));
                    PyValue::List(vec![ran.o, ran.calls])
                })
                .collect::<Vec<_>>();
            assert_eq!(answers.len(), count);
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
        let ran = run(&case);
        let kept = ran.kept.unwrap_or(PyValue::None);
        let want_kept = case.get("kept").cloned().unwrap_or(PyValue::None);
        for (what, got, want) in [
            ("o", &ran.o, field(&case, "o")),
            ("kept", &kept, &want_kept),
            ("calls", &ran.calls, field(&case, "calls")),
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
    assert_eq!(checks, 3 * cases + digests);
    ledger.finish(checks);
}
