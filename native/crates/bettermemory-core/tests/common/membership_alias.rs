//! The recording store of `tests/contract/gen_membership_alias_rules.py`
//! (`_AliasStub`): `membership_core`'s fake given a log that filters by
//! kinds and by `seq > since_seq`, hands its rows one by one, and answers
//! a store id and `committed_seq`; and each case's steps run against the
//! native model.

#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};

use bettermemory_core::datetime::DateTime;
use bettermemory_core::json;
use bettermemory_core::log::LogRow;
use bettermemory_core::membership::shared_heal::MembershipLog;
use bettermemory_core::membership::{
    Error, LivenessSeam, Membership, MembershipStore, Options, Query, Written,
};
use bettermemory_core::membership_alias::{self as ma, AliasLog, Found};
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::membership_rows as rows;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{self, cps};

use super::common::membership_core::{raised, tables_of, Fake};
use super::common::membership_rows::{dec, enc, field, int, list, name};

/// The memos are the process's: the tests of one binary take turns.
pub fn serial() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|p| p.into_inner())
}

/// The log's rows (kind, payload), numbered from 1, shared by every store
/// object opened over them.
pub type Rows = Rc<RefCell<Vec<(String, String)>>>;

/// `_AliasStub`.
pub struct Alias {
    pub inner: Fake,
    pub rows: Rows,
    pub committed: Rc<Cell<Option<i64>>>,
    pub store_id: PyStr,
    pub memo: u64,
}

impl Alias {
    fn note(&self, entry: Vec<PyValue>) {
        self.inner.0.borrow_mut().log.push(PyValue::List(entry));
    }
}

