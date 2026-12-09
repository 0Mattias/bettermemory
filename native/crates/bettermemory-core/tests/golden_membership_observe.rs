//! Every case of `membership_observe.jsonl` (not gated) against what a
//! sighting adds: `_observe` over the native `Membership` on the
//! generator's recording store, with the stub history reader, token
//! writer and rejoin. The answer (the checkout's row, the lines and the
//! pending re-mint) and the store, reader, writer and stub calls in order
//! are compared.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_observe_cases;
#[path = "common/membership_rung.rs"]
mod rung;
#[path = "membership_sight_cases/mod.rs"]
mod sight;

use common::membership_rows::{field, lines, name, same};
use common::parity::Ledger;
use membership_observe_cases::{cases, run};

const FILE: &str = "membership_observe.jsonl";

#[test]
fn membership_observe_every_case() {
    let all = lines(FILE);
    assert_eq!(name(field(&all[0], "f")), "header");
    let mut ledger = Ledger::new("membership_observe_every_case", FILE);
    let (mut count, mut checks) = (0, 0);
    for (i, case) in cases().iter().enumerate() {
        let label = format!("row {}", i + 1);
        let (o, calls) = run(case);
        for (what, got, want) in [
            ("o", &o, field(case, "o")),
            ("calls", &calls, field(case, "calls")),
        ] {
            checks += 1;
            assert!(
                !ledger.differs_fatally(format!("{label} {what}"), same(got, want)),
                "{label} {what}: got {got:?}, want {want:?}"
            );
        }
        count += 1;
    }
    assert!(count > 0);
    assert_eq!(count, all.len() - 1);
    assert_eq!(checks, 2 * count);
    ledger.finish(checks);
}
