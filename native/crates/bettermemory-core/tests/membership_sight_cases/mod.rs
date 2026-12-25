//! The spelling of `membership_sight.jsonl`
//! (`tests/contract/gen_membership_sight.py`): the recording store whose
//! membership log filters the case's rows by kinds and checkout, the stub
//! history reader, the stub rungs (`_ask`, `_new`, `_content_candidates`,
//! `_observe`, `_caller`) that log their arguments into the store's log,
//! each case run against the native model, and the drawn sightings.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use bettermemory_core::capture::location::{Location, ObjectKey};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::json;
use bettermemory_core::log::LogRow;
use bettermemory_core::membership::history::HistoryOrder;
use bettermemory_core::membership::shared_heal::MembershipLog;
use bettermemory_core::membership::sight::{Ask, Call, Sight, SightReads, SightRungs, Witnesses};
use bettermemory_core::membership::{
    Error, LivenessSeam, Membership, MembershipStore, Options, Query, Result2, Written,
};
use bettermemory_core::membership_records::records::{
    Checkout, HistoryReader, IndependentReader, View,
};
use bettermemory_core::membership_rows::Tally;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::{cps, lower, to_string};

use super::common::membership_core::{raised, tables_of, Fake};
use super::common::membership_rows::{dec, enc, field, int, list, name, Lcg};
use super::ladder;

pub type Model = Membership<SightStore>;

pub fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

pub fn l(items: Vec<PyValue>) -> PyValue {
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

pub fn text(v: &PyValue) -> PyStr {
    match v {
        PyValue::Str(t) => t.clone(),
        other => panic!("a string, not {other:?}"),
    }
}

fn texts(v: Option<&PyValue>) -> Vec<PyStr> {
    v.map_or_else(Vec::new, |v| list(v).iter().map(text).collect())
}

/// No case reads a declared scope.
impl bettermemory_core::membership::queries::ScopeReader for SightStore {
    fn declared_scopes(
        &self,
        _: &[PyStr],
    ) -> Result<std::collections::HashMap<PyStr, Vec<PyStr>>, PyStr> {
        Ok(std::collections::HashMap::new())
    }
}

/// `_SightStub`: the recording store, the case's log rows read as
/// `Store.membership_log` reads them.
pub struct SightStore {
    pub inner: Rc<Fake>,
    pub log: Vec<LogRow>,
}

impl SightStore {
    pub fn note(&self, entry: PyValue) {
        self.inner.0.borrow_mut().log.push(entry);
    }

    /// Counts a call of `method` and raises at the n-th one a case's
    /// `fail` names, as the reference stub's `_note` does.
    fn count(&self, method: &str) -> Result<(), PyStr> {
        let mut st = self.inner.0.borrow_mut();
        let n = st.calls.entry(method.to_string()).or_insert(0);
        *n += 1;
        let n = *n;
        if st
            .fail
            .as_ref()
            .is_some_and(|(m, at)| m == method && *at == n)
        {
            return Err(cps("injected"));
        }
        Ok(())
    }
}

impl MembershipStore for SightStore {
    type Error = PyStr;
    fn in_batch(&self) -> bool {
        self.inner.in_batch()
    }
    fn batch<T>(&self, f: &mut dyn FnMut() -> Result<T, Error<PyStr>>) -> Result<T, Error<PyStr>> {
        self.inner.batch(f)
    }
    fn put_membership(&self, k: &[u32], r: &PyValue, s: Option<&[u32]>) -> Result<Written, PyStr> {
        self.inner.put_membership(k, r, s)
    }
    fn delete_membership(
        &self,
        k: &[u32],
        r: &PyValue,
        s: Option<&[u32]>,
    ) -> Result<Written, PyStr> {
        self.inner.delete_membership(k, r, s)
    }
    fn record_membership(
        &self,
        k: &[u32],
        p: &PyValue,
        s: Option<&[u32]>,
    ) -> Result<Written, PyStr> {
        self.inner.record_membership(k, p, s)
    }
    fn membership_rows(&self, table: &str, q: &Query) -> Result<Vec<PyValue>, PyStr> {
        self.inner.membership_rows(table, q)
    }
    fn next_membership_id(&self, table: &str, prefix: &str) -> Result<PyStr, PyStr> {
        self.inner.next_membership_id(table, prefix)
    }
    fn next_membership_number(&self, table: &str, column: &str) -> Result<i64, PyStr> {
        self.inner.next_membership_number(table, column)
    }
}

impl MembershipLog for SightStore {
    fn membership_log(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
    ) -> Result<Vec<LogRow>, PyStr> {
        self.note(l(vec![
            s("log"),
            kinds.map_or(PyValue::None, |ks| l(ks.iter().map(|k| s(k)).collect())),
            opt(checkout),
        ]));
        self.count("log")?;
        Ok(self
            .log
            .iter()
            .filter(|r| kinds.is_none_or(|ks| ks.contains(&r.kind.as_str())))
            .filter(|r| {
                checkout.is_none_or(|c| {
                    json::loads(&cps(&r.payload))
                        .ok()
                        .and_then(|p| p.get("checkout").cloned())
                        == Some(st(c))
                })
            })
            .cloned()
            .collect())
    }
}

/// The alias rule's memos are the process's: the wired cases of one
/// binary take turns.
pub fn memo_turn() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(|p| p.into_inner())
}

