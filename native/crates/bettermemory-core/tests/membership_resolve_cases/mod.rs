//! The spelling of `membership_resolve.jsonl`
//! (`tests/contract/gen_membership_resolve.py`): each case run through the
//! native `Membership::resolve_by` over the recording store of
//! `membership_sight_cases` and the reader of `membership_observe_cases`
//! (with git's reading where the case asks), with `_subproject`,
//! `prefetch_declared`, `_token_read`, `_shared_remint`, `rejoin` and
//! `planned` stubs that log their arguments into the store's log, as the
//! generator's do, and the drawn locations. `_DIR_PATHS` is POSIX for
//! every case, so the rows compare on Windows too.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use bettermemory_core::capture::location::{Location, ObjectKey};
use bettermemory_core::capture::{Capture, FileSeen, State};
use bettermemory_core::checkout_token::Lineage;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitfile_rule::bounded::Hung;
use bettermemory_core::gitfile_rule::follow::PinPaths;
use bettermemory_core::gitfile_rule::gitdir::{Ctx, Failure};
use bettermemory_core::location::leaves::PinStore;
use bettermemory_core::location_resolve::{
    caller, Caller, CallerModel, Capturer, Policy, Process, Request,
};
use bettermemory_core::machine::{MachineFacts, MachineIdentity};
use bettermemory_core::membership::caller::{Machine, OnMachine, WriteRaised};
use bettermemory_core::membership::hands::{hands, Early, Parts};
use bettermemory_core::membership::ladder::Unread;
use bettermemory_core::membership::sight::{Call, Sight, SightReads, Witnesses};
use bettermemory_core::membership::LivenessSeam;
use bettermemory_core::membership::{Error, Result2};
use bettermemory_core::membership_folder::{Declared, DeclaredBatch};
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::membership_records::records::{
    Checkout, HistoryReader, IndependentReader, NeedIndependent, ReachRead, View,
};
use bettermemory_core::membership_resolve::resolve::{Attempt, ResolveError, Resolver, Rungs};
use bettermemory_core::membership_resolve::wired::Host;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::OrderedMap;
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::{cps, to_string};

use super::common::membership_core::raised;
use super::common::membership_rows::{dec, enc, field, list, name, Lcg};
use super::membership_observe_cases::Reader;
use super::sight::{history_order, location, model, text, Model, SightStore};

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn l(items: Vec<PyValue>) -> PyValue {
    PyValue::List(items)
}

