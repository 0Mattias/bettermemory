//! The spelling of `membership_declare_answers.jsonl`
//! (`tests/contract/gen_membership_declare_answers.py`): the recording
//! store of `membership_declare_moves` given the `declared_remote` kind
//! (keyed by its remote key), proposal rows spelled against the header's
//! answered question (`$q`) beside the checkout and project rows (`$k`,
//! `$p`), and each case run against the native model.

#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::rc::Rc;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::log::LogRow;
use bettermemory_core::membership::shared_heal::MembershipLog;
use bettermemory_core::membership::{
    Error, LivenessSeam, Membership, MembershipStore, Options, Query, Written,
};
use bettermemory_core::membership_records::outcomes::Declaration;
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;

use super::common::membership_core::{self, tables_of, Fake};
use super::common::membership_rows::{enc, field, list, name};
use super::moves::{self, Moves, Writes};

pub const FILE: &str = "membership_declare_answers.jsonl";

/// `_Answers`: `_Moves` (with proposals keyed by id) and the
/// `declared_remote` kind keyed by its remote key.
pub struct Answers(pub Moves);

fn get<'a>(row: &'a PyValue, key: &str) -> Option<&'a PyValue> {
    row.get(key)
}

impl MembershipStore for Answers {
    type Error = PyStr;
    fn in_batch(&self) -> bool {
        self.0.in_batch()
    }
    fn batch<T>(&self, f: &mut dyn FnMut() -> Result<T, Error<PyStr>>) -> Result<T, Error<PyStr>> {
        self.0.batch(f)
    }
    fn put_membership(&self, k: &[u32], r: &PyValue, s: Option<&[u32]>) -> Result<Written, PyStr> {
        if *k != cps("declared_remote") {
            return self.0.put_membership(k, r, s);
        }
        let mut st = self.0.inner.0.borrow_mut();
        st.log.push(PyValue::List(vec![
            PyValue::str("put"),
            PyValue::Str(k.to_vec()),
            r.clone(),
            s.map_or(PyValue::None, |v| PyValue::Str(v.to_vec())),
        ]));
        let n = st.calls.entry("put".to_string()).or_insert(0);
        *n += 1;
        let n = *n;
        if st
            .fail
            .as_ref()
            .is_some_and(|(m, at)| m == "put" && *at == n)
        {
            return Err(cps("injected"));
        }
        let rows = st.tables.entry("declared_remotes".into()).or_default();
        match rows
            .iter()
            .position(|x| get(x, "remote_key") == get(r, "remote_key"))
        {
            Some(i) => rows[i] = r.clone(),
            None => rows.push(r.clone()),
        }
        st.seq += 1;
        Ok(Written { seq: st.seq })
    }
    fn delete_membership(
        &self,
        k: &[u32],
        r: &PyValue,
        s: Option<&[u32]>,
    ) -> Result<Written, PyStr> {
        self.0.delete_membership(k, r, s)
    }
    fn record_membership(
        &self,
        k: &[u32],
        p: &PyValue,
        s: Option<&[u32]>,
    ) -> Result<Written, PyStr> {
        self.0.record_membership(k, p, s)
    }
    fn membership_rows(&self, table: &str, q: &Query) -> Result<Vec<PyValue>, PyStr> {
        self.0.membership_rows(table, q)
    }
    fn next_membership_id(&self, table: &str, prefix: &str) -> Result<PyStr, PyStr> {
        self.0.next_membership_id(table, prefix)
    }
    fn next_membership_number(&self, table: &str, column: &str) -> Result<i64, PyStr> {
        self.0.next_membership_number(table, column)
    }
}

impl MembershipLog for Answers {
    fn membership_log(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
    ) -> Result<Vec<LogRow>, PyStr> {
        self.0.membership_log(kinds, checkout)
    }

    fn membership_log_each(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
        each: &mut dyn FnMut(LogRow) -> ControlFlow<()>,
    ) -> Option<Result<(), PyStr>> {
        self.0.membership_log_each(kinds, checkout, each)
    }
}

pub type Model = Membership<Answers>;

/// `{"$q": diff}` written out as the `$d` it stands for against the
/// header's proposal row (`q`), then `$k` and `$p` as
/// `membership_declare_moves` expands them.
pub fn expand(v: &PyValue, header: &PyValue) -> PyValue {
    moves::expand(&expand_q(v, header), header)
}

