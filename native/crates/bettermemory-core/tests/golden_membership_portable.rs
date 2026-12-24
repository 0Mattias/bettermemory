//! Every case of `membership_portable.jsonl` (not gated) against
//! `membership_portable`: `portable_identity`, `export_document`,
//! `import_identity` and `import_home` over the native `Membership` on the
//! generator's recording store. Both the answer and the store calls, in
//! order, are compared.

#[path = "common/membership_shared_ask.rs"]
mod ask;
mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_portable.rs"]
mod portable;

use common::membership_rows::{field, lines, name, same};
use common::parity::Ledger;

const FILE: &str = "membership_portable.jsonl";

#[test]
fn membership_portable_every_case() {
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    let bases = field(header, "base");
    let world = heal::expand(field(header, "world"), bases);
    let mut ledger = Ledger::new("membership_portable_every_case", FILE);
    let mut cases = 0;
    let mut checks = 0;
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = heal::expand(raw, bases);
        let label = format!("case {i} {}", name(field(&case, "f")));
        let (o, calls) = portable::run(&case, &world);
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
    ledger.finish(checks);
}
