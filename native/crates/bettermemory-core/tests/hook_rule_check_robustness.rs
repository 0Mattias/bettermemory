//! `rule_check` on hostile input: megabyte bodies of rule sentences,
//! lone surrogates and NUL, a ledger file nested 100,000 deep or of
//! 100,000 targets, 10,000 rules or 10,000 targets in one call; no panic, and linear
//! time in sentences, targets and ledger entries.

mod timing;

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use bettermemory_core::outside_label::line_sha;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::rule_check::{
    ledger_read, ledger_text, paused, render_reason, rule_lines, DirStat, Ledger, LedgerFs,
    RuleLine,
};
use bettermemory_core::unicode::cps;

struct Memory(RefCell<Option<Vec<u8>>>);

impl LedgerFs for Memory {
    fn ledger_dir(&self) -> PathBuf {
        PathBuf::from("/t/l")
    }
    fn lstat(&self, _: &Path) -> Option<DirStat> {
        Some(DirStat {
            is_dir: true,
            uid: Some(1),
            mode: 0o700,
        })
    }
    fn getuid(&self) -> Option<u32> {
        Some(1)
    }
    fn read(&self, _: &Path) -> Option<Vec<u8>> {
        self.0.borrow().clone()
    }
    fn mkdir(&self, _: &Path) -> bool {
        true
    }
    fn write(&self, _: &Path, data: &[u8]) -> bool {
        *self.0.borrow_mut() = Some(data.to_vec());
        true
    }
}

fn sentences(n: usize) -> PyStr {
    let mut out = String::new();
    for k in 0..n {
        out.push_str(&format!("Never put notes {k} in files. "));
    }
    cps(&out)
}

#[test]
fn hostile_bodies_answer_without_a_panic() {
    let mut odd = cps("Never notes in files ");
    odd.extend([0xD800, 0, 0xDFFF, 0x10FFFF]);
    odd.extend(cps(". ").iter().chain(&cps(&"-".repeat(100_000))));
    let got = rule_lines(&odd).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(line_sha(&got[0]), None);
    let huge = cps(&format!("{}never notes in files", "x ".repeat(1 << 19)));
    let got = rule_lines(&huge).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].len(), 400);
    assert!(rule_lines(&cps(&"\n".repeat(1 << 20))).unwrap().is_empty());
    assert!(rule_lines(&cps(&". ".repeat(1 << 19))).unwrap().is_empty());
    let lines = rule_lines(&sentences(20_000)).unwrap();
    assert_eq!(lines.len(), 20_000);
}

#[test]
fn hostile_ledgers_read_as_none_or_as_written() {
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let fs = Memory(RefCell::new(Some(deep.into_bytes())));
    assert!(ledger_read(&fs, Path::new("/t/l/x.json")).is_empty());
    let deep_value = format!(r#"{{"a": {}{}}}"#, "[".repeat(100_000), "]".repeat(100_000));
    *fs.0.borrow_mut() = Some(deep_value.into_bytes());
    assert!(ledger_read(&fs, Path::new("/t/l/x.json")).is_empty());
    let wide: Ledger = (0..100_000)
        .map(|n| (cps(&format!("/t/{n}")), vec![cps("r")]))
        .collect();
    let text = ledger_text(&wide);
    *fs.0.borrow_mut() = Some(text.iter().map(|&c| c as u8).collect());
    assert_eq!(ledger_read(&fs, Path::new("/t/l/x.json")).len(), 100_000);
}

fn targets(n: usize) -> Vec<PyStr> {
    (0..n).map(|k| cps(&format!("/w/{k}.md"))).collect()
}

fn rules(n: usize) -> Vec<RuleLine> {
    (0..n)
        .map(|k| RuleLine {
            memory_id: cps(&format!("{k:026}")),
            text: cps(&format!("r{k}")),
            provenance: cps(if k % 2 == 0 { "local" } else { "imported" }),
        })
        .collect()
}

#[test]
fn many_targets_and_rules_are_paused_in_one_answer() {
    for (r, t) in [(10_000, 10), (20, 10_000)] {
        let (rules, targets) = (rules(r), targets(t));
        let fs = Memory(RefCell::new(None));
        let got = paused(&fs, &cps("/s"), &cps("s"), &rules, &targets).unwrap();
        assert_ne!(got.get("ids"), Some(&PyValue::List(Vec::new())));
        let again = paused(&fs, &cps("/s"), &cps("s"), &rules, &targets).unwrap();
        assert_eq!(again.get("ids"), Some(&PyValue::List(Vec::new())));
        assert!(render_reason(&rules, &targets).len() > 500);
    }
}

#[test]
fn time_grows_linearly_in_sentences_and_targets() {
    let (small, large) = (sentences(1_000), sentences(10_000));
    timing::grows_within(
        "rule_lines: 1,000 and 10,000 rule sentences",
        timing::TENFOLD,
        &mut || timing::once(|| rule_lines(&small).unwrap()),
        &mut || timing::once(|| rule_lines(&large).unwrap()),
    );
    let rule = [RuleLine {
        memory_id: cps("A"),
        text: cps("r"),
        provenance: cps("local"),
    }];
    let (few, many) = (targets(1_000), targets(10_000));
    let run = |t: &[PyStr]| {
        let fs = Memory(RefCell::new(None));
        paused(&fs, &cps("/s"), &cps("s"), &rule, t).unwrap();
        paused(&fs, &cps("/s"), &cps("s"), &rule, t).unwrap()
    };
    timing::grows_within(
        "paused: 1,000 and 10,000 targets, written then read",
        timing::TENFOLD,
        &mut || timing::once(|| run(&few)),
        &mut || timing::once(|| run(&many)),
    );
}