fn st(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn opt(v: Option<&[u32]>) -> PyValue {
    v.map_or(PyValue::None, st)
}

fn strs(v: &[PyStr]) -> PyValue {
    l(v.iter().map(|x| st(x)).collect())
}

fn texts(v: Option<&PyValue>) -> Vec<PyStr> {
    v.map_or_else(Vec::new, |v| list(v).iter().map(text).collect())
}

fn flag(v: Option<&PyValue>) -> bool {
    v == Some(&PyValue::Bool(true))
}

/// The history the case gives: `_Reader`, or `_Git` where it can ask git.
pub struct GitReader {
    pub inner: Reader,
}

impl<E> HistoryReader<E> for GitReader {
    fn holds(&self, c: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        self.inner.holds(c)
    }
    fn holds_objects(&self, ids: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        self.inner.holds_objects(ids)
    }
    fn fingerprint(&self, c: &[u32]) -> Result2<Option<PyStr>, E> {
        self.inner.fingerprint(c)
    }
    fn parents(&self, c: &[u32]) -> Result2<Vec<PyStr>, E> {
        self.inner.parents(c)
    }
    fn reachable_among(&self, c: &[PyStr]) -> Result2<ReachRead, E> {
        HistoryReader::<E>::reachable_among(&self.inner, c)
    }
    fn blobs(&self, c: &[u32]) -> Result2<Vec<PyStr>, E> {
        self.inner.blobs(c)
    }
}

impl<E> IndependentReader<E> for GitReader {
    fn independent(&self, commits: &[PyStr]) -> Result2<Option<BTreeSet<PyStr>>, E> {
        let spec = &self.inner.spec;
        self.inner
            .store
            .0
            .borrow_mut()
            .log
            .push(l(vec![s("independent"), strs(commits)]));
        Ok(match spec.get("answer") {
            None | Some(PyValue::None) => None,
            Some(a) => Some(texts(Some(a)).into_iter().collect()),
        })
    }
}

/// `_resolution(res)` with the rows as the ints the reference holds.
pub fn resolution(r: &Resolution) -> PyValue {
    enc(&l(vec![
        st(&r.outcome),
        opt(r.project.as_deref()),
        opt(r.checkout.as_deref()),
        st(&r.rule),
        opt(r.proposal.as_deref()),
        strs(&r.candidates),
        l(r.witnesses
            .iter()
            .map(|(p, c)| l(vec![st(p), strs(c)]))
            .collect()),
        strs(&r.chain),
        opt(r.tenant.as_deref()),
        strs(&r.lines),
        l(r.rows
            .iter()
            .map(|x| PyValue::int(x.parse().expect("a row number")))
            .collect()),
        PyValue::Bool(r.remint_token),
    ]))
}

/// `_sighting(case, reader)`: evicted and its detail from the case.
pub fn sighting(case: &PyValue) -> (Location, Vec<PyStr>) {
    let (mut loc, keys) = location(case);
    let spec = case.get("loc");
    loc.evicted = flag(spec.and_then(|l| l.get("ev")));
    loc.detail = spec.and_then(|l| l.get("d")).map_or_else(Vec::new, text);
    (loc, keys)
}

/// What a run answered: the spelled answer and the `declared` map after.
pub struct Ran {
    pub o: PyValue,
    pub kept: Option<PyValue>,
    pub calls: PyValue,
    pub got: Result<Resolution, ResolveError<PyStr>>,
    /// The declared folders read, sorted (the wired run's).
    pub viewed: PyValue,
}

fn note(fake: &super::common::membership_core::Fake, entry: Vec<PyValue>) {
    fake.0.borrow_mut().log.push(l(entry));
}

/// The case's answer through `attempt` as `_resolve`: `real` is the
/// native ladder or a mutation of it.
pub fn run_by(case: &PyValue, real: Attempt<'_, SightStore>) -> Ran {
    let mut m = model(case);
    let fake = Rc::clone(&m.store().inner);
    fake.0.borrow_mut().outer = flag(case.get("outer"));
    let (loc, keys) = sighting(case);
    let order = history_order(case);
    let spec = case.get("history").filter(|h| **h != PyValue::None);
    let reader = spec.map(|spec| GitReader {
        inner: Reader {
            spec: spec.clone(),
            store: Rc::clone(&fake),
        },
    });
    let git = spec.is_some_and(|h| flag(h.get("git")));
    let reads = SightReads {
        history: reader.as_ref().map(|r| r as &dyn HistoryReader<PyStr>),
        git: reader
            .as_ref()
            .filter(|_| git)
            .map(|r| r as &dyn IndependentReader<PyStr>),
        remote_order: &keys,
        order: &order,
    };
    let f = Rc::clone(&fake);
    let remint_answer = flag(case.get("remint"));
    let mut remint = move |k: &Checkout, _: &Location, found: Option<&PyStr>| {
        note(
            &f,
            vec![s("remint"), st(&k.id), opt(found.map(Vec::as_slice))],
        );
        Ok(remint_answer)
    };
    let f = Rc::clone(&fake);
    let disk = case
        .get("disk")
        .cloned()
        .unwrap_or(PyValue::Dict(Vec::new()));
    let mut token_read = move |git_dir: &PyStr| {
        note(&f, vec![s("read"), st(git_dir)]);
        Ok(match disk.get(&to_string(git_dir).expect("ASCII")) {
            Some(PyValue::Str(t)) => Some(t.clone()),
            _ => None,
        })
    };
    let sub = case.get("sub").filter(|v| **v != PyValue::None).cloned();
    let mut subproject = move |m: &mut Model, _: &Location, k: &Checkout, pid: &[u32]| {
        m.store().note(l(vec![s("subproject"), st(&k.id), st(pid)]));
        Ok(match &sub {
            None => (None, Vec::new()),
            Some(v) => {
                let v = list(v);
                (Some(text(&v[0])), texts(Some(&v[1])))
            }
        })
    };
    let rejoined = texts(case.get("rejoin"));
    let mut rejoin = move |m: &mut Model, k: &Checkout, _: &Location, tenant: Option<&[u32]>| {
        m.store().note(l(vec![s("rejoin"), st(&k.id), opt(tenant)]));
        Ok(rejoined.clone())
    };
    let mut planned = |m: &mut Model, ps: &[PyStr], _: &Location, k: Option<&Checkout>| {
        let mut ps = ps.to_vec();
        ps.sort();
        m.store().note(l(vec![
            s("planned"),
            strs(&ps),
            opt(k.map(|k| k.id.as_slice())),
        ]));
        Ok((Vec::new(), Vec::new()))
    };
    let spellings: HashMap<PyStr, PyStr> = match case.get("spellings") {
        Some(PyValue::Dict(items)) => items.iter().map(|(k, v)| (text(k), text(v))).collect(),
        _ => HashMap::new(),
    };
    let kept_now: Rc<RefCell<HashMap<PyStr, PyStr>>> = Rc::default();
    let k2 = Rc::clone(&kept_now);
    let raises = flag(case.get("prefetch_raises"));
    let mut prefetch =
        move |m: &mut Model,
              at: &Location,
              beside: &mut dyn FnMut(&mut Model) -> Result<(), Unread>,
              kept: Option<&mut OrderedMap<PyStr, Option<PyStr>>>| {
            let shown = kept.map_or(PyValue::None, |k| {
                l(k.iter()
                    .map(|(f, v)| l(vec![st(f), opt(v.as_deref())]))
                    .collect())
            });
            m.store()
                .note(l(vec![s("prefetch"), l(vec![st(&at.cwd)]), shown]));
            beside(m)?;
            k2.borrow_mut().extend(spellings.clone());
            if raises {
                return Err(Unread::Raised(Raised {
                    class: "ValueError",
                    message: "unread".into(),
                }));
            }
            Ok(())
        };
    let mut snapshot = |_: &Model| kept_now.borrow().clone();
    let file = |_: &[u32]| Ok(None);
    let mut needs: Vec<Vec<PyStr>> = case.get("needs").map_or_else(Vec::new, |n| {
        list(n).iter().map(|c| texts(Some(c))).collect()
    });
    needs.reverse();
    let mut attempt = |m: &mut Model,
                       r: &mut Resolver<'_, SightStore>,
                       at: &Location,
                       strict: bool,
                       kept: Declared<'_>| {
        m.store()
            .note(l(vec![s("attempt"), opt(at.token.as_deref())]));
        if let Some(commits) = needs.pop() {
            return Err(Sight::Need(NeedIndependent { commits }));
        }
        real(m, r, at, strict, kept)
    };
    let mut declared: Option<OrderedMap<PyStr, Option<PyStr>>> =
        case.get("declared").map(|d| match d {
            PyValue::Dict(items) => {
                let mut map = OrderedMap::default();
                for (k, v) in items {
                    let v = match v {
                        PyValue::Str(t) => Some(t.clone()),
                        _ => None,
                    };
                    map.insert(text(k), v);
                }
                map
            }
            _ => panic!("a declared map"),
        });
    let mut r = Resolver {
        rungs: Rungs {
            reads,
            rejoin: &mut rejoin,
            file: &file,
            subproject: &mut subproject,
        },
        remint: &mut remint,
        token_read: &mut token_read,
        planned: &mut planned,
        prefetch: &mut prefetch,
        declared_snapshot: &mut snapshot,
        dir_paths: Flavour::Posix,
    };
    let strict = flag(case.get("strict"));
    let got = m.resolve_by(&mut r, &loc, strict, declared.as_mut(), &mut attempt);
    assert!(m.ancestry.is_none(), "the ancestry outlived the resolution");
    let o = match &got {
        Ok(res) => resolution(res),
        Err(ResolveError::Sight(Sight::Need(n))) => {
            PyValue::Dict(vec![(s("need"), strs(&n.commits))])
        }
        Err(ResolveError::Sight(Sight::Model(e))) => raised(e),
        Err(ResolveError::Unread(Unread::Raised(e))) => raised(&Error::Raised(e.clone())),
        Err(other) => panic!("no case stops so: {other:?}"),
    };
    let kept = declared.map(|d| {
        l(d.iter()
            .map(|(f, v)| l(vec![st(f), opt(v.as_deref())]))
            .collect())
    });
    let calls = enc(&PyValue::List(fake.0.borrow().log.clone()));
    Ran {
        o,
        kept,
        calls,
        got,
        viewed: PyValue::None,
    }
}

