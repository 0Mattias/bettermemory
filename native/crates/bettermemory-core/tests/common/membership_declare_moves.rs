//! The spelling of `membership_declare_moves.jsonl`
//! (`tests/contract/gen_membership_declare_moves.py`): the recording
//! store of `membership_core` given a `membership_log` that filters the
//! case's rows by kind as `Store.membership_log` does, a token writer
//! that records the checkout it is given, checkout and project rows
//! spelled against the header's (`$k`, `$p`), and each case run against
//! the native model.

#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::rc::Rc;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::log::LogRow;
use bettermemory_core::membership::shared_heal::MembershipLog;
use bettermemory_core::membership::{
    Error, LivenessSeam, Membership, MembershipStore, Options, Query, Written,
};
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::membership_rows as rows;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{self, cps};

use super::common::membership_core::{raised, tables_of, Fake};
use super::common::membership_rows::{dec, enc, field, int, list, name};

/// `_Moves`: the recording store and the case's log rows.
pub struct Moves {
    pub inner: Fake,
    pub log: Vec<LogRow>,
    /// Where set, the log is also read row by row
    /// (`membership_log_each`), and reading the selected row at this
    /// index fails with the store's error: row by row once the rows
    /// before it were handed on, and in a whole read before any row.
    pub lazy_fail_at: Cell<Option<usize>>,
}

impl MembershipStore for Moves {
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

impl Moves {
    /// The case's rows `kinds` selects, the call recorded as
    /// `Store.membership_log`'s.
    fn selected(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
    ) -> Result<Vec<LogRow>, PyStr> {
        let spelled = kinds.map_or(PyValue::None, |ks| {
            PyValue::List(ks.iter().map(|k| PyValue::str(k)).collect())
        });
        let named = checkout.map_or(PyValue::None, |c| PyValue::Str(c.to_vec()));
        {
            let mut st = self.inner.0.borrow_mut();
            st.log
                .push(PyValue::List(vec![PyValue::str("log"), spelled, named]));
            let n = st.calls.entry("log".to_string()).or_insert(0);
            *n += 1;
            let n = *n;
            if st
                .fail
                .as_ref()
                .is_some_and(|(m, at)| m == "log" && *at == n)
            {
                return Err(cps("injected"));
            }
        }
        Ok(self
            .log
            .iter()
            .filter(|r| kinds.is_none_or(|ks| ks.contains(&r.kind.as_str())))
            .cloned()
            .collect())
    }
}

impl MembershipLog for Moves {
    fn membership_log(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
    ) -> Result<Vec<LogRow>, PyStr> {
        let rows = self.selected(kinds, checkout)?;
        match self.lazy_fail_at.get() {
            Some(at) if at < rows.len() => Err(cps("unreadable row")),
            _ => Ok(rows),
        }
    }

