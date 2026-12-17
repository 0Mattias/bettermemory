//! Every case of `membership_subproject.jsonl` (not gated) against the
//! subprojects of the resolution ladder: `_subproject`, `_nested_answer`,
//! `_subproject_line` and `Location.nested_files` over the native
//! `Membership` on the generator's recording store. The answer and the
//! store calls in order (the rows put and recorded among them) are
//! compared.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_sight_cases;
mod membership_subproject_cases;
#[path = "common/membership_rung.rs"]
mod rung;

use common::membership_rows::{field, lines, name, same};
use common::parity::Ledger;
use membership_subproject_cases::run;

const FILE: &str = "membership_subproject.jsonl";

#[test]
fn membership_subproject_every_case() {
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    let bases = field(header, "base");
    let mut ledger = Ledger::new("membership_subproject_every_case", FILE);
    let (mut cases, mut checks) = (0, 0);
    let mut kinds = std::collections::BTreeMap::new();
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = heal::expand(raw, bases);
        let kind = name(field(&case, "f"));
        *kinds.entry(kind.clone()).or_insert(0) += 1;
        let label = format!("row {i} {kind}");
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
    assert_eq!(cases, all.len() - 1);
    assert_eq!(checks, 2 * cases);
    for kind in ["sub", "answer", "line", "nested"] {
        assert!(kinds.get(kind).copied().unwrap_or(0) > 0, "no {kind} case");
    }
    ledger.finish(checks);
}