/// The case's answer over `Membership::on_host`: `_subproject`,
/// `prefetch_declared`, `_shared_remint`, `rejoin` and `planned` the
/// native ones, `_token_read` the case's `disk`, `view_path` its
/// `spellings` (OSError for a folder they do not name), each read noted.
pub fn run_wired_by(case: &PyValue, real: Attempt<'_, SightStore>) -> Ran {
    let _turn = super::sight::memo_turn();
    bettermemory_core::membership_alias::clear();
    let mut m = model(case);
    let fake = Rc::clone(&m.store().inner);
    fake.0.borrow_mut().outer = flag(case.get("outer"));
    let (mut loc, keys) = sighting(case);
    loc.alias_keys = texts(case.get("alias")).into_iter().collect();
    loc.other_keys = texts(case.get("others")).into_iter().collect();
    let order = history_order(case);
    let spec = case.get("history").filter(|h| **h != PyValue::None);
    let reader = spec.map(|spec| GitReader {
        inner: Reader {
            spec: spec.clone(),
            store: Rc::clone(&fake),
        },
    });
    let git = spec.is_some_and(|h| flag(h.get("git")));
    let reads = SightReads {
        history: reader.as_ref().map(|r| r as &dyn HistoryReader<PyStr>),
        git: reader
            .as_ref()
            .filter(|_| git)
            .map(|r| r as &dyn IndependentReader<PyStr>),
        remote_order: &keys,
        order: &order,
    };
    let f = Rc::clone(&fake);
    let disk = case
        .get("disk")
        .cloned()
        .unwrap_or(PyValue::Dict(Vec::new()));
    let mut token_read = move |git_dir: &PyStr| {
        note(&f, vec![s("read"), st(git_dir)]);
        Ok(match disk.get(&to_string(git_dir).expect("ASCII")) {
            Some(PyValue::Str(t)) => Some(t.clone()),
            _ => None,
        })
    };
    let spellings: HashMap<PyStr, PyStr> = match case.get("spellings") {
        Some(PyValue::Dict(items)) => items.iter().map(|(k, v)| (text(k), text(v))).collect(),
        _ => HashMap::new(),
    };
    let viewed: Arc<Mutex<Vec<PyStr>>> = Arc::default();
    let seen = Arc::clone(&viewed);
    let mut batch = move || -> DeclaredBatch<'static> {
        let (spellings, seen) = (spellings.clone(), Arc::clone(&seen));
        Box::new(move |todo: &[PyStr]| {
            seen.lock().unwrap().extend(todo.iter().cloned());
            Some(todo.iter().map(|f| spellings.get(f).cloned()).collect())
        })
    };
    let file = |_: &[u32]| Ok(None);
    let mut needs: Vec<Vec<PyStr>> = case.get("needs").map_or_else(Vec::new, |n| {
        list(n).iter().map(|c| texts(Some(c))).collect()
    });
    needs.reverse();
    let mut attempt = |m: &mut Model,
                       r: &mut Resolver<'_, SightStore>,
                       at: &Location,
                       strict: bool,
                       kept: Declared<'_>| {
        m.store()
            .note(l(vec![s("attempt"), opt(at.token.as_deref())]));
        if let Some(commits) = needs.pop() {
            return Err(Sight::Need(NeedIndependent { commits }));
        }
        real(m, r, at, strict, kept)
    };
    let mut declared: Option<OrderedMap<PyStr, Option<PyStr>>> =
        case.get("declared").map(|d| match d {
            PyValue::Dict(items) => {
                let mut map = OrderedMap::default();
                for (k, v) in items {
                    let v = match v {
                        PyValue::Str(t) => Some(t.clone()),
                        _ => None,
                    };
                    map.insert(text(k), v);
                }
                map
            }
            _ => panic!("a declared map"),
        });
    let strict = flag(case.get("strict"));
    let host = Host {
        reads,
        file: &file,
        token_read: &mut token_read,
        declared: &mut batch,
        dir_paths: Flavour::Posix,
    };
    let got = m.on_host(host, |m, r| {
        m.resolve_by(r, &loc, strict, declared.as_mut(), &mut attempt)
    });
    assert!(m.ancestry.is_none(), "the ancestry outlived the resolution");
    let o = match &got {
        Ok(res) => resolution(res),
        Err(ResolveError::Sight(Sight::Need(n))) => {
            PyValue::Dict(vec![(s("need"), strs(&n.commits))])
        }
        Err(ResolveError::Sight(Sight::Model(e))) => raised(e),
        Err(ResolveError::Unread(Unread::Raised(e))) => raised(&Error::Raised(e.clone())),
        Err(other) => panic!("no case stops so: {other:?}"),
    };
    let kept = declared.map(|d| {
        l(d.iter()
            .map(|(f, v)| l(vec![st(f), opt(v.as_deref())]))
            .collect())
    });
    let calls = enc(&PyValue::List(fake.0.borrow().log.clone()));
    let mut read = viewed.lock().unwrap().clone();
    read.sort();
    Ran {
        o,
        kept,
        calls,
        got,
        viewed: strs(&read),
    }
}

