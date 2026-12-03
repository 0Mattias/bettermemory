//! Hostile input for `CommitLegs`: 10,000 records over 1,000 roots with
//! each root's pass opened once and its history read once, in time linear
//! in the records; empty, long and odd texts; a count at the integer
//! bound; a stamp's head that is no text, asked of a store as U+FFFD. No
//! panic in debug or release.
//!
//! The passes and the anchoring are counters, so the time measured is the
//! legs' own. The records carry declared claims and no path, so nothing is
//! compared through the host's `Path` and every case runs everywhere.

mod timing;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use bettermemory_core::admission::DriftScope;
use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::commit_legs::{Admit, CommitLegs, Leg, LegAnchoring, Passes, NO_HISTORY};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::records::Origin;
use bettermemory_core::response_history::Read;
use bettermemory_core::unicode::cps;
use bettermemory_core::verdict::{Resolved, VerdictAnchoring, VerdictMemory};
use bettermemory_core::verify::status::ResolvedCommitDrift;
use bettermemory_core::verify_anchoring::anchor::ClaimAnchor;
use bettermemory_core::verify_candidates::scan::UserHome;

const CLAIM: &str = "symbol:src/a.py::f";

#[derive(Default)]
struct Counts {
    opens: HashMap<PyStr, usize>,
    lookups: usize,
    applies: usize,
    stores: usize,
}

struct Counted {
    counts: Counts,
    applies: bool,
    leg: Leg,
}

impl Passes for Counted {
    type Pass = PyStr;
    type Error = ();
    fn open(&mut self, _: &mut Scope, cwd: PyStr, _: &[u32], _: Admit) -> Read<PyStr, ()> {
        *self.counts.opens.entry(cwd.clone()).or_default() += 1;
        Ok(cwd)
    }
    fn cwd(pass: &PyStr) -> &[u32] {
        pass
    }
    fn lookup(
        &mut self,
        _: &mut PyStr,
        _: &mut Scope,
        _: &VerdictMemory,
        _: &DateTime,
        _: bool,
        _: &[PyStr],
    ) -> Read<(bool, Leg), ()> {
        self.counts.lookups += 1;
        Ok((true, self.leg.clone()))
    }
    fn timestamps(&mut self, _: &mut PyStr, _: &mut Scope) -> Read<bool, ()> {
        Ok(true)
    }
    fn history_applies(&mut self, _: &mut PyStr, _: &mut Scope) -> Read<bool, ()> {
        self.counts.applies += 1;
        Ok(self.applies)
    }
    fn store(&mut self, _: &mut PyStr, _: &mut Scope) -> Read<bool, ()> {
        self.counts.stores += 1;
        Ok(true)
    }
    fn home(&mut self) -> Option<PyStr> {
        None
    }
    fn user_home(&mut self, _: &[u32]) -> UserHome {
        UserHome::Unknown
    }
    fn path_host(&mut self) -> PathHost {
        PathHost {
            nt: false,
            cwd: Ok(cps("/w")),
        }
    }
}

/// Every record homed at the root its id names after `@`.
struct Homes;

impl VerdictAnchoring for Homes {
    type Anchor = ClaimAnchor;
    fn prime(&mut self, _: &[String]) {}
    fn for_record(&mut self, id: &str, _: Option<&[u32]>) -> Option<ClaimAnchor> {
        let root = id.split_once('@').map(|(_, r)| r.to_owned());
        Some(ClaimAnchor::new(root, "home_checkout"))
    }
}

impl LegAnchoring for Homes {
    fn commit_root(&mut self, a: &ClaimAnchor, c: Option<&str>) -> (Option<String>, String) {
        a.commit_root(c, &|_, _| false)
    }
}

struct Every;

impl DriftScope for Every {
    fn prime(&mut self, _: &[String]) {}
    fn drift_counts(&mut self, _: &str) -> bool {
        true
    }
}

fn record(id: String) -> VerdictMemory {
    VerdictMemory {
        id,
        claims: vec![cps(CLAIM)],
        origin_repo: Some(cps("u")),
        worktree_root: Some(cps("/w/h")),
        ..VerdictMemory::default()
    }
}

fn since() -> DateTime {
    DateTime::from_isoformat(&cps("2026-01-02T03:04:05+00:00")).unwrap()
}

fn records(n: usize, roots: usize) -> Vec<VerdictMemory> {
    (0..n)
        .map(|i| record(format!("m{i}@/w/r{}", i % roots)))
        .collect()
}

fn passes(applies: bool) -> Counted {
    Counted {
        counts: Counts::default(),
        applies,
        leg: Resolved::None,
    }
}

type Legs = CommitLegs<Counted, Homes, Every>;

fn legs(p: &mut Counted, scope: &mut Scope, caller: Option<Origin>) -> Legs {
    CommitLegs::new(
        p,
        scope,
        Flavour::Posix,
        caller,
        Some(Every),
        Some(Homes),
        false,
    )
    .unwrap()
}

/// Every record looked up and the legs stored: the counts.
fn read_all(rs: &[VerdictMemory], applies: bool) -> Counts {
    let mut p = passes(applies);
    let mut scope = Scope::default();
    let mut l = legs(&mut p, &mut scope, None);
    let at = since();
    for r in rs {
        let (answered, leg) = l.lookup(&mut p, &mut scope, r, Some(&at), true).unwrap();
        assert!(answered);
        if applies {
            assert_eq!(leg, Resolved::None);
        } else {
            assert!(matches!(leg, Resolved::Unchecked(u) if u.why == NO_HISTORY));
        }
    }
    l.store(&mut p, &mut scope).unwrap();
    p.counts
}

