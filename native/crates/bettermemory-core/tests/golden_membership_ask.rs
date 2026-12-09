//! Every case of `membership_ask.jsonl` (not gated) against rungs 5 and
//! 6 at a first sighting: `_content_candidates`, `_ask`, `_new` and
//! `_display_name` over the native `Membership` on the generator's
//! recording store, with `_observe` and `_caller` the stub rungs and a
//! liveness that logs each read. The answer and the store, liveness and
//! stub calls in order are compared; the drawn row's 1,000 calls are
//! drawn anew and compared by count and SHA-256.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_ask_cases;
mod membership_sight_cases;
#[path = "common/membership_rung.rs"]
mod rung;

use common::membership_rows::{field, int, lines, name, same, Lcg};
use common::parity::Ledger;
use membership_ask_cases::{drawn, run};

const FILE: &str = "membership_ask.jsonl";

#[test]
fn membership_ask_every_case() {
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    let bases = field(header, "base");
    let mut ledger = Ledger::new("membership_ask_every_case", FILE);
    let (mut cases, mut checks, mut digests) = (0, 0, 0);
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = heal::expand(raw, bases);
        let f = name(field(&case, "f"));
        if f == "drawn" {
            let count = int(field(&case, "count")) as usize;
            let mut rng = Lcg(int(field(&case, "seed")) as u64);
            let answers = (0..count)
                .map(|_| {
                    let (o, calls) = run(&drawn(&mut rng, bases));
                    bettermemory_core::pyvalue::PyValue::List(vec![o, calls])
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
                "row {i}: the drawn calls' digest {got} differs"
            );
            digests += 1;
            continue;
        }
        let label = format!("row {i} {f}");
        let (o, calls) = run(&case);
        for (what, got, want) in [
            ("o", &o, field(&case, "o")),
            ("calls", &calls, field(&case, "calls")),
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
    assert_eq!(checks, 2 * cases + digests);
    ledger.finish(checks);
}