/// The case's answer through the native ladder, or through `_caller`
/// alone where the case names its arguments (``caller``): the
/// generator's attempt `_caller(k, loc, "direct", outcome, [], None,
/// proposal=..., witnesses=...)` at checkout ``k``.
pub fn run(case: &PyValue) -> Ran {
    run_with(case, run_by)
}

/// [`run`] with every rung the ladder's own (`membership_wired.jsonl`).
pub fn run_wired(case: &PyValue) -> Ran {
    run_with(case, run_wired_by)
}

fn run_with(case: &PyValue, run_by: fn(&PyValue, Attempt<'_, SightStore>) -> Ran) -> Ran {
    let Some(direct) = case.get("caller") else {
        return run_by(case, &mut |m, r, at, strict, kept| {
            m.resolve_ladder(r, at, strict, kept)
        });
    };
    let k = text(field(direct, "k"));
    let outcome = name(field(direct, "outcome"));
    let proposal = direct
        .get("proposal")
        .filter(|p| **p != PyValue::None)
        .map(text);
    let witnesses: Option<Witnesses> = match direct.get("witnesses") {
        Some(PyValue::Dict(items)) => Some(
            items
                .iter()
                .map(|(p, codes)| (text(p), texts(Some(codes))))
                .collect(),
        ),
        _ => None,
    };
    let rule: PyStr = "direct".chars().map(u32::from).collect();
    run_by(case, &mut |m: &mut Model,
                       r: &mut Resolver<'_, SightStore>,
                       at: &Location,
                       _: bool,
                       _: Declared<'_>| {
        let k = m.checkout(&k)?;
        let call = Call {
            rule: &rule,
            outcome: &outcome,
            enclosing: &[],
            tenant: None,
            lines: &[],
            proposal: proposal.as_deref(),
            candidates: &[],
            witnesses: witnesses.as_ref(),
        };
        Ok(r.rungs.caller_at(m, &k, at, call)?)
    })
}

// -- the caller's model -----------------------------------------------------------------

/// The case's host as `membership::caller::Machine`: the reader the case
/// gives (always one that can ask git, as `RepositoryHistory` is), no
/// project file, `_token_read` its `disk` and `view_path` its
/// `spellings`.
pub struct CaseMachine {
    spec: Option<PyValue>,
    fake: Rc<super::common::membership_core::Fake>,
    disk: PyValue,
    spellings: HashMap<PyStr, PyStr>,
    viewed: Arc<Mutex<Vec<PyStr>>>,
}

