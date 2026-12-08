//! Cases a plausible wrong error channel fails: a witness row written
//! after the history raised, a liveness plan that surfaces the raise its
//! reference swallows, a walk that asks again after a raise, the most
//! specific rule losing a raise of `reachable_among`, and the read this
//! build does not port reaching a caller as an invented Python class.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
#[path = "common/membership_rung.rs"]
mod rung;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use bettermemory_core::capture::location::Location;
use bettermemory_core::fsdata::{Flavour, MemFs};
use bettermemory_core::gitobjects::files::reader::Fault;
use bettermemory_core::gitobjects::files::{ObjectReader, Stop};
use bettermemory_core::location_answer::AnswerHistory;
use bettermemory_core::location_git::walk;
use bettermemory_core::membership::sight::Sight;
use bettermemory_core::membership::{Error, Result2};
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::membership_migrate::MigrationHistory;
use bettermemory_core::membership_records::records::{
    Checkout, HistoryReader, IndependentReader, ReachRead,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::repository_history::RepositoryHistory;
use bettermemory_core::repository_history_readers::ReaderDeclined;
use bettermemory_core::unicode::cps;
use common::history_channel::{Asked, Raise, Raising, Thrown};
use common::membership_core::{model, Model};
use common::membership_rows::{dec, field, lines, list, name};
use common::repository_history_readers::{facts, Declined, NoGit};

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn d(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(items.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn raise(at: usize) -> Raise {
    Raise {
        at,
        class: "OSError",
        message: "read failed".into(),
    }
}

/// A history answering a fingerprint and two blobs, whose `at`-th
/// question raises.
struct Witnessed {
    asked: Asked,
    questions: RefCell<Vec<&'static str>>,
}

impl Witnessed {
    fn new(at: usize) -> Witnessed {
        Witnessed {
            asked: Asked::new(Some(raise(at))),
            questions: RefCell::default(),
        }
    }
    fn ask<E>(&self, q: &'static str) -> Result2<(), E> {
        self.questions.borrow_mut().push(q);
        self.asked.ask()
    }
}

impl<E> HistoryReader<E> for Witnessed {
    /// Every commit asked is held.
    fn holds(&self, commits: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        self.ask("holds")?;
        Ok(commits.iter().cloned().collect())
    }
    fn holds_objects(&self, _: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        self.ask("holds_objects")?;
        Ok(BTreeSet::new())
    }
    fn fingerprint(&self, _: &[u32]) -> Result2<Option<PyStr>, E> {
        self.ask("fingerprint")?;
        Ok(Some(cps("fp")))
    }
    fn parents(&self, _: &[u32]) -> Result2<Vec<PyStr>, E> {
        self.ask("parents")?;
        Ok(Vec::new())
    }
    fn reachable_among(&self, _: &[PyStr]) -> Result2<ReachRead, E> {
        self.ask("reachable_among")?;
        Ok((BTreeMap::new(), Some(false)))
    }
    fn blobs(&self, _: &[u32]) -> Result2<Vec<PyStr>, E> {
        self.ask("blobs")?;
        Ok(vec![cps("b1"), cps("b2")])
    }
}

fn store() -> Model {
    let init = d(vec![
        (
            "now",
            PyValue::List(vec![s("2026-01-01T00:00:00"), PyValue::int(0)]),
        ),
        ("session", PyValue::None),
        ("given", PyValue::Bool(true)),
    ]);
    let project = d(vec![
        ("id", s("P1")),
        ("name", s("P1")),
        ("merged_into", PyValue::None),
        ("provisional", PyValue::None),
        ("parent", PyValue::None),
        ("tenant", PyValue::None),
        ("folder", PyValue::int(0)),
        ("boundary", PyValue::int(0)),
        ("minted", s("t")),
    ]);
    let tables = [("projects".to_owned(), vec![project])]
        .into_iter()
        .collect();
    model(&init, tables, None, false)
}

fn table(m: &Model, t: &str) -> Vec<PyValue> {
    m.store()
        .0
        .borrow()
        .tables
        .get(t)
        .cloned()
        .unwrap_or_default()
}

const C1: &str = "0000000000000000000000000000000000000001";

#[test]
fn a_raise_of_the_fingerprint_or_the_blobs_writes_no_witness_row() {
    for at in [1, 2] {
        let mut m = store();
        let h = Witnessed::new(at);
        let got = m.add_witness(&cps("P1"), &cps(C1), &cps("head"), Some(&h));
        assert!(
            matches!(&got, Err(Error::Raised(r)) if r.class == "OSError" && r.message == "read failed"),
            "at {at}: {got:?}"
        );
        assert!(table(&m, "project_witnesses").is_empty(), "at {at}");
        assert!(table(&m, "project_blobs").is_empty(), "at {at}");
        let want: Vec<&str> = ["fingerprint", "blobs"][..at].to_vec();
        assert_eq!(
            *h.questions.borrow(),
            want,
            "nothing is asked after the raise"
        );
    }
    let mut m = store();
    let h = Witnessed::new(3);
    m.add_witness(&cps("P1"), &cps(C1), &cps("head"), Some(&h))
        .unwrap();
    assert_eq!(table(&m, "project_witnesses").len(), 1);
    assert_eq!(table(&m, "project_blobs").len(), 2);
}

fn put(v: &PyValue, key: &str, value: PyValue) -> PyValue {
    let PyValue::Dict(items) = v else {
        panic!("a dict")
    };
    let mut items: Vec<_> = items
        .iter()
        .filter(|(k, _)| k != &s(key))
        .cloned()
        .collect();
    items.push((s(key), value));
    PyValue::Dict(items)
}

#[test]
fn the_liveness_plan_swallows_a_raise_of_the_history() {
    // The ladder's own case: K1 has no token and its last HEAD is not the
    // sighting's, so rung two asks the history whether it holds that HEAD.
    let all = lines("membership_ladder.jsonl");
    let bases = field(&all[0], "base").clone();
    let triple = PyValue::List(vec![s("K1"), s("/w/old"), PyValue::None]);
    let base = all[1..]
        .iter()
        .map(|c| heal::expand(c, &bases))
        .find(|c| {
            name(field(c, "f")) == "plan"
                && list(field(c, "o")) == [triple.clone()]
                && c.get("planned").is_none()
        })
        .expect("a plan case");
    let mut tables = field(&base, "tables").clone();
    if let PyValue::Dict(items) = &mut tables {
        for (k, v) in items.iter_mut() {
            if k == &s("checkouts") {
                let row = dec(&list(v)[0]);
                let row = put(
                    &put(&row, "object_birth", PyValue::None),
                    "last_head",
                    s("abc"),
                );
                *v = PyValue::List(vec![common::membership_rows::enc(&row)]);
            }
        }
    }
    let case = put(&base, "tables", tables);
    let loc = ladder::location(&put(field(&case, "loc"), "h", s("def")));
    let plan = |history: Option<&dyn HistoryReader<PyStr>>| {
        let (mut m, _, _) = ladder::model(&case);
        let mut remint = |_: &Checkout, _: &Location, _: Option<&PyStr>| Ok(false);
        let mut planned =
            |_: &mut ladder::Model, _: &[PyStr], _: &Location, _: Option<&Checkout>| {
                Ok::<_, Error<PyStr>>((Vec::new(), Vec::new()))
            };
        m.liveness_plan(&loc, history, &mut remint, &mut planned)
            .into_iter()
            .map(|(k, v)| (k.id.clone(), v.path))
            .collect::<Vec<_>>()
    };
    let h = Witnessed::new(1);
    assert_eq!(
        plan(Some(&h)),
        Vec::new(),
        "the plan ends where rung two raised"
    );
    assert_eq!(*h.questions.borrow(), ["holds"]);
    let clean = Witnessed::new(0);
    assert_eq!(plan(Some(&clean)), vec![(cps("K1"), cps("/w/old"))]);
}

#[test]
fn the_walk_stops_at_the_first_error() {
    let asked = Cell::new(0);
    let mut parents = |sha: &str| {
        asked.set(asked.get() + 1);
        if sha == "c2" {
            return Err("parents of c2");
        }
        Ok(vec![format!("c{}", sha[1..].parse::<u32>().unwrap() + 1)])
    };
    let fingerprints = Cell::new(0);
    let mut fingerprint = |_: &str| {
        fingerprints.set(fingerprints.get() + 1);
        Ok(Some("f".to_owned()))
    };
    let got = walk(&mut parents, &mut fingerprint, Some("c0"), &[]);
    assert_eq!(got, Err("parents of c2"));
    assert_eq!(asked.get(), 3);
    assert_eq!(fingerprints.get(), 2, "no fingerprint after the raise");
    let mut parents = |_: &str| Ok(vec!["c1".to_owned()]);
    let mut fingerprint = |sha: &str| {
        if sha == "c1" {
            Err(7)
        } else {
            Ok(None)
        }
    };
    let got = walk(&mut parents, &mut fingerprint, Some("c0"), &[]);
    assert_eq!(got, Err(7));
}

#[test]
fn a_raise_of_reachable_among_is_the_models_error() {
    let m = store();
    let h = Witnessed::new(1);
    let held: BTreeMap<PyStr, BTreeSet<PyStr>> = [
        (cps("P1"), [cps(C1)].into_iter().collect()),
        (
            cps("P2"),
            [cps(&C1.replace('1', "2"))].into_iter().collect(),
        ),
    ]
    .into_iter()
    .collect();
    let got = m.specific(Some(&h as &dyn HistoryReader<_>), None, &held);
    assert!(
        matches!(&got, Err(Sight::Model(Error::Raised(r))) if r.class == "OSError"),
        "{got:?}"
    );
    assert_eq!(*h.questions.borrow(), ["reachable_among"]);
}

/// A reader every call of which answers `NotPorted`.
struct Unported;

fn unported<T>() -> Result<T, Thrown> {
    Err(Thrown::Fault(Fault::Stop(Stop::NotPorted)))
}

impl bettermemory_core::repository_history::Objects for Unported {
    type Raised = Thrown;
    fn complete(&mut self) -> Result<bool, Thrown> {
        unported()
    }
    fn name_length(&mut self) -> Result<Option<usize>, Thrown> {
        unported()
    }
    fn has_many(&mut self, _: &[String]) -> Result<std::collections::HashSet<String>, Thrown> {
        unported()
    }
    fn resolve(&mut self, _: &str) -> Result<Option<String>, Thrown> {
        unported()
    }
    fn read(&mut self, _: &str) -> Result<Option<(String, Vec<u8>)>, Thrown> {
        unported()
    }
    fn commit(&mut self, _: &str) -> Result<Option<bettermemory_core::gitobjects::Commit>, Thrown> {
        unported()
    }
    fn tree(
        &mut self,
        _: &str,
    ) -> Result<Option<Vec<bettermemory_core::gitobjects::TreeEntry>>, Thrown> {
        unported()
    }
    fn header(&mut self, _: &str) -> Result<Option<(String, u64)>, Thrown> {
        unported()
    }
}

type Make = Box<dyn FnMut(&str) -> Result<Unported, Thrown>>;

#[test]
fn not_ported_is_the_stores_declined_error_through_every_impl() {
    let make: Make = Box::new(|_: &str| Ok(Unported));
    let mut h = RepositoryHistory::new("/m/g", make, NoGit::default());
    let ids = [cps(C1)];
    let r: &dyn HistoryReader<Declined> = &h;
    assert_eq!(r.holds(&ids), Err(Error::Store(Declined)));
    assert_eq!(r.holds_objects(&ids), Err(Error::Store(Declined)));
    assert_eq!(r.fingerprint(&ids[0]), Err(Error::Store(Declined)));
    assert_eq!(r.parents(&ids[0]), Err(Error::Store(Declined)));
    assert_eq!(r.blobs(&ids[0]), Err(Error::Store(Declined)));
    let two = [cps(C1), cps(&C1.replace('1', "2"))];
    assert_eq!(r.reachable_among(&two), Err(Error::Store(Declined)));
    let m: &dyn MigrationHistory<Declined> = &h;
    assert_eq!(m.expand(&ids), Err(Error::Store(Declined)));
    let a: &mut dyn AnswerHistory = &mut h;
    assert_eq!(a.fingerprint(&ids[0]), Err(Error::Store(ReaderDeclined)));
    assert_eq!(a.blobs(&ids[0]), Err(Error::Store(ReaderDeclined)));
    // `independent` reads no object: git alone answers, and git is not
    // there.
    let g: &dyn IndependentReader<Declined> = &h;
    assert_eq!(g.independent(&two), Ok(None));
}

#[test]
fn a_scripted_raise_keeps_its_class_and_text_through_every_impl() {
    let all = common::jsonl("history_channel.jsonl");
    let fs: MemFs = common::gitobjects_reader::mem_tree(&all[0], b"/m");
    let asked = Rc::new(Asked::new(Some(Raise {
        at: 1,
        class: "KeyError",
        message: "'k'".into(),
    })));
    let calls: Rc<RefCell<Vec<String>>> = Rc::default();
    let (a2, c2) = (Rc::clone(&asked), Rc::clone(&calls));
    let fs_ref = &fs;
    let make = move |common: &str| {
        Ok::<_, Thrown>(Raising {
            inner: ObjectReader::new(fs_ref, Flavour::Posix, b"/", facts(), common.as_bytes()),
            asked: Rc::clone(&a2),
            calls: Rc::clone(&c2),
        })
    };
    let h = RepositoryHistory::new("/m/g", make, NoGit::default());
    let want = Err(Error::Raised(Raised {
        class: "KeyError",
        message: "'k'".into(),
    }));
    let got = HistoryReader::<Declined>::holds(&h, &[cps(C1)]);
    assert_eq!(got, want);
    assert_eq!(*calls.borrow(), ["name_length"]);
    // Past the raise the reader answers again: the next question reads.
    assert!(HistoryReader::<Declined>::holds(&h, &[cps(C1)]).is_ok());
}