/// `_WiredStub`: the store as the alias rule reads it. The memo identity
/// is the store object's address, as the reference keys by the object;
/// the wired cases clear the memos before each store is made.
impl bettermemory_core::membership_alias::AliasLog for SightStore {
    fn store_id(&self) -> PyStr {
        cps("S1")
    }
    fn memo_id(&self) -> u64 {
        Rc::as_ptr(&self.inner) as usize as u64
    }
    fn committed_seq(&self) -> Option<i64> {
        self.note(l(vec![s("committed")]));
        let _ = self.count("committed");
        None
    }
    fn membership_log_since(
        &self,
        kinds: &[&str],
        since_seq: i64,
        each: &mut dyn FnMut(LogRow) -> std::ops::ControlFlow<()>,
    ) -> Result<(), PyStr> {
        self.note(l(vec![
            s("log"),
            l(kinds.iter().map(|k| s(k)).collect()),
            PyValue::None,
        ]));
        self.count("log")?;
        for r in &self.log {
            if r.seq > since_seq && kinds.contains(&r.kind.as_str()) && each(r.clone()).is_break() {
                break;
            }
        }
        Ok(())
    }
}

/// `_Objects` (and `_GitReader`): each read logged, answered from the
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
        Ok({
            self.note(vec![s("holds"), strs(commits)]);
            self.some("holds", commits)
        })
    }
    fn holds_objects(&self, ids: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        Ok({
            self.note(vec![s("objects"), strs(ids)]);
            self.some("objects", ids)
        })
    }
    fn fingerprint(&self, commit: &[u32]) -> Result2<Option<PyStr>, E> {
        Ok({
            self.note(vec![s("fingerprint"), st(commit)]);
            match self.by("fp", commit) {
                Some(PyValue::Str(t)) => Some(t.clone()),
                _ => None,
            }
        })
    }
    fn parents(&self, commit: &[u32]) -> Result2<Vec<PyStr>, E> {
        Ok({
            self.note(vec![s("parents"), st(commit)]);
            texts(self.by("parents", commit))
        })
    }
    fn reachable_among(
        &self,
        commits: &[PyStr],
    ) -> Result2<(BTreeMap<PyStr, BTreeSet<PyStr>>, Option<bool>), E> {
        Ok({
            self.note(vec![s("reachable_among"), strs(commits)]);
            let reach = commits
                .iter()
                .map(|c| {
                    let c = lower(c);
                    let from = texts(self.by("reach", &c)).into_iter().collect();
                    (c, from)
                })
                .collect();
            let bounded = match self.spec.get("bounded") {
                Some(PyValue::Bool(b)) => Some(*b),
                _ => None,
            };
            (reach, bounded)
        })
    }
    fn blobs(&self, _: &[u32]) -> Result2<Vec<PyStr>, E> {
        panic!("no first sighting lists a commit's blobs")
    }
}