#[test]
fn ten_thousand_records_over_a_thousand_roots_open_each_pass_once() {
    for applies in [true, false] {
        let counts = read_all(&records(10_000, 1_000), applies);
        assert_eq!(counts.opens.len(), 1_000);
        assert!(counts.opens.values().all(|&n| n == 1));
        assert_eq!(counts.applies, 1_000);
        assert_eq!(counts.lookups, 10_000);
        assert_eq!(counts.stores, 1_000);
    }
}

#[test]
fn the_records_grow_linearly() {
    let (small, large) = (records(1_000, 100), records(10_000, 1_000));
    timing::grows_within(
        "records",
        timing::TENFOLD,
        &mut || timing::once(|| read_all(&small, false)),
        &mut || timing::once(|| read_all(&large, false)),
    );
}

#[test]
fn empty_and_long_texts() {
    let long = "x".repeat(100_000);
    let deep = "/".repeat(100_000);
    let at = since();
    let mut lone = cps("/w/");
    lone.push(0xDCFF);
    for cwd in [cps(""), cps(&deep), cps(&long), lone] {
        let empty_cwd = cwd.is_empty();
        let mut p = passes(true);
        let mut scope = Scope::default();
        let caller = Origin {
            cwd: Some(cwd),
            repo: Some(cps(&long)),
            ..Origin::default()
        };
        let mut l = legs(&mut p, &mut scope, Some(caller));
        let mut r = record(format!("@{long}"));
        r.origin_repo = Some(cps(&long));
        r.verified_head = Some(cps(&long));
        let got = l.lookup(&mut p, &mut scope, &r, Some(&at), true).unwrap();
        assert_eq!(got, (true, Resolved::None));
        assert_eq!(p.counts.opens.len(), if empty_cwd { 2 } else { 1 });
        // An empty id and repo: not counted at the caller, and no root.
        let mut empty = record(String::new());
        empty.origin_repo = Some(Vec::new());
        assert_eq!(l.read_root(&empty), Ok(None));
        l.store(&mut p, &mut scope).unwrap();
    }
    let mut p = passes(true);
    let mut scope = Scope::default();
    let caller = Origin {
        cwd: Some(cps(&deep)),
        repo: Some(cps("u")),
        ..Origin::default()
    };
    let mut l = legs(&mut p, &mut scope, Some(caller));
    let r = record(String::new());
    assert_eq!(l.read_root(&r).unwrap(), Some(cps("/")));
}

#[test]
fn a_count_at_the_integer_bound_passes_through() {
    let mut p = passes(true);
    p.leg = Resolved::Drift(ResolvedCommitDrift::new(i64::MAX));
    let mut scope = Scope::default();
    let mut l = legs(&mut p, &mut scope, None);
    let got = l.lookup(
        &mut p,
        &mut scope,
        &record("m@/w/r".into()),
        Some(&since()),
        true,
    );
    assert_eq!(
        got,
        Ok((true, Resolved::Drift(ResolvedCommitDrift::new(i64::MAX))))
    );
}

#[test]
fn a_head_that_is_no_text_is_asked_of_a_store_as_a_commit() {
    let mut p = passes(true);
    let mut scope = Scope::default();
    let mut l = legs(&mut p, &mut scope, None);
    let mut r = record("m@/w/r".into());
    r.verified_head = Some(vec![0xD800]);
    let asked = Rc::new(RefCell::new(Vec::new()));
    // `home_checkout` answers before the head is read, so a project
    // stand-in, its store holding every commit, is what reads it; each
    // commit `commit_root` is given is kept.
    struct Standin(Rc<RefCell<Vec<Option<String>>>>);
    impl VerdictAnchoring for Standin {
        type Anchor = ClaimAnchor;
        fn prime(&mut self, _: &[String]) {}
        fn for_record(&mut self, _: &str, _: Option<&[u32]>) -> Option<ClaimAnchor> {
            Some(ClaimAnchor::new(Some("/w/p".into()), "project_checkout"))
        }
    }
    impl LegAnchoring for Standin {
        fn commit_root(&mut self, a: &ClaimAnchor, c: Option<&str>) -> (Option<String>, String) {
            self.0.borrow_mut().push(c.map(str::to_owned));
            a.commit_root(c, &|_, _| true)
        }
    }
    let mut s: CommitLegs<Counted, Standin, Every> = CommitLegs::new(
        &mut p,
        &mut scope,
        Flavour::Posix,
        None,
        None,
        Some(Standin(asked.clone())),
        false,
    )
    .unwrap();
    assert_eq!(
        s.lookup(&mut p, &mut scope, &r, Some(&since()), true),
        Ok((true, Resolved::None))
    );
    assert_eq!(s.read_root(&r), Ok(Some(cps("/w/p"))));
    assert_eq!(*asked.borrow(), vec![Some("\u{FFFD}".to_owned()); 2]);
    // Under `home_checkout` the head is never read.
    assert_eq!(
        l.lookup(&mut p, &mut scope, &r, Some(&since()), true),
        Ok((true, Resolved::None))
    );
}

#[test]
fn a_hundred_thousand_ids_prime_once() {
    let ids: Vec<String> = (0..100_000).map(|i| format!("m{i}")).collect();
    let mut p = passes(true);
    let mut scope = Scope::default();
    let mut l = legs(&mut p, &mut scope, None);
    l.prime(&ids);
    assert!(l.active());
}
