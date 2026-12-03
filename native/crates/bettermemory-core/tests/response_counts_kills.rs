//! Cases a plausible wrong `response_counts` fails: inactive legs primed
//! or stored, an unstamped hit or a hit whose record the search did not
//! load looked up, a leg that does not apply writing a field, the trust
//! rule's or a remote stamp's recommendation replaced, an unchecked leg
//! reading `spot_check_required` over `fresh`, `claim_drift` written for
//! no claims checked, the verdict recomputed from the dict's `path_drift`
//! block, the reads in output order where a resume point rotates them,
//! the rows reordered, the store called per hit or not at all, a key
//! appended in another order, an error of the legs swallowed, a hit
//! looked up from another hit's stamp, and `SearchLegs` over
//! `commit_legs::CommitLegs` dropping `prime`, `read_root`, the read
//! budget's owner or `resolve` on a hit's lookup.

mod response_counts_double;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::commit_legs::{CommitLegUnchecked, Leg, NO_HOME, UNCONFIRMED};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::origin_history::HistoryUnread;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::records::summaries::MemoryHit;
use bettermemory_core::records::Confidence;
use bettermemory_core::response_counts::{
    apply_commit_drift_unchecked, apply_commit_drift_unread, attach_commit_drift_counts,
    stamp_hit_drift, CountError,
};
use bettermemory_core::response_reason::Raised;
use bettermemory_core::response_trust::{get, Row};
use bettermemory_core::unicode;
use bettermemory_core::verdict::{Resolved, VerdictMemory};
use bettermemory_core::verify::status::ResolvedCommitDrift;
use bettermemory_core::verify_basis::unread_recommendation;
use response_counts_double::{open, record, Log, Script};
use serde_json::{json, Value};

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn stamp() -> DateTime {
    DateTime::from_isoformat(&unicode::cps("2026-03-04T05:06:07+00:00")).unwrap()
}

fn hit(id: &str, stamped: bool) -> MemoryHit {
    let mut h = MemoryHit::new(
        unicode::cps(id),
        vec![],
        Confidence::High,
        unicode::cps("s"),
        1.0,
        stamp(),
        stamp(),
    );
    h.last_verified_at = stamped.then(stamp);
    h
}

fn row(status: &str) -> Row {
    vec![
        (s("id"), s("r")),
        (s("staleness_verdict"), s("fresh")),
        (
            s("verification"),
            PyValue::Dict(vec![
                (s("status"), s(status)),
                (s("recommendation"), s("Old.")),
            ]),
        ),
    ]
}

fn keys(r: &Row) -> Vec<String> {
    r.iter()
        .map(|(k, _)| match k {
            PyValue::Str(t) => unicode::to_string(t).unwrap(),
            _ => panic!("a str key"),
        })
        .collect()
}

fn recommendation(r: &Row) -> PyValue {
    get(
        get(r, "verification")
            .map(|v| match v {
                PyValue::Dict(d) => d.as_slice(),
                _ => &[],
            })
            .unwrap(),
        "recommendation",
    )
    .cloned()
    .unwrap()
}

fn drift(count: i64, checked: i64) -> Leg {
    Resolved::Drift(ResolvedCommitDrift {
        count,
        claims_checked: checked,
        claims_drifted: vec![unicode::cps("c1")],
        basis: "reachability".to_owned(),
    })
}

struct Run {
    log: Vec<Value>,
    rows: Vec<Row>,
    result: Result<(), CountError<String>>,
}

fn run(hits: &[MemoryHit], mems: &[VerdictMemory], setup: impl FnOnce(&mut Script)) -> Run {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut script = Script::new(&log);
    setup(&mut script);
    let mut rows: Vec<Row> = hits
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let mut r = row("fresh");
            r[0].1 = s(&format!("r{i}"));
            r
        })
        .collect();
    let result = attach_commit_drift_counts(&mut rows, hits, mems, || open(script));
    let log = log.borrow().clone();
    Run { log, rows, result }
}