impl<E> IndependentReader<E> for Reader {
    fn independent(&self, _: &[PyStr]) -> Result2<Option<BTreeSet<PyStr>>, E> {
        panic!("the model reads git's answer from its ancestry")
    }
}

fn key(k: Option<&ObjectKey>) -> PyValue {
    k.map_or(PyValue::None, |k| {
        l(vec![st(&k.device), st(&k.inode), opt(k.birth.as_deref())])
    })
}

/// `_kv(k)`.
pub fn kv(k: &Checkout) -> PyValue {
    l(vec![
        st(&k.id),
        st(&k.project),
        st(&k.kind),
        key(k.object_key.as_ref()),
        key(k.common_object_key.as_ref()),
        opt(k.git_dir.as_deref()),
    ])
}

/// `_wit(w)`.
pub fn wit(w: &Witnesses) -> PyValue {
    l(w.iter().map(|(p, c)| l(vec![st(p), strs(c)])).collect())
}

fn strs_of(v: &[PyStr]) -> PyValue {
    strs(v)
}

fn resolution(
    outcome: &str,
    project: Option<&[u32]>,
    checkout: Option<&[u32]>,
    rule: &[u32],
) -> Resolution {
    Resolution {
        outcome: cps(outcome),
        project: project.map(<[u32]>::to_vec),
        checkout: checkout.map(<[u32]>::to_vec),
        rule: rule.to_vec(),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain: Vec::new(),
        tenant: None,
        lines: Vec::new(),
        rows: Vec::new(),
        remint_token: false,
    }
}

/// The stub rungs: each logs its arguments into the store's log and
/// answers a fixed value.
pub struct Stubs {
    pub content: Vec<PyStr>,
}

type R<T> = Result<T, Sight<PyStr>>;

impl SightRungs<SightStore> for Stubs {
    fn ask(&mut self, m: &mut Model, _: &Location, a: Ask<'_>) -> R<Resolution> {
        m.store().note(l(vec![
            s("ask"),
            strs_of(a.pids),
            wit(a.witnesses),
            st(a.reason),
            st(a.evidence),
            strs_of(a.enclosing),
            opt(a.tenant),
            strs_of(a.lines),
        ]));
        let mut rule = cps("ask:");
        rule.extend_from_slice(a.reason);
        Ok(resolution("ask", None, None, &rule))
    }
    fn new_project(
        &mut self,
        m: &mut Model,
        _: &Location,
        enclosing: &[PyStr],
        tenant: Option<&[u32]>,
        lines: &[PyStr],
        apart: &[PyStr],
    ) -> R<Resolution> {
        m.store().note(l(vec![
            s("new"),
            strs_of(enclosing),
            opt(tenant),
            strs_of(lines),
            strs_of(apart),
        ]));
        Ok(resolution("new", None, None, &cps("new")))
    }
    fn content_candidates(
        &mut self,
        m: &mut Model,
        _: &Location,
        tenant: Option<&[u32]>,
    ) -> R<Vec<PyStr>> {
        m.store().note(l(vec![s("content"), opt(tenant)]));
        Ok(self.content.clone())
    }
    fn observe(
        &mut self,
        m: &mut Model,
        k: Checkout,
        _: &Location,
        tenant: Option<&[u32]>,
        first: bool,
        strict: bool,
    ) -> R<(Checkout, Vec<PyStr>)> {
        m.store().note(l(vec![
            s("observe"),
            kv(&k),
            opt(tenant),
            PyValue::Bool(first),
            PyValue::Bool(strict),
        ]));
        let mut line = cps("observed ");
        line.extend_from_slice(&k.id);
        Ok((k, vec![line]))
    }
    fn caller(&mut self, m: &mut Model, k: &Checkout, _: &Location, c: Call<'_>) -> R<Resolution> {
        m.store().note(l(vec![
            s("caller"),
            kv(k),
            st(c.rule),
            s(c.outcome),
            strs_of(c.enclosing),
            opt(c.tenant),
            strs_of(c.lines),
            opt(c.proposal),
            strs_of(c.candidates),
            c.witnesses.map_or(PyValue::None, wit),
        ]));
        Ok(resolution(c.outcome, Some(&k.project), Some(&k.id), c.rule))
    }
}

