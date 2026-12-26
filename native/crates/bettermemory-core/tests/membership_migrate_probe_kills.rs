//! Cases a plausible wrong `membership_migrate::probe` fails, each over a
//! native writing store opened as `membership_migrate_probe.jsonl`'s cases
//! open theirs: the normalized path handed to a read the caller spelled
//! otherwise, a live checkout resolved again moved to the end of `live`,
//! a copy of the probe marked UNREACHABLE where the reference marks the
//! one kept, the last error of a batch passed out or a probe after it
//! left unkept, a read past the budget read as anything but UNREACHABLE,
//! the witnesses taken from the expanded keys, and a live root without a
//! kept probe read as anything but KeyError. POSIX only, as the fixture's
//! stores are; the cases that need no store are in
//! `membership_migrate_probe_reads.rs`, which runs on every target.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
#[path = "common/migrate_probe.rs"]
mod migrate_probe;
#[path = "common/migrate_run.rs"]
mod migrate_run;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use bettermemory_core::membership::Error;
use bettermemory_core::membership_migrate::{Live, Record};
use bettermemory_core::unicode::cps;
use common::jsonl;
use common::rows::Replay;
use migrate_probe::{board, open_run, t, Ladder, Machine, Opened};
use migrate_run::Marks;
use serde_json::{json, Value};

const FULL: &str = "0123456789abcdef0123456789abcdef01234567";
const OTHER: &str = "fedcba9876543210fedcba9876543210fedcba98";

struct Fx {
    o: Opened,
    machine: Machine,
    ladder: Ladder,
}

fn fx(name: &str, case: Value) -> Fx {
    let header = jsonl("membership_migrate_probe.jsonl").remove(0);
    let o = open_run(&header, name, &case);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let machine = Machine::of(&case, Rc::clone(&calls));
    let ladder = Ladder {
        spec: case["ladder"].clone(),
        calls,
    };
    Fx { o, machine, ladder }
}

fn repo(root: &str) -> Value {
    json!({"s": "repo", "kind": "primary", "root": root, "common": format!("{root}/.git"),
           "ts": "skipped:policy"})
}

fn record(strong: &[&str], weak: &[&str]) -> Record {
    let mut r = Record::new(
        cps("R"),
        cps("memory"),
        cps("memories"),
        None,
        Vec::new(),
        Vec::new(),
    );
    r.strong = strong.iter().map(|s| cps(s)).collect();
    r.weak = weak.iter().map(|s| cps(s)).collect();
    r
}

#[test]
fn the_read_gets_the_path_as_spelled_and_the_map_its_normal_form() {
    let f = fx("kill-raw", json!({"capture": {"/r/sub/": repo("/r")}}));
    let (mut r, b) = (f.o.run, board());
    let p = r
        .probe(&b, &f.machine, &cps("/r/sub/"), false)
        .expect("probe");
    assert_eq!(t(&p.state), "live");
    assert_eq!(*f.machine.handed.borrow(), [("/r/sub/".to_owned(), false)]);
    assert!(r.probed.get(&(cps("/r/sub"), false)).is_some());
    r.probe(&b, &f.machine, &cps("/r/sub"), false)
        .expect("probe");
    assert_eq!(f.machine.handed.borrow().len(), 1, "the kept probe answers");
    r.probe_all(&b, &f.machine, &[(cps("/x//"), true), (cps("/x"), true)])
        .expect("probe_all");
    assert_eq!(f.machine.handed.borrow()[1], ("/x".to_owned(), true));
    assert_eq!(f.machine.handed.borrow().len(), 2, "one read a normal form");
}

#[test]
fn a_live_checkout_resolved_again_keeps_its_place() {
    let f = fx(
        "kill-place",
        json!({"capture": {"/r3": repo("/r3")},
               "ladder": {"resolve": {"/r3": ["P1", "K9", "moved", false]}}}),
    );
    let (mut r, b, mut ladder) = (f.o.run, board(), f.ladder);
    for (k, p) in [("K9", "/old"), ("K7", "/seven")] {
        r.live.insert(
            cps(k),
            Live {
                checkout: cps(k),
                path: cps(p),
                main: Default::default(),
                remotes: Default::default(),
                history: None,
            },
        );
    }
    r.probe(&b, &f.machine, &cps("/r3"), true).expect("probe");
    r.live_root(&mut ladder, &f.machine, &cps("/r3"), &[])
        .expect("live_root");
    let keys: Vec<String> = r.live.keys().map(|k| t(k)).collect();
    assert_eq!(keys, ["K9", "K7"]);
    assert_eq!(t(&r.live.get(&cps("K9")).expect("K9").path), "/r3");
    assert!(r.live.get(&cps("K9")).expect("K9").history.is_some());
}