impl Machine<PyStr> for CaseMachine {
    fn history<'a>(&'a self, _: &[u32]) -> Box<dyn IndependentReader<PyStr> + 'a> {
        Box::new(GitReader {
            inner: Reader {
                spec: self.spec.clone().expect("a history"),
                store: Rc::clone(&self.fake),
            },
        })
    }
    fn file(&self, _: &[u32]) -> Result<Option<PyStr>, std::io::Error> {
        Ok(None)
    }
    fn token_read(&self, git_dir: &PyStr) -> Result2<Option<PyStr>, PyStr> {
        note(&self.fake, vec![s("read"), st(git_dir)]);
        Ok(match self.disk.get(&to_string(git_dir).expect("ASCII")) {
            Some(PyValue::Str(t)) => Some(t.clone()),
            _ => None,
        })
    }
    fn declared(&self) -> DeclaredBatch<'static> {
        let (spellings, seen) = (self.spellings.clone(), Arc::clone(&self.viewed));
        Box::new(move |todo: &[PyStr]| {
            seen.lock().unwrap().extend(todo.iter().cloned());
            Some(todo.iter().map(|f| spellings.get(f).cloned()).collect())
        })
    }
    fn dir_paths(&self) -> Flavour {
        Flavour::Posix
    }
}

/// Whether `CallerModel::resolve` can answer the case as the generator
/// ran it: no stubbed attempt, no `declared` map, the sets in code-point
/// order (the model is given no observed order), and a reader that asks
/// git only where the case's does.
pub fn on_machine_case(case: &PyValue) -> bool {
    let sorted = |v: &[PyStr]| v.windows(2).all(|w| w[0] <= w[1]);
    let ordered = match case.get("order") {
        None | Some(PyValue::None) => true,
        Some(o) => {
            let lists = |name: &str| match o.get(name) {
                Some(PyValue::Dict(items)) => items.iter().all(|(_, v)| sorted(&texts(Some(v)))),
                _ => true,
            };
            sorted(&texts(o.get("commits")))
                && lists("projects_by_commit")
                && lists("projects_by_fingerprint")
        }
    };
    let spec = case.get("history").filter(|h| **h != PyValue::None);
    let asks_git = spec.is_none_or(|h| flag(h.get("git")));
    case.get("needs").is_none()
        && case.get("caller").is_none()
        && case.get("declared").is_none()
        && sorted(&texts(case.get("keys")))
        && ordered
        && asks_git
}

/// The case's answer through `location_resolve::CallerModel::resolve`
/// of `membership::caller::OnMachine`.
pub fn run_on_machine(case: &PyValue) -> Ran {
    let _turn = super::sight::memo_turn();
    bettermemory_core::membership_alias::clear();
    let m = model(case);
    let fake = Rc::clone(&m.store().inner);
    fake.0.borrow_mut().outer = flag(case.get("outer"));
    let (mut loc, _) = sighting(case);
    loc.alias_keys = texts(case.get("alias")).into_iter().collect();
    loc.other_keys = texts(case.get("others")).into_iter().collect();
    let spec = case
        .get("history")
        .filter(|h| **h != PyValue::None)
        .cloned();
    let viewed: Arc<Mutex<Vec<PyStr>>> = Arc::default();
    let history = spec.as_ref().map(|_| cps("/w/r/.git"));
    let mut on = OnMachine {
        model: Rc::new(RefCell::new(m)),
        machine: CaseMachine {
            spec,
            fake: Rc::clone(&fake),
            disk: case
                .get("disk")
                .cloned()
                .unwrap_or(PyValue::Dict(Vec::new())),
            spellings: match case.get("spellings") {
                Some(PyValue::Dict(items)) => {
                    items.iter().map(|(k, v)| (text(k), text(v))).collect()
                }
                _ => HashMap::new(),
            },
            viewed: Arc::clone(&viewed),
        },
        halt: bettermemory_core::membership::caller::never(),
    };
    let got = on.resolve(&loc, history.as_deref(), flag(case.get("strict")));
    let o = match &got {
        Ok(res) => resolution(res),
        Err(ResolveError::Sight(Sight::Need(n))) => {
            PyValue::Dict(vec![(s("need"), strs(&n.commits))])
        }
        Err(ResolveError::Sight(Sight::Model(e))) => raised(e),
        Err(ResolveError::Unread(Unread::Raised(e))) => raised(&Error::Raised(e.clone())),
        Err(other) => panic!("no case stops so: {other:?}"),
    };
    let calls = enc(&PyValue::List(fake.0.borrow().log.clone()));
    let mut read = viewed.lock().unwrap().clone();
    read.sort();
    Ran {
        o,
        kept: None,
        calls,
        got,
        viewed: strs(&read),
    }
}

