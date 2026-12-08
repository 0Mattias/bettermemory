//! Cases a plausible wrong `rejoin`, `planned` or `_keys` fails: each
//! names the wrong reading it rules out. The worlds are the generator's:
//! P1 minted on the alias `gh:a/b`, P2 fetching from `https://h/a/b`, K1
//! the alias clone and K2 the full-URL clone, both seen here.

#[path = "common/membership_alias.rs"]
mod alias;
mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use bettermemory_core::json;
use bettermemory_core::membership_alias as ma;
use bettermemory_core::membership_records::records::HistoryReader;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};

use alias::{full_tables, rejoin_location, rejoin_model, History, Model};
use common::membership_rows::{enc, field, lines, list, name};

const HEX: &str = "0123456789abcdef0123456789abcdef01234567";

const WORLD: &str = r#"{
 "projects": [{"id": "P1", "name": "alias"}, {"id": "P2", "name": "lib"}],
 "checkouts": [{"id": "K1", "project": "P1", "remotes_json": ["gh:a/b"]},
               {"id": "K2", "project": "P2", "remotes_json": ["https://h/a/b"]}],
 "checkout_views": [{"checkout": "K1", "path": "/w/alias", "seen_order": 1},
                    {"checkout": "K2", "path": "/w/full", "seen_order": 1}],
 "project_remotes": [{"project": "P1", "remote_key": "gh:a/b"},
                     {"project": "P1", "remote_key": "https://h/a/b"},
                     {"project": "P2", "remote_key": "https://h/a/b"}],
 "project_witnesses": [{"project": "P2",
                        "commit_id": "0123456789ABCDEF0123456789ABCDEF01234567",
                        "arrival": 1}],
 "proposals": []
}"#;

const LOC: &str = r#"{"head": "h1", "tips": [], "remotes": ["gh:a/b", "https://h/a/b"],
 "aliases": ["gh:a/b"], "history": true, "root": "/w/alias"}"#;

fn parse(text: &str) -> PyValue {
    json::loads(&cps(text)).expect("JSON")
}

/// The world with the tables `over` names replaced.
fn world(over: &str) -> BTreeMap<String, Vec<PyValue>> {
    let world = parse(WORLD);
    let PyValue::Dict(items) = &world else {
        panic!("a world")
    };
    let mut items = items.clone();
    let over = parse(over);
    if let PyValue::Dict(over) = &over {
        for (k, v) in over {
            match items.iter_mut().find(|(x, _)| x == k) {
                Some(slot) => slot.1 = v.clone(),
                None => items.push((k.clone(), v.clone())),
            }
        }
    }
    let spelled = PyValue::Dict(items.iter().map(|(k, v)| (k.clone(), enc(v))).collect());
    let header = &lines("membership_alias_rejoin.jsonl")[0];
    full_tables(field(header, "bases"), &spelled)
}

fn mint_log(remotes: &str) -> Vec<(String, String)> {
    vec![
        (
            "project_minted".into(),
            r#"{"project": "P1", "name": "p1"}"#.into(),
        ),
        (
            "checkout_put".into(),
            format!(
                r#"{{"checkout": {{"id": "K1", "project": "P1", "remotes_json": {remotes}}}}}"#
            ),
        ),
    ]
}

struct Run {
    m: Model,
    tables: BTreeMap<String, Vec<PyValue>>,
    held: BTreeSet<PyStr>,
}