pub fn log_rows(case: &PyValue) -> Vec<LogRow> {
    case.get("log")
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
        .unwrap_or_default()
}

/// The model `_run` builds over the case's tables, log, failure and
/// liveness, with git's readings where the case gives them.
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
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    let mut m = Membership::new(
        SightStore {
            inner: Rc::new(Fake::new(tables, fail, false)),
            log: log_rows(case),
        },
        cps("M1"),
        Options {
            liveness: LivenessSeam::Given(Box::new(move |_: &Checkout, v: &View| {
                match states.get(&to_string(&v.path).expect("an ASCII path")) {
                    Some(PyValue::Str(t)) => t.clone(),
                    _ => cps("gone"),
                }
            })),
            token_writer: None,
            now: Box::new(move || dt),
            session: None,
        },
    );
    if let Some(asked) = case.get("ancestry") {
        m.ancestry = Some(
            list(asked)
                .iter()
                .map(|pair| {
                    let pair = list(pair);
                    let answer = match &pair[1] {
                        PyValue::None => None,
                        a => Some(texts(Some(a)).into_iter().collect()),
                    };
                    (texts(Some(&pair[0])), answer)
                })
                .collect(),
        );
    }
    m
}

/// The history order the case recorded (`_observed`).
pub fn history_order(case: &PyValue) -> HistoryOrder {
    let Some(order) = case.get("order") else {
        return HistoryOrder::default();
    };
    let by_commit = match order.get("projects_by_commit") {
        Some(PyValue::Dict(items)) => items
            .iter()
            .map(|(k, v)| (text(k), texts(Some(v))))
            .collect(),
        _ => BTreeMap::new(),
    };
    HistoryOrder {
        commits: texts(order.get("commits")),
        projects_by_commit: by_commit,
        projects_by_fingerprint: match order.get("projects_by_fingerprint") {
            Some(PyValue::Dict(items)) => items
                .iter()
                .map(|(k, v)| (text(k), texts(Some(v))))
                .collect(),
            _ => BTreeMap::new(),
        },
    }
}

/// `_location(case, reader)`: the remote keys and shallowness of the case.
pub fn location(case: &PyValue) -> (Location, Vec<PyStr>) {
    let mut loc = ladder::location(case.get("loc").unwrap_or(&PyValue::Dict(Vec::new())));
    let keys = texts(case.get("keys"));
    loc.remote_keys = keys.iter().cloned().collect();
    loc.shallow = case.get("shallow") == Some(&PyValue::Bool(true));
    (loc, keys)
}

fn opt_text(v: Option<&PyValue>) -> Option<PyStr> {
    match v {
        Some(PyValue::Str(t)) => Some(t.clone()),
        _ => None,
    }
}

fn pairs(v: Option<&PyValue>) -> Vec<(PyStr, Vec<PyStr>)> {
    v.map_or_else(Vec::new, |v| {
        list(v)
            .iter()
            .map(|p| {
                let p = list(p);
                (text(&p[0]), texts(Some(&p[1])))
            })
            .collect()
    })
}

