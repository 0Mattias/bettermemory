//! Every case of `membership_prefetch.jsonl` (not gated) against
//! `prefetch_declared` and `_declared_todo` over the native `Membership`
//! on the generator's recording store, the batch of reads a recorder of
//! the case's scripted values, `_DIR_PATHS` POSIX. The raise, the folders
//! read in order, the span's spellings after, `kept` after and the store
//! and `beside` calls in order are compared.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_folder_cases;
mod membership_prefetch_cases;
mod membership_sight_cases;
#[path = "common/membership_rung.rs"]
mod rung;

use common::membership_rows::{field, lines, name, same};
use common::parity::Ledger;
use membership_prefetch_cases::run;

const FILE: &str = "membership_prefetch.jsonl";

#[test]
fn membership_prefetch_every_case() {
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    let bases = field(header, "base");
    let mut ledger = Ledger::new("membership_prefetch_every_case", FILE);
    let (mut cases, mut checks, mut kinds) = (0, 0, [0usize; 2]);
    for (i, raw) in all.iter().enumerate().skip(1) {
        let case = heal::expand(raw, bases);
        let f = name(field(&case, "f"));
        kinds[usize::from(f == "todo")] += 1;
        let label = format!("row {i} {f}");
        let answers = run(&case);
        assert_eq!(answers.len(), if f == "todo" { 2 } else { 5 });
        for (what, got) in &answers {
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
    assert!(
        kinds[0] > 0 && kinds[1] > 0,
        "both kinds of case: {kinds:?}"
    );
    assert_eq!(checks, 5 * kinds[0] + 2 * kinds[1]);
    ledger.finish(checks);
}