/// The capture whose `to_location` is `loc`.
fn capture_of(loc: &Location, common_dir: Option<PyStr>) -> Capture {
    let key = |k: &Option<ObjectKey>| {
        k.as_ref()
            .map(|k| (k.device.clone(), k.inode.clone(), k.birth.clone()))
    };
    let mut cap = Capture::new(loc.cwd.clone(), loc.state);
    cap.root = loc.root.clone();
    cap.kind = loc.kind;
    cap.git_dir = loc.git_dir.clone();
    cap.common_dir = common_dir;
    cap.object_key = key(&loc.object_key);
    cap.common_object_key = key(&loc.common_object_key);
    cap.root_object_key = key(&loc.root_object_key);
    cap.head = loc.head.clone();
    cap.branch = loc.branch.clone();
    cap.ref_tips = loc.ref_tips.clone();
    cap.remote_keys = loc.remote_keys.iter().cloned().collect();
    cap.alias_keys = loc.alias_keys.iter().cloned().collect();
    cap.other_keys = loc.other_keys.iter().cloned().collect();
    cap.shallow = loc.shallow;
    cap.token = loc.token.clone();
    cap.token_written = loc.token_written.clone();
    cap.token_status = loc.token_status.clone();
    cap.stamps = loc.stamps.clone();
    cap.ticks = loc.ticks;
    cap.files = loc
        .files
        .iter()
        .map(|f| FileSeen {
            id: f.id.clone(),
            name: f.name.clone(),
            dir: f.dir.clone(),
            path: f.path.clone(),
            boundary: f.boundary,
            key: key(&f.object_key),
        })
        .collect();
    cap.file_tracked = loc.file_tracked;
    cap.evicted = loc.evicted;
    cap.detail = loc.detail.clone();
    cap.manifest = loc.manifest.clone();
    cap.main_tree = loc.main_tree;
    cap
}

/// The capture cache of one case: its location's capture, wherever asked.
struct OneCapture(Capture);

impl Capturer for OneCapture {
    fn capture(&mut self, _: &[u32], _: bool, _: f64, _: bool) -> Capture {
        self.0.clone()
    }
    fn forget(&mut self, _: &[u32]) {
        panic!("no case forgets its capture")
    }
}

/// No case reads a pin record.
struct NoPins;

impl PinStore for NoPins {
    fn recorded(&self, _: &[u8]) -> Result<Option<PinPaths>, Failure> {
        panic!("no case reads a pin record")
    }
    fn put(&self, _: &[u8], _: &[u8], _: Option<&PinPaths>) -> bool {
        panic!("no case writes a pin record")
    }
}

/// Whether `_caller` over `membership::hands` can run the case as the
/// generator ran it: one `CallerModel::resolve` can, the model is asked
/// no stubbed ancestry, and the location has a history reader only
/// where a capture of it would (`_history_of`): a repository's, not
/// evicted. Where the case gives none the capture names no common
/// directory.
pub fn through_hands_case(case: &PyValue) -> bool {
    if !on_machine_case(case) || case.get("ancestry").is_some() {
        return false;
    }
    let (loc, _) = sighting(case);
    let read = case.get("history").is_some_and(|h| *h != PyValue::None);
    !read || (loc.state == State::Repo && !loc.evicted)
}

/// The case's answer through `location_resolve::caller` with the hands
/// `membership::hands::hands` makes.
pub fn run_through_hands(case: &PyValue) -> Ran {
    let (got, loc, fake, read) = called(case, true, false);
    let o = match &got {
        Ok(c) => {
            assert_eq!(c.location, loc, "the capture reads back as the location");
            resolution(&c.resolution)
        }
        Err(ResolveError::Sight(Sight::Need(n))) => {
            PyValue::Dict(vec![(s("need"), strs(&n.commits))])
        }
        Err(ResolveError::Sight(Sight::Model(e))) => raised(e),
        Err(ResolveError::Unread(Unread::Raised(e))) => raised(&Error::Raised(e.clone())),
        Err(other) => panic!("no case stops so: {other:?}"),
    };
    let got = got.map(|c| c.resolution);
    let calls = enc(&PyValue::List(fake.0.borrow().log.clone()));
    Ran {
        o,
        kept: None,
        calls,
        got,
        viewed: strs(&read),
    }
}

/// The case's caller where the machine's state directory does not open:
/// `_machineless` through the same hands.
pub fn machineless_caller(case: &PyValue) -> Called {
    called(case, false, false)
        .0
        .expect("the model resolves an unread location")
}

/// The case's caller with its machine open, where it resolves.
pub fn opened_caller(case: &PyValue) -> Option<Called> {
    called(case, true, false).0.ok()
}

/// The case's resolution where its capture raised: what it stops with,
/// and how many calls the store saw.
pub fn halted(case: &PyValue) -> (ResolveError<PyStr>, usize) {
    let (got, _, fake, _) = called(case, true, true);
    let seen = fake.0.borrow().log.len();
    (got.err().expect("a stopped capture resolves nothing"), seen)
}

/// A caller over the case's store and machine.
pub type Called = Caller<OnMachine<SightStore, CaseMachine>>;

type CalledWith = (
    Result<Called, ResolveError<PyStr>>,
    Location,
    Rc<super::common::membership_core::Fake>,
    Vec<PyStr>,
);

