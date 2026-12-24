//! Hostile sizes for `membership_migrate::roots`: 10,000 roots decided by
//! an earlier run in time linear in their number, 100,000 recorded
//! commits held by a live checkout decided by lineage in time linear in
//! their number, and an earlier run's rule nested 10,000 deep or an int
//! of 5,000 digits raising the class `str()` raises (RecursionError,
//! ValueError), never a crash. POSIX only, as the fixture's stores are.
//!
//! The store's own `next_membership_number` reads every row of a table
//! (the reference's does too), so no claim here times a run of mints.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
#[path = "common/migrate_probe.rs"]
mod migrate_probe;
#[path = "common/migrate_roots.rs"]
mod migrate_roots;
#[path = "common/migrate_run.rs"]
mod migrate_run;
mod timing;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::membership::{Error, Result2};
use bettermemory_core::membership_migrate::{
    read_probe, Gone, History, MigrationHistory, MigrationMachine, ProbeRead, Record,
};
use bettermemory_core::membership_records::records::{HistoryReader, IndependentReader};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::OrderedMap;
use bettermemory_core::unicode::cps;
use common::jsonl;
use common::rows::Replay;
use migrate_probe::{board, open_run, t, Opened, Reads, Tables};
use migrate_run::Marks;
use serde_json::json;

/// A history holding every commit it is asked about.
struct All;

impl<E> HistoryReader<E> for All {
    fn holds(&self, commits: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        Ok(commits.iter().cloned().collect())
    }
    fn holds_objects(&self, _ids: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        Ok(BTreeSet::new())
    }
    fn fingerprint(&self, _commit: &[u32]) -> Result2<Option<PyStr>, E> {
        Ok(None)
    }
    fn parents(&self, _commit: &[u32]) -> Result2<Vec<PyStr>, E> {
        Ok(Vec::new())
    }
    fn reachable_among(
        &self,
        _commits: &[PyStr],
    ) -> Result2<
        (
            std::collections::BTreeMap<PyStr, BTreeSet<PyStr>>,
            Option<bool>,
        ),
        E,
    > {
        Ok((std::collections::BTreeMap::new(), None))
    }
    fn blobs(&self, _commit: &[u32]) -> Result2<Vec<PyStr>, E> {
        Ok(Vec::new())
    }
}

impl<E> IndependentReader<E> for All {
    fn independent(&self, _commits: &[PyStr]) -> Result2<Option<BTreeSet<PyStr>>, E> {
        Ok(None)
    }
}

impl<E> MigrationHistory<E> for All {
    fn expand(&self, _ids: &[PyStr]) -> Result2<Vec<(PyStr, PyStr)>, E> {
        Ok(Vec::new())
    }
}

/// A machine whose every path is a live repository at itself.
struct LiveEverywhere(std::sync::Arc<Tables>);

impl<E> MigrationMachine<E> for LiveEverywhere {
    fn probe_read(&self, path: &[u32], at_root: bool) -> ProbeRead {
        let reads = Reads {
            tables: std::sync::Arc::clone(&self.0),
            log: std::sync::Arc::default(),
        };
        let path = path.to_vec();
        Box::new(move || read_probe(&reads, &path, at_root))
    }
    fn history(&self, _common_dir: &[u32]) -> Option<History<E>> {
        Some(Rc::new(All))
    }
}

fn opened(name: &str, statements: serde_json::Value, case: serde_json::Value) -> Opened {
    let header = jsonl("membership_migrate_roots.jsonl").remove(0);
    let mut o = open_run(&header, name, &case);
    migrate_run::run(
        &mut o.run,
        &o.binding,
        &json!({"op": "sql", "statements": statements}),
        &mut Marks::default(),
    )
    .expect("sql");
    let stamps: Vec<String> = (0..10_000)
        .map(|i| {
            format!(
                "2001-02-03T{:02}:{:02}:{:02}.000000Z",
                i / 3600,
                i / 60 % 60,
                i % 60
            )
        })
        .collect();
    *o.clocks.0.borrow_mut() =
        Replay::of(&json!({"log_clock": stamps, "wall_clock": [], "minted": []}));
    o
}

const PROJECT: &str = "INSERT INTO projects(id, name, merged_into, folder, boundary, minted) \
                       VALUES ('P1', 'one', NULL, 0, 0, 'm')";

