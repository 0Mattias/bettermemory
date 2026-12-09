//! Every case of `membership_declare_answers.jsonl` (not gated) against
//! the answers of `membership_declare`: `_settle_part_questions`,
//! `_declare_below_root`, `_declare_subproject`, `_answer_join` and
//! `_answer_new` over the native `Membership` on the generator's
//! recording store. The answer, the store calls in order, the collected
//! row numbers and the token writer's calls are compared; a case of a
//! stated difference is compared with its corrected outcome, and the
//! header's differences are each held by a case.

#[path = "common/membership_declare_answers.rs"]
mod answers;
mod common;
#[path = "common/membership_declare_moves.rs"]
mod moves;

use common::membership_rows::{field, lines, name, same};
use common::parity::Ledger;

#[test]
fn membership_declare_answers_every_case() {
    let all = lines(answers::FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    let stated: Vec<String> = match field(header, "stated_differences") {
        bettermemory_core::pyvalue::PyValue::Dict(items) => {
            items.iter().map(|(k, _)| name(k)).collect()
        }
        other => panic!("no stated differences: {other:?}"),
    };
    let world = answers::world(header);
    let mut ledger = Ledger::new("membership_declare_answers_every_case", answers::FILE);
    let mut cases = 0;
    let mut checks = 0;
    let mut differing = 0;
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = answers::expand(raw, header);
        let label = format!("case {i} {}", name(field(&case, "f")));
        if let Some(d) = case.get("difference") {
            assert!(stated.contains(&name(d)), "{label}: {d:?} is not stated");
            assert!(case.get("reference").is_some(), "{label}: no reference");
            differing += 1;
        }
        let gave = answers::run_over(&case, world.clone());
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
    assert!(
        stated.is_empty() || differing > 0,
        "the header states a difference no case holds"
    );
    ledger.finish(checks);
}
