//! Hostile input to the migration run's leaves: hundreds of thousands of
//! moves, records, commits and holders, a URL of a million code points,
//! and counts at the integer bounds. No panic in debug or release, and
//! time that grows in proportion to the input.

mod timing;

use std::collections::BTreeSet;

use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::membership_migrate::{
    commit_sets, held_anywhere, held_counts, move_targets, remote_keys, Decision, Holders, Record,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::OrderedMap;
use bettermemory_core::unicode::cps;

fn rec(repo: Option<PyStr>) -> Record {
    Record::new(
        cps("M1"),
        cps("memory"),
        cps("memories"),
        repo.map(|r| vec![(PyValue::str("repo"), PyValue::Str(r))]),
        cps("t1"),
        cps("t2"),
    )
}

type Moves = OrderedMap<(PyStr, PyStr), i64>;
type Decided = OrderedMap<PyStr, Decision>;
type LivePaths = OrderedMap<PyStr, PyStr>;

/// `n` moves out of `/r` (and as many out of another root) into `n`
/// roots, half decided LIVE, the rest live paths.
fn moving(n: usize) -> (Moves, Decided, LivePaths) {
    let (mut moves, mut decided, mut live) = (
        OrderedMap::default(),
        OrderedMap::default(),
        OrderedMap::default(),
    );
    for i in 0..n {
        let to = cps(&format!("/to/{i}"));
        moves.insert((cps("/r"), to.clone()), 1);
        moves.insert((cps("/q"), to.clone()), 1);
        let kid = cps(&format!("K{}", i % 97));
        if i % 2 == 0 {
            decided.insert(
                to.clone(),
                Decision::new(to.clone(), cps("live"), cps("P1"), Some(kid), cps("r")),
            );
        } else {
            live.insert(to, kid);
        }
    }
    (moves, decided, live)
}

#[test]
fn many_moves_in_linear_time() {
    let (sm, sd, sl) = moving(20_000);
    let (lm, ld, ll) = moving(200_000);
    let got = move_targets(&cps("/r"), &sm, &sd, &sl);
    assert_eq!(got.len(), 97);
    assert_eq!(got.iter().map(|(_, &n)| n).sum::<i128>(), 20_000);
    timing::grows_within(
        "move_targets: 40,000 and 400,000 moves",
        timing::TENFOLD,
        &mut || timing::once(|| assert_eq!(move_targets(&cps("/r"), &sm, &sd, &sl).len(), 97)),
        &mut || timing::once(|| assert_eq!(move_targets(&cps("/r"), &lm, &ld, &ll).len(), 97)),
    );
}

#[test]
fn counts_at_the_integer_bounds() {
    let mut moves: Moves = OrderedMap::default();
    moves.insert((cps("/r"), cps("/a")), i64::MAX);
    moves.insert((cps("/r"), cps("/b")), i64::MAX);
    moves.insert((cps("/r"), cps("/c")), i64::MIN);
    moves.insert((cps("/r"), cps("/d")), i64::MIN);
    let mut live: LivePaths = OrderedMap::default();
    for p in ["/a", "/b"] {
        live.insert(cps(p), cps("K1"));
    }
    for p in ["/c", "/d"] {
        live.insert(cps(p), cps("K2"));
    }
    let got = move_targets(&cps("/r"), &moves, &OrderedMap::default(), &live);
    let items: Vec<(PyStr, i128)> = got.iter().map(|(k, &n)| (k.clone(), n)).collect();
    assert_eq!(
        items,
        vec![
            (cps("K1"), 2 * i128::from(i64::MAX)),
            (cps("K2"), 2 * i128::from(i64::MIN)),
        ]
    );
}

fn records(n: usize) -> Vec<Record> {
    (0..n)
        .map(|i| {
            let mut r = rec(None);
            for j in 0..10 {
                r.strong.insert(cps(&format!("{:x}", i * 10 + j)));
                r.weak.insert(cps(&format!("{:x}", i * 10 + j + 5)));
            }
            r
        })
        .collect()
}

#[test]
fn many_commits_in_near_linear_time() {
    let (small, large) = (records(2_000), records(20_000));
    let (strong, weak) = commit_sets(&small);
    assert_eq!(strong.len(), 20_000);
    assert_eq!(weak.len(), 5);
    timing::grows_within(
        "commit_sets: 40,000 and 400,000 commits",
        timing::TENFOLD,
        &mut || timing::once(|| assert_eq!(commit_sets(&small).1.len(), 5)),
        &mut || timing::once(|| assert_eq!(commit_sets(&large).1.len(), 5)),
    );
}

fn holders(n: usize, prefix: &str) -> Holders {
    let mut out = Holders::default();
    for p in 0..n / 100 {
        let mut per = OrderedMap::default();
        for k in 0..100 {
            let got: BTreeSet<PyStr> = (0..3)
                .map(|c| cps(&format!("{prefix}{}", (p * 100 + k) * 3 + c)))
                .collect();
            per.insert(cps(&format!("K{k}")), got);
        }
        out.insert(cps(&format!("P{p}")), per);
    }
    out
}

#[test]
fn wide_holder_maps_in_near_linear_time() {
    let (ss, sw) = (holders(10_000, "s"), holders(10_000, "w"));
    let (ls, lw) = (holders(100_000, "s"), holders(100_000, "w"));
    let counts = held_counts(&ss, &sw);
    assert_eq!(counts.len(), 100);
    assert!(counts.iter().all(|(_, &n)| n == 600));
    assert_eq!(held_anywhere(&ss, &sw).len(), 60_000);
    timing::grows_within(
        "held_counts and held_anywhere: 10,000 and 100,000 holders",
        timing::TENFOLD,
        &mut || {
            timing::once(|| {
                assert_eq!(held_counts(&ss, &sw).len(), 100);
                assert_eq!(held_anywhere(&ss, &sw).len(), 60_000);
            })
        },
        &mut || {
            timing::once(|| {
                assert_eq!(held_counts(&ls, &lw).len(), 100);
                assert_eq!(held_anywhere(&ls, &lw).len(), 600_000);
            })
        },
    );
}

#[test]
fn many_and_long_remote_urls() {
    let hosted = |n: usize| -> Vec<Record> {
        (0..n)
            .map(|i| {
                rec(Some(cps(&format!(
                    "git@host{}.example:o/r{}.git",
                    i % 50,
                    i
                ))))
            })
            .collect()
    };
    let (small, large) = (hosted(5_000), hosted(50_000));
    let root = cps("/w");
    let keys = |recs: &[Record]| remote_keys(&StdFs, Flavour::Posix, b"/", recs, &root).unwrap();
    assert_eq!(keys(&small).len(), 5_000);
    timing::grows_within(
        "remote_keys: 5,000 and 50,000 hosted records",
        timing::TENFOLD,
        &mut || timing::once(|| assert_eq!(keys(&small).len(), 5_000)),
        &mut || timing::once(|| assert_eq!(keys(&large).len(), 50_000)),
    );
    let mut long = cps("https://h.example/");
    long.extend(std::iter::repeat_n(u32::from(b'a'), 1_000_000));
    let mut odd = cps("ssh://");
    odd.extend([0xD800, 0x00, 0x10FFFF, 0x212A]);
    odd.extend(cps("@h/x"));
    let spaces: PyStr = std::iter::repeat_n(u32::from(b' '), 1_000_000).collect();
    let recs = [rec(Some(long)), rec(Some(odd)), rec(Some(spaces))];
    for flavour in [Flavour::Posix, Flavour::Windows] {
        let got = remote_keys(&StdFs, flavour, b"/", &recs, &root).unwrap();
        assert_eq!(got.len(), 2);
    }
}