/// The answer as the generator spells it, run on `m` with the rungs
/// `rungs`.
pub fn answer_with(
    m: &mut Model,
    rungs: &mut dyn SightRungs<SightStore>,
    case: &PyValue,
) -> PyValue {
    let (loc, keys) = location(case);
    let order = history_order(case);
    let reader = case
        .get("history")
        .filter(|h| **h != PyValue::None)
        .map(|spec| Reader {
            spec: spec.clone(),
            store: Rc::clone(&m.store().inner),
        });
    let git = case
        .get("history")
        .and_then(|h| h.get("git"))
        .is_some_and(|g| *g == PyValue::Bool(true));
    let reads = SightReads {
        history: reader.as_ref().map(|r| r as &dyn HistoryReader<_>),
        git: reader
            .as_ref()
            .filter(|_| git)
            .map(|r| r as &dyn IndependentReader<_>),
        remote_order: &keys,
        order: &order,
    };
    let enclosing = texts(case.get("enclosing"));
    let tenant = opt_text(case.get("tenant"));
    let got = if name(field(case, "f")) == "first" {
        let strict = case.get("strict") == Some(&PyValue::Bool(true));
        m.first_sight(rungs, &loc, &enclosing, tenant.as_deref(), strict, reads)
            .map(|(r, sup)| (r, PyValue::Bool(sup)))
    } else {
        let t = Tally {
            cands: pairs(case.get("cands"))
                .into_iter()
                .map(|(p, c)| (p, c.into_iter().collect()))
                .collect(),
            rekey: case.get("rekey").map_or_else(Vec::new, |v| {
                list(v)
                    .iter()
                    .map(|p| (text(&list(p)[0]), text(&list(p)[1])))
                    .collect()
            }),
            ..Tally::default()
        };
        let witnesses = pairs(case.get("witnesses"));
        let lines = texts(case.get("lines"));
        m.join(
            rungs,
            &loc,
            &text(field(case, "pid")),
            &t,
            &witnesses,
            &enclosing,
            tenant.as_deref(),
            &lines,
        )
        .map(|r| (r, PyValue::None))
    };
    match got {
        Ok((r, sup)) => enc(&l(vec![
            st(&r.outcome),
            opt(r.project.as_deref()),
            opt(r.checkout.as_deref()),
            st(&r.rule),
            sup,
        ])),
        Err(Sight::Need(n)) => PyValue::Dict(vec![(s("need"), strs(&n.commits))]),
        Err(Sight::Model(e)) => raised(&e),
    }
}

/// The case's answer and calls, spelled as the file spells them.
pub fn run(case: &PyValue) -> (PyValue, PyValue) {
    let mut m = model(case);
    let mut rungs = Stubs {
        content: texts(case.get("content")),
    };
    let o = answer_with(&mut m, &mut rungs, case);
    let calls = enc(&PyValue::List(m.store().inner.0.borrow().log.clone()));
    (o, calls)
}

// -- the drawn sightings ----------------------------------------------------------------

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