fn lookups(log: &[Value]) -> Vec<String> {
    log.iter()
        .filter(|e| e[0] == "lookup")
        .map(|e| e[1].as_str().unwrap().to_owned())
        .collect()
}

fn four() -> (Vec<MemoryHit>, Vec<VerdictMemory>) {
    let hits = (1..=4).map(|i| hit(&format!("m{i}"), true)).collect();
    let mems = (1..=4)
        .map(|i| record(&format!("m{i}"), &format!("t{i}")))
        .collect();
    (hits, mems)
}

#[test]
fn inactive_legs_are_neither_primed_nor_stored() {
    let (hits, mems) = four();
    let got = run(&hits, &mems, |sc| sc.active = false);
    assert_eq!(got.log, vec![json!(["new"])]);
    assert!(got.result.is_ok());
}

#[test]
fn every_hit_is_primed_and_the_legs_stored_once() {
    let mut hits = four().0;
    hits[1].last_verified_at = None;
    let got = run(&hits, &four().1, |_| {});
    assert_eq!(got.log[1], json!(["prime", ["m1", "m2", "m3", "m4"]]));
    assert_eq!(got.log.iter().filter(|e| e[0] == "store").count(), 1);
    assert_eq!(got.log.last().unwrap(), &json!(["store"]));
}

#[test]
fn an_unstamped_hit_and_an_unloaded_record_are_not_looked_up() {
    let (mut hits, mut mems) = four();
    hits[0].last_verified_at = None;
    mems.retain(|m| m.id != "m3");
    let got = run(&hits, &mems, |_| {});
    assert_eq!(lookups(&got.log), ["t2", "t4"]);
}

#[test]
fn the_last_record_of_a_repeated_id_is_read() {
    let hits = vec![hit("m1", true)];
    let mems = vec![record("m1", "first"), record("m1", "last")];
    let got = run(&hits, &mems, |_| {});
    assert_eq!(lookups(&got.log), ["last"]);
}

#[test]
fn a_leg_that_does_not_apply_writes_nothing() {
    let (hits, mems) = four();
    let got = run(&hits, &mems, |_| {});
    for (i, r) in got.rows.iter().enumerate() {
        assert_eq!(
            keys(r),
            ["id", "staleness_verdict", "verification"],
            "row {i}"
        );
        assert_eq!(recommendation(r), s("Old."));
    }
}

#[test]
fn no_root_is_read_without_a_resume_point() {
    let (hits, mems) = four();
    let got = run(&hits, &mems, |_| {});
    assert!(got.log.iter().all(|e| e[0] != "read_root"));
}

#[test]
fn a_resume_point_rotates_the_reads_and_keeps_the_rows() {
    let (hits, mems) = four();
    let got = run(&hits, &mems, |sc| {
        for (t, r) in [("t1", "/a"), ("t2", "/b"), ("t3", "/a"), ("t4", "/c")] {
            sc.roots.insert(t.into(), r.into());
        }
        for t in ["t1", "t2", "t3", "t4"] {
            sc.legs.insert(t.into(), drift(1, 0));
        }
        sc.resume("/b", true);
    });
    assert_eq!(lookups(&got.log), ["t3", "t4", "t1", "t2"]);
    let ids: Vec<PyValue> = got
        .rows
        .iter()
        .map(|r| get(r, "id").unwrap().clone())
        .collect();
    assert_eq!(ids, [s("r0"), s("r1"), s("r2"), s("r3")]);
    let roots = got.log.iter().filter(|e| e[0] == "read_root").count();
    assert_eq!(roots, 4);
    let first_lookup = got.log.iter().position(|e| e[0] == "lookup").unwrap();
    assert!(
        got.log[..first_lookup]
            .iter()
            .filter(|e| e[0] == "read_root")
            .count()
            == 4
    );
}

#[test]
fn a_read_root_error_stops_before_any_lookup_and_the_store() {
    let (hits, mems) = four();
    let got = run(&hits, &mems, |sc| {
        sc.resume("/b", false);
        sc.fail = Some("read_root:t2".into());
    });
    assert_eq!(got.result, Err(CountError::Legs("read_root:t2".into())));
    assert_eq!(got.log.len(), 4, "{:?}", got.log);
    assert!(lookups(&got.log).is_empty());
}

