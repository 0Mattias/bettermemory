//! Every case of `membership_declare_moves.jsonl` (not gated) against the
//! declared moves and merges of `membership_declare`: `_merge` (through
//! `Membership.merge` and directly), `_merging_projects`,
//! `_rehome_checkout`, `_move_checkout`, `_join_checkout`, `_absorb`,
//! `_unmerge`, `_split`, `parts_in`, `_reparent_parts` and `_move_record`
//! over the native `Membership` on the generator's recording store. The
//! answer, the store calls in order, the collected row numbers and the
//! token writer's calls are compared.

mod common;
#[path = "common/membership_declare_moves.rs"]
mod moves;

use common::membership_rows::{field, lines, name, same};
use common::parity::Ledger;

const FILE: &str = "membership_declare_moves.jsonl";

#[test]
fn membership_declare_moves_every_case() {
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    let mut ledger = Ledger::new("membership_declare_moves_every_case", FILE);
    let mut cases = 0;
    let mut checks = 0;
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = moves::expand(raw, header);
        let label = format!("case {i} {}", name(field(&case, "f")));
        let gave = moves::run(&case, header);
        for (what, got) in [
            ("o", &gave.o),
            ("calls", &gave.calls),
            ("rows", &gave.rows),
            ("w", &gave.w),
        ] {
            let want = field(&case, what);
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
    assert_eq!(checks, 4 * cases);
    ledger.finish(checks);
}
