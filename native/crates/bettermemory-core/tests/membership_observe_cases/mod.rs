//! The spelling of `membership_observe.jsonl`
//! (`tests/contract/gen_membership_observe.py`): the recording store of
//! `membership_sight_cases`, the stub history reader that also lists a
//! commit's blobs, the recording token writer and the stub rejoin, each
//! case run against the native `Membership::observe`.

#![allow(dead_code)]

use std::collections::BTreeSet;
use std::rc::Rc;

use bettermemory_core::capture::location::Location;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::membership::sight::SightReads;
use bettermemory_core::membership::{LivenessSeam, Membership, Options, Result2, TokenWriter};
use bettermemory_core::membership_records::records::{Checkout, HistoryReader};
use bettermemory_core::membership_rows::{checkout_from, checkout_row, view_from};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, lower, to_string};

use super::common::membership_core::{raised, tables_of, Fake};
use super::common::membership_rows::{enc, field, int, list, name};
use super::sight::{history_order, kv, location, log_rows, text, SightStore};

pub type Model = Membership<SightStore>;

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn l(items: Vec<PyValue>) -> PyValue {
    PyValue::List(items)
}

fn st(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn strs(v: &[PyStr]) -> PyValue {
    l(v.iter().map(|x| st(x)).collect())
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

fn flag(case: &PyValue, key: &str) -> bool {
    case.get(key) == Some(&PyValue::Bool(true))
}

/// `_Reader`: each read logged into the store's log, answered from the
/// case's spec.
pub struct Reader {
    pub spec: PyValue,
    pub store: Rc<Fake>,
}

impl Reader {
    fn note(&self, entry: Vec<PyValue>) {
        self.store.0.borrow_mut().log.push(l(entry));
    }
    fn some(&self, key: &str, ids: &[PyStr]) -> BTreeSet<PyStr> {
        let have = texts(self.spec.get(key));
        ids.iter().filter(|i| have.contains(i)).cloned().collect()
    }
    fn by(&self, key: &str, commit: &[u32]) -> Option<&PyValue> {
        self.spec
            .get(key)?
            .get(&to_string(commit).expect("an ASCII commit"))
    }
}

impl<E> HistoryReader<E> for Reader {
    fn holds(&self, commits: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        self.note(vec![s("holds"), strs(commits)]);
        Ok(self.some("holds", commits))
    }
    fn holds_objects(&self, ids: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        self.note(vec![s("objects"), strs(ids)]);
        Ok(self.some("objects", ids))
    }
    fn fingerprint(&self, commit: &[u32]) -> Result2<Option<PyStr>, E> {
        self.note(vec![s("fingerprint"), st(commit)]);
        Ok(match self.by("fp", commit) {
            Some(PyValue::Str(t)) => Some(t.clone()),
            _ => None,
        })
    }
    fn parents(&self, commit: &[u32]) -> Result2<Vec<PyStr>, E> {
        self.note(vec![s("parents"), st(commit)]);
        Ok(texts(self.by("parents", commit)))
    }
    fn reachable_among(
        &self,
        commits: &[PyStr],
    ) -> Result2<
        (
            std::collections::BTreeMap<PyStr, BTreeSet<PyStr>>,
            Option<bool>,
        ),
        E,
    > {
        self.note(vec![s("reachable_among"), strs(commits)]);
        let reach = commits
            .iter()
            .map(|c| {
                let c = lower(c);
                let from = texts(self.by("reach", &c)).into_iter().collect();
                (c, from)
            })
            .collect();
        Ok((reach, None))
    }
    fn blobs(&self, commit: &[u32]) -> Result2<Vec<PyStr>, E> {
        self.note(vec![s("blobs"), st(commit)]);
        Ok(texts(self.by("blobs", commit)))
    }
}

/// The recording token writer: the checkout it is given logged, the
/// case's write answered.
fn writer(spec: &PyValue, store: Rc<Fake>) -> TokenWriter {
    let spec = spec.clone();
    Box::new(move |k: &Checkout| {
        store.0.borrow_mut().log.push(l(vec![
            s("writer"),
            kv(k),
            opt(k.token.as_deref()),
            st(&k.token_status),
        ]));
        let id = to_string(&k.id).expect("an ASCII id");
        Ok(spec.get(&id).map(|w| {
            let w = list(w);
            (opt_text(Some(&w[0])), text(&w[1]))
        }))
    })
}

/// The model `_run` builds over the case's tables, failure and writer.
pub fn model(case: &PyValue) -> Model {
    let tables = tables_of(case.get("tables").unwrap_or(&PyValue::Dict(Vec::new())));
    let fail = match case.get("fail") {
        Some(PyValue::List(f)) => Some((name(&f[0]), int(&f[1]) as usize)),
        _ => None,
    };
    let fake = Rc::new(Fake::new(tables, fail, false));
    let token_writer = case.get("writer").map(|w| writer(w, Rc::clone(&fake)));
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    Membership::new(
        SightStore {
            inner: fake,
            log: log_rows(case),
        },
        cps("M1"),
        Options {
            liveness: LivenessSeam::Given(Box::new(|_, _| cps("live"))),
            token_writer,
            now: Box::new(move || dt),
            session: None,
        },
    )
}

/// `_sighting(case, reader)`: the ladder's sighting with the case's
/// branch, token status, tracked flag and ref tips.
pub fn sighting(case: &PyValue) -> (Location, Vec<PyStr>) {
    let (mut loc, keys) = location(case);
    if let Some(ex) = case.get("ex") {
        loc.branch = opt_text(ex.get("b"));
        if let Some(ts) = opt_text(ex.get("ts")) {
            loc.token_status = ts;
        }
        loc.file_tracked = match ex.get("ft") {
            Some(PyValue::Bool(b)) => Some(*b),
            _ => None,
        };
        loc.ref_tips = texts(ex.get("tips"));
    }
    (loc, keys)
}

/// `_from_tables(tables, k)`: the checkout observed, read from the case's
/// tables before the model runs.
pub fn observed(case: &PyValue) -> Checkout {
    let tables = tables_of(case.get("tables").unwrap_or(&PyValue::Dict(Vec::new())));
    let kid = case.get("k").map_or_else(|| cps("K1"), text);
    let row = tables["checkouts"]
        .iter()
        .find(|r| r.get("id") == Some(&PyValue::Str(kid.clone())))
        .expect("the checkout observed");
    let views: Vec<_> = tables
        .get("checkout_views")
        .map(|vs| {
            vs.iter()
                .filter(|v| v.get("checkout") == Some(&PyValue::Str(kid.clone())))
                .map(|v| view_from(v).expect("a view"))
                .collect()
        })
        .unwrap_or_default();
    checkout_from(row, &views).expect("a checkout")
}

/// The case's answer, run on `m`, with `edit` applied to the checkout
/// observed and the sighting first (the kills test's mutations).
pub fn answer_with(
    m: &mut Model,
    case: &PyValue,
    edit: &dyn Fn(&mut Checkout, &mut Location),
) -> PyValue {
    let (mut loc, keys) = sighting(case);
    let mut k = observed(case);
    edit(&mut k, &mut loc);
    let order = history_order(case);
    let reader = case
        .get("history")
        .filter(|h| **h != PyValue::None)
        .map(|spec| Reader {
            spec: spec.clone(),
            store: Rc::clone(&m.store().inner),
        });
    let reads = SightReads {
        history: reader.as_ref().map(|r| r as &dyn HistoryReader<_>),
        git: None,
        remote_order: &keys,
        order: &order,
    };
    let lines = texts(case.get("rejoin"));
    let given = k.clone();
    let mut rejoin = |m: &mut Model, kk: &Checkout, at: &Location, tenant: Option<&[u32]>| {
        assert_eq!(*kk, given, "rejoin is given the checkout as given");
        assert_eq!(at.cwd, loc.cwd);
        m.store().note(l(vec![s("rejoin"), opt(tenant)]));
        Ok(lines.clone())
    };
    let tenant = opt_text(case.get("tenant"));
    let got = m.observe(
        k,
        &loc,
        tenant.as_deref(),
        flag(case, "first"),
        flag(case, "strict"),
        reads,
        &mut rejoin,
    );
    match got {
        Ok((k, lines)) => enc(&l(vec![
            checkout_row(&k),
            strs(&lines),
            opt(m.remint().map(Vec::as_slice)),
        ])),
        Err(e) => raised(&e),
    }
}

/// The case's answer and calls, spelled as the file spells them.
pub fn run(case: &PyValue) -> (PyValue, PyValue) {
    run_with(case, &|_, _| {})
}

/// [`run`] with the checkout observed and the sighting edited first.
pub fn run_with(case: &PyValue, edit: &dyn Fn(&mut Checkout, &mut Location)) -> (PyValue, PyValue) {
    let mut m = model(case);
    let o = answer_with(&mut m, case, edit);
    let calls = enc(&PyValue::List(m.store().inner.0.borrow().log.clone()));
    (o, calls)
}

/// The case's answer (spelled) and its calls as the store logged them,
/// not spelled, so a long text reads whole.
pub fn raw_run(
    case: &PyValue,
    edit: &dyn Fn(&mut Checkout, &mut Location),
) -> (PyValue, Vec<PyValue>) {
    let mut m = model(case);
    let o = answer_with(&mut m, case, edit);
    let log = m.store().inner.0.borrow().log.clone();
    (o, log)
}

/// The rows of `table` in the store after the case ran with `edit`.
pub fn rows_after(
    case: &PyValue,
    edit: &dyn Fn(&mut Checkout, &mut Location),
    table: &str,
) -> Vec<PyValue> {
    let mut m = model(case);
    answer_with(&mut m, case, edit);
    let st = m.store().inner.0.borrow();
    st.tables.get(table).cloned().unwrap_or_default()
}

/// Every case of the file, expanded over the header's base rows.
pub fn cases() -> Vec<PyValue> {
    let all = super::common::membership_rows::lines("membership_observe.jsonl");
    let bases = field(&all[0], "base").clone();
    all.iter()
        .skip(1)
        .map(|raw| super::heal::expand(raw, &bases))
        .collect()
}