#[test]
fn a_lookup_or_store_error_is_returned() {
    let (hits, mems) = four();
    let got = run(&hits, &mems, |sc| sc.fail = Some("lookup:t2".into()));
    assert_eq!(got.result, Err(CountError::Legs("lookup:t2".into())));
    assert!(got.log.iter().all(|e| e[0] != "store"));
    let got = run(&hits, &mems, |sc| sc.fail = Some("store".into()));
    assert_eq!(got.result, Err(CountError::Legs("store".into())));
    let got = run(&hits, &mems, |sc| sc.fail = Some("new".into()));
    assert_eq!(got.result, Err(CountError::Legs("new".into())));
    assert_eq!(got.log, vec![json!(["new"])]);
}

#[test]
fn unread_keeps_a_remote_stamps_and_the_trust_rules_recommendation() {
    let mut remote = row("remote");
    apply_commit_drift_unread(&mut remote, HistoryUnread::Timeout);
    assert_eq!(recommendation(&remote), s("Old."));
    let mut trust = row("fresh");
    trust.push((s("trust_unavailable"), PyValue::Bool(true)));
    apply_commit_drift_unread(&mut trust, HistoryUnread::Timeout);
    assert_eq!(recommendation(&trust), s("Old."));
    let mut own = row("fresh");
    apply_commit_drift_unread(&mut own, HistoryUnread::Timeout);
    assert_eq!(
        recommendation(&own),
        s(unread_recommendation(HistoryUnread::Timeout))
    );
    assert_eq!(
        get(&own, "staleness_verdict"),
        Some(&s("spot_check_required"))
    );
    assert_eq!(
        keys(&own),
        [
            "id",
            "staleness_verdict",
            "verification",
            "commit_drift_unread"
        ]
    );
}

#[test]
fn unchecked_over_fresh_reads_recommended_and_keeps_required() {
    let mut r = row("fresh");
    apply_commit_drift_unchecked(&mut r, &CommitLegUnchecked::new(NO_HOME)).unwrap();
    assert_eq!(
        get(&r, "staleness_verdict"),
        Some(&s("spot_check_recommended"))
    );
    assert_eq!(
        keys(&r),
        [
            "id",
            "staleness_verdict",
            "verification",
            "commit_drift_unchecked"
        ]
    );
    let mut r = row("fresh");
    r[1].1 = s("spot_check_required");
    apply_commit_drift_unchecked(&mut r, &CommitLegUnchecked::new(UNCONFIRMED)).unwrap();
    assert_eq!(
        get(&r, "staleness_verdict"),
        Some(&s("spot_check_required"))
    );
    let mut remote = row("remote");
    apply_commit_drift_unchecked(&mut remote, &CommitLegUnchecked::new(NO_HOME)).unwrap();
    assert_eq!(recommendation(&remote), s("Old."));
}

#[test]
fn unchecked_without_a_verdict_raises_after_the_flag() {
    let mut r: Row = vec![(s("id"), s("r"))];
    let got = apply_commit_drift_unchecked(&mut r, &CommitLegUnchecked::new(NO_HOME));
    assert_eq!(got, Err(Raised::KeyError));
    assert_eq!(keys(&r), ["id", "commit_drift_unchecked"]);
}

#[test]
fn claim_drift_only_where_claims_were_checked_and_keys_in_order() {
    let h = hit("m1", true);
    let mut r = row("fresh");
    stamp_hit_drift(&mut r, &h, &drift(0, 0)).unwrap();
    assert_eq!(
        keys(&r),
        [
            "id",
            "staleness_verdict",
            "verification",
            "commit_drift_count",
            "commit_drift_basis"
        ]
    );
    let mut r = row("fresh");
    stamp_hit_drift(&mut r, &h, &drift(0, -1)).unwrap();
    assert_eq!(
        keys(&r),
        [
            "id",
            "staleness_verdict",
            "verification",
            "claim_drift",
            "commit_drift_count",
            "commit_drift_basis"
        ]
    );
}

