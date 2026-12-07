//! Every case of `membership_ladder.jsonl` (not gated) against the
//! ladder's plan and leaves: `_liveness_plan`, `prefetch_liveness`,
//! `_enclosing`, `_filed_tenant` and `_folder_became_repository` over the
//! native `Membership` on the generator's recording store. The answer,
//! the store and stub calls in order, and for a prefetch the liveness
//! reads are compared; the drawn row's 1,000 plans are drawn anew and
//! compared by count and SHA-256.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
#[path = "common/membership_rung.rs"]
mod rung;

use bettermemory_core::pyvalue::PyValue;
use common::membership_rows::{field, int, lines, name, same, Lcg};
use common::parity::Ledger;

const FILE: &str = "membership_ladder.jsonl";

#[test]
fn membership_ladder_every_case() {
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    let bases = field(header, "base");
    let mut ledger = Ledger::new("membership_ladder_every_case", FILE);
    let (mut cases, mut checks, mut drawn) = (0, 0, 0);
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = heal::expand(raw, bases);
        let f = name(field(&case, "f"));
        let label = format!("case {i} {f}");
        if f == "drawn" {
            let mut rng = Lcg(int(field(&case, "seed")) as u64);
            let count = int(field(&case, "count")) as usize;
            let answers: Vec<PyValue> = (0..count)
                .map(|_| {
                    let (o, calls, _) = ladder::run(&ladder::drawn(&mut rng, bases));
                    PyValue::List(vec![o, calls])
                })
                .collect();
            let got = ladder::digest(answers);
            checks += 1;
            drawn += count;
            assert!(
                !ledger.differs_fatally(
                    format!("{label} sha256"),
                    got == name(field(&case, "sha256"))
                ),
                "{label}: the {count} drawn plans digest to {got}"
            );
            continue;
        }
        let (o, calls, reads) = ladder::run(&case);
        let mut compared = vec![
            ("o", ladder::settled(&o), ladder::settled(field(&case, "o"))),
            ("calls", calls, field(&case, "calls").clone()),
        ];
        if f == "prefetch" {
            compared.push(("reads", reads, ladder::sorted_reads(field(&case, "reads"))));
        }
        for (what, got, want) in compared {
            checks += 1;
            assert!(
                !ledger.differs_fatally(format!("{label} {what}"), same(&got, &want)),
                "{label} {what}: got {got:?}, want {want:?}"
            );
        }
        cases += 1;
    }
    assert_eq!(cases + 2, all.len());
    assert_eq!(drawn, 1000);
    assert!(checks > 2 * cases);
    ledger.finish(checks);
}
