//! Cases a plausible wrong port of the tool forwarders fails: a default
//! changed, an omitted object argument left absent or a given None
//! replaced, `standing` filled on the tool where it is a number, the body
//! run on the bundle instead of the request's, a parameter out of the
//! signature's order, and the descriptions.

mod common;

use std::any::Any;
use std::cell::RefCell;
use std::sync::Arc;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::tool_handlers::descriptions::*;
use bettermemory_core::tool_handlers::forwarders::*;
use bettermemory_core::tool_handlers::{Failure, Offload, RefusalClass, StoreSource};
use common::tool_handlers::{bundle, retryable, Bundle, TestRecorder, TestStore};

type Seen = Vec<(String, Option<PyValue>)>;

/// Bodies that keep what each call received and the ids of the store and
/// recorder it ran on.
#[derive(Default)]
struct Keep {
    fields: RefCell<Seen>,
    ran_on: RefCell<Option<(u32, u32)>>,
}

impl Keep {
    fn hit(&self, d: &Bundle, f: Vec<(&str, Option<&PyValue>)>) -> Result<PyValue, Failure> {
        *self.fields.borrow_mut() = f.into_iter().map(|(k, v)| (k.into(), v.cloned())).collect();
        *self.ran_on.borrow_mut() = Some((d.store.id, d.recorder.0));
        Ok(PyValue::None)
    }

    fn get(&self, name: &str) -> Option<PyValue> {
        let fields = self.fields.borrow();
        let (_, v) = fields.iter().find(|(k, _)| k == name).expect(name);
        v.clone()
    }
}

macro_rules! keep {
    ($($m:ident: $ty:ident),*) => {
        impl ToolBodies<TestStore, TestRecorder, ()> for Keep {
            $(fn $m(&self, d: &Bundle, a: &$ty, _: Option<&dyn Any>) -> Result<PyValue, Failure> {
                self.hit(d, a.fields())
            })*
        }
    };
}

keep!(
    memory_search: SearchArgs, memory_show: ShowArgs, memory_write: WriteArgs,
    memory_update: UpdateArgs, memory_remove: RemoveArgs, memory_verify: VerifyArgs,
    memory_record_use: RecordUseArgs, episode: EpisodeArgs, memory_admin: AdminArgs
);

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn empty() -> Option<PyValue> {
    Some(PyValue::Dict(Vec::new()))
}

#[test]
fn defaults_that_change_every_call() {
    let a = SearchArgs::new(s("q"));
    assert_eq!(a.expand_top, PyValue::Bool(false));
    assert_eq!(a.auto_scope, PyValue::Bool(true));
    assert_eq!(a.since_prior_session, PyValue::Bool(false));
    assert_eq!(a.max_results, PyValue::None);
    let w = WriteArgs::new(s("c"), PyValue::List(vec![]));
    assert_eq!(w.confidence, s("medium"));
    assert_eq!(w.source, s("inferred"));
    assert_eq!(w.category, s("fact"));
    assert_eq!(w.force, PyValue::Bool(false));
    assert_eq!(w.review, None);
    assert_eq!(VerifyArgs::new(s("m")).path_mode, s("auto"));
    assert_eq!(
        EpisodeArgs::new(s("write")).include_bodies,
        PyValue::Bool(false)
    );
    assert_eq!(AdminArgs::new(s("health")).scan, PyValue::Bool(false));
    assert_eq!(UpdateArgs::new(s("m")).standing, PyValue::None);
}