#[test]
fn the_verdict_is_recomputed_from_the_hits_claim_anchored_subset() {
    // The dict reports a miss; the hit's claim-anchored subset is empty.
    let h = hit("m1", true);
    let mut r = row("never");
    r[1].1 = s("spot_check_required");
    r.push((
        s("path_drift"),
        PyValue::Dict(vec![(s("missing"), PyValue::int(3))]),
    ));
    stamp_hit_drift(&mut r, &h, &drift(0, 0)).unwrap();
    assert_eq!(get(&r, "staleness_verdict"), Some(&s("fresh")));
    // And the reverse: the hit's subset holds a miss.
    let mut h = hit("m1", true);
    h.path_drift_claim_anchored_missing_paths = vec![unicode::cps("a.py")];
    let mut r = row("never");
    stamp_hit_drift(&mut r, &h, &drift(0, 0)).unwrap();
    assert_eq!(
        get(&r, "staleness_verdict"),
        Some(&s("spot_check_required"))
    );
    // A moved count escalates; a cited miss alone recommends.
    let mut r = row("fresh");
    stamp_hit_drift(&mut r, &hit("m1", true), &drift(2, 0)).unwrap();
    assert_eq!(
        get(&r, "staleness_verdict"),
        Some(&s("spot_check_recommended"))
    );
    let mut h = hit("m1", true);
    h.path_drift_missing_paths = vec![unicode::cps("a.py")];
    let mut r = row("never");
    stamp_hit_drift(&mut r, &h, &drift(0, 0)).unwrap();
    assert_eq!(
        get(&r, "staleness_verdict"),
        Some(&s("spot_check_recommended"))
    );
}

#[test]
fn an_unhashable_status_raises_only_where_the_ladder_asks() {
    let h = hit("m1", true);
    let mut r = row("fresh");
    r[2].1 = PyValue::Dict(vec![(s("status"), PyValue::List(vec![s("never")]))]);
    assert_eq!(stamp_hit_drift(&mut r.clone(), &h, &drift(0, 0)), Ok(()));
    assert_eq!(
        stamp_hit_drift(&mut r, &h, &drift(1, 0)),
        Err(Raised::TypeError)
    );
}

#[test]
fn a_row_error_stops_the_pass_before_the_store() {
    let (hits, mems) = four();
    let got = run(&hits, &mems, |sc| {
        sc.legs.insert(
            "t2".into(),
            Resolved::Unchecked(CommitLegUnchecked::new("other")),
        );
    });
    assert_eq!(got.result, Err(CountError::Row(Raised::KeyError)));
    assert!(got.log.iter().all(|e| e[0] != "store"));
}

fn at(text: &str) -> DateTime {
    DateTime::from_isoformat(&unicode::cps(text)).unwrap()
}

#[test]
fn each_hit_is_looked_up_from_its_own_stamp() {
    let (mut hits, mems) = four();
    hits[0].last_verified_at = Some(at("2025-01-02T03:04:05+00:00"));
    hits[2].last_verified_at = Some(at("2026-07-08T09:10:11+01:00"));
    let stamps = |log: &[Value]| -> Vec<(String, String)> {
        log.iter()
            .filter(|e| e[0] == "lookup")
            .map(|e| {
                let t = e[1].as_str().unwrap().to_owned();
                (t, e[2].as_str().unwrap().to_owned())
            })
            .collect()
    };
    let want = |order: [&str; 4]| -> Vec<(String, String)> {
        order
            .iter()
            .map(|t| {
                let v = match *t {
                    "t1" => "2025-01-02T03:04:05+00:00",
                    "t3" => "2026-07-08T09:10:11+01:00",
                    _ => "2026-03-04T05:06:07+00:00",
                };
                ((*t).to_owned(), v.to_owned())
            })
            .collect()
    };
    let got = run(&hits, &mems, |_| {});
    assert_eq!(stamps(&got.log), want(["t1", "t2", "t3", "t4"]));
    let got = run(&hits, &mems, |s| {
        s.roots.insert("t2".to_owned(), "/r/b".to_owned());
        s.resume("/r/b", false);
    });
    assert_eq!(stamps(&got.log), want(["t2", "t3", "t4", "t1"]));
}