#[test]
fn ten_thousand_roots_decided_by_an_earlier_run_take_linear_time() {
    let o = opened("robust-roots", json!([[PROJECT, []]]), json!({}));
    let mut r = o.run;
    let tables = std::sync::Arc::new(Tables::of(&json!({})));
    let machine = LiveEverywhere(tables);
    let b = board();
    let at = Gone {
        board: &b,
        machine: &machine,
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: b"/",
    };
    let moves = OrderedMap::default();
    let timed = RefCell::new(|n: usize| {
        let mut prior = OrderedMap::default();
        let roots: Vec<PyStr> = (0..n).map(|i| cps(&format!("/r{i}"))).collect();
        for root in &roots {
            let d = PyValue::Dict(vec![
                (PyValue::str("project"), PyValue::str("P1")),
                (PyValue::str("state"), PyValue::str("gone")),
                (PyValue::str("rule"), PyValue::str("lineage")),
            ]);
            prior.insert(root.clone(), d);
        }
        r.decided = OrderedMap::default();
        let took = timing::once(|| {
            for root in &roots {
                r.gone_root(&at, root, &[], &cps("gone"), &prior, &moves)
                    .expect("gone_root");
            }
        });
        assert_eq!(r.decided.len(), n);
        took
    });
    timing::grows_within(
        "gone_root: 1,000 and 10,000 roots decided before",
        timing::TENFOLD,
        &mut || (timed.borrow_mut())(1_000),
        &mut || (timed.borrow_mut())(10_000),
    );
}

#[test]
fn a_hundred_thousand_held_commits_decide_by_lineage_in_linear_time() {
    let statements = json!([
        [PROJECT, []],
        [
            "INSERT INTO checkouts(id, project, machine, kind, token_status, stamps_json, \
          remotes_json, legacy, retired, registered) VALUES ('K1', 'P1', 'M1', 'primary', \
          'written', '[]', '[]', 0, 0, 'r')",
            []
        ],
        [
            "INSERT INTO checkout_views(checkout, machine, path, first_seen, last_seen, \
          seen_order) VALUES ('K1', 'M1', '/a', 'f', 'l', 1)",
            []
        ],
    ]);
    let case = json!({
        "liveness": {"/a": "live"},
        "capture": {"/a": {"s": "repo", "kind": "primary", "root": "/a",
                           "common": "/a/.git", "ts": "skipped:policy"}},
    });
    let o = opened("robust-commits", statements, case.clone());
    let mut r = o.run;
    let machine = LiveEverywhere(std::sync::Arc::new(Tables::of(&case)));
    let b = board();
    let at = Gone {
        board: &b,
        machine: &machine,
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: b"/",
    };
    let (prior, moves) = (OrderedMap::default(), OrderedMap::default());
    // Each call's root is new: the legacy checkout an earlier call wrote
    // is a known view of its root.
    let mut calls = 0;
    let timed = RefCell::new(|n: usize| {
        calls += 1;
        let mut rec = Record::new(
            cps("R"),
            cps("memory"),
            cps("memories"),
            None,
            cps("f"),
            cps("l"),
        );
        rec.strong = (0..n).map(|i| cps(&format!("{i:040x}"))).collect();
        rec.weak = (0..n).map(|i| cps(&format!("{:040x}", i * 2))).collect();
        let recs = [rec];
        let root = cps(&format!("/gone{calls}"));
        let took = timing::once(|| {
            r.gone_root(&at, &root, &recs, &cps("gone"), &prior, &moves)
                .expect("gone_root")
        });
        let d = r.decided.get(&root).expect("decided");
        assert_eq!(
            (t(&d.rule), t(&d.project)),
            ("lineage".to_owned(), "P1".to_owned())
        );
        assert_eq!(d.recorded, i64::try_from(n + n / 2).expect("small"));
        took
    });
    timing::grows_within(
        "gone_root: 10,000 and 100,000 commits",
        timing::TENFOLD,
        &mut || (timed.borrow_mut())(10_000),
        &mut || (timed.borrow_mut())(100_000),
    );
}

#[test]
fn an_earlier_runs_rule_too_deep_or_too_long_for_str_raises_its_class() {
    let o = opened("robust-rule", json!([[PROJECT, []]]), json!({}));
    let mut r = o.run;
    let machine = LiveEverywhere(std::sync::Arc::new(Tables::of(&json!({}))));
    let b = board();
    let at = Gone {
        board: &b,
        machine: &machine,
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: b"/",
    };
    let mut deep = PyValue::List(Vec::new());
    for _ in 0..10_000 {
        deep = PyValue::List(vec![deep]);
    }
    let long = PyValue::Int("7".repeat(5_000));
    for (rule, class) in [(deep, "RecursionError"), (long, "ValueError")] {
        let mut prior = OrderedMap::default();
        prior.insert(
            cps("/r"),
            PyValue::Dict(vec![
                (PyValue::str("project"), PyValue::str("P1")),
                (PyValue::str("rule"), rule),
            ]),
        );
        match r.gone_root(
            &at,
            &cps("/r"),
            &[],
            &cps("gone"),
            &prior,
            &OrderedMap::default(),
        ) {
            Err(Error::Raised(e)) => assert_eq!(e.class, class),
            other => panic!("{class}: {other:?}"),
        }
        assert!(r.decided.is_empty());
    }
}