    fn membership_log_each(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
        each: &mut dyn FnMut(LogRow) -> ControlFlow<()>,
    ) -> Option<Result<(), PyStr>> {
        let at = self.lazy_fail_at.get()?;
        let rows = match self.selected(kinds, checkout) {
            Ok(rows) => rows,
            Err(e) => return Some(Err(e)),
        };
        for (i, row) in rows.into_iter().enumerate() {
            if i == at {
                return Some(Err(cps("unreadable row")));
            }
            if each(row).is_break() {
                break;
            }
        }
        Some(Ok(()))
    }
}

pub type Model = Membership<Moves>;

/// What the token writer was given: `[checkout, project, token_status]`.
pub type Writes = Rc<RefCell<Vec<PyValue>>>;

/// `{"$k": diff}` and `{"$p": diff}` written out as the `$d` they stand
/// for, against the header's checkout (`k`) and project (`p`) rows.
pub fn expand(v: &PyValue, header: &PyValue) -> PyValue {
    match v {
        PyValue::List(items) => PyValue::List(items.iter().map(|x| expand(x, header)).collect()),
        PyValue::Dict(items) => {
            for (tag, base) in [("$k", "k"), ("$p", "p")] {
                if let Some(diff) = v.get(tag).filter(|_| items.len() == 1) {
                    let pairs = list(field(field(header, base), "$d"))
                        .iter()
                        .map(|p| {
                            let p = list(p);
                            let col = name(&p[0]);
                            let val = diff.get(&col).unwrap_or(&p[1]).clone();
                            PyValue::List(vec![p[0].clone(), val])
                        })
                        .collect();
                    return PyValue::Dict(vec![(PyValue::str("$d"), PyValue::List(pairs))]);
                }
            }
            PyValue::Dict(
                items
                    .iter()
                    .map(|(a, b)| (a.clone(), expand(b, header)))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

/// `_text(v)`: a payload, or `head + unit * n + tail`.
pub fn text(v: &PyValue) -> String {
    match v {
        PyValue::Str(s) => unicode::to_string(s).expect("a payload"),
        other => {
            let r = list(field(other, "$r"));
            let unit = name(&r[1]);
            format!(
                "{}{}{}",
                name(&r[0]),
                unit.repeat(int(&r[2]) as usize),
                name(&r[3])
            )
        }
    }
}

/// The log rows of a case: `[kind, payload]` pairs, seq from 1.
pub fn log_rows(spec: &PyValue, header: &PyValue) -> Vec<LogRow> {
    let spec = match spec {
        PyValue::Str(s) if unicode::to_string(s).as_deref() == Some("world") => {
            field(header, "log")
        }
        other => other,
    };
    list(spec)
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let r = list(r);
            log_row(i as i64 + 1, &name(&r[0]), text(&r[1]))
        })
        .collect()
}

pub fn log_row(seq: i64, kind: &str, payload: String) -> LogRow {
    LogRow {
        seq,
        ts: "t".into(),
        session: None,
        kind: kind.into(),
        payload,
        prev_mac: String::new(),
        mac: String::new(),
    }
}

/// The model over the given tables and log, as `_run` builds it, and
/// what its token writer records.
pub fn model_over(
    tables: std::collections::BTreeMap<String, Vec<PyValue>>,
    log: Vec<LogRow>,
) -> (Model, Writes) {
    let writes: Writes = Rc::new(RefCell::new(Vec::new()));
    let seen = writes.clone();
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    let m = Membership::new(
        Moves {
            inner: Fake::new(tables, None, false),
            log,
            lazy_fail_at: Cell::new(None),
        },
        cps("M1"),
        Options {
            liveness: LivenessSeam::Default {
                one: Box::new(|_: &Checkout, v: &View| {
                    let is_gone = v.path.starts_with(&cps("/gone"));
                    cps(if is_gone { "gone" } else { "live" })
                }),
                many: Box::new(|views: &[(&Checkout, &View)]| vec![None; views.len()]),
            },
            token_writer: Some(Box::new(move |k: &Checkout| {
                seen.borrow_mut().push(PyValue::List(vec![
                    PyValue::Str(k.id.clone()),
                    PyValue::Str(k.project.clone()),
                    PyValue::Str(k.token_status.clone()),
                ]));
                Ok(Some((Some(cps("TOKNEW")), cps("written"))))
            })),
            now: Box::new(move || dt),
            session: Some(cps("S1")),
        },
    );
    (m, writes)
}

/// The tables of a case: the header's set, its homes replaced where the
/// case names them.
pub fn tables(
    case: &PyValue,
    header: &PyValue,
) -> std::collections::BTreeMap<String, Vec<PyValue>> {
    let set = field(field(header, "sets"), &name(field(case, "tables")));
    let mut out = tables_of(&expand(set, header));
    if let Some(homes) = case.get("homes") {
        out.insert("homes".into(), list(&dec(homes)).to_vec());
    }
    out
}

fn s(v: &str) -> PyStr {
    cps(v)
}

fn arg(a: &[PyValue], i: usize) -> PyStr {
    match &a[i] {
        PyValue::Str(t) => t.clone(),
        other => panic!("not a str: {other:?}"),
    }
}

fn opt_arg(a: &[PyValue], i: usize) -> Option<PyStr> {
    match &a[i] {
        PyValue::Str(t) => Some(t.clone()),
        _ => None,
    }
}

/// A part as the file spells it: `[row, file_id, dir]`.
pub fn part_out(p: &bettermemory_core::membership_declare::moves::Part) -> PyValue {
    PyValue::List(vec![
        rows::project_row(&p.0),
        PyValue::Str(p.1.clone()),
        p.2.clone().map_or(PyValue::None, PyValue::Str),
    ])
}

/// `_call(m, case, k)`.
pub fn answer(
    m: &mut Model,
    f: &str,
    a: &[PyValue],
    k: Option<&Checkout>,
) -> Result<PyValue, Error<PyStr>> {
    let none = |_: ()| PyValue::None;
    Ok(match f {
        "merge" => m.merge(&arg(a, 0), &arg(a, 1), &arg(a, 2)).map(none)?,
        "merge_in" => m.merge_in(&arg(a, 0), &arg(a, 1), &arg(a, 2)).map(none)?,
        "merging" => {
            let p = m.project(&arg(a, 0))?;
            PyValue::List(
                m.merging_projects(&p)?
                    .into_iter()
                    .map(PyValue::Str)
                    .collect(),
            )
        }
        "rehome" => {
            let parts: BTreeSet<PyStr> = list(&a[2])
                .iter()
                .map(|x| match x {
                    PyValue::Str(t) => t.clone(),
                    other => panic!("a part id: {other:?}"),
                })
                .collect();
            m.rehome_checkout(k.expect("k"), &arg(a, 0), &arg(a, 1), &parts)
                .map(none)?
        }
        "move" => m
            .move_checkout(k.expect("k"), &arg(a, 0), &arg(a, 1))
            .map(none)?,
        "join" => PyValue::Str(m.join_checkout(k.expect("k"), &arg(a, 0), &arg(a, 1))?),
        "absorb" => {
            let said = opt_arg(a, 2);
            PyValue::Str(m.absorb(k.expect("k"), &arg(a, 0), &arg(a, 1), said.as_deref())?)
        }
        "unmerge" => PyValue::Str(m.unmerge(&arg(a, 0), &arg(a, 1))?),
        "split" => {
            let k = k.expect("k");
            PyValue::Str(m.split(k, &arg(a, 0), &arg(a, 1), &k.remotes)?)
        }
        "parts" => PyValue::List(m.parts_in(&arg(a, 0))?.iter().map(part_out).collect()),
        "reparent" => {
            let k = k.expect("k");
            let parts = m.parts_in(&k.id)?;
            let command = unicode::to_string(&arg(a, 2)).expect("a command");
            m.reparent_parts(k, &parts, &arg(a, 0), &arg(a, 1), &command)
                .map(none)?
        }
        "move_record" => PyValue::Str(m.move_record(&arg(a, 0), &arg(a, 1), &arg(a, 2))?),
        other => panic!("no function {other}"),
    })
}

/// What one case gave: `o`, `calls`, `rows` and `w`, spelled as the file
/// spells them (before the `$k`/`$p` compaction, which the reader
/// expands).
pub struct Gave {
    pub o: PyValue,
    pub calls: PyValue,
    pub rows: PyValue,
    pub w: PyValue,
}

/// One case (expanded) run against the native model.
pub fn run(case: &PyValue, header: &PyValue) -> Gave {
    let log = case
        .get("log")
        .map(|l| log_rows(l, header))
        .unwrap_or_default();
    let (mut m, writes) = model_over(tables(case, header), log);
    let k = case.get("k").map(|k| {
        m.checkout(&s(&name(k)))
            .expect("the case's checkout exists")
    });
    {
        let mut st = m.store().inner.0.borrow_mut();
        st.log.clear();
        st.calls.clear();
        st.fail = match case.get("fail") {
            Some(PyValue::List(f)) => Some((name(&f[0]), int(&f[1]) as usize)),
            _ => None,
        };
    }
    let f = name(field(case, "f"));
    let a = case.get("a").map(|a| list(a).to_vec()).unwrap_or_default();
    let o = match answer(&mut m, &f, &a, k.as_ref()) {
        Ok(v) => enc(&v),
        Err(e) => raised(&e),
    };
    let calls = enc(&PyValue::List(m.store().inner.0.borrow().log.clone()));
    let rows = PyValue::List(
        m.rows()
            .iter()
            .map(|&n| PyValue::int(i128::from(n)))
            .collect(),
    );
    let w = PyValue::List(writes.borrow().clone());
    Gave { o, calls, rows, w }
}

/// The header's world, its tables and its log, for tests that build
/// their own cases.
pub fn world(
    header: &PyValue,
) -> (
    std::collections::BTreeMap<String, Vec<PyValue>>,
    Vec<LogRow>,
) {
    let case = PyValue::Dict(vec![(PyValue::str("tables"), PyValue::str("world"))]);
    (
        tables(&case, header),
        log_rows(&PyValue::str("world"), header),
    )
}