mod search_legs {
    //! `SearchLegs` over `commit_legs::CommitLegs` with stub passes: opened
    //! where the reference opens a caller's pass, inactive without one,
    //! stored once, and a store error returned.

    use std::cell::RefCell;
    use std::rc::Rc;

    use bettermemory_core::admission::DriftScope;
    use bettermemory_core::commit_anchors::PathHost;
    use bettermemory_core::commit_legs::{Admit, AtHome, Leg, LegError, Passes};
    use bettermemory_core::datetime::DateTime;
    use bettermemory_core::fsdata::Flavour;
    use bettermemory_core::git_read_budget::ReadBudget;
    use bettermemory_core::git_read_budget::{Raise, Scope};
    use bettermemory_core::pyvalue::PyStr;
    use bettermemory_core::pyvalue::PyValue;
    use bettermemory_core::records::Origin;
    use bettermemory_core::response_counts::{attach_commit_drift_counts, CountError, SearchLegs};
    use bettermemory_core::response_history::Read;
    use bettermemory_core::response_trust::{get, Row};
    use bettermemory_core::unicode::cps;
    use bettermemory_core::verdict::{Resolved, VerdictMemory};
    use bettermemory_core::verify::status::ResolvedCommitDrift;
    use bettermemory_core::verify_anchoring::anchor::Anchoring;
    use bettermemory_core::verify_candidates::scan::UserHome;

    #[derive(Default)]
    struct Stub {
        opened: usize,
        stored: usize,
        fail_store: bool,
        /// Each pass lookup: the record's id, `resolve` and the stamp.
        looked: Vec<(String, bool, String)>,
        /// The count a pass lookup answers, where it answers one.
        count: Option<i64>,
    }

    /// An admission that logs `prime` and `drift_counts` and counts every
    /// record but those denied.
    #[derive(Clone)]
    struct Logged {
        log: Rc<RefCell<Vec<String>>>,
        deny: Vec<&'static str>,
    }

    impl DriftScope for Logged {
        fn prime(&mut self, ids: &[String]) {
            self.log
                .borrow_mut()
                .push(format!("prime {}", ids.join(",")));
        }
        fn drift_counts(&mut self, id: &str) -> bool {
            self.log.borrow_mut().push(format!("counts {id}"));
            !self.deny.contains(&id)
        }
    }

