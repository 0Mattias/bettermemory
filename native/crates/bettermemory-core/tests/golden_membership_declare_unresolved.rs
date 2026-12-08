//! Every case of `membership_declare_unresolved.jsonl` (not gated) against
//! the B6 writes of `membership_declare`: `unresolved_home`,
//! `_register_unresolved`, `_unresolved_at`, `_unresolved_of`,
//! `session_resolution`, `_settle_unresolved` (with `_unresolved_line`),
//! `_answer_unresolved` and `_answer_import` over the native `Membership`
//! on the generator's recording store. The answer, the store calls in
//! order and the collected row numbers are compared.

mod common;
#[path = "common/membership_declare_moves.rs"]
mod moves;
#[path = "common/membership_declare_unresolved.rs"]
mod unresolved;

use common::membership_rows::{field, lines, name, same};
use common::parity::Ledger;

#[test]
fn membership_declare_unresolved_every_case() {
    let all = lines(unresolved::FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    let mut ledger = Ledger::new("membership_declare_unresolved_every_case", unresolved::FILE);
    let mut cases = 0;
    let mut checks = 0;
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = moves::expand(raw, header);
        let label = format!("case {i} {}", name(field(&case, "f")));
        let gave = unresolved::run(&case, header);
        for (what, got) in [("o", &gave.o), ("calls", &gave.calls), ("rows", &gave.rows)] {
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
    assert_eq!(checks, 3 * cases);
    ledger.finish(checks);
}
