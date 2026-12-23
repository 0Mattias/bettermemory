//! The spelling of `membership_ask.jsonl`
//! (`tests/contract/gen_membership_ask.py`): the recording store of
//! `membership_sight_cases` with a liveness that logs each read, the
//! sighting with its token status and manifest, each case run against
//! the native `_content_candidates`, `_ask`, `_new` and `_display_name`
//! with `_observe` and `_caller` the sight harness's stub rungs, and the
//! drawn calls of `_content_candidates`.

#![allow(dead_code)]

use std::rc::Rc;

use bettermemory_core::capture::location::Location;
use bettermemory_core::capture::Manifest;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::membership::sight::{Ask, Sight};
use bettermemory_core::membership::{LivenessSeam, Membership, Options};
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

use super::common::membership_core::{raised, tables_of, Fake};
use super::common::membership_rows::{dec, enc, field, int, list, name, Lcg};
use super::ladder;
use super::membership_sight_cases::{l, s, text, SightStore, Stubs};

pub type Model = Membership<SightStore>;

fn st(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn opt(v: Option<&[u32]>) -> PyValue {
    v.map_or(PyValue::None, st)
}

fn texts(v: Option<&PyValue>) -> Vec<PyStr> {
    v.map_or_else(Vec::new, |v| list(v).iter().map(text).collect())
}

fn opt_text(v: Option<&PyValue>) -> Option<PyStr> {
    match v {
        Some(PyValue::Str(t)) => Some(t.clone()),
        _ => None,
    }
}

/// `_location(spec)`: `_loc` of the ladder with the token status `ts`
/// (`present` by default) and the manifest `me` (`[name, [[path,
/// size], ...]]`).
pub fn location(spec: &PyValue) -> Location {
    let mut loc = ladder::location(spec);
    if let Some(ts) = opt_text(spec.get("ts")) {
        loc.token_status = ts;
    }
    loc.manifest = match spec.get("me") {
        None | Some(PyValue::None) => None,
        Some(me) => {
            let me = list(me);
            Some(Manifest {
                name: text(&me[0]),
                entries: list(&me[1])
                    .iter()
                    .map(|e| {
                        let e = list(e);
                        (text(&e[0]), int(&e[1]).to_string())
                    })
                    .collect(),
            })
        }
    };
    loc
}

/// The model `_run` builds: the case's tables and failure, the clock
/// fixed, and a liveness that logs `["liveness", checkout, path]` and
/// answers the case's state for the path (`gone` where none is given),
/// the path matched by its code points.
pub fn model(case: &PyValue) -> Model {
    let tables = tables_of(case.get("tables").unwrap_or(&PyValue::Dict(Vec::new())));
    let fail = match case.get("fail") {
        Some(PyValue::List(f)) => Some((name(&f[0]), int(&f[1]) as usize)),
        _ => None,
    };
    let states = case
        .get("states")
        .cloned()
        .unwrap_or(PyValue::Dict(Vec::new()));
    let inner = Rc::new(Fake::new(tables, fail, false));
    let logged = Rc::clone(&inner);
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    Membership::new(
        SightStore {
            inner,
            log: Vec::new(),
        },
        cps("M1"),
        Options {
            liveness: LivenessSeam::Given(Box::new(move |k: &Checkout, v: &View| {
                logged
                    .0
                    .borrow_mut()
                    .log
                    .push(l(vec![s("liveness"), st(&k.id), st(&v.path)]));
                // Keyed by code points, so a path past ASCII or with a
                // lone surrogate finds its state as the reference's dict does.
                let PyValue::Dict(items) = &states else {
                    panic!("states are a mapping")
                };
                match items.iter().find(|(p, _)| *p == st(&v.path)) {
                    Some((_, PyValue::Str(t))) => t.clone(),
                    _ => cps("gone"),
                }
            })),
            token_writer: None,
            now: Box::new(move || dt),
            session: None,
        },
    )
}

/// The case's answer as the generator spells it, run on `m`.
pub fn answer(m: &mut Model, case: &PyValue) -> PyValue {
    let loc = location(case.get("loc").unwrap_or(&PyValue::Dict(Vec::new())));
    let tenant = opt_text(case.get("tenant"));
    let tenant = tenant.as_deref();
    let f = name(field(case, "f"));
    match f.as_str() {
        "name" => return st(&m.display_name(&loc)),
        "content" => {
            return match m.content_candidates(&loc, tenant) {
                Ok(c) => enc(&l(c.iter().map(|x| st(x)).collect())),
                Err(e) => raised(&e),
            };
        }
        _ => {}
    }
    let enclosing = texts(case.get("enclosing"));
    let lines = texts(case.get("lines"));
    let apart = texts(case.get("apart"));
    let mut rungs = Stubs {
        content: Vec::new(),
    };
    let got = if f == "ask" {
        let pids = texts(case.get("pids"));
        let witnesses: Vec<(PyStr, Vec<PyStr>)> = case
            .get("witnesses")
            .map(|w| {
                list(w)
                    .iter()
                    .map(|p| {
                        let p = list(p);
                        (text(&p[0]), texts(Some(&p[1])))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let reason = text(field(case, "reason"));
        let evidence = opt_text(case.get("evidence")).unwrap_or_default();
        m.ask(
            &mut rungs,
            &loc,
            Ask {
                pids: &pids,
                witnesses: &witnesses,
                reason: &reason,
                evidence: &evidence,
                enclosing: &enclosing,
                tenant,
                lines: &lines,
            },
        )
    } else {
        m.new_project(&mut rungs, &loc, &enclosing, tenant, &lines, &apart)
    };
    match got {
        Ok(r) => enc(&l(vec![
            st(&r.outcome),
            opt(r.project.as_deref()),
            opt(r.checkout.as_deref()),
            st(&r.rule),
        ])),
        Err(Sight::Model(e)) => raised(&e),
        Err(Sight::Need(n)) => panic!("no rung here wants git's reading: {n:?}"),
    }
}

/// The inputs `_lossless` writes in `gen_membership_ask.py`.
const TEXTS: [&str; 9] = [
    "loc",
    "states",
    "tenant",
    "pids",
    "witnesses",
    "reason",
    "evidence",
    "enclosing",
    "lines",
];

/// `_lossless` read back: `{"$c": code points}` a text, `{"$d": pairs}`
/// a mapping, every other value as it is with its parts read back.
fn lossless(v: &PyValue) -> PyValue {
    match v {
        PyValue::List(items) => PyValue::List(items.iter().map(lossless).collect()),
        PyValue::Dict(items) => match items.as_slice() {
            [(k, PyValue::List(cs))] if *k == s("$c") => {
                PyValue::Str(cs.iter().map(|c| int(c) as u32).collect())
            }
            [(k, PyValue::List(pairs))] if *k == s("$d") => PyValue::Dict(
                pairs
                    .iter()
                    .map(|p| (lossless(&list(p)[0]), lossless(&list(p)[1])))
                    .collect(),
            ),
            _ => PyValue::Dict(
                items
                    .iter()
                    .map(|(k, x)| (k.clone(), lossless(x)))
                    .collect(),
            ),
        },
        other => other.clone(),
    }
}

/// The case with its inputs read back from `_lossless`.
fn read_back(case: &PyValue) -> PyValue {
    let PyValue::Dict(items) = case else {
        panic!("a case is a mapping")
    };
    PyValue::Dict(
        items
            .iter()
            .map(|(k, v)| {
                let text = matches!(k, PyValue::Str(t) if TEXTS.iter().any(|x| cps(x) == *t));
                (k.clone(), if text { lossless(v) } else { v.clone() })
            })
            .collect(),
    )
}

/// The case's answer and calls, spelled as the file spells them.
pub fn run(case: &PyValue) -> (PyValue, PyValue) {
    let case = &read_back(case);
    let mut m = model(case);
    let o = answer(&mut m, case);
    let calls = enc(&PyValue::List(m.store().inner.0.borrow().log.clone()));
    (o, calls)
}

// -- the drawn calls --------------------------------------------------------------------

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

fn entries(n: usize) -> PyValue {
    l((0..n)
        .map(|i| l(vec![s(&format!("f{i}")), PyValue::int(i as i128)]))
        .collect())
}

/// `_mf(entries, name)`.
fn mf(n: usize, name_: &str) -> PyValue {
    PyValue::Dict(vec![(s("name"), s(name_)), (s("entries"), entries(n))])
}

fn stamp(name_: &str, numbers: [i128; 4]) -> PyValue {
    let mut out = vec![s(name_)];
    out.extend(numbers.into_iter().map(PyValue::int));
    l(out)
}

/// `_drawn(rng)`: one `_content_candidates` call drawn as the generator
/// draws it, over the header's base rows.
pub fn drawn(rng: &mut Lcg, bases: &PyValue) -> PyValue {
    let base = |n: &str| dec(field(bases, n));
    let pool = ["P1", "P2", "P3", "P4"];
    let manifests = [
        PyValue::None,
        mf(10, "r"),
        mf(9, "r"),
        mf(5, "r"),
        mf(0, "r"),
        mf(0, "s"),
    ];
    let stamps = [
        l(Vec::new()),
        l(vec![stamp("description", [1, 2, 3, 4])]),
        l(vec![stamp("exclude", [5, 6, 7, 8])]),
    ];
    let tenants = [PyValue::None, PyValue::None, s("away")];
    let machines = ["M1", "M1", "M2"];
    let mut projects = Vec::new();
    for p in pool {
        let mut cols = vec![
            ("id", s(p)),
            ("name", s(&p.to_lowercase())),
            ("tenant", tenants[rng.next(3)].clone()),
        ];
        if p == "P4" && rng.next(2) == 1 {
            cols.push(("merged_into", s("P1")));
        }
        projects.push(set(&base("project"), &cols));
    }
    let mut witnesses = Vec::new();
    for (i, p) in pool.iter().enumerate() {
        if rng.next(4) == 0 {
            witnesses.push(PyValue::Dict(vec![
                (s("project"), s(p)),
                (s("commit_id"), s(&"a".repeat(40))),
                (s("arrival"), PyValue::int(i as i128 + 1)),
                (s("fingerprint"), PyValue::None),
            ]));
        }
    }
    let mut checkouts = Vec::new();
    let mut views = Vec::new();
    let mut states = PyValue::Dict(Vec::new());
    for n in 0..rng.next(5) {
        let kid = format!("K{}", n + 1);
        let own = format!("/w/{kid}");
        let path = ["/w/r", "/w/o", own.as_str()][rng.next(3)].to_string();
        let project = pool[rng.next(4)];
        let machine = machines[rng.next(3)];
        let kind = ["primary", "primary", "unresolved"][rng.next(3)];
        let manifest = manifests[rng.next(6)].clone();
        let stamps_json = stamps[rng.next(3)].clone();
        checkouts.push(set(
            &base("checkout"),
            &[
                ("id", s(&kid)),
                ("project", s(project)),
                ("machine", s(machine)),
                ("kind", s(kind)),
                ("manifest_json", manifest),
                ("stamps_json", stamps_json),
            ],
        ));
        views.push(set(
            &base("view"),
            &[
                ("checkout", s(&kid)),
                ("machine", s(machines[rng.next(3)])),
                ("path", s(&path)),
                ("seen_order", PyValue::int(n as i128 + 1)),
            ],
        ));
        let state = ["gone", "live", "live_legacy"][rng.next(3)];
        states = set(&states, &[(path.as_str(), s(state))]);
    }
    let mut loc = vec![(s("s"), stamps[rng.next(3)].clone())];
    if let PyValue::Dict(me) = &manifests[rng.next(6)] {
        loc.push((s("me"), l(vec![me[0].1.clone(), me[1].1.clone()])));
    }
    if rng.next(5) == 0 {
        loc.push((s("h"), s("h")));
    }
    let token = [None, None, None, Some(""), Some("T1")][rng.next(5)];
    loc.push((s("t"), token.map_or(PyValue::None, s)));
    let tenant = tenants[rng.next(3)].clone();
    let table = |rows: Vec<PyValue>| enc(&l(rows));
    let tables = PyValue::Dict(vec![
        (s("checkout_views"), table(views)),
        (s("checkouts"), table(checkouts)),
        (s("project_witnesses"), table(witnesses)),
        (s("projects"), table(projects)),
    ]);
    PyValue::Dict(vec![
        (s("f"), s("content")),
        (s("tables"), tables),
        (s("loc"), PyValue::Dict(loc)),
        (s("states"), states),
        (s("tenant"), tenant),
    ])
}