fn expand_q(v: &PyValue, header: &PyValue) -> PyValue {
    match v {
        PyValue::List(items) => PyValue::List(items.iter().map(|x| expand_q(x, header)).collect()),
        PyValue::Dict(items) => {
            if let Some(diff) = v.get("$q").filter(|_| items.len() == 1) {
                let pairs = list(field(field(header, "q"), "$d"))
                    .iter()
                    .map(|p| {
                        let p = list(p);
                        let val = diff.get(&name(&p[0])).unwrap_or(&p[1]).clone();
                        PyValue::List(vec![p[0].clone(), val])
                    })
                    .collect();
                return PyValue::Dict(vec![(PyValue::str("$d"), PyValue::List(pairs))]);
            }
            PyValue::Dict(
                items
                    .iter()
                    .map(|(a, b)| (a.clone(), expand_q(b, header)))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

/// The header's world as tables.
pub fn world(header: &PyValue) -> BTreeMap<String, Vec<PyValue>> {
    tables_of(&expand(field(header, "world"), header))
}

/// The model over the given tables, as `_run` builds it, and what its
/// token writer records.
pub fn model_over(tables: BTreeMap<String, Vec<PyValue>>) -> (Model, Writes) {
    let writes: Writes = Rc::new(RefCell::new(Vec::new()));
    let seen = writes.clone();
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    let m = Membership::new(
        Answers(Moves {
            inner: Fake::new(tables, None, false),
            log: Vec::new(),
            lazy_fail_at: Cell::new(None),
        }),
        cps("M1"),
        Options {
            liveness: LivenessSeam::Default {
                one: Box::new(|_: &Checkout, _: &View| cps("live")),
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

fn text(v: Option<&PyValue>) -> Option<PyStr> {
    match v {
        Some(PyValue::Str(s)) => Some(s.clone()),
        Some(PyValue::None) | None => None,
        Some(other) => panic!("not a str or null: {other:?}"),
    }
}

/// `Declaration(action, "user", **decl)`, the action `join` unless given.
pub fn declaration(spec: Option<&PyValue>) -> Declaration {
    let empty = PyValue::Dict(Vec::new());
    let spec = spec.unwrap_or(&empty);
    let action = text(spec.get("action")).unwrap_or_else(|| cps("join"));
    let mut d = Declaration::new(action, cps("user"));
    d.target = text(spec.get("target"));
    d.file_id = text(spec.get("file_id"));
    d.name = text(spec.get("name"));
    d.directory = text(spec.get("directory"));
    d.boundary = matches!(spec.get("boundary"), Some(PyValue::Bool(true)));
    d.outer_tenant = text(spec.get("outer_tenant"));
    d.replaced = text(spec.get("replaced"));
    d.said = text(spec.get("said"));
    d
}

/// `_raised(e)` of the generator: `membership_core::raised`, with the
/// ValueError's text kept (the model's own text, which the questions tool
/// and the command line show).
pub fn raised(e: &Error<PyStr>) -> PyValue {
    match e {
        Error::Raised(r) if r.class == "ValueError" => PyValue::Dict(vec![(
            PyValue::str("raised"),
            PyValue::List(vec![PyValue::str(r.class), PyValue::str(&r.message)]),
        )]),
        other => membership_core::raised(other),
    }
}

/// `by`: `declaration:user`.
pub const BY: &str = "declaration:user";

/// `_call(m, case, pr, k)`, the answer spelled.
pub fn answer(
    m: &mut Model,
    f: &str,
    decl: &Declaration,
    pr: Option<&bettermemory_core::membership_records::records::Proposal>,
    k: &Checkout,
) -> Result<PyValue, Error<PyStr>> {
    let by = cps(BY);
    let got = match f {
        "settle" => return m.settle_part_questions(k).map(|()| PyValue::None),
        "below" => m.declare_below_root(decl, k, &by)?,
        "sub" => m.declare_subproject(decl, k, &by)?,
        "join" => m.answer_join(pr.expect("pr"), k, decl, &by)?,
        "new" => m.answer_new(pr.expect("pr"), k, decl, &by)?,
        other => panic!("no function {other}"),
    };
    Ok(PyValue::Str(got))
}

/// What one case gave: `o`, `calls`, `rows` and `w`, spelled as the file
/// spells them before the compaction.
pub struct Gave {
    pub o: PyValue,
    pub calls: PyValue,
    pub rows: PyValue,
    pub w: PyValue,
}

/// One case (expanded) run against the native model over `tables`.
pub fn run_over(case: &PyValue, tables: BTreeMap<String, Vec<PyValue>>) -> Gave {
    let (mut m, writes) = model_over(tables);
    let pr = case
        .get("pr")
        .map(|q| m.proposal(&cps(&name(q))).expect("the case's proposal"));
    let k = m
        .checkout(&cps(&name(field(case, "k"))))
        .expect("the case's checkout");
    {
        let mut st = m.store().0.inner.0.borrow_mut();
        st.log.clear();
        st.calls.clear();
    }
    let decl = declaration(case.get("decl"));
    let f = name(field(case, "f"));
    let o = match answer(&mut m, &f, &decl, pr.as_ref(), &k) {
        Ok(v) => enc(&v),
        Err(e) => raised(&e),
    };
    let calls = enc(&PyValue::List(m.store().0.inner.0.borrow().log.clone()));
    let rows = PyValue::List(
        m.rows()
            .iter()
            .map(|&n| PyValue::int(i128::from(n)))
            .collect(),
    );
    let w = PyValue::List(writes.borrow().clone());
    Gave { o, calls, rows, w }
}

/// One case (expanded) run over the header's world.
pub fn run(case: &PyValue, header: &PyValue) -> Gave {
    run_over(case, world(header))
}
