//! The spelling of `membership_ladder.jsonl`
//! (`tests/contract/gen_membership_ladder.py`): rung 2's recording store
//! with a failure injected where the case names one, the sighting of the
//! case, the stub `membership_alias.planned`, `_shared_remint` and
//! liveness, and each case run against the native model.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use bettermemory_core::capture::location::{Location, ObjectKey, ProjectFileRef};
use bettermemory_core::capture::{Kind, Manifest, State};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::json::{self, DumpOptions};
use bettermemory_core::location_witness::NeedWitnesses;
use bettermemory_core::log::LogRow;
use bettermemory_core::membership::ladder::{LiveRead, Pair, ReadLiveness, Unread};
use bettermemory_core::membership::{Error, LivenessSeam, Membership, Options};
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::membership_rows as rows;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{self, cps};
use sha2::{Digest, Sha256};

use super::common::membership_core::{raised, tables_of, Fake};
use super::common::membership_rows::{dec, enc, field, int, list, name, Lcg};
use super::heal::{self, Heal};
use super::rung::Rung;

pub type Model = Membership<Rung>;
type Tables = BTreeMap<String, Vec<PyValue>>;
type Log = Rc<RefCell<Vec<PyValue>>>;

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn l(items: Vec<PyValue>) -> PyValue {
    PyValue::List(items)
}

fn opt(v: Option<&PyStr>) -> PyValue {
    v.map_or(PyValue::None, |t| PyValue::Str(t.clone()))
}

fn text(v: Option<&PyValue>) -> Option<PyStr> {
    match v {
        Some(PyValue::Str(t)) => Some(t.clone()),
        _ => None,
    }
}

fn strs(v: &[PyStr]) -> PyValue {
    l(v.iter().cloned().map(PyValue::Str).collect())
}

fn key(v: Option<&PyValue>) -> Option<ObjectKey> {
    match v {
        None | Some(PyValue::None) => None,
        Some(k) => {
            let k = list(k);
            Some(ObjectKey {
                device: text(Some(&k[0])).expect("a device"),
                inode: text(Some(&k[1])).expect("an inode"),
                birth: text(Some(&k[2])),
            })
        }
    }
}

fn or<'a>(spec: &'a PyValue, k: &str, default: &'a PyValue) -> &'a PyValue {
    spec.get(k).unwrap_or(default)
}