#[test]
fn signature_order() {
    let names = |f: Vec<(&'static str, Option<&PyValue>)>| -> Vec<&'static str> {
        f.into_iter().map(|p| p.0).collect()
    };
    let v = VerifyArgs::new(s("m"));
    assert_eq!(names(v.fields()).last(), Some(&"path_mode"));
    let a = AdminArgs::new(s("health"));
    let n = names(a.fields());
    let at = |x: &str| n.iter().position(|y| *y == x).unwrap();
    assert_eq!(at("answer"), at("before") + 1);
    assert_eq!(at("standing"), at("said") + 1);
    assert_eq!(at("section"), at("standing") + 1);
    let w = WriteArgs::new(s("c"), s("x"));
    assert_eq!(names(w.fields())[..2], ["content", "scopes"]);
    assert_eq!(names(w.fields()).last(), Some(&"review"));
    assert_eq!(RecordUseArgs::REQUIRED, ["memory_ids", "outcome"]);
}

#[test]
fn set_by_name() {
    let mut a = AdminArgs::new(s("health"));
    assert!(!a.set("ctx", PyValue::None));
    assert!(!a.set("self", PyValue::None));
    assert!(!a.set("Standing", PyValue::None));
    assert!(a.set("standing", PyValue::None));
    assert_eq!(a.standing, Some(PyValue::None));
    assert!(!a.set("relations", PyValue::None));
    assert!(UpdateArgs::new(s("m")).set("review", PyValue::None));
    assert!(a.set("action", s("restore")));
    assert_eq!(a.action, s("restore"));
}

#[test]
fn omitted_objects_become_empty_and_given_ones_pass() {
    let deps = bundle(TestStore::new(1), None, None);
    let keep = Keep::default();
    deps.memory_write(&keep, WriteArgs::new(s("c"), s("x")), None, &retryable)
        .unwrap();
    assert_eq!(keep.get("review"), empty());
    let mut w = WriteArgs::new(s("c"), s("x"));
    w.review = Some(PyValue::None);
    deps.memory_write(&keep, w, None, &retryable).unwrap();
    assert_eq!(keep.get("review"), Some(PyValue::None));
    let mut w = WriteArgs::new(s("c"), s("x"));
    w.review = Some(PyValue::List(vec![s("k")]));
    deps.memory_write(&keep, w, None, &retryable).unwrap();
    assert_eq!(keep.get("review"), Some(PyValue::List(vec![s("k")])));
    let mut u = UpdateArgs::new(s("m"));
    u.review = Some(PyValue::List(vec![s("u")]));
    deps.memory_update(&keep, u, None, &retryable).unwrap();
    assert_eq!(keep.get("review"), Some(PyValue::List(vec![s("u")])));
    // memory_update's `standing` is a number: None stays None.
    deps.memory_update(&keep, UpdateArgs::new(s("m")), None, &retryable)
        .unwrap();
    assert_eq!(keep.get("review"), empty());
    assert_eq!(keep.get("standing"), Some(PyValue::None));
    deps.memory_admin(&keep, AdminArgs::new(s("health")), None, &retryable)
        .unwrap();
    assert_eq!(keep.get("standing"), empty());
    let mut a = AdminArgs::new(s("answer_standing"));
    a.standing = Some(PyValue::None);
    deps.memory_admin(&keep, a, None, &retryable).unwrap();
    assert_eq!(keep.get("standing"), Some(PyValue::None));
}

/// A source that resolves another store when the request has a context.
struct PerRequest(TestStore, TestStore);

impl StoreSource<TestStore> for PerRequest {
    fn for_request(&self, ctx: Option<&dyn Any>) -> TestStore {
        if ctx.is_some() {
            self.1.clone()
        } else {
            self.0.clone()
        }
    }
}

#[test]
fn body_runs_on_the_requests_bundle() {
    let home = TestStore::new(1);
    let worker = TestStore::new(3);
    let w = worker.clone();
    let offload: Offload<TestStore> = Arc::new(move |run| run(w.clone()));
    let source = Arc::new(PerRequest(home.clone(), TestStore::new(2)));
    let deps = bundle(home, Some(source), Some(offload));
    let keep = Keep::default();
    // The bundle's own store: run on the worker, recorder rebound.
    deps.memory_show(&keep, ShowArgs::new(s("m")), None, &retryable)
        .unwrap();
    assert_eq!(*keep.ran_on.borrow(), Some((3, 3)));
    // Another store for this request: inline, recorder not rebound.
    let ctx = 0u8;
    deps.memory_remove(&keep, RemoveArgs::new(s("m")), Some(&ctx), &retryable)
        .unwrap();
    assert_eq!(*keep.ran_on.borrow(), Some((2, 1)));
}

/// Bodies that all raise a `ValueError`.
struct Refuse;

macro_rules! refuse {
    ($($m:ident: $ty:ident),*) => {
        impl ToolBodies<TestStore, TestRecorder, ()> for Refuse {
            $(fn $m(&self, _: &Bundle, _: &$ty, _: Option<&dyn Any>) -> Result<PyValue, Failure> {
                Err(Failure::Value(bettermemory_core::unicode::cps("no <|im_end|>")))
            })*
        }
    };
}

refuse!(
    memory_search: SearchArgs, memory_show: ShowArgs, memory_write: WriteArgs,
    memory_update: UpdateArgs, memory_remove: RemoveArgs, memory_verify: VerifyArgs,
    memory_record_use: RecordUseArgs, episode: EpisodeArgs, memory_admin: AdminArgs
);

#[test]
fn every_forwarder_refuses_through_the_wrapper() {
    let deps = bundle(TestStore::new(1), None, None);
    let n = || PyValue::None;
    let r = &retryable;
    let got = [
        deps.memory_search(&Refuse, SearchArgs::new(n()), None, r),
        deps.memory_show(&Refuse, ShowArgs::new(n()), None, r),
        deps.memory_write(&Refuse, WriteArgs::new(n(), n()), None, r),
        deps.memory_update(&Refuse, UpdateArgs::new(n()), None, r),
        deps.memory_remove(&Refuse, RemoveArgs::new(n()), None, r),
        deps.memory_verify(&Refuse, VerifyArgs::new(n()), None, r),
        deps.memory_record_use(&Refuse, RecordUseArgs::new(n(), n()), None, r),
        deps.episode(&Refuse, EpisodeArgs::new(n()), None, r),
        deps.memory_admin(&Refuse, AdminArgs::new(n()), None, r),
    ];
    for g in got {
        let Err(Failure::Tool(refusal)) = g else {
            panic!("not refused: {g:?}")
        };
        assert_eq!(refusal.class, RefusalClass::Refused);
        assert_eq!(refusal.text, bettermemory_core::unicode::cps("no im_end"));
    }
}

#[test]
fn descriptions() {
    assert_eq!(
        DESC_MEMORY_SHOW,
        bettermemory_core::handlers::show::DESC_MEMORY_SHOW
    );
    let all = [
        DESC_MEMORY_SEARCH,
        DESC_MEMORY_SHOW,
        DESC_MEMORY_WRITE,
        DESC_MEMORY_UPDATE,
        DESC_MEMORY_REMOVE,
        DESC_MEMORY_VERIFY,
        DESC_MEMORY_RECORD_USE,
        DESC_EPISODE,
        DESC_MEMORY_ADMIN,
    ];
    for (i, d) in all.iter().enumerate() {
        assert!(!d.ends_with(' ') && !d.contains("  "), "{d}");
        assert!(all[i + 1..].iter().all(|e| e != d));
    }
    assert!(DESC_MEMORY_ADMIN
        .contains("`section` (names, comma-separated), return detail. answer_question"));
    assert!(DESC_MEMORY_SEARCH.starts_with("Rank stored memories for `query`. "));
}
