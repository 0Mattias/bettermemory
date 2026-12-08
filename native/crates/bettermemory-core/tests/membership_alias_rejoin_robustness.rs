//! The rejoin under load: the bounds of `_PASSED` and `_HOLDS`, `_clear`,
//! the memo lock not held across the reads `rejoin` makes after a
//! `_PASSED` miss (it reaches `_declared` and `_first_remotes`, which take
//! the lock themselves), and reads linear in the holders of the fetched
//! key and in the open questions.

#[path = "common/membership_alias.rs"]
mod alias;
mod common;
mod timing;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use bettermemory_core::membership_alias::{self as ma, KEPT};
use bettermemory_core::membership_records::records::HistoryReader;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

use alias::{full_tables, rejoin_location, rejoin_model, History, Model};
use common::membership_rows::{enc, field, lines};

const HEX: &str = "0123456789abcdef0123456789abcdef01234567";
const GH: &str = "gh:a/b";
const FULL: &str = "https://h/a/b";

fn d(pairs: &[(&str, PyValue)]) -> PyValue {
    PyValue::Dict(
        pairs
            .iter()
            .map(|(k, v)| (PyValue::str(k), v.clone()))
            .collect(),
    )
}

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn strs(items: &[&str]) -> PyValue {
    PyValue::List(items.iter().map(|x| s(x)).collect())
}

/// The generator's world, with `extra` rows added by table.
fn world(extra: Vec<(&str, Vec<PyValue>)>, p1: PyValue) -> BTreeMap<String, Vec<PyValue>> {
    let mut t: Vec<(&str, Vec<PyValue>)> = vec![
        (
            "projects",
            vec![p1, d(&[("id", s("P2")), ("name", s("lib"))])],
        ),
        (
            "checkouts",
            vec![
                d(&[
                    ("id", s("K1")),
                    ("project", s("P1")),
                    ("remotes_json", strs(&[GH])),
                ]),
                d(&[
                    ("id", s("K2")),
                    ("project", s("P2")),
                    ("remotes_json", strs(&[FULL])),
                ]),
            ],
        ),
        (
            "checkout_views",
            vec![
                d(&[("checkout", s("K1")), ("path", s("/w/alias"))]),
                d(&[("checkout", s("K2")), ("path", s("/w/full"))]),
            ],
        ),
        (
            "project_remotes",
            vec![
                d(&[("project", s("P1")), ("remote_key", s(GH))]),
                d(&[("project", s("P2")), ("remote_key", s(FULL))]),
            ],
        ),
        (
            "project_witnesses",
            vec![d(&[
                ("project", s("P2")),
                ("commit_id", s(HEX)),
                ("arrival", PyValue::int(1)),
            ])],
        ),
        ("proposals", Vec::new()),
    ];
    for (table, rows) in extra {
        t.iter_mut()
            .find(|(n, _)| *n == table)
            .expect("a table")
            .1
            .extend(rows);
    }
    let spelled = PyValue::Dict(
        t.into_iter()
            .map(|(k, v)| (s(k), enc(&PyValue::List(v))))
            .collect(),
    );
    let header = &lines("membership_alias_rejoin.jsonl")[0];
    full_tables(field(header, "bases"), &spelled)
}

fn p1() -> PyValue {
    d(&[("id", s("P1")), ("name", s("alias"))])
}

fn log() -> alias::Rows {
    Rc::new(RefCell::new(vec![
        (
            "project_minted".into(),
            r#"{"project": "P1", "name": "p1"}"#.into(),
        ),
        (
            "checkout_put".into(),
            r#"{"checkout": {"id": "K1", "project": "P1", "remotes_json": ["gh:a/b"]}}"#.into(),
        ),
    ]))
}

fn loc(head: &str) -> PyValue {
    d(&[
        ("head", s(head)),
        ("tips", PyValue::List(Vec::new())),
        ("remotes", strs(&[GH, FULL])),
        ("aliases", strs(&[GH])),
        ("history", PyValue::Bool(true)),
        ("root", s("/w/alias")),
    ])
}

fn rejoin(m: &mut Model, tables: &BTreeMap<String, Vec<PyValue>>, head: &str) -> Vec<PyStr> {
    let (l, _) = rejoin_location(&loc(head));
    let h = History {
        fake: Rc::clone(&m.store().inner),
        held: BTreeSet::from([cps(HEX)]),
    };
    let k = alias::checkout_in(tables, &s("K1"));
    m.rejoin(&k, &l, Some(&h as &dyn HistoryReader<_>), None)
        .expect("an answer")
}