impl MembershipStore for Alias {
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

impl MembershipLog for Alias {
    fn membership_log(
        &self,
        _kinds: Option<&[&str]>,
        _checkout: Option<&[u32]>,
    ) -> Result<Vec<LogRow>, PyStr> {
        panic!("the alias rule reads the log through membership_log_since")
    }
}

fn row(seq: i64, kind: &str, payload: &str) -> LogRow {
    LogRow {
        seq,
        ts: "t".into(),
        session: None,
        kind: kind.into(),
        payload: payload.into(),
        prev_mac: String::new(),
        mac: String::new(),
    }
}

impl AliasLog for Alias {
    fn store_id(&self) -> PyStr {
        self.store_id.clone()
    }
    fn memo_id(&self) -> u64 {
        self.memo
    }
    fn committed_seq(&self) -> Option<i64> {
        self.note(vec![PyValue::str("committed")]);
        self.committed.get()
    }
    fn membership_log_since(
        &self,
        kinds: &[&str],
        since_seq: i64,
        each: &mut dyn FnMut(LogRow) -> ControlFlow<()>,
    ) -> Result<(), PyStr> {
        let ks = PyValue::List(kinds.iter().map(|k| PyValue::str(k)).collect());
        self.note(vec![
            PyValue::str("log"),
            ks,
            PyValue::int(i128::from(since_seq)),
        ]);
        // Rows are numbered from 1: the first after `since_seq` is at
        // index `since_seq`.
        let mut seq = usize::try_from(since_seq.max(0)).unwrap_or(usize::MAX);
        loop {
            // The rows are read one at a time: `each` may not see later ones.
            let next = {
                let rows = self.rows.borrow();
                rows.iter()
                    .enumerate()
                    .skip(seq)
                    .find(|(i, (k, _))| *i as i64 + 1 > since_seq && kinds.contains(&k.as_str()))
                    .map(|(i, (k, p))| (i, k.clone(), p.clone()))
            };
            let Some((i, k, p)) = next else {
                return Ok(());
            };
            seq = i + 1;
            self.note(vec![PyValue::str("row"), PyValue::int(seq as i128)]);
            if each(row(seq as i64, &k, &p)).is_break() {
                return Ok(());
            }
        }
    }
}

pub type Model = Membership<Alias>;

/// A model over a new store object: a new memo identity, the same rows.
pub fn model(tables: &PyValue, rows: Rows, committed: Rc<Cell<Option<i64>>>) -> Model {
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    Membership::new(
        Alias {
            inner: Fake::new(tables_of(tables), None, false),
            rows,
            committed,
            store_id: cps("S1"),
            memo: ma::new_memo_id(),
        },
        cps("M1"),
        Options {
            liveness: LivenessSeam::Default {
                one: Box::new(|_: &Checkout, _: &View| cps("live")),
                many: Box::new(|views: &[(&Checkout, &View)]| vec![None; views.len()]),
            },
            token_writer: None,
            now: Box::new(move || dt),
            session: None,
        },
    )
}

/// `_clone([id, project])` from the header's checkout row.
pub fn clone_of(base: &PyValue, pair: &PyValue) -> Checkout {
    let pair = list(pair);
    let row = dec(base);
    let PyValue::Dict(items) = &row else {
        panic!("a checkout row")
    };
    let items = items
        .iter()
        .map(|(k, v)| match name(k).as_str() {
            "id" => (k.clone(), pair[0].clone()),
            "project" => (k.clone(), pair[1].clone()),
            _ => (k.clone(), v.clone()),
        })
        .collect();
    rows::checkout_from(&PyValue::Dict(items), &[]).expect("a checkout")
}

fn clones(base: &PyValue, v: &PyValue) -> Vec<Checkout> {
    list(v).iter().map(|p| clone_of(base, p)).collect()
}

fn strs(v: &PyValue) -> Vec<PyStr> {
    list(v).iter().map(|x| cps(&name(x))).collect()
}

fn set_of(v: &PyValue) -> BTreeSet<PyStr> {
    strs(v).into_iter().collect()
}

fn opt_int(v: &PyValue) -> Option<i64> {
    match v {
        PyValue::None => None,
        other => Some(int(other) as i64),
    }
}

/// A set as a sorted list, or null.
pub fn spelled_set(v: Option<&BTreeSet<PyStr>>) -> PyValue {
    v.map_or(PyValue::None, |s| {
        PyValue::List(s.iter().cloned().map(PyValue::Str).collect())
    })
}

fn opt(v: Option<i64>) -> PyValue {
    v.map_or(PyValue::None, |n| PyValue::int(i128::from(n)))
}

/// `_found(t)`.
pub fn spelled_found(t: Option<&Found>) -> PyValue {
    t.map_or(PyValue::None, |(m, r, f)| {
        PyValue::List(vec![opt(*m), opt(Some(*r)), spelled_set(f.as_ref())])
    })
}

fn payload(v: &PyValue) -> PyValue {
    json::loads(&cps(&name(v))).expect("a payload")
}

/// One call step: its answer and the memo after it (None where the
/// generator keeps none).
pub fn call(
    m: &mut Model,
    base: &PyValue,
    s: &[PyValue],
) -> Result<(PyValue, Option<PyValue>), Error<PyStr>> {
    let store_id = m.store().store_id.clone();
    let memo = m.store().memo;
    Ok(match name(&s[0]).as_str() {
        "settled" => {
            let tenant = match &s[2] {
                PyValue::Str(t) => Some(t.clone()),
                _ => None,
            };
            (
                PyValue::Bool(m.settled(&cps(&name(&s[1])), tenant.as_deref())?),
                None,
            )
        }
        f @ ("first" | "minted_on") => {
            let pid = cps(&name(&s[1]));
            let r = if f == "first" {
                spelled_set(m.first_remotes(&pid)?.as_ref())
            } else {
                PyValue::Bool(m.minted_on(&pid, &strs(&s[2]), &strs(&s[3]))?)
            };
            let kept = ma::first_kept(memo, &store_id, &pid);
            (r, Some(spelled_found(kept.as_ref())))
        }
        "declared" => {
            let (pid, q) = (cps(&name(&s[1])), cps(&name(&s[2])));
            let (c, f) = (clones(base, &s[3]), clones(base, &s[4]));
            let r = m.declared(&pid, &q, &c, &f)?;
            let at: BTreeSet<PyStr> = c.iter().chain(&f).map(|k| k.id.clone()).collect();
            let kept = ma::declared_kept(&store_id, &pid, &q);
            let scanned = ma::scanned_kept(memo, &pid, &q, &at);
            (
                PyValue::Bool(r),
                Some(PyValue::List(vec![PyValue::Bool(kept), opt(scanned)])),
            )
        }
        "says" => {
            let both = strs(&s[5]);
            let r = m.says(
                &name(&s[1]),
                &payload(&s[2]),
                &set_of(&s[3]),
                &set_of(&s[4]),
                [&both[0], &both[1]],
            )?;
            (PyValue::Bool(r), None)
        }
        "moved_into" => {
            let full = clones(base, &s[4]);
            let r = m.moved_into(&name(&s[1]), &payload(&s[2]), &cps(&name(&s[3])), &full)?;
            (PyValue::Bool(r), None)
        }
        "committed" => {
            let f = list(&s[3]);
            let first = match &f[2] {
                PyValue::None => None,
                v => Some(set_of(v)),
            };
            let found = (opt_int(&f[0]), int(&f[1]) as i64, first);
            let kept = ma::committed(opt_int(&s[1]), int(&s[2]) as i64, found);
            (spelled_found(kept.as_ref()), None)
        }
        "values" => {
            let raw = s[1].clone();
            (spelled_set(Some(&ma::values(&raw))), None)
        }
        other => panic!("no function {other}"),
    })
}

/// The store calls of one step, with the reads the native `_declared`
/// resumes after a marked row taken out: a `log` entry of the same kinds
/// as the step's previous one, whose `since` must be the last row handed
/// (the reference reads that log in one generator).
pub fn calls(log: &[PyValue]) -> PyValue {
    let mut out = Vec::new();
    let mut last_kinds: Option<PyValue> = None;
    let mut last_row: Option<PyValue> = None;
    for entry in log {
        let e = list(entry);
        match name(&e[0]).as_str() {
            "log" if last_kinds.as_ref() == Some(&e[1]) => {
                assert_eq!(Some(&e[2]), last_row.as_ref(), "a read resumed elsewhere");
                continue;
            }
            "log" => last_kinds = Some(e[1].clone()),
            "row" => last_row = Some(e[1].clone()),
            _ => {}
        }
        out.push(entry.clone());
    }
    enc(&PyValue::List(out))
}

/// The outcome of one step as the file spells it: `r`, `memo`, `calls`.
pub struct Step {
    pub r: Option<PyValue>,
    pub memo: Option<PyValue>,
    pub calls: Option<PyValue>,
}

/// Every step of a case, run as `_run` runs it.
pub fn run(case: &PyValue, header: &PyValue) -> Vec<Step> {
    ma::clear();
    let base = field(header, "checkout");
    let tables = field(field(header, "tables"), &name(field(case, "tables")));
    let rows: Rows = Rc::new(RefCell::new(
        list(field(case, "log"))
            .iter()
            .map(|r| (name(&list(r)[0]), name(&list(r)[1])))
            .collect(),
    ));
    let committed = Rc::new(Cell::new(opt_int(field(case, "committed"))));
    let mut m = model(tables, rows.clone(), committed.clone());
    let mut out = Vec::new();
    for step in list(field(case, "steps")) {
        let s = list(field(step, "s"));
        m.store().inner.0.borrow_mut().log.clear();
        let mut done = Step {
            r: None,
            memo: None,
            calls: None,
        };
        match name(&s[0]).as_str() {
            "append" => rows.borrow_mut().push((name(&s[1]), name(&s[2]))),
            "drop" => rows.borrow_mut().truncate(int(&s[1]) as usize),
            "commit" => committed.set(opt_int(&s[1])),
            "reopen" => m = model(tables, rows.clone(), committed.clone()),
            "clear" => ma::clear(),
            _ => {
                match call(&mut m, base, s) {
                    Ok((r, memo)) => {
                        done.r = Some(r);
                        done.memo = memo;
                    }
                    Err(e) => done.r = Some(raised(&e)),
                }
                done.calls = Some(calls(&m.store().inner.0.borrow().log));
            }
        }
        out.push(done);
    }
    out
}

/// The generator's `_Lcg`, its `_drawn` line for each input, joined by
/// line feeds.
pub fn drawn(seed: u64, count: usize) -> String {
    let mut g = super::common::membership_rows::Lcg(seed);
    let firsts: [&[&str]; 3] = [&[], &["a"], &["a", "b"]];
    let n = |v: Option<i64>| v.map_or("null".to_string(), |x| x.to_string());
    let set = |v: Option<&BTreeSet<PyStr>>| {
        v.map_or("null".to_string(), |s| {
            let items: Vec<String> = s
                .iter()
                .map(|x| format!("\"{}\"", unicode::to_string(x).expect("ascii")))
                .collect();
            format!("[{}]", items.join(","))
        })
    };
    let mut lines = Vec::with_capacity(count);
    for _ in 0..count {
        let base = if g.next(4) == 0 {
            None
        } else {
            Some(g.next(10) as i64)
        };
        let since = g.next(10) as i64;
        let mint = if g.next(3) == 0 {
            None
        } else {
            Some(g.next(10) as i64)
        };
        let read = g.next(10) as i64;
        let first: Option<BTreeSet<PyStr>> = if g.next(2) == 0 {
            None
        } else {
            Some(firsts[g.next(3)].iter().map(|x| cps(x)).collect())
        };
        let kept = ma::committed(base, since, (mint, read, first.clone()));
        let kept = kept.map_or("null".to_string(), |(m, r, f)| {
            format!("[{},{},{}]", n(m), r, set(f.as_ref()))
        });
        lines.push(format!(
            "[{},{},[{},{},{}],{}]",
            n(base),
            since,
            n(mint),
            read,
            set(first.as_ref()),
            kept
        ));
    }
    lines.join("\n")
}
