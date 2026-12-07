//! Inputs a plausible wrong port of the alias rule's helpers answers
//! otherwise than the reference, each with the reference's answer (read
//! from `membership_alias.py` and checked against its fixture's stub).

#[path = "common/membership_alias.rs"]
mod alias;
mod common;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use bettermemory_core::caches;
use bettermemory_core::membership::Error;
use bettermemory_core::membership_alias as ma;
use bettermemory_core::membership_records::records::Checkout;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::membership_rows::{field, lines, name};

struct Case {
    m: alias::Model,
    rows: alias::Rows,
    committed: Rc<Cell<Option<i64>>>,
    header: PyValue,
}

fn case(log: &[(&str, &str)], committed: Option<i64>) -> Case {
    ma::clear();
    let header = lines("membership_alias_rules.jsonl").swap_remove(0);
    let rows: alias::Rows = Rc::new(RefCell::new(
        log.iter()
            .map(|(k, p)| (k.to_string(), p.to_string()))
            .collect(),
    ));
    let committed = Rc::new(Cell::new(committed));
    let tables = field(field(&header, "tables"), "base");
    let m = alias::model(tables, rows.clone(), committed.clone());
    Case {
        m,
        rows,
        committed,
        header,
    }
}

impl Case {
    fn k(&self, id: &str, project: &str) -> Checkout {
        let pair = PyValue::List(vec![PyValue::str(id), PyValue::str(project)]);
        alias::clone_of(field(&self.header, "checkout"), &pair)
    }
    fn reopen(&mut self) {
        let tables = field(field(&self.header, "tables"), "base").clone();
        self.m = alias::model(&tables, self.rows.clone(), self.committed.clone());
    }
    fn first(&mut self, pid: &str) -> Option<Vec<String>> {
        self.m
            .first_remotes(&cps(pid))
            .expect("an answer")
            .map(|s| {
                s.iter()
                    .map(|x| x.iter().map(|&c| char::from_u32(c).unwrap()).collect())
                    .collect()
            })
    }
    fn declared(
        &mut self,
        clones: &[(&str, &str)],
        full: &[(&str, &str)],
    ) -> Result<bool, Error<PyStr>> {
        let c: Vec<Checkout> = clones.iter().map(|(i, p)| self.k(i, p)).collect();
        let f: Vec<Checkout> = full.iter().map(|(i, p)| self.k(i, p)).collect();
        self.m.declared(&cps("P1"), &cps("P2"), &c, &f)
    }
    fn reads(&self) -> usize {
        let log = self.m.store().inner.0.borrow().log.clone();
        log.iter()
            .filter(|e| matches!(e, PyValue::List(x) if name(&x[0]) == "row"))
            .count()
    }
    fn forget_calls(&self) {
        self.m.store().inner.0.borrow_mut().log.clear();
    }
}