#[test]
fn the_kept_probe_is_marked_not_a_copy() {
    let f = fx(
        "kill-mark",
        json!({"stat": {"/gone": ["FileNotFoundError", "ENOENT"]},
               "capture": {"/nores": repo("/nores")}}),
    );
    let (mut r, b, mut ladder) = (f.o.run, board(), f.ladder);
    for root in ["/gone", "/nores/"] {
        r.probe(&b, &f.machine, &cps(root), true).expect("probe");
        r.live_root(&mut ladder, &f.machine, &cps(root), &[record(&[FULL], &[])])
            .expect("live_root");
    }
    let kept = |p: &str| t(&r.probed.get(&(cps(p), true)).expect("kept").state);
    assert_eq!(kept("/gone"), "unreachable");
    assert_eq!(kept("/nores"), "unreachable");
    assert!(r
        .probed
        .get(&(cps("/nores"), true))
        .expect("kept")
        .capture
        .is_some());
    assert!(r.decided.is_empty() && r.live.is_empty());
}

#[test]
fn a_batch_passes_out_its_first_error_after_keeping_every_answer() {
    let f = fx(
        "kill-batch",
        json!({"capture": {"/x": "raise_lookup", "/y": "raise", "/a": repo("/a")}}),
    );
    let (mut r, b) = (f.o.run, board());
    let jobs: Vec<_> = ["/x", "/a", "/y", "/c"]
        .into_iter()
        .map(|p| (cps(p), true))
        .collect();
    match r.probe_all(&b, &f.machine, &jobs) {
        Err(Error::Raised(e)) => assert_eq!(e.class, "LookupError"),
        _ => panic!("the first error in job order"),
    }
    let kept: Vec<String> = r.probed.keys().map(|(p, _)| t(p)).collect();
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(kept.contains(&"/a".to_owned()) && kept.contains(&"/c".to_owned()));
    assert_eq!(f.machine.drain().len(), 4 + 4 + 1, "every job read");
}

#[test]
fn a_read_past_the_budget_is_unreachable_and_kept() {
    let mut f = fx("kill-hang", json!({"capture": {"/hang": "hang"}}));
    Arc::get_mut(&mut f.machine.tables).expect("tables").hang = Duration::from_secs(4);
    let (mut r, b) = (f.o.run, board());
    let p = r.probe(&b, &f.machine, &cps("/hang"), true).expect("probe");
    assert_eq!(t(&p.state), "unreachable");
    assert!(p.capture.is_none());
    let again = r
        .probe(&b, &f.machine, &cps("/hang/"), true)
        .expect("probe");
    assert_eq!(again, p);
    assert_eq!(f.machine.handed.borrow().len(), 1);
}

#[test]
fn the_witnesses_are_the_expanded_full_ids_once_each() {
    let f = fx(
        "kill-witness",
        json!({"capture": {"/r": repo("/r")},
               "histories": {"/r/.git": {"expand": {"0123456": FULL, "fedcba9": OTHER, FULL: FULL}}},
               "ladder": {"resolve": {"/r": ["P1", "K1", "found", false]}}}),
    );
    let (mut r, b, mut ladder) = (f.o.run, board(), f.ladder);
    let mut marks = Marks::default();
    migrate_run::run(
        &mut r,
        &f.o.binding,
        &json!({"op": "sql", "statements": [[
            "INSERT INTO projects(id, name, merged_into, folder, boundary, minted) \
             VALUES ('P1', 'one', NULL, 0, 0, 'm')", []]]}),
        &mut marks,
    )
    .expect("sql");
    let stamps: Vec<String> = (0..50)
        .map(|i| format!("2001-02-03T05:04:{i:02}.000000Z"))
        .collect();
    *f.o.clocks.0.borrow_mut() =
        Replay::of(&json!({"log_clock": stamps, "wall_clock": [], "minted": []}));
    r.probe(&b, &f.machine, &cps("/r"), true).expect("probe");
    r.live_root(
        &mut ladder,
        &f.machine,
        &cps("/r"),
        &[record(&[FULL, "0123456"], &["fedcba9", "0123456"])],
    )
    .expect("live_root");
    assert_eq!(r.decided.get(&cps("/r")).expect("decided").recorded, 3);
    let calls = f.machine.calls.borrow().clone();
    let asked: Vec<&Value> = calls.iter().filter(|c| c[0] == "fingerprint").collect();
    assert_eq!(
        asked,
        [
            &json!(["fingerprint", "/r/.git", FULL]),
            &json!(["fingerprint", "/r/.git", OTHER])
        ]
    );
    let expand: Vec<&Value> = calls.iter().filter(|c| c[0] == "expand").collect();
    assert_eq!(
        expand,
        [&json!(["expand", "/r/.git", ["0123456", FULL, "fedcba9"]])]
    );
}

#[test]
fn a_live_root_without_a_kept_probe_raises_key_error() {
    let f = fx("kill-key", json!({}));
    let (mut r, mut ladder) = (f.o.run, f.ladder);
    match r.live_root(&mut ladder, &f.machine, &cps("/never"), &[]) {
        Err(Error::Raised(e)) => assert_eq!(e.class, "KeyError"),
        _ => panic!("KeyError"),
    }
}
