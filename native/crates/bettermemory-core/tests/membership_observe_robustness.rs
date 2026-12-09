//! Hostile input for what a sighting adds: thousands of open questions on
//! the checkout, a question of 20,000 candidates half of them the same,
//! 20,000 remote keys on each side, a stored signature nested 10,000
//! deep and a root a megabyte long. No panic, the answers keep their
//! size, and the work grows linearly with the questions and the keys.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_observe_cases;
#[path = "common/membership_rung.rs"]
mod rung;
#[path = "membership_sight_cases/mod.rs"]
mod sight;
mod timing;

use std::collections::BTreeMap;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::cps;
use common::membership_core::tables_of;
use common::membership_rows::{dec, enc, list, name};
use membership_observe_cases::{cases, rows_after, run, run_with};

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn case(n: &str) -> PyValue {
    cases()
        .into_iter()
        .find(|c| c.get("n") == Some(&s(n)))
        .unwrap_or_else(|| panic!("no case {n}"))
}

fn set(row: &PyValue, key: &str, v: PyValue) -> PyValue {
    let PyValue::Dict(items) = row else {
        panic!("a row")
    };
    let mut items = items.clone();
    match items.iter_mut().find(|(k, _)| *k == s(key)) {
        Some(slot) => slot.1 = v,
        None => items.push((s(key), v)),
    }
    PyValue::Dict(items)
}

/// The case with its tables edited.
fn with_tables(c: &PyValue, edit: impl FnOnce(&mut BTreeMap<String, Vec<PyValue>>)) -> PyValue {
    let mut tables = tables_of(c.get("tables").expect("tables"));
    edit(&mut tables);
    let spelled = PyValue::Dict(
        tables
            .into_iter()
            .map(|(k, rows)| (s(&k), enc(&PyValue::List(rows))))
            .collect(),
    );
    set(c, "tables", spelled)
}

/// `same-sig` with `n` more open first-sight questions of the same
/// signature on the checkout.
fn questions(n: usize) -> PyValue {
    with_tables(&case("same-sig"), |t| {
        let q = t["proposals"][0].clone();
        for i in 0..n {
            t.get_mut("proposals").expect("proposals").push(set(
                &q,
                "id",
                s(&format!("Q{:06}", i + 2)),
            ));
        }
    })
}

fn calls_of(calls: &PyValue) -> Vec<PyValue> {
    list(&dec(calls)).to_vec()
}

fn puts(calls: &[PyValue], kind: &str) -> usize {
    calls
        .iter()
        .filter(|c| list(c)[0] == s("put") && list(c)[1] == s(kind))
        .count()
}

#[test]
fn thousands_of_settled_questions_are_passed_over() {
    let (o, calls) = run(&questions(5000));
    assert!(dec(&o).get("raised").is_none());
    assert_eq!(puts(&calls_of(&calls), "proposal"), 0);
}

#[test]
fn the_questions_cost_linear_time() {
    let (small, large) = (questions(300), questions(3000));
    timing::grows_within(
        "a sighting over 300 and 3,000 open questions",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}

#[test]
fn a_question_of_20000_candidates_is_asked_again_once_each() {
    let c = with_tables(&case("collapsed"), |t| {
        let q = t["proposals"][0].clone();
        let mut cands: Vec<PyValue> = (0..10_000).map(|i| s(&format!("C{i}"))).collect();
        cands.extend((0..10_000).map(|i| s(&format!("C{i}"))));
        t.get_mut("proposals").expect("proposals")[0] =
            set(&q, "candidates_json", PyValue::List(cands));
    });
    let (o, calls) = run(&c);
    assert!(dec(&o).get("raised").is_none());
    let calls = calls_of(&calls);
    let put = calls
        .iter()
        .find(|c| list(c)[0] == s("put") && list(c)[1] == s("proposal"))
        .expect("asked again");
    let cands = list(list(put)[2].get("candidates_json").expect("candidates")).len();
    assert_eq!(cands, 10_000);
}

#[test]
fn twenty_thousand_remote_keys_on_each_side() {
    let keys = |p: &str| {
        (0..20_000)
            .map(|i| cps(&format!("{p}{i:05}")))
            .collect::<Vec<_>>()
    };
    let (new, old) = (keys("n"), keys("o"));
    let (o, _) = run_with(&case("diverged"), &move |k, loc| {
        k.remotes = old.clone();
        k.remotes.push(cps("old"));
        loc.remote_keys = new.iter().cloned().collect();
    });
    let o = dec(&o);
    assert!(o.get("raised").is_none());
    assert_eq!(
        list(list(&o)[0].get("remotes_json").expect("remotes")).len(),
        20_001,
        "kept while asked"
    );
}

#[test]
fn the_remote_keys_cost_linear_time() {
    let run_keys = |n: usize| {
        let keys = |p: &str| {
            (0..n)
                .map(|i| cps(&format!("{p}{i:06}")))
                .collect::<Vec<_>>()
        };
        let (new, old) = (keys("n"), keys("o"));
        let c = case("diverged");
        move || {
            let (new, old) = (new.clone(), old.clone());
            timing::once(|| {
                run_with(&c, &move |k, loc| {
                    k.remotes = old.clone();
                    k.remotes.push(cps("old"));
                    loc.remote_keys = new.iter().cloned().collect();
                })
            })
        }
    };
    let (mut small, mut large) = (run_keys(2000), run_keys(20_000));
    timing::grows_within(
        "a sighting over 2,000 and 20,000 remote keys",
        timing::TENFOLD,
        &mut small,
        &mut large,
    );
}

#[test]
fn a_signature_nested_10000_deep_is_another_signature() {
    // Built, spelled and dropped on a thread of its own: the fixture's
    // spelling and a value's drop recurse through the nesting.
    let handle = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(|| {
            let c = with_tables(&case("same-sig"), |t| {
                let mut deep = PyValue::List(Vec::new());
                for _ in 0..10_000 {
                    deep = PyValue::List(vec![deep]);
                }
                let q = t["proposals"][0].clone();
                let sig = PyValue::List(vec![
                    s(&"a".repeat(40)),
                    deep,
                    PyValue::None,
                    s("tok1"),
                    PyValue::Bool(false),
                ]);
                t.get_mut("proposals").expect("proposals")[0] = set(&q, "signature_json", sig);
            });
            let (o, calls) = run(&c);
            (
                dec(&o).get("raised").is_none(),
                puts(&calls_of(&calls), "proposal"),
            )
        })
        .expect("a thread");
    let (ok, put) = handle.join().expect("no panic");
    assert!(ok);
    assert!(put >= 1, "asked again");
}

#[test]
fn a_root_a_megabyte_long_reaches_the_question_line_whole() {
    let root = "/w/".to_string() + &"r".repeat(1 << 20);
    let edit = move |_: &mut _, loc: &mut bettermemory_core::capture::location::Location| {
        loc.root = Some(cps(&root));
    };
    let (o, _) = run_with(&case("diverged"), &edit);
    assert!(dec(&o).get("raised").is_none());
    let stored = rows_after(&case("diverged"), &edit, "proposals");
    assert_eq!(stored.len(), 1);
    let line = name(stored[0].get("line").expect("a line"));
    assert!(line.len() > 1 << 20);
}