const MINT_P1: (&str, &str) = ("project_minted", r#"{"project": "P1"}"#);

fn put(pid: &str, remote: &str) -> (&'static str, String) {
    (
        "checkout_put",
        format!(r#"{{"checkout": {{"project": "{pid}", "remotes_json": ["{remote}"]}}}}"#),
    )
}

/// The first checkout row from the mint on, not the last, and not one
/// before the mint.
#[test]
fn first_row_from_the_mint_is_the_one() {
    let _t = alias::serial();
    let (a, b, c) = (put("P1", "before"), put("P1", "first"), put("P1", "later"));
    let log = [
        (a.0, a.1.as_str()),
        MINT_P1,
        (b.0, b.1.as_str()),
        (c.0, c.1.as_str()),
    ];
    let mut k = case(&log, None);
    assert_eq!(k.first("P1"), Some(vec!["first".to_string()]));
}

/// The kinds filter alone keeps a merge row naming the project out of the
/// mint loop: the loop does not test the kind.
#[test]
fn only_minted_rows_are_read_for_the_mint() {
    let _t = alias::serial();
    let p = put("P1", "r");
    let log = [
        ("project_merged", r#"{"project": "P1"}"#),
        MINT_P1,
        (p.0, p.1.as_str()),
    ];
    let mut k = case(&log, None);
    assert_eq!(k.first("P1"), Some(vec!["r".to_string()]));
    assert_eq!(
        ma::first_kept(k.m.store().memo, &cps("S1"), &cps("P1"))
            .unwrap()
            .0,
        Some(2)
    );
}

/// A first row past the last committed one is answered but not kept: after
/// the rollback the row written again at its number is the one found.
#[test]
fn a_first_row_past_the_committed_one_is_not_kept() {
    let _t = alias::serial();
    let p = put("P1", "rolled");
    let log = [MINT_P1, (p.0, p.1.as_str())];
    let mut k = case(&log, Some(1));
    assert_eq!(k.first("P1"), Some(vec!["rolled".to_string()]));
    k.rows.borrow_mut().truncate(1);
    let q = put("P1", "kept");
    k.rows.borrow_mut().push((q.0.into(), q.1));
    k.committed.set(None);
    assert_eq!(k.first("P1"), Some(vec!["kept".to_string()]));
}

/// A found first row is kept and answers without a read; a store reopened
/// with the same store id reads again (the memo is the store object's).
#[test]
fn found_rows_are_kept_for_the_open_store_only() {
    let _t = alias::serial();
    let p = put("P1", "r");
    let mut k = case(&[MINT_P1, (p.0, p.1.as_str())], None);
    k.first("P1");
    k.forget_calls();
    k.first("P1");
    assert_eq!(k.reads(), 0);
    k.reopen();
    k.first("P1");
    assert_eq!(k.reads(), 2);
}

/// `_committed`: a base before the read began keeps nothing; a mint past
/// the base keeps the base as the read position and no mint.
#[test]
fn committed_branches() {
    let set = |x: &[&str]| Some(x.iter().map(|s| cps(s)).collect::<BTreeSet<PyStr>>());
    assert_eq!(ma::committed(Some(3), 4, (Some(1), 9, set(&["a"]))), None);
    assert_eq!(
        ma::committed(Some(3), 3, (Some(4), 9, None)),
        Some((None, 3, None))
    );
    assert_eq!(
        ma::committed(Some(3), 0, (Some(2), 9, set(&["a"]))),
        Some((Some(2), 3, None))
    );
    assert_eq!(
        ma::committed(Some(9), 0, (Some(2), 3, set(&["a"]))),
        Some((Some(2), 3, set(&["a"])))
    );
    assert_eq!(
        ma::committed(None, 7, (None, 2, None)),
        Some((None, 2, None))
    );
}

/// `str()` of a list spells a control character as an escape, so
/// `"\x1declaration"` holds "declaration" inside a list and not alone.
#[test]
fn evidence_is_read_through_str() {
    let _t = alias::serial();
    let alone = r#"{"checkout": "K2", "evidence": "\u001declaration"}"#;
    let listed = r#"{"checkout": "K2", "evidence": ["\u001declaration"]}"#;
    let keyed = r#"{"checkout": "K2", "evidence": {"declaration": 0}}"#;
    let mut k = case(&[("project_file_bound", alone)], None);
    assert!(!k.declared(&[("K1", "P1")], &[("K2", "P2")]).unwrap());
    for p in [listed, keyed] {
        let mut k = case(&[("project_file_bound", p)], None);
        assert!(k.declared(&[("K1", "P1")], &[("K2", "P2")]).unwrap(), "{p}");
    }
}

/// `"principal" in payload` is a key test: a null principal counts.
#[test]
fn a_null_principal_counts() {
    let _t = alias::serial();
    let p = r#"{"checkout": "K1", "principal": null}"#;
    let mut k = case(&[("resolution_new", p)], None);
    assert!(k.declared(&[("K1", "P1")], &[]).unwrap());
}

/// A list where a set member is looked up is TypeError, even against an
/// empty set (`full` empty), and stops the read there.
#[test]
fn unhashable_values_raise() {
    let _t = alias::serial();
    let home = r#"{"home": {"rule": "declaration:u:move", "checkout": ["K2"], "project": "P1"}}"#;
    let later = r#"{"checkout": "K1", "principal": "u"}"#;
    let mut k = case(&[("home_put", home), ("resolution_new", later)], None);
    match k.declared(&[("K1", "P1")], &[]) {
        Err(Error::Raised(r)) => assert_eq!(r.class, "TypeError"),
        other => panic!("{other:?}"),
    }
    assert_eq!(k.reads(), 1);
}

/// The writer is the rule's last segment; the project is followed through
/// merges (P11 is merged into P1).
#[test]
fn moved_into_reads_the_last_segment_and_the_canonical_project() {
    let _t = alias::serial();
    for (rule, project, want) in [
        ("heal|declaration:u:move", "P1", true),
        ("declaration:u:move|heal", "P1", false),
        ("declaration:u:move", "P11", true),
        ("declaration:u:move", "P10", false),
    ] {
        let home = format!(
            r#"{{"home": {{"rule": "{rule}", "checkout": "K2", "project": "{project}"}}}}"#
        );
        let mut k = case(&[("home_put", home.as_str())], None);
        assert_eq!(
            k.declared(&[], &[("K2", "P2")]).unwrap(),
            want,
            "{rule} {project}"
        );
    }
}

/// An answer naming both is read on the candidates as merges leave them
/// (Q4: P1 and P10, P10 merged into P2), and an import's question says
/// nothing whoever it names (Q2).
#[test]
fn both_named_on_canonical_candidates() {
    let _t = alias::serial();
    for (q, want) in [("Q4", true), ("Q2", false), ("Q99", false)] {
        let p = format!(r#"{{"proposal": "{q}", "by": "declaration:u"}}"#);
        let mut k = case(&[("proposal_answered", p.as_str())], None);
        assert_eq!(k.declared(&[], &[]).unwrap(), want, "{q}");
    }
}

/// Without a declaration the read position is kept, up to the last row
/// committed, never below where it was.
#[test]
fn scanned_keeps_the_read_up_to_the_committed_row() {
    let _t = alias::serial();
    let row = (
        "resolution_joined",
        r#"{"checkout": "K7", "principal": "u"}"#,
    );
    let mut k = case(&[row, row, row], None);
    let at: BTreeSet<PyStr> = [cps("K1")].into_iter().collect();
    assert!(!k.declared(&[("K1", "P1")], &[]).unwrap());
    let memo = k.m.store().memo;
    assert_eq!(ma::scanned_kept(memo, &cps("P1"), &cps("P2"), &at), Some(3));
    k.rows.borrow_mut().push((row.0.into(), row.1.into()));
    k.committed.set(Some(1));
    k.forget_calls();
    assert!(!k.declared(&[("K1", "P1")], &[]).unwrap());
    assert_eq!(k.reads(), 1);
    assert_eq!(ma::scanned_kept(memo, &cps("P1"), &cps("P2"), &at), Some(3));
}

/// A pair found declared is kept by the store id, so a reopened store
/// (another memo identity) answers it without a read; `caches::clear_all`
/// clears it.
#[test]
fn declared_pairs_are_kept_by_store_id_and_cleared() {
    let _t = alias::serial();
    let row = (
        "resolution_joined",
        r#"{"checkout": "K1", "principal": "u"}"#,
    );
    let mut k = case(&[row], None);
    assert!(k.declared(&[("K1", "P1")], &[]).unwrap());
    k.reopen();
    assert!(k.declared(&[], &[]).unwrap());
    assert_eq!(k.reads(), 0);
    assert!(caches::keys().contains(&ma::CLEAR_KEY));
    caches::clear_all();
    assert!(!ma::declared_kept(&cps("S1"), &cps("P1"), &cps("P2")));
    assert!(!k.declared(&[], &[]).unwrap());
}

/// `_values` takes a dict's values, not its keys, at any depth.
#[test]
fn values_takes_values_not_keys() {
    let raw = bettermemory_core::json::loads(&cps(r#"{"k": ["a", {"b": "c"}], "d": 1}"#)).unwrap();
    let got: Vec<PyStr> = ma::values(&raw).into_iter().collect();
    assert_eq!(got, vec![cps("a"), cps("c")]);
}