/// `_loc(spec)`.
pub fn location(spec: &PyValue) -> Location {
    let st = s("repo");
    let kind = s("primary");
    let wr = s("/w/r");
    let state = match name(or(spec, "st", &st)).as_str() {
        "repo" => State::Repo,
        "outside" => State::Outside,
        _ => State::Indeterminate,
    };
    let kind = match or(spec, "kind", &kind) {
        PyValue::None => None,
        k => Kind::ALL.into_iter().find(|x| x.as_str() == name(k)),
    };
    let default_o = l(vec![s("16777220"), s("123"), PyValue::None]);
    let files = spec
        .get("files")
        .map(|fs| {
            list(fs)
                .iter()
                .map(|f| {
                    let f = list(f);
                    let dir = text(Some(&f[2])).expect("a dir");
                    let mut path = dir.clone();
                    path.extend(cps("/bettermemory.toml"));
                    ProjectFileRef {
                        id: text(Some(&f[0])).expect("an id"),
                        name: text(Some(&f[1])).expect("a name"),
                        dir,
                        path,
                        boundary: f[3] == PyValue::Bool(true),
                        object_key: key(Some(&f[4])),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Location {
        machine: text(spec.get("m")).unwrap_or_else(|| cps("M1")),
        cwd: text(Some(or(spec, "cwd", &wr))).expect("a cwd"),
        state,
        root: text(Some(or(spec, "r", &wr))),
        kind,
        git_dir: match spec.get("g") {
            None => Some(cps("/w/r/.git")),
            g => text(g),
        },
        object_key: key(Some(or(spec, "o", &default_o))),
        common_object_key: key(spec.get("c")),
        root_object_key: key(spec.get("ro")),
        head: text(spec.get("h")),
        branch: None,
        ref_tips: Vec::new(),
        remote_keys: spec
            .get("rk")
            .map(|r| {
                list(r)
                    .iter()
                    .map(|x| text(Some(x)).expect("a key"))
                    .collect()
            })
            .unwrap_or_default(),
        alias_keys: Default::default(),
        other_keys: Default::default(),
        shallow: false,
        token: text(spec.get("t")),
        token_written: text(spec.get("w")),
        token_status: cps("present"),
        stamps: heal::location(spec).stamps,
        ticks: match spec.get("x") {
            Some(PyValue::Bool(b)) => Some(*b),
            _ => None,
        },
        files,
        file_tracked: None,
        evicted: false,
        detail: Vec::new(),
        manifest: text(spec.get("mf")).map(|name| Manifest {
            name,
            entries: Vec::new(),
        }),
        session: None,
        main_tree: spec.get("mt") == Some(&PyValue::Bool(true)),
    }
}

/// `_from_tables(tables, kid, branch)`: the checkout with its views, read
/// from the case's tables without the store.
pub fn from_tables(tables: &Tables, kid: &PyValue, branch: &PyValue) -> Checkout {
    let row = tables["checkouts"]
        .iter()
        .find(|r| r.get("id") == Some(kid))
        .expect("a checkout row")
        .clone();
    let row = match branch {
        PyValue::None => row,
        b => set(&row, &[("branch", b.clone())]),
    };
    let views: Vec<View> = tables
        .get("checkout_views")
        .into_iter()
        .flatten()
        .filter(|v| v.get("checkout") == Some(kid))
        .map(|v| rows::view_from(v).expect("a view"))
        .collect();
    rows::checkout_from(&row, &views).expect("a checkout")
}

fn pair(tables: &Tables, spec: &PyValue) -> Pair {
    let spec = list(spec);
    let k = from_tables(tables, &spec[0], &spec[2]);
    let v = k
        .views
        .iter()
        .find(|v| PyValue::Str(v.path.clone()) == spec[1])
        .expect("a view")
        .clone();
    (std::sync::Arc::new(k), v)
}

/// What the stub liveness answers for a path: a state, a question, or a
/// raise.
fn state_of(states: &PyValue, k: &Checkout, path: &[u32]) -> LiveRead {
    let path = unicode::to_string(path).expect("a path");
    match states.get(&path) {
        Some(PyValue::Str(t)) => LiveRead::State(t.clone()),
        Some(d @ PyValue::Dict(_)) => match d.get("need") {
            Some(p) => LiveRead::Need(NeedWitnesses {
                question: PyValue::Dict(vec![
                    (
                        s("views"),
                        l(vec![PyValue::Dict(vec![(s("path"), p.clone())])]),
                    ),
                    (s("flag"), PyValue::Str(k.id.clone())),
                ]),
            }),
            None => LiveRead::Raised,
        },
        _ => LiveRead::State(cps("None")),
    }
}

/// The stub liveness: each read logged, and a state held for a pair the
/// case says the span already holds.
struct Stub {
    states: PyValue,
    reads: Log,
    held: Rc<RefCell<Option<PyStr>>>,
}

impl ReadLiveness for Stub {
    fn read_liveness(&self, k: &Checkout, v: &View) -> LiveRead {
        self.reads.borrow_mut().push(l(vec![
            s("liveness"),
            PyValue::Str(k.id.clone()),
            opt(k.branch.as_ref()),
            PyValue::Str(v.path.clone()),
        ]));
        state_of(&self.states, k, &v.path)
    }
}

/// The model `_model` builds, with the stub liveness's reads log and the
/// slot through which a state already held is put in the span.
pub fn model(case: &PyValue) -> (Model, Log, Rc<RefCell<Option<PyStr>>>) {
    let reads: Log = Rc::new(RefCell::new(Vec::new()));
    let held: Rc<RefCell<Option<PyStr>>> = Rc::new(RefCell::new(None));
    let states = case
        .get("states")
        .cloned()
        .unwrap_or(PyValue::Dict(Vec::new()));
    let one = {
        let (reads, held, states) = (Rc::clone(&reads), Rc::clone(&held), states.clone());
        move |k: &Checkout, v: &View| {
            if let Some(h) = held.borrow().clone() {
                return h;
            }
            let stub = Stub {
                states: states.clone(),
                reads: Rc::clone(&reads),
                held: Rc::clone(&held),
            };
            match stub.read_liveness(k, v) {
                LiveRead::State(t) => t,
                _ => panic!("the model's own liveness never raises"),
            }
        }
    };
    let liveness = if case.get("reader") == Some(&s("many")) {
        let reads = Rc::clone(&reads);
        LivenessSeam::Default {
            one: Box::new(one),
            many: Box::new(move |pairs: &[(&Checkout, &View)]| {
                let named = pairs
                    .iter()
                    .map(|(k, v)| {
                        l(vec![
                            PyValue::Str(k.id.clone()),
                            opt(k.branch.as_ref()),
                            PyValue::Str(v.path.clone()),
                        ])
                    })
                    .collect();
                reads.borrow_mut().push(l(vec![s("many"), l(named)]));
                pairs
                    .iter()
                    .map(|(k, v)| match state_of(&states, k, &v.path) {
                        LiveRead::State(t) if t != cps("None") => Some(t),
                        _ => None,
                    })
                    .collect()
            }),
        }
    } else {
        LivenessSeam::Given(Box::new(one))
    };
    (model_with(case, liveness), reads, held)
}

/// The model of a case's tables, log and failure, reading views through
/// `liveness`.
pub fn model_with(case: &PyValue, liveness: LivenessSeam) -> Model {
    let tables = tables_of(case.get("tables").unwrap_or(&PyValue::Dict(Vec::new())));
    let log = case
        .get("log")
        .map(|lg| {
            list(lg)
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let r = list(r);
                    LogRow {
                        seq: i as i64 + 1,
                        ts: "t".into(),
                        session: None,
                        kind: name(&r[0]),
                        payload: name(&r[1]),
                        prev_mac: String::new(),
                        mac: String::new(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let fail = match case.get("fail") {
        Some(PyValue::List(f)) => Some((name(&f[0]), int(&f[1]) as usize)),
        _ => None,
    };
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    Membership::new(
        Rung {
            heal: Heal {
                inner: Fake::new(tables, fail, false),
                log,
            },
            calls: Rc::new(RefCell::new(Vec::new())),
        },
        cps("M1"),
        Options {
            liveness,
            token_writer: None,
            now: Box::new(move || dt),
            session: None,
        },
    )
}

fn live_out(m: &Model) -> PyValue {
    l(m.live_held()
        .into_iter()
        .flatten()
        .map(|(k, state)| {
            l(vec![
                PyValue::Str(k.id.clone()),
                opt(k.token.as_ref()),
                PyValue::Str(k.machine.clone()),
                PyValue::Str(k.path.clone()),
                PyValue::Str(state.clone()),
            ])
        })
        .collect())
}

fn prefetch(
    m: &mut Model,
    case: &PyValue,
    tables: &Tables,
    reads: &Log,
    held: &Rc<RefCell<Option<PyStr>>>,
) -> Result<PyValue, Error<PyStr>> {
    let pairs: Vec<Pair> = list(field(case, "pairs"))
        .iter()
        .map(|p| pair(tables, p))
        .collect();
    let stub = Stub {
        states: case
            .get("states")
            .cloned()
            .unwrap_or(PyValue::Dict(Vec::new())),
        reads: Rc::clone(reads),
        held: Rc::clone(held),
    };
    let many = case.get("reader") == Some(&s("many"));
    let go = |m: &mut Model| {
        let got = if many {
            m.prefetch_liveness(&pairs)
        } else {
            m.prefetch_liveness_with(&pairs, &stub)
        };
        let need = match got {
            Ok(()) => PyValue::None,
            Err(Unread::Need(n)) => n.question,
            Err(Unread::Raised(r)) => return Err(Error::Raised(r)),
        };
        Ok(PyValue::Dict(vec![
            (s("live"), live_out(m)),
            (s("need"), need),
        ]))
    };
    match case.get("live") {
        Some(PyValue::List(live)) => m.liveness_held(|m| {
            for spec in live {
                let spec = list(spec);
                let (k, v) = pair(
                    tables,
                    &l(vec![spec[0].clone(), spec[1].clone(), PyValue::None]),
                );
                *held.borrow_mut() = text(Some(&spec[2]));
                m.live_state(&k, &v);
                *held.borrow_mut() = None;
            }
            go(m)
        }),
        _ => go(m),
    }
}

/// The model's answer for a case, before spelling.
pub fn answer(
    m: &mut Model,
    case: &PyValue,
    reads: &Log,
    held: &Rc<RefCell<Option<PyStr>>>,
) -> Result<PyValue, Error<PyStr>> {
    let tables = tables_of(case.get("tables").unwrap_or(&PyValue::Dict(Vec::new())));
    let loc = location(case.get("loc").unwrap_or(&PyValue::Dict(Vec::new())));
    let calls = Rc::clone(&m.store().calls);
    Ok(match name(field(case, "f")).as_str() {
        "plan" => {
            let said = case.get("remint") == Some(&PyValue::Bool(true));
            let mut remint = |k: &Checkout, _: &Location, found: Option<&PyStr>| {
                calls.borrow_mut().push(l(vec![
                    s("remint"),
                    PyValue::Str(k.id.clone()),
                    opt(found),
                ]));
                Ok(said)
            };
            let spec = case
                .get("planned")
                .cloned()
                .unwrap_or(PyValue::Dict(Vec::new()));
            let log = Rc::clone(&calls);
            let mut planned =
                |_: &mut Model, projects: &[PyStr], _: &Location, k: Option<&Checkout>| {
                    let mut sorted = projects.to_vec();
                    sorted.sort();
                    let kid = k.map_or(PyValue::None, |k| PyValue::Str(k.id.clone()));
                    log.borrow_mut()
                        .push(l(vec![s("planned"), strs(&sorted), kid]));
                    if spec.get("raise") == Some(&PyValue::Bool(true)) {
                        return Err(Error::Raised(Raised {
                            class: "RuntimeError",
                            message: "planned".into(),
                        }));
                    }
                    let also = spec
                        .get("also")
                        .map(|a| {
                            list(a)
                                .iter()
                                .map(|x| text(Some(x)).expect("a project"))
                                .collect()
                        })
                        .unwrap_or_default();
                    let held = spec
                        .get("held")
                        .map(|h| {
                            list(h)
                                .iter()
                                .map(|x| from_tables(&tables, &list(x)[0], &list(x)[1]))
                                .collect()
                        })
                        .unwrap_or_default();
                    Ok((also, held))
                };
            let got = m.liveness_plan(&loc, None, &mut remint, &mut planned);
            l(got
                .iter()
                .map(|(k, v)| {
                    l(vec![
                        PyValue::Str(k.id.clone()),
                        PyValue::Str(v.path.clone()),
                        opt(k.branch.as_ref()),
                    ])
                })
                .collect())
        }
        "prefetch" => prefetch(m, case, &tables, reads, held)?,
        "enclosing" => {
            let (chain, tenant, lines) = m.enclosing(&loc)?;
            l(vec![strs(&chain), opt(tenant.as_ref()), strs(&lines)])
        }
        "filed_tenant" => opt(m.filed_tenant(&loc, text(case.get("tenant")))?.as_ref()),
        "rekey" => m
            .folder_became_repository(&loc)?
            .map_or(PyValue::None, |k| rows::checkout_row(&k)),
        other => panic!("no function {other}"),
    })
}

/// A case's answer, calls and liveness reads (sorted), spelled as the
/// file spells them.
pub fn run(case: &PyValue) -> (PyValue, PyValue, PyValue) {
    let (mut m, reads, held) = model(case);
    let o = match answer(&mut m, case, &reads, &held) {
        Ok(v) => enc(&v),
        Err(e) => raised(&e),
    };
    let calls = enc(&PyValue::List(m.store().calls.borrow().clone()));
    let mut r = reads.borrow().clone();
    r.sort_by_key(|x| format!("{x:?}"));
    (o, calls, enc(&l(r)))
}

/// A prefetch answer with its `live` entries in one order (the map's
/// order is the reference's dict's, not this build's).
pub fn settled(o: &PyValue) -> PyValue {
    let PyValue::Dict(items) = o else {
        return o.clone();
    };
    if o.get("$d").is_none() {
        return o.clone();
    }
    let items = list(&items[0].1)
        .iter()
        .map(|kv| {
            let kv = list(kv);
            let v = if kv[0] == s("live") {
                let mut entries = list(&kv[1]).to_vec();
                entries.sort_by_key(|x| format!("{x:?}"));
                l(entries)
            } else {
                kv[1].clone()
            };
            l(vec![kv[0].clone(), v])
        })
        .collect();
    PyValue::Dict(vec![(s("$d"), l(items))])
}

/// The reads list sorted by this build's order on both sides.
pub fn sorted_reads(r: &PyValue) -> PyValue {
    let mut v = list(r).to_vec();
    v.sort_by_key(|x| format!("{x:?}"));
    l(v)
}

// -- the drawn plans ----------------------------------------------------------------------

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

fn pick<T: Clone>(rng: &mut Lcg, from: &[T]) -> T {
    from[rng.next(from.len())].clone()
}

fn ostr(v: Option<&str>) -> PyValue {
    v.map_or(PyValue::None, s)
}

/// `_drawn(rng)`: one plan drawn as the generator draws it, over the
/// header's base rows.
pub fn drawn(rng: &mut Lcg, bases: &PyValue) -> PyValue {
    let base = |n: &str| dec(field(bases, n));
    let keys = [["1", "10"], ["1", "11"], ["2", "10"]];
    let ck_pool: [Option<[&str; 2]>; 4] = [None, Some(keys[0]), Some(keys[1]), Some(keys[2])];
    let paths = ["/w/a", "/w/b", "/w/b/", "/w/c"];
    let machines = ["M1", "M1", "M2"];
    let mut checkouts = Vec::new();
    let mut views = Vec::new();
    let mut order = 0;
    for i in 0..1 + rng.next(5) {
        let kid = format!("K{}", i + 1);
        let ok = pick(rng, &keys);
        let ck = pick(rng, &ck_pool);
        let project = format!("P{}", 1 + rng.next(3));
        let machine = pick(rng, &machines);
        let kind = pick(rng, &["primary", "primary", "unresolved", "folder"]);
        let birth = pick(rng, &["b1", "b2"]);
        let token = pick(rng, &[None, Some("T1"), Some("T2")]);
        checkouts.push(set(
            &base("checkout"),
            &[
                ("id", s(&kid)),
                ("project", s(&project)),
                ("machine", s(machine)),
                ("kind", s(kind)),
                ("object_device", s(ok[0])),
                ("object_inode", s(ok[1])),
                ("object_birth", s(birth)),
                ("common_device", ostr(ck.map(|c| c[0]))),
                ("common_inode", ostr(ck.map(|c| c[1]))),
                ("token", ostr(token)),
            ],
        ));
        for _ in 0..rng.next(3) {
            order += 1;
            let path = pick(rng, &paths);
            let vm = pick(rng, &machines);
            views.push(set(
                &base("view"),
                &[
                    ("checkout", s(&kid)),
                    ("machine", s(vm)),
                    ("path", s(path)),
                    ("seen_order", PyValue::int(order)),
                ],
            ));
        }
    }
    let mut files = Vec::new();
    if rng.next(2) == 1 {
        let p = format!("P{}", 1 + rng.next(3));
        files.push(PyValue::Dict(vec![
            (s("file_id"), s("F1")),
            (s("project"), s(&p)),
            (s("evidence"), s("e")),
        ]));
    }
    let mut witnesses = Vec::new();
    for p in ["P1", "P2", "P3"] {
        if rng.next(2) == 1 {
            witnesses.push(PyValue::Dict(vec![
                (s("project"), s(p)),
                (s("commit_id"), s(&"a".repeat(40))),
            ]));
        }
    }
    let root = pick(rng, &paths);
    let ok = pick(rng, &ck_pool);
    let ck = pick(rng, &ck_pool);
    let token = pick(rng, &[None, Some("T1"), Some("T2"), Some("")]);
    let head = pick(rng, &[None, Some("h")]);
    let mf = pick(rng, &[None, Some("m")]);
    let files_here = if rng.next(2) == 1 {
        l(vec![l(vec![
            s("F1"),
            s("n"),
            s(root),
            PyValue::Bool(false),
            PyValue::None,
        ])])
    } else {
        l(Vec::new())
    };
    let loc = PyValue::Dict(vec![
        (s("r"), s(root)),
        (s("cwd"), s(root)),
        (
            s("o"),
            ok.map_or(PyValue::None, |k| l(vec![s(k[0]), s(k[1]), s("b1")])),
        ),
        (
            s("c"),
            ck.map_or(PyValue::None, |k| l(vec![s(k[0]), s(k[1]), PyValue::None])),
        ),
        (s("t"), ostr(token)),
        (s("h"), ostr(head)),
        (s("mf"), ostr(mf)),
        (s("files"), files_here),
    ]);
    let projects: Vec<PyValue> = ["P1", "P2", "P3"]
        .iter()
        .map(|p| {
            set(
                &base("project"),
                &[("id", s(p)), ("name", s(&p.to_lowercase()))],
            )
        })
        .collect();
    let table = |rows: Vec<PyValue>| enc(&l(rows));
    let tables = PyValue::Dict(vec![
        (s("projects"), table(projects)),
        (s("checkouts"), table(checkouts)),
        (s("checkout_views"), table(views)),
        (s("project_files"), table(files)),
        (s("project_witnesses"), table(witnesses)),
    ]);
    PyValue::Dict(vec![
        (s("f"), s("plan")),
        (s("tables"), tables),
        (s("loc"), loc),
    ])
}

/// The SHA-256 of the drawn plans' answers and calls, as `_digest_row`
/// takes it.
pub fn digest(answers: Vec<PyValue>) -> String {
    let options = DumpOptions {
        sort_keys: true,
        item_separator: ",",
        key_separator: ":",
        ..DumpOptions::DEFAULT
    };
    let text = json::dumps(&l(answers), options).expect("dumps");
    let mut h = Sha256::new();
    h.update(unicode::to_string(&text).expect("ASCII").as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The paths and states a live map holds, by path.
pub fn live_paths(m: &Model) -> Vec<(PyStr, PyStr)> {
    let mut out: Vec<(PyStr, PyStr)> = m
        .live_held()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.path.clone(), v.clone()))
        .collect();
    out.sort();
    out
}