fn called(case: &PyValue, opened: bool, halt: bool) -> CalledWith {
    let _turn = super::sight::memo_turn();
    bettermemory_core::membership_alias::clear();
    let m = model(case);
    let fake = Rc::clone(&m.store().inner);
    let store = SightStore {
        inner: Rc::clone(&fake),
        log: m.store().log.clone(),
    };
    drop(m);
    fake.0.borrow_mut().outer = flag(case.get("outer"));
    let (mut loc, _) = sighting(case);
    loc.alias_keys = texts(case.get("alias")).into_iter().collect();
    loc.other_keys = texts(case.get("others")).into_iter().collect();
    let spec = case
        .get("history")
        .filter(|h| **h != PyValue::None)
        .cloned();
    let viewed: Arc<Mutex<Vec<PyStr>>> = Arc::default();
    let common = spec.as_ref().map(|_| cps("/w/r/.git"));
    let machine = CaseMachine {
        spec,
        fake: Rc::clone(&fake),
        disk: case
            .get("disk")
            .cloned()
            .unwrap_or(PyValue::Dict(Vec::new())),
        spellings: match case.get("spellings") {
            Some(PyValue::Dict(items)) => items.iter().map(|(k, v)| (text(k), text(v))).collect(),
            _ => HashMap::new(),
        },
        viewed: Arc::clone(&viewed),
    };
    let states = case
        .get("states")
        .cloned()
        .unwrap_or(PyValue::Dict(Vec::new()));
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    let parts = Parts {
        store,
        machine,
        liveness: LivenessSeam::Given(Box::new(move |_: &Checkout, v: &View| {
            match states.get(&to_string(&v.path).expect("an ASCII path")) {
                Some(PyValue::Str(t)) => t.clone(),
                _ => cps("gone"),
            }
        })),
        now: Box::new(move || dt),
        halt: Rc::new(move || halt),
    };
    let identity = MachineIdentity {
        id: loc.machine.clone(),
        facts: MachineFacts {
            hardware: None,
            hostname: None,
            id_file: None,
        },
        predecessor: None,
        minted: false,
        cloned: false,
        facts_updated: false,
        recorded: None,
    };
    let req = Request {
        store_path: cps("/s/store.db"),
        policy: Policy {
            write_token: false,
            strict: flag(case.get("strict")),
        },
        cwd: Some(loc.cwd.clone()),
        session: loc.session.clone(),
        identity: opened.then(|| identity.clone()),
        budget: 1.0,
    };
    let process = Process::default();
    // The machine is recorded already, as in a process past its first
    // request: the generator's runs record none.
    process
        .machine
        .recorded(&req.store_path, &identity, |_| Ok::<(), ()>(()))
        .expect("recorded");
    let mut capturer = OneCapture(capture_of(&loc, common));
    let ctx = Ctx {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: b"/",
    };
    let answers = Hung::default();
    let error_text = |_: &()| cps("no state directory");
    let early = Early {
        ctx: &ctx,
        answers: &answers,
        pins: &NoPins,
        error_text: &error_text,
        process: &process,
        strict: req.policy.strict,
    };
    // A token left unwritten, as the generator's model (no writer) leaves it.
    let remint =
        |_: &[u32], _: bool, _: bool, _: Option<Lineage>| (None, cps("skipped:other_machine"));
    let open = || -> Result<MachineIdentity, ()> { Err(()) };
    let got = caller(
        &process,
        &req,
        None,
        hands(
            parts,
            &mut capturer,
            open,
            remint,
            WriteRaised::default(),
            early,
        ),
    );
    let mut read = viewed.lock().unwrap().clone();
    read.sort();
    (got, loc, fake, read)
}

// -- the drawn locations ----------------------------------------------------------------

fn set(row: &PyValue, cols: &[(&str, PyValue)]) -> PyValue {
    let PyValue::Dict(items) = row else {
        panic!("a row")
    };
    let mut items = items.clone();
    for (c, v) in cols {
        match items.iter_mut().find(|(k, _)| k == &s(c)) {
            Some(slot) => slot.1 = v.clone(),
            None => items.push((s(c), v.clone())),
        }
    }
    PyValue::Dict(items)
}

fn ostr(v: Option<&str>) -> PyValue {
    v.map_or(PyValue::None, s)
}

const A40: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BIRTH: &str = "1700000000.5";

/// `_q(qid, line)` over `_PROPOSAL`.
pub fn question(qid: &str, line: &str) -> PyValue {
    PyValue::Dict(vec![
        (s("id"), s(qid)),
        (s("checkout"), s("K1")),
        (s("kind"), s("remote_diverged")),
        (s("candidates_json"), l(vec![s("P1"), s("P2")])),
        (s("evidence_json"), PyValue::Dict(Vec::new())),
        (s("reason"), s("two")),
        (s("line"), s(line)),
        (s("state"), s("open")),
        (s("answer"), PyValue::None),
        (s("answered_by"), PyValue::None),
        (
            s("signature_json"),
            l(vec![
                s("h"),
                l(vec![s("k")]),
                PyValue::None,
                s("tok"),
                PyValue::Bool(false),
            ]),
        ),
        (s("opened"), s("2026-01-01T00:00:00")),
    ])
}

