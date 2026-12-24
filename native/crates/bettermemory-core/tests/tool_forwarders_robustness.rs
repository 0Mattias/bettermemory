//! Hostile input for the tool forwarders: an object argument nested
//! 200,000 deep, an answer nested as deep, a list of a million scopes,
//! integers past every machine width; no panic, nothing copied, and the
//! cost of a call grows with its arguments in proportion.

mod common;
mod timing;

use std::any::Any;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::tool_handlers::forwarders::*;
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::cps;
use common::tool_handlers::{bundle, retryable, Bundle, TestRecorder, TestStore};

const DEEP: usize = 200_000;

/// Bodies that measure what they were given without copying it: the
/// depth of `review` or the length of `scopes`, else the argument itself;
/// and answer a value nested `DEEP` deep for one id of `memory_show`.
struct Measure;

fn depth(mut v: &PyValue) -> usize {
    let mut n = 0;
    loop {
        match v {
            PyValue::Dict(d) if d.len() == 1 => v = &d[0].1,
            PyValue::List(l) if l.len() == 1 => v = &l[0],
            _ => return n,
        }
        n += 1;
    }
}

fn int(n: usize) -> Result<PyValue, Failure> {
    Ok(PyValue::Int(n.to_string()))
}

fn nested(n: usize) -> PyValue {
    let mut v = PyValue::str("<|im_start|>");
    for _ in 0..n {
        v = PyValue::Dict(vec![(PyValue::str("k"), v)]);
    }
    v
}

impl ToolBodies<TestStore, TestRecorder, ()> for Measure {
    fn memory_search(
        &self,
        _: &Bundle,
        a: &SearchArgs,
        _: Option<&dyn Any>,
    ) -> Result<PyValue, Failure> {
        match &a.scopes {
            PyValue::List(l) => int(l.len()),
            other => Ok(other.clone()),
        }
    }
    fn memory_show(
        &self,
        _: &Bundle,
        a: &ShowArgs,
        _: Option<&dyn Any>,
    ) -> Result<PyValue, Failure> {
        // `deep`: the answer is nested `DEEP` deep.
        match &a.id {
            PyValue::Str(id) if *id == cps("deep") => Ok(nested(DEEP)),
            id => Ok(id.clone()),
        }
    }
    fn memory_write(
        &self,
        _: &Bundle,
        a: &WriteArgs,
        _: Option<&dyn Any>,
    ) -> Result<PyValue, Failure> {
        int(depth(a.review.as_ref().unwrap()))
    }
    fn memory_update(
        &self,
        _: &Bundle,
        a: &UpdateArgs,
        _: Option<&dyn Any>,
    ) -> Result<PyValue, Failure> {
        int(depth(a.review.as_ref().unwrap()))
    }
    fn memory_remove(
        &self,
        _: &Bundle,
        _: &RemoveArgs,
        _: Option<&dyn Any>,
    ) -> Result<PyValue, Failure> {
        int(0)
    }
}

#[test]
fn deep_objects_pass_without_a_copy() {
    let deps = bundle(TestStore::new(1), None, None);
    let mut w = WriteArgs::new(PyValue::str("c"), PyValue::None);
    w.review = Some(nested(DEEP));
    let got = deps.memory_write(&Measure, w, None, &retryable).unwrap();
    assert_eq!(got, PyValue::Int(DEEP.to_string()));
    let mut u = UpdateArgs::new(PyValue::str("m"));
    u.review = Some(nested(DEEP));
    let got = deps.memory_update(&Measure, u, None, &retryable).unwrap();
    assert_eq!(got, PyValue::Int(DEEP.to_string()));
    let a = ShowArgs::new(PyValue::str("deep"));
    let got = deps.memory_show(&Measure, a, None, &retryable).unwrap();
    assert_eq!(depth(&got), DEEP);
}

#[test]
fn integers_past_every_width() {
    let deps = bundle(TestStore::new(1), None, None);
    for n in [
        "9".repeat(400),
        format!("-{}", "9".repeat(400)),
        u64::MAX.to_string(),
        i64::MIN.to_string(),
        "0".into(),
    ] {
        let mut a = SearchArgs::new(PyValue::str("q"));
        a.scopes = PyValue::Int(n.clone());
        let got = deps.memory_search(&Measure, a, None, &retryable).unwrap();
        assert_eq!(got, PyValue::Int(n));
    }
    let id = PyValue::Str(vec![0xD800, 0x10FFFF, 0]);
    let got = deps
        .memory_show(&Measure, ShowArgs::new(id.clone()), None, &retryable)
        .unwrap();
    assert_eq!(got, id);
}

fn search(n: usize) {
    let deps = bundle(TestStore::new(1), None, None);
    let mut a = SearchArgs::new(PyValue::str("q"));
    a.scopes = PyValue::List(vec![PyValue::str("projects:a"); n]);
    let got = deps.memory_search(&Measure, a, None, &retryable).unwrap();
    assert_eq!(got, PyValue::Int(n.to_string()));
}

#[test]
fn a_million_scopes_grow_in_proportion() {
    search(1_000_000);
    timing::grows_within(
        "memory_search with 100,000 and 1,000,000 scopes",
        timing::TENFOLD,
        &mut || timing::once(|| search(100_000)),
        &mut || timing::once(|| search(1_000_000)),
    );
}
