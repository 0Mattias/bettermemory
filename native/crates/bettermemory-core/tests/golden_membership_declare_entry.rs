//! Every case of `membership_declare_entry.jsonl` (not gated) against the
//! declaring functions of `membership_declare`: `declare`, with
//! `_declared`, `_join_question`, `_question_of` and `_declare` beneath
//! it, over the native `Membership` on the generator's recording store.
//! The `Declared` or the raised class (with its text for KeyError and
//! ValueError), the store calls in order, the collected row numbers, the
//! token writer's calls and the paths the view stub was given are
//! compared.

#[path = "common/membership_declare_answers.rs"]
mod answers;
mod common;
#[path = "common/membership_declare_entry.rs"]
mod entry;
#[path = "common/membership_declare_moves.rs"]
mod moves;

use common::membership_rows::{field, lines, name, same};
use common::parity::Ledger;

#[test]
fn membership_declare_entry_every_case() {
    let all = lines(entry::FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    assert!(
        header.get("stated_differences").is_none(),
        "the unit states no difference"
    );
    let world = answers::world(header);
    let mut ledger = Ledger::new("membership_declare_entry_every_case", entry::FILE);
    let mut cases = 0;
    let mut checks = 0;
    for (i, raw) in all.iter().enumerate().skip(1) {
        assert!(raw.get("difference").is_none(), "case {i}: a difference");
        let case = answers::expand(raw, header);
        let label = format!("case {i} {:?}", field(&case, "decl"));
        let gave = entry::run_over(&case, &world);
        for (what, got) in [
            ("o", &gave.o),
            ("calls", &gave.calls),
            ("rows", &gave.rows),
            ("w", &gave.w),
            ("v", &gave.v),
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
    assert_eq!(checks, 5 * cases);
    ledger.finish(checks);
}