impl Run {
    fn new(over: &str) -> Run {
        Run::with_log(over, mint_log(r#"["gh:a/b"]"#))
    }

    fn with_log(over: &str, log: Vec<(String, String)>) -> Run {
        ma::clear();
        let tables = world(over);
        let m = rejoin_model(tables.clone(), Rc::new(RefCell::new(log)));
        Run {
            m,
            tables,
            held: BTreeSet::from([cps(HEX)]),
        }
    }

    fn calls(&self) -> Vec<String> {
        let st = self.m.store().inner.0.borrow();
        st.log.iter().map(|e| name(&list(e)[0])).collect()
    }

    fn rejoin_at(&mut self, loc: &str, tenant: Option<&str>) -> Vec<String> {
        self.m.store().inner.0.borrow_mut().log.clear();
        let (loc, has) = rejoin_location(&parse(loc));
        let history = History {
            fake: Rc::clone(&self.m.store().inner),
            held: self.held.clone(),
        };
        let k = alias::checkout_in(&self.tables, &PyValue::str("K1"));
        let t = tenant.map(cps);
        let h = has.then_some(&history as &dyn HistoryReader<_>);
        self.m
            .rejoin(&k, &loc, h, t.as_deref())
            .expect("an answer")
            .iter()
            .map(|l| to_string(l).expect("text"))
            .collect()
    }

    fn rejoin(&mut self) -> Vec<String> {
        self.rejoin_at(LOC, None)
    }

    fn merged(&self) -> bool {
        self.calls().iter().any(|c| c == "record")
    }
}

#[test]
fn an_alias_key_that_is_no_remote_key_reads_nothing() {
    let _t = alias::serial();
    // Reading `alias_keys` alone, without `& remote_keys`, would merge.
    let mut r = Run::new("{}");
    let loc = LOC.replace(r#""aliases": ["gh:a/b"]"#, r#""aliases": ["gh:x/y"]"#);
    assert!(r.rejoin_at(&loc, None).is_empty());
    assert!(r.calls().is_empty(), "{:?}", r.calls());
}

#[test]
fn no_history_or_unborn_reads_nothing_but_tips_are_born() {
    let _t = alias::serial();
    let mut r = Run::new("{}");
    let nohist = LOC.replace(r#""history": true"#, r#""history": false"#);
    assert!(r.rejoin_at(&nohist, None).is_empty());
    assert!(r.calls().is_empty());
    let unborn = LOC.replace(r#""head": "h1""#, r#""head": null"#);
    assert!(r.rejoin_at(&unborn, None).is_empty());
    assert!(r.calls().is_empty());
    let tips = unborn.replace(r#""tips": []"#, r#""tips": ["t1"]"#);
    assert_eq!(r.rejoin_at(&tips, None).len(), 1, "born by a ref tip");
}

#[test]
fn the_merge_names_its_evidence_and_the_cwd_when_root_is_empty() {
    let _t = alias::serial();
    let mut r = Run::new("{}");
    let loc = LOC.replace(r#""root": "/w/alias""#, r#""root": """#);
    let got = r.rejoin_at(&loc, None);
    assert_eq!(got.len(), 1);
    assert!(
        got[0].starts_with("bettermemory: \"/w/c\" is project \"lib\" (P2)"),
        "{got:?}"
    );
    let st = r.m.store().inner.0.borrow();
    let record = st
        .log
        .iter()
        .find(|e| name(&list(e)[0]) == "record")
        .expect("a merge row");
    assert_eq!(
        list(record)[2].get("evidence"),
        Some(&PyValue::str(
            "evidence:H+R, the alias gh:a/b fetched from https://h/a/b"
        )),
        "the evidence names the alias and the fetched key"
    );
}

#[test]
fn the_passed_memo_is_keyed_by_store_id_and_the_whole_sighting() {
    let _t = alias::serial();
    // H not held: the sighting is kept as passed.
    let mut r = Run::new("{}");
    r.held.clear();
    assert!(r.rejoin().is_empty());
    assert!(r.calls().contains(&"holds".to_string()));
    assert!(r.rejoin().is_empty());
    assert!(r.calls().is_empty(), "answered from _PASSED");
    // A new store object with the same store id shares the memo.
    let tables = r.m.store().inner.0.borrow().tables.clone();
    r.m = rejoin_model(tables, Rc::new(RefCell::new(mint_log(r#"["gh:a/b"]"#))));
    assert!(r.rejoin().is_empty());
    assert!(!r.calls().contains(&"holds".to_string()));
    // Another HEAD: another sighting (the golden file's memo case also
    // changes the tenant).
    let h2 = LOC.replace(r#""head": "h1""#, r#""head": "h2""#);
    r.rejoin_at(&h2, None);
    assert!(
        r.calls().contains(&"holds".to_string()),
        "HEAD is in the key"
    );
    assert_eq!(ma::passed_keys().len(), 2);
    ma::clear();
    assert!(ma::passed_keys().is_empty() && ma::holds_keys().is_empty());
}

#[test]
fn two_holders_refuse_but_a_provisional_one_is_not_counted() {
    let _t = alias::serial();
    let two = r#"{"projects": [{"id": "P1", "name": "alias"}, {"id": "P2", "name": "lib"},
        {"id": "P3", "name": "x"}],
     "project_remotes": [{"project": "P1", "remote_key": "gh:a/b"},
        {"project": "P2", "remote_key": "https://h/a/b"},
        {"project": "P3", "remote_key": "https://h/a/b"}]}"#;
    let mut r = Run::new(two);
    assert!(r.rejoin().is_empty() && !r.merged());
    let prov = two.replace(r#""name": "x"}"#, r#""name": "x", "provisional": "Q9"}"#);
    let mut r = Run::new(&prov);
    assert_eq!(r.rejoin().len(), 1);
    assert!(r.merged());
}

#[test]
fn a_full_checkout_names_exactly_the_fetched_keys() {
    let _t = alias::serial();
    // A subset test (fetched <= remotes) would take K2 as full.
    let over = r#"{"checkouts": [{"id": "K1", "project": "P1", "remotes_json": ["gh:a/b"]},
        {"id": "K2", "project": "P2", "remotes_json": ["https://h/a/b", "https://h/x"]}]}"#;
    let mut r = Run::new(over);
    assert!(r.rejoin().is_empty() && !r.merged());
}

#[test]
fn minted_on_a_fetched_key_merges_nothing() {
    let _t = alias::serial();
    let mut r = Run::with_log("{}", mint_log(r#"["gh:a/b", "https://h/a/b"]"#));
    assert!(r.rejoin().is_empty() && !r.merged());
}

#[test]
fn a_declaration_at_a_retired_twin_holds_the_pair() {
    let _t = alias::serial();
    // Reading the sighted checkout alone, or P's live checkouts alone,
    // would merge.
    let over = r#"{"checkouts": [{"id": "K1", "project": "P1", "remotes_json": ["gh:a/b"]},
        {"id": "K2", "project": "P2", "remotes_json": ["https://h/a/b"]},
        {"id": "K3", "project": "P1", "remotes_json": ["gh:a/b"], "retired": 1}]}"#;
    let mut log = mint_log(r#"["gh:a/b"]"#);
    log.push((
        "resolution_joined".into(),
        r#"{"checkout": "K3", "principal": "u"}"#.into(),
    ));
    let mut r = Run::with_log(over, log);
    assert!(r.rejoin().is_empty() && !r.merged());
}

#[test]
fn a_question_on_the_sighted_checkout_holds_without_a_line() {
    let _t = alias::serial();
    // Its views are gone here: `_unseen` is not asked of the sighted one.
    let over = r#"{"checkout_views": [{"checkout": "K1", "path": "/gone/alias", "seen_order": 1},
        {"checkout": "K2", "path": "/w/full", "seen_order": 1}],
     "proposals": [{"id": "Q1", "checkout": "K1", "candidates_json": ["P1", "P2"]}]}"#;
    let mut r = Run::new(over);
    assert!(r.rejoin().is_empty() && !r.merged());
    assert!(ma::passed_keys().is_empty(), "not kept as passed");
    assert_eq!(ma::holds_keys().len(), 1);
    assert!(r.rejoin().is_empty());
    assert!(!r.calls().contains(&"holds".to_string()), "H read once");
}

#[test]
fn a_held_line_names_another_machine_and_this_one_not() {
    let _t = alias::serial();
    let here =
        r#"{"proposals": [{"id": "Q1", "checkout": "K2", "candidates_json": ["P1", "P2"]}]}"#;
    let mut r = Run::new(here);
    let got = r.rejoin();
    assert_eq!(got.len(), 1);
    assert!(!got[0].contains("on machine"), "{got:?}");
    assert!(got[0].contains("last seen at \"/w/full\""), "{got:?}");
    let there = r#"{"checkouts": [{"id": "K1", "project": "P1", "remotes_json": ["gh:a/b"]},
        {"id": "K2", "project": "P2", "remotes_json": ["https://h/a/b"]},
        {"id": "K4", "project": "P2", "machine": "M2"}],
     "proposals": [{"id": "Q1", "checkout": "K4", "candidates_json": ["P1", "P2"]}]}"#;
    let mut r = Run::new(there);
    let got = r.rejoin();
    assert_eq!(got.len(), 1);
    assert!(
        got[0].contains("on checkout K4 on machine \"M2\";"),
        "{got:?}"
    );
    assert!(!got[0].contains("last seen"), "{got:?}");
}

#[test]
fn a_question_gone_here_holds_nothing() {
    let _t = alias::serial();
    let over = r#"{"checkout_views": [{"checkout": "K1", "path": "/w/alias", "seen_order": 1},
        {"checkout": "K2", "path": "/gone/full", "seen_order": 1}],
     "proposals": [{"id": "Q1", "checkout": "K2", "candidates_json": ["P1", "P2"]}]}"#;
    let mut r = Run::new(over);
    assert_eq!(r.rejoin().len(), 1);
    assert!(r.merged());
}

#[test]
fn planned_leaves_out_k_retired_and_other_machines_in_id_order() {
    let _t = alias::serial();
    let over = r#"{"checkouts": [{"id": "K9", "project": "P1"},
        {"id": "K2", "project": "P2"}, {"id": "K1", "project": "P1"},
        {"id": "K3", "project": "P2", "retired": 1},
        {"id": "K4", "project": "P2", "machine": "M2"}],
     "proposals": [{"id": "Q1", "checkout": "K9"}, {"id": "Q2", "checkout": "K2"},
        {"id": "Q3", "checkout": "K3"}, {"id": "Q4", "checkout": "K4"},
        {"id": "Q5", "checkout": "K1"}, {"id": "Q6", "checkout": "K2", "state": "answered"}]}"#;
    let mut r = Run::new(over);
    let (loc, has) = rejoin_location(&parse(LOC));
    let k = alias::checkout_in(&r.tables, &PyValue::str("K1"));
    let (qs, cs) =
        r.m.planned(&[cps("P1")], &loc, Some(&k), has)
            .expect("planned");
    assert_eq!(qs, vec![cps("P2")]);
    let ids: Vec<PyStr> = cs.into_iter().map(|c| c.id).collect();
    assert_eq!(ids, vec![cps("K2"), cps("K9")]);
    let (qs, cs) =
        r.m.planned(&[cps("P1")], &loc, None, false)
            .expect("planned");
    assert!(
        qs.is_empty() && cs.is_empty(),
        "no history, nothing planned"
    );
}
