//! Every case of `membership_alias_rejoin.jsonl` (not gated) against the
//! alias rule's rejoin (`membership_alias::rejoin`): each step's answer,
//! the store calls and events it makes in order, and the keys `_PASSED`
//! and `_HOLDS` keep after it.

#[path = "common/membership_alias.rs"]
mod alias;
mod common;

use common::membership_rows::{field, lines, list, name, same};
use common::parity::Ledger;

const FILE: &str = "membership_alias_rejoin.jsonl";

#[test]
fn membership_alias_rejoin_every_case() {
    let _turn = alias::serial();
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    let mut ledger = Ledger::new("membership_alias_rejoin_every_case", FILE);
    let (mut cases, mut checks) = (0, 0);
    for raw in all.iter().skip(1) {
        let label = name(field(raw, "case"));
        let steps = list(field(raw, "steps"));
        let got = alias::rejoin_run(raw, header);
        assert_eq!(got.len(), steps.len());
        for (i, (g, want)) in got.iter().zip(steps).enumerate() {
            for (what, got) in [
                ("r", &g.r),
                ("calls", &g.calls),
                ("passed", &g.passed),
                ("holds", &g.holds),
            ] {
                let want = want.get(what);
                assert_eq!(got.is_some(), want.is_some(), "{label} step {i} {what}");
                let (Some(got), Some(want)) = (got, want) else {
                    continue;
                };
                checks += 1;
                assert!(
                    !ledger.differs_fatally(format!("{label} step {i} {what}"), same(got, want)),
                    "{label} step {i} {what}: got {got:?}, want {want:?}"
                );
            }
        }
        cases += 1;
    }
    ma_cleared();
    assert!(cases > 0 && checks > cases);
    assert_eq!(cases, all.len() - 1);
    ledger.finish(checks);
}

fn ma_cleared() {
    bettermemory_core::membership_alias::clear();
}
