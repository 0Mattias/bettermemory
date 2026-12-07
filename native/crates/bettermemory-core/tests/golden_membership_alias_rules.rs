//! Every case of `membership_alias_rules.jsonl` (not gated) against the
//! alias rule's helpers (`membership_alias`): each step's answer, the
//! memo it leaves and the store calls it makes, in order, and the digest
//! of 2,000 drawn `_committed` inputs.

#[path = "common/membership_alias.rs"]
mod alias;
mod common;

use common::membership_rows::{field, int, lines, name, same};
use common::parity::Ledger;
use sha2::{Digest, Sha256};

const FILE: &str = "membership_alias_rules.jsonl";

#[test]
fn membership_alias_rules_every_case() {
    let _turn = alias::serial();
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "f")), "header");
    let mut ledger = Ledger::new("membership_alias_rules_every_case", FILE);
    let (mut cases, mut checks, mut drawn) = (0, 0, 0);
    for raw in all.iter().skip(1) {
        let label = name(field(raw, "case"));
        if raw.get("steps").is_none() {
            let text = alias::drawn(
                int(field(raw, "seed")) as u64,
                int(field(raw, "count")) as usize,
            );
            let sha = common::hex(&Sha256::digest(text.as_bytes()));
            assert_eq!(text.lines().count() as i128, int(field(raw, "count")));
            checks += 1;
            assert!(
                !ledger.differs_fatally(&label, sha == name(field(raw, "sha256"))),
                "{label}: digest {sha}"
            );
            drawn += 1;
            cases += 1;
            continue;
        }
        let steps = common::membership_rows::list(field(raw, "steps"));
        let got = alias::run(raw, header);
        assert_eq!(got.len(), steps.len());
        for (i, (g, want)) in got.iter().zip(steps).enumerate() {
            for (what, got) in [("r", &g.r), ("memo", &g.memo), ("calls", &g.calls)] {
                let want = want.get(what);
                assert_eq!(got.is_some(), want.is_some(), "{label} step {i} {what}");
                let (Some(got), Some(want)) = (got, want) else {
                    continue;
                };
                checks += 1;
                assert!(
                    !ledger.differs_fatally(format!("{label} step {i} {what}"), same(got, want)),
                    "{label} step {i} {what}: got {got:?}, want {want:?}"
                );
            }
        }
        cases += 1;
    }
    assert!(cases > 0 && checks > cases);
    assert_eq!(cases, all.len() - 1);
    assert_eq!(drawn, 1);
    ledger.finish(checks);
}