    impl Passes for Stub {
        type Pass = PyStr;
        type Error = &'static str;
        fn open(
            &mut self,
            _: &mut Scope,
            cwd: PyStr,
            _: &[u32],
            _: Admit,
        ) -> Read<PyStr, Self::Error> {
            self.opened += 1;
            Ok(cwd)
        }
        fn cwd(pass: &PyStr) -> &[u32] {
            pass
        }
        fn lookup(
            &mut self,
            _: &mut PyStr,
            _: &mut Scope,
            memory: &VerdictMemory,
            since: &DateTime,
            resolve: bool,
            _: &[PyStr],
        ) -> Read<(bool, Leg), Self::Error> {
            let stamp = since.isoformat();
            self.looked.push((memory.id.clone(), resolve, stamp));
            Ok(match self.count {
                Some(n) => (true, Resolved::Drift(ResolvedCommitDrift::new(n))),
                None => (true, Resolved::None),
            })
        }
        fn timestamps(&mut self, _: &mut PyStr, _: &mut Scope) -> Read<bool, Self::Error> {
            Ok(true)
        }
        fn history_applies(&mut self, _: &mut PyStr, _: &mut Scope) -> Read<bool, Self::Error> {
            Ok(true)
        }
        fn store(&mut self, _: &mut PyStr, _: &mut Scope) -> Read<bool, Self::Error> {
            self.stored += 1;
            if self.fail_store {
                return Err(Raise::Other("store"));
            }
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
                cwd: Ok(cps("/")),
            }
        }
    }

    fn caller() -> Origin {
        Origin {
            cwd: Some(cps("/c")),
            repo: Some(cps("/c")),
            branch: None,
            worktree_root: None,
            source: None,
        }
    }

    fn attach(
        passes: &mut Stub,
        origin: Option<Origin>,
        admission: Option<AtHome>,
    ) -> Result<(), CountError<LegError<&'static str>>> {
        let mut scope = Scope::default();
        let mut rows = vec![];
        attach_commit_drift_counts(&mut rows, &[], &[], || {
            SearchLegs::open(
                passes,
                &mut scope,
                Flavour::Posix,
                origin,
                admission,
                None::<Anchoring>,
            )
        })
    }

    #[test]
    fn without_an_admission_nothing_is_opened_or_stored() {
        let mut passes = Stub::default();
        assert_eq!(attach(&mut passes, Some(caller()), None), Ok(()));
        assert_eq!((passes.opened, passes.stored), (0, 0));
    }

    #[test]
    fn a_callers_pass_is_opened_and_stored_once() {
        let mut passes = Stub::default();
        assert_eq!(attach(&mut passes, Some(caller()), Some(AtHome)), Ok(()));
        assert_eq!((passes.opened, passes.stored), (1, 1));
    }

    /// A record the caller's pass counts: a declared claim, and a repo.
    fn claimed(id: &str) -> VerdictMemory {
        VerdictMemory {
            id: id.to_owned(),
            claims: vec![cps("symbol:src/a.py::f")],
            origin_repo: Some(cps("u")),
            ..VerdictMemory::default()
        }
    }

    #[test]
    fn a_hit_is_primed_rotated_and_looked_up_resolved_at_the_callers_pass() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let admission = Logged {
            log: Rc::clone(&log),
            deny: vec!["m1", "m3"],
        };
        let mut passes = Stub {
            count: Some(2),
            ..Stub::default()
        };
        // The resume point is the caller's cwd, the root `read_root`
        // answers for m2 alone: the reads start at m2.
        let mut scope = Scope {
            owner: Some(Rc::new(RefCell::new(ReadBudget {
                resume: Some((cps("/c"), false)),
                ..ReadBudget::default()
            }))),
            ..Scope::default()
        };
        let mut hits: Vec<_> = ["m1", "m2", "m3"]
            .iter()
            .map(|id| super::hit(id, true))
            .collect();
        hits[1].last_verified_at = Some(super::at("2025-01-02T03:04:05+00:00"));
        let mems: Vec<_> = ["m1", "m2", "m3"].iter().map(|id| claimed(id)).collect();
        let mut rows: Vec<_> = (0..3).map(|_| super::row("fresh")).collect();
        let got = attach_commit_drift_counts(&mut rows, &hits, &mems, || {
            SearchLegs::open(
                &mut passes,
                &mut scope,
                Flavour::Posix,
                Some(caller()),
                Some(admission),
                None::<Anchoring>,
            )
        });
        assert_eq!(got, Ok(()));
        assert_eq!(
            *log.borrow(),
            [
                "prime m1,m2,m3",
                // read_root, in the rows' order, as for_resume asks it.
                "counts m1",
                "counts m2",
                "counts m3",
                // The lookups, rotated to start at m2.
                "counts m2",
                "counts m3",
                "counts m1",
            ]
        );
        assert_eq!(
            passes.looked,
            [(
                "m2".to_owned(),
                true,
                "2025-01-02T03:04:05+00:00".to_owned()
            )]
        );
        assert_eq!((passes.opened, passes.stored), (1, 1));
        let count = |r: &Row| get(r, "commit_drift_count").cloned();
        assert_eq!(count(&rows[1]), Some(PyValue::int(2)));
        assert_eq!((count(&rows[0]), count(&rows[2])), (None, None));
    }

    #[test]
    fn a_store_error_is_returned() {
        let mut passes = Stub {
            fail_store: true,
            ..Stub::default()
        };
        let got = attach(&mut passes, Some(caller()), Some(AtHome));
        assert_eq!(got, Err(CountError::Legs(LegError::Pass("store"))));
    }
}
