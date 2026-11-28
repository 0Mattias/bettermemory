//! The migration run's leaves against the faults a plausible port makes:
//! weak commits not less the strong ones, a move from another root
//! counted, a decided root that is not LIVE counted to its own checkout,
//! LIVE compared without case, a zero count dropped, counts put in key
//! order rather than the order first met, an empty or absent key kept, a
//! holder map left unread, and a local key answered under the Windows
//! flavour. Each test names the wrong answer.

use std::collections::BTreeSet;

use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::membership_migrate::{
    commit_sets, held_anywhere, held_counts, move_targets, remote_keys, Decision, Holders, Record,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::OrderedMap;
use bettermemory_core::unicode::cps;

fn set(items: &[&str]) -> BTreeSet<PyStr> {
    items.iter().map(|s| cps(s)).collect()
}

fn rec(origin: Option<Vec<(PyValue, PyValue)>>) -> Record {
    Record::new(
        cps("M1"),
        cps("memory"),
        cps("memories"),
        origin,
        cps("t1"),
        cps("t2"),
    )
}

fn repo(v: PyValue) -> Record {
    rec(Some(vec![(PyValue::str("repo"), v)]))
}

fn moves(items: &[(&str, &str, i64)]) -> OrderedMap<(PyStr, PyStr), i64> {
    let mut m = OrderedMap::default();
    for (a, b, n) in items {
        m.insert((cps(a), cps(b)), *n);
    }
    m
}

fn decided(items: &[(&str, &str, Option<&str>)]) -> OrderedMap<PyStr, Decision> {
    let mut m = OrderedMap::default();
    for (b, state, kid) in items {
        m.insert(
            cps(b),
            Decision::new(cps(b), cps(state), cps("P1"), kid.map(cps), cps("rule")),
        );
    }
    m
}

fn live(items: &[(&str, &str)]) -> OrderedMap<PyStr, PyStr> {
    let mut m = OrderedMap::default();
    for (p, k) in items {
        m.insert(cps(p), cps(k));
    }
    m
}

fn items<V: Copy>(m: &OrderedMap<PyStr, V>) -> Vec<(PyStr, V)> {
    m.iter().map(|(k, &v)| (k.clone(), v)).collect()
}

#[test]
fn weak_commits_are_less_the_strong_ones() {
    // Wrong (each set's union alone): weak {a1, b1}.
    let mut one = rec(None);
    one.strong = set(&["a1"]);
    let mut two = rec(None);
    two.weak = set(&["a1", "b1"]);
    let (strong, weak) = commit_sets(&[two, one]);
    assert_eq!(strong, set(&["a1"]));
    assert_eq!(weak, set(&["b1"]));
}

#[test]
fn a_move_from_another_root_is_not_counted() {
    // Wrong (the source not compared): K1 counted 6.
    let got = move_targets(
        &cps("/r"),
        &moves(&[
            ("/other", "/live", 5),
            ("/r", "/live", 1),
            ("/r/", "/live", 7),
        ]),
        &decided(&[]),
        &live(&[("/live", "K1")]),
    );
    assert_eq!(items(&got), vec![(cps("K1"), 1)]);
}

#[test]
fn a_decided_root_that_is_not_live_falls_to_its_live_path() {
    // Wrong (any decided checkout counted): K2.
    let got = move_targets(
        &cps("/r"),
        &moves(&[("/r", "/d", 3)]),
        &decided(&[("/d", "gone", Some("K2"))]),
        &live(&[("/d", "K9")]),
    );
    assert_eq!(items(&got), vec![(cps("K9"), 3)]);
    // Not live and not a live path: nothing. Wrong: K2.
    let got = move_targets(
        &cps("/r"),
        &moves(&[("/r", "/d", 3)]),
        &decided(&[("/d", "replaced", Some("K2"))]),
        &live(&[]),
    );
    assert!(got.is_empty());
}

#[test]
fn live_is_compared_exactly() {
    // Wrong (case folded): K2.
    let got = move_targets(
        &cps("/r"),
        &moves(&[("/r", "/d", 3)]),
        &decided(&[("/d", "LIVE", Some("K2"))]),
        &live(&[]),
    );
    assert!(got.is_empty());
    // A decided LIVE root without a checkout falls to its live path.
    // Wrong (the decision kept with no checkout): nothing.
    let got = move_targets(
        &cps("/r"),
        &moves(&[("/r", "/d", 3)]),
        &decided(&[("/d", "live", None)]),
        &live(&[("/d", "K9")]),
    );
    assert_eq!(items(&got), vec![(cps("K9"), 3)]);
}

#[test]
fn counts_keep_the_order_first_met() {
    // Wrong (key order): K1 before K9.
    let got = move_targets(
        &cps("/r"),
        &moves(&[("/r", "/a", 1), ("/r", "/b", 2), ("/r", "/c", 4)]),
        &decided(&[("/a", "live", Some("K9"))]),
        &live(&[("/b", "K1"), ("/c", "K9")]),
    );
    assert_eq!(items(&got), vec![(cps("K9"), 5), (cps("K1"), 2)]);
    let mut strong = Holders::default();
    let mut per = OrderedMap::default();
    per.insert(cps("K9"), set(&["a"]));
    strong.insert(cps("P2"), per);
    let mut per = OrderedMap::default();
    per.insert(cps("K1"), set(&["a", "b"]));
    strong.insert(cps("P1"), per);
    let got = held_counts(&strong, &Holders::default());
    assert_eq!(items(&got), vec![(cps("K9"), 1), (cps("K1"), 2)]);
}

#[test]
fn a_zero_count_makes_an_entry() {
    // Wrong (zero skipped): no target, which `_Run` reads as no move.
    let got = move_targets(
        &cps("/r"),
        &moves(&[("/r", "/x", 0)]),
        &decided(&[]),
        &live(&[("/x", "K1")]),
    );
    assert_eq!(items(&got), vec![(cps("K1"), 0)]);
    let mut weak = Holders::default();
    let mut per = OrderedMap::default();
    per.insert(cps("K2"), BTreeSet::new());
    weak.insert(cps("P1"), per);
    assert_eq!(
        items(&held_counts(&Holders::default(), &weak)),
        vec![(cps("K2"), 0)]
    );
}

#[test]
fn both_holder_maps_are_read() {
    // Wrong (`by_strong` alone): {a}, K1 counted 1.
    let mut strong = Holders::default();
    let mut per = OrderedMap::default();
    per.insert(cps("K1"), set(&["a"]));
    strong.insert(cps("P1"), per);
    let mut weak = Holders::default();
    let mut per = OrderedMap::default();
    per.insert(cps("K1"), set(&["a", "b"]));
    weak.insert(cps("P1"), per);
    assert_eq!(held_anywhere(&strong, &weak), set(&["a", "b"]));
    assert_eq!(items(&held_counts(&strong, &weak)), vec![(cps("K1"), 3)]);
}

#[test]
fn no_key_is_kept_for_a_record_naming_no_repository() {
    // Wrong (an absent key kept as ""): {""}.
    let recs = [
        rec(None),
        rec(Some(Vec::new())),
        repo(PyValue::None),
        repo(PyValue::str("")),
        repo(PyValue::str(" \t\n")),
        repo(PyValue::int(5)),
        rec(Some(vec![(PyValue::str("branch"), PyValue::str("main"))])),
    ];
    for flavour in [Flavour::Posix, Flavour::Windows] {
        let got = remote_keys(&StdFs, flavour, b"/", &recs, &cps("/w")).unwrap();
        assert!(got.is_empty(), "{got:?}");
    }
}

#[test]
fn one_repository_one_key() {
    // Wrong (the text kept as written): three keys.
    let recs = [
        repo(PyValue::str("https://GitHub.com/Acme/App.git")),
        repo(PyValue::str("git@github.com:acme/app")),
        repo(PyValue::str("  ssh://git@github.com:22/acme/app/  ")),
    ];
    let got = remote_keys(&StdFs, Flavour::Posix, b"/", &recs, &cps("/w")).unwrap();
    assert_eq!(got, set(&["github.com/acme/app"]));
}

#[test]
fn the_windows_flavour_declines_a_local_key() {
    // Wrong (a local key answered by text alone): Ok.
    let recs = [
        repo(PyValue::str("https://h.example/o/r")),
        repo(PyValue::str("C:\\x")),
    ];
    let got = remote_keys(&StdFs, Flavour::Windows, b"C:\\", &recs, &cps("C:\\w"));
    assert_eq!(got, Err(Unresolved::NotPorted));
    // A hosted key alone answers.
    let got = remote_keys(&StdFs, Flavour::Windows, b"C:\\", &recs[..1], &cps("C:\\w"));
    assert_eq!(got, Ok(set(&["h.example/o/r"])));
}

#[cfg(unix)]
#[test]
fn a_relative_path_is_taken_from_the_root() {
    // Wrong (the path read from the working directory): local:/sub/x
    // under the cwd given.
    let root = format!("/bm-no-such-root-{}", std::process::id());
    let recs = [repo(PyValue::str("sub/x")), repo(PyValue::str("./sub//x/"))];
    let got = remote_keys(&StdFs, Flavour::Posix, b"/elsewhere", &recs, &cps(&root)).unwrap();
    let want = format!("local:{root}/sub/x");
    assert_eq!(got, set(&[want.as_str()]));
}