/// `_drawn(rng)`: one location drawn as the generator draws it, over the
/// header's base rows.
pub fn drawn(rng: &mut Lcg, bases: &PyValue) -> PyValue {
    let base = |n: &str| dec(field(bases, n));
    let pool = ["P1", "P2", "P3"];
    let mut loc: Vec<(PyValue, PyValue)> = Vec::new();
    let state = ["repo", "repo", "repo", "outside", "indeterminate"][rng.next(5)];
    loc.push((s("st"), s(state)));
    loc.push((s("ev"), PyValue::Bool(rng.next(4) == 0)));
    loc.push((s("d"), s(["", "HEAD", "x"][rng.next(3)])));
    if rng.next(2) == 1 {
        loc.push((s("h"), s(A40)));
    }
    loc.push((
        s("t"),
        ostr([None, Some("tok"), Some("other")][rng.next(3)]),
    ));
    let o = match rng.next(3) {
        0 => l(vec![s("16777220"), s("123"), PyValue::None]),
        1 => l(vec![s("16777220"), s("123"), s(BIRTH)]),
        _ => PyValue::None,
    };
    loc.push((s("o"), o));
    if rng.next(3) == 0 {
        loc.push((s("r"), PyValue::None));
        loc.push((s("cwd"), s("/w/c")));
    }
    let mut files = Vec::new();
    if rng.next(2) == 1 {
        let b = rng.next(2) == 1;
        files.push(l(vec![
            s("F9"),
            s("ws"),
            s("/w"),
            PyValue::Bool(b),
            PyValue::None,
        ]));
    }
    if rng.next(2) == 1 {
        let b = rng.next(2) == 1;
        files.push(l(vec![
            s("F1"),
            s("own"),
            s("/w/r"),
            PyValue::Bool(b),
            PyValue::None,
        ]));
    }
    loc.push((s("files"), l(files)));
    let mut checkouts = Vec::new();
    let mut views = Vec::new();
    if rng.next(2) == 1 {
        let project = pool[rng.next(3)];
        let birth = [None, Some(BIRTH)][rng.next(2)];
        let token = [None, Some("tok")][rng.next(2)];
        checkouts.push(set(
            &base("checkout"),
            &[
                ("id", s("K1")),
                ("project", s(project)),
                ("object_birth", ostr(birth)),
                ("token", ostr(token)),
            ],
        ));
        views.push(base("view"));
    }
    let mut files = Vec::new();
    if rng.next(2) == 1 {
        files.push(PyValue::Dict(vec![
            (s("file_id"), s("F1")),
            (s("project"), s(pool[rng.next(3)])),
            (s("evidence"), s("e")),
        ]));
    }
    let mut projects = Vec::new();
    for p in pool {
        let parent = if p == "P3" {
            PyValue::None
        } else {
            ostr([None, Some("P3")][rng.next(2)])
        };
        let tenant = ostr([None, Some("W1")][rng.next(2)]);
        let boundary = PyValue::int(i128::from(rng.next(4) == 0));
        projects.push(set(
            &base("project"),
            &[
                ("id", s(p)),
                ("name", s(&p.to_lowercase())),
                ("parent", parent),
                ("tenant", tenant),
                ("boundary", boundary),
            ],
        ));
    }
    let mut proposals = Vec::new();
    if !checkouts.is_empty() && rng.next(2) == 1 {
        proposals.push(question("Q1", "bettermemory: \"/w/r\" one line"));
    }
    let mut witnesses = Vec::new();
    if rng.next(2) == 1 {
        witnesses.push(PyValue::Dict(vec![
            (s("project"), s(pool[rng.next(3)])),
            (s("commit_id"), s(A40)),
            (s("arrival"), PyValue::int(1)),
            (s("fingerprint"), PyValue::None),
        ]));
    }
    let mut history = PyValue::None;
    if rng.next(2) == 1 {
        let holds = if rng.next(2) == 1 {
            vec![s(A40)]
        } else {
            Vec::new()
        };
        history = PyValue::Dict(vec![(s("holds"), l(holds))]);
    }
    let mut sub = PyValue::None;
    if rng.next(3) == 0 {
        sub = l(vec![s(pool[rng.next(3)]), l(vec![s("sub")])]);
    }
    let strict = rng.next(2) == 1;
    let outer = rng.next(5) == 0;
    let table = |rows: Vec<PyValue>| enc(&l(rows));
    let tables = PyValue::Dict(vec![
        (s("checkout_views"), table(views)),
        (s("checkouts"), table(checkouts)),
        (s("project_files"), table(files)),
        (s("project_witnesses"), table(witnesses)),
        (s("projects"), table(projects)),
        (s("proposals"), table(proposals)),
    ]);
    PyValue::Dict(vec![
        (s("n"), s("drawn")),
        (s("tables"), tables),
        (s("loc"), PyValue::Dict(loc)),
        (s("history"), history),
        (s("sub"), sub),
        (s("strict"), PyValue::Bool(strict)),
        (s("outer"), PyValue::Bool(outer)),
    ])
}

/// The rows of the golden file by name, expanded over the header's bases.
pub fn named(all: &[PyValue]) -> BTreeMap<String, PyValue> {
    let bases = field(&all[0], "base");
    all.iter()
        .skip(1)
        .map(|r| super::heal::expand(r, bases))
        .filter(|c| name(field(c, "n")) != "drawn")
        .map(|c| (name(field(&c, "n")), c))
        .collect()
}