#[test]
fn passed_is_bounded_oldest_first_and_cleared() {
    let _t = alias::serial();
    ma::clear();
    let unsettled = d(&[("id", s("P1")), ("name", s("a")), ("provisional", s("Q9"))]);
    let tables = world(Vec::new(), unsettled);
    let mut m = rejoin_model(tables.clone(), log());
    for i in 0..=KEPT {
        assert!(rejoin(&mut m, &tables, &format!("h{i}")).is_empty());
    }
    let keys = ma::passed_keys();
    assert_eq!(keys.len(), KEPT);
    assert_eq!(keys[0].4, Some(cps("h1")), "the oldest evicted");
    assert_eq!(keys[KEPT - 1].4, Some(cps(&format!("h{KEPT}"))));
    ma::clear();
    assert!(ma::passed_keys().is_empty());
}

#[test]
fn holds_is_bounded_oldest_first_and_cleared() {
    let _t = alias::serial();
    ma::clear();
    let q = d(&[("id", s("Q1")), ("checkout", s("K1"))]);
    let tables = world(vec![("proposals", vec![q])], p1());
    let mut m = rejoin_model(tables.clone(), log());
    for i in 0..=KEPT {
        assert!(rejoin(&mut m, &tables, &format!("h{i}")).is_empty());
    }
    let keys = ma::holds_keys();
    assert_eq!(keys.len(), KEPT);
    assert_eq!(keys[0].4, Some(cps("h1")));
    assert_eq!(keys[0].7, cps("P2"));
    assert!(ma::passed_keys().is_empty(), "a held join is not passed");
    ma::clear();
    assert!(ma::holds_keys().is_empty());
}

/// `rejoin` after a `_PASSED` miss reaches `_target`, `_first_remotes`
/// and `_declared`, each of which takes the memo lock: holding the lock
/// across any of them would deadlock. Run on a thread of its own, bounded.
#[test]
fn the_lock_is_not_held_across_target_and_declared() {
    let _t = alias::serial();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        ma::clear();
        let tables = world(Vec::new(), p1());
        let mut m = rejoin_model(tables.clone(), log());
        let first = rejoin(&mut m, &tables, "h1");
        // A declaration read: the pair kept, then a second sighting.
        let declared = ma::declared_kept(&cps("S1"), &cps("P1"), &cps("P2"));
        let _ = tx.send((first.len(), declared));
    });
    let (lines, declared) = rx
        .recv_timeout(Duration::from_secs(120))
        .expect("rejoin ended: the memo lock is not held across its reads");
    assert_eq!(lines, 1, "the merge reached _declared and passed it");
    assert!(!declared);
}

fn holders(n: usize) -> BTreeMap<String, Vec<PyValue>> {
    let mut projects = Vec::new();
    let mut remotes = Vec::new();
    for i in 0..n {
        let id = format!("X{i}");
        projects.push(d(&[("id", s(&id)), ("name", s(&id))]));
        remotes.push(d(&[("project", s(&id)), ("remote_key", s(FULL))]));
    }
    world(
        vec![("projects", projects), ("project_remotes", remotes)],
        p1(),
    )
}

fn questions(n: usize) -> BTreeMap<String, Vec<PyValue>> {
    let mut qs = Vec::new();
    for i in 0..n {
        qs.push(d(&[("id", s(&format!("Q{i}"))), ("checkout", s("K7"))]));
    }
    world(vec![("proposals", qs)], p1())
}

#[test]
fn reads_are_linear_in_holders_and_questions() {
    let _t = alias::serial();
    let run = |tables: &BTreeMap<String, Vec<PyValue>>, want: usize| {
        ma::clear();
        let mut m = rejoin_model(tables.clone(), log());
        assert_eq!(rejoin(&mut m, tables, "h1").len(), want);
    };
    let (small, large) = (holders(300), holders(3_000));
    timing::grows_within(
        "rejoin: 300 and 3,000 holders of the fetched key",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small, 0)),
        &mut || timing::once(|| run(&large, 0)),
    );
    let (small, large) = (questions(300), questions(3_000));
    timing::grows_within(
        "rejoin: 300 and 3,000 open questions elsewhere",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small, 1)),
        &mut || timing::once(|| run(&large, 1)),
    );
}
