//! Hostile input to `membership_migrate::probe` over a native writing
//! store opened as `membership_migrate_probe.jsonl`'s cases open theirs:
//! 10,000 roots probed once each in time that grows linearly, 2,000
//! spellings of one root read once, a path of a million code points and
//! paths holding lone surrogates probed without a panic and kept in their
//! own slots, and a live root with 100,000 recorded commits expanded in
//! one call in linear time. POSIX only, as the fixture's stores are. The
//! board keys of a lone surrogate and its spelling, both read at once, are
//! tested in `membership_migrate_probe_reads.rs`.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
#[path = "common/migrate_probe.rs"]
mod migrate_probe;
#[path = "common/migrate_run.rs"]
mod migrate_run;
mod timing;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::membership_migrate::Record;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::session::OrderedMap;
use bettermemory_core::unicode::cps;
use common::jsonl;
use migrate_probe::{board, open_run, t, Ladder, Machine, Opened};
use serde_json::{json, Value};

fn fixture(name: &str, case: Value) -> (Opened, Machine, Ladder) {
    let header = jsonl("membership_migrate_probe.jsonl").remove(0);
    let o = open_run(&header, name, &case);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let machine = Machine::of(&case, Rc::clone(&calls));
    let ladder = Ladder {
        spec: case["ladder"].clone(),
        calls,
    };
    (o, machine, ladder)
}

#[test]
fn ten_thousand_roots_are_probed_once_each_in_linear_time() {
    let (o, machine, _) = fixture("robust-roots", json!({}));
    let mut r = o.run;
    let b = board();
    let timed = RefCell::new(|n: usize| {
        r.probed = OrderedMap::default();
        machine.handed.borrow_mut().clear();
        let jobs: Vec<(PyStr, bool)> = (0..n)
            .flat_map(|i| {
                [
                    (cps(&format!("/r{i}")), true),
                    (cps(&format!("/r{i}/")), true),
                ]
            })
            .collect();
        let took = timing::wall(|| r.probe_all(&b, &machine, &jobs).expect("probe_all"));
        assert_eq!(r.probed.len(), n);
        assert_eq!(machine.handed.borrow().len(), n, "each root read once");
        assert_eq!(machine.drain().len(), 2 * n, "a stat and a capture each");
        took
    });
    timing::grows_within(
        "probe_all: 1,000 and 10,000 roots",
        timing::TENFOLD,
        &mut || (timed.borrow_mut())(1_000),
        &mut || (timed.borrow_mut())(10_000),
    );
}

#[test]
fn two_thousand_spellings_of_one_root_are_read_once() {
    let (o, machine, _) = fixture("robust-spellings", json!({}));
    let mut r = o.run;
    let b = board();
    let jobs: Vec<(PyStr, bool)> = (0..2_000)
        .map(|i| (cps(&format!("/r{}", "/".repeat(i))), true))
        .collect();
    r.probe_all(&b, &machine, &jobs).expect("probe_all");
    assert_eq!(r.probed.len(), 1);
    assert_eq!(*machine.handed.borrow(), [("/r".to_owned(), true)]);
}

#[test]
fn long_paths_and_lone_surrogates_are_probed_apart() {
    let (o, machine, _) = fixture("robust-paths", json!({}));
    let mut r = o.run;
    let b = board();
    let mut long = cps("/");
    long.extend(std::iter::repeat_n(u32::from('a'), 1_000_000));
    let p = r.probe(&b, &machine, &long, true).expect("long");
    assert_eq!(t(&p.state), "replaced");
    let lone = |c: u32| vec![u32::from('/'), c];
    for c in [0xD800, 0xDFFF, 0xDC80] {
        r.probe(&b, &machine, &lone(c), true).expect("surrogate");
    }
    r.probe(&b, &machine, &cps("/\\x{d800}"), true)
        .expect("its spelling");
    assert_eq!(r.probed.len(), 5, "no two keys share a slot");
}

#[test]
fn a_hundred_thousand_recorded_commits_are_expanded_once_in_linear_time() {
    let case = json!({
        "capture": {"/r": {"s": "repo", "kind": "primary", "root": "/r", "common": "/r/.git"}},
        "ladder": {"resolve": {"/r": ["P1", "K1", "found", false]}},
    });
    let (o, machine, mut ladder) = fixture("robust-commits", case);
    let mut r = o.run;
    let b = board();
    let timed = RefCell::new(|n: usize| {
        let mut rec = Record::new(
            cps("R"),
            cps("memory"),
            cps("memories"),
            None,
            Vec::new(),
            Vec::new(),
        );
        rec.strong = (0..n).map(|i| cps(&format!("{i:040x}"))).collect();
        rec.weak = (0..n).map(|i| cps(&format!("{:040x}", i * 2))).collect();
        r.probe(&b, &machine, &cps("/r"), true).expect("probe");
        machine.calls.borrow_mut().clear();
        let took = timing::once(|| {
            r.live_root(&mut ladder, &machine, &cps("/r"), &[rec])
                .expect("live_root")
        });
        assert_eq!(
            r.decided.get(&cps("/r")).expect("decided").recorded,
            i64::try_from(n + n / 2).expect("small")
        );
        let calls = machine.calls.borrow();
        let expands: Vec<&Value> = calls.iter().filter(|c| c[0] == "expand").collect();
        assert_eq!(expands.len(), 1);
        assert_eq!(expands[0][2].as_array().map(Vec::len), Some(n + n / 2));
        took
    });
    timing::grows_within(
        "live_root: 10,000 and 100,000 commits",
        timing::TENFOLD,
        &mut || (timed.borrow_mut())(10_000),
        &mut || (timed.borrow_mut())(100_000),
    );
}