/// `_drawn(rng)`: one sighting drawn as the generator draws it, over the
/// header's base rows.
pub fn drawn(rng: &mut Lcg, bases: &PyValue) -> PyValue {
    let base = |n: &str| dec(field(bases, n));
    let pool = ["P1", "P2", "P3", "X1"];
    let mut remotes = Vec::new();
    for p in pool {
        if rng.next(2) == 1 {
            remotes.push(PyValue::Dict(vec![
                (s("project"), s(p)),
                (s("remote_key"), s("up")),
            ]));
        }
    }
    let mut witnesses = Vec::new();
    for (i, (p, c)) in pool[..3].iter().zip(["a", "b", "c"]).enumerate() {
        if rng.next(2) == 1 {
            witnesses.push(PyValue::Dict(vec![
                (s("project"), s(p)),
                (s("commit_id"), s(&c.repeat(40))),
                (s("arrival"), PyValue::int(i as i128 + 1)),
                (s("fingerprint"), PyValue::None),
            ]));
        }
    }
    let held = [None, Some("a"), Some("b"), Some("c")][rng.next(4)];
    let born = rng.next(2) == 1;
    let mut files = Vec::new();
    if rng.next(2) == 1 {
        files.push(PyValue::Dict(vec![
            (s("file_id"), s("F1")),
            (s("project"), s(pool[rng.next(4)])),
            (s("evidence"), s("e")),
        ]));
    }
    let here_file = rng.next(2) == 1;
    let token = [None, Some("T1"), Some("")][rng.next(3)];
    let mut checkouts = Vec::new();
    let mut views = Vec::new();
    let mut states = Vec::new();
    let view = |kid: &str, path: &str, order: i128| {
        set(
            &base("view"),
            &[
                ("checkout", s(kid)),
                ("machine", s("M1")),
                ("path", s(path)),
                ("seen_order", PyValue::int(order)),
            ],
        )
    };
    if rng.next(2) == 1 {
        let project = pool[rng.next(4)];
        let machine = ["M1", "M2"][rng.next(2)];
        checkouts.push(set(
            &base("checkout"),
            &[
                ("id", s("K7")),
                ("project", s(project)),
                ("token", s("T1")),
                ("machine", s(machine)),
            ],
        ));
        views.push(view("K7", "/w/t", 1));
        states.push((s("/w/t"), s(["live", "gone"][rng.next(2)])));
    }
    if rng.next(2) == 1 {
        let project = pool[rng.next(3)];
        let inode = ["100", "123"][rng.next(2)];
        checkouts.push(set(
            &base("checkout"),
            &[
                ("id", s("K8")),
                ("project", s(project)),
                ("object_device", s("1")),
                ("object_inode", s(inode)),
                ("object_birth", PyValue::None),
            ],
        ));
        views.push(view("K8", "/w/r", 2));
    }
    let mut loc = vec![
        (s("t"), ostr(token)),
        (s("o"), l(vec![s("1"), s("123"), PyValue::None])),
    ];
    if born {
        loc.push((s("h"), s("h")));
    }
    if here_file {
        loc.push((
            s("files"),
            l(vec![l(vec![
                s("F1"),
                s("n"),
                s("/w/r"),
                PyValue::Bool(false),
                PyValue::None,
            ])]),
        ));
    }
    let n = rng.next(6);
    let content: Vec<PyValue> = (0..n).map(|_| s(pool[rng.next(3)])).collect();
    let strict = rng.next(2) == 1;
    let unread = rng.next(2) == 1;
    let history = match held {
        None if unread => PyValue::None,
        None => PyValue::Dict(vec![(s("holds"), l(Vec::new()))]),
        Some(c) => PyValue::Dict(vec![(s("holds"), l(vec![s(&c.repeat(40))]))]),
    };
    let projects: Vec<PyValue> = pool
        .iter()
        .map(|p| {
            set(
                &base("project"),
                &[
                    ("id", s(p)),
                    ("name", s(&p.to_lowercase())),
                    ("tenant", if *p == "X1" { s("away") } else { PyValue::None }),
                ],
            )
        })
        .collect();
    let table = |rows: Vec<PyValue>| enc(&l(rows));
    let tables = PyValue::Dict(vec![
        (s("checkout_views"), table(views)),
        (s("checkouts"), table(checkouts)),
        (s("project_files"), table(files)),
        (s("project_remotes"), table(remotes)),
        (s("project_witnesses"), table(witnesses)),
        (s("projects"), table(projects)),
    ]);
    PyValue::Dict(vec![
        (s("f"), s("first")),
        (s("tables"), tables),
        (s("loc"), PyValue::Dict(loc)),
        (s("keys"), l(vec![s("up")])),
        (s("states"), PyValue::Dict(states)),
        (s("history"), history),
        (s("content"), l(content)),
        (s("strict"), PyValue::Bool(strict)),
    ])
}
