//! Hostile input to `recorded_caller`: many checkouts and views, a path
//! of a million code points and one nested a hundred thousand deep, the
//! order's integer bounds, lone surrogates and NUL. No panic in debug or
//! release, and time that grows in proportion to the views read.
//!
//! The model runs over a store of its own (`Indexed`) that answers a
//! `column_in` read through a hash set: the recording fake of the golden
//! test scans its list for every row, which would time the fake.

mod common;
mod timing;

use std::collections::{BTreeMap, HashSet};

use bettermemory_core::admission::recorded_caller_on;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::membership::{
    Error, LivenessSeam, Membership, MembershipStore, Options, Query, Written,
};
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::membership_rows::{dec, field, lines};

/// Canned tables, read only.
struct Indexed(BTreeMap<String, Vec<PyValue>>);

impl MembershipStore for Indexed {
    type Error = PyStr;
    fn in_batch(&self) -> bool {
        false
    }
    fn batch<T>(&self, f: &mut dyn FnMut() -> Result<T, Error<PyStr>>) -> Result<T, Error<PyStr>> {
        f()
    }
    fn put_membership(&self, _: &[u32], _: &PyValue, _: Option<&[u32]>) -> Result<Written, PyStr> {
        Err(cps("read only"))
    }
    fn delete_membership(
        &self,
        _: &[u32],
        _: &PyValue,
        _: Option<&[u32]>,
    ) -> Result<Written, PyStr> {
        Err(cps("read only"))
    }
    fn record_membership(
        &self,
        _: &[u32],
        _: &PyValue,
        _: Option<&[u32]>,
    ) -> Result<Written, PyStr> {
        Err(cps("read only"))
    }
    fn membership_rows(&self, table: &str, q: &Query) -> Result<Vec<PyValue>, PyStr> {
        assert!(
            q.where_.is_none() && q.order_by.is_empty(),
            "an unplanned read"
        );
        let rows = self.0.get(table).map_or(&[][..], Vec::as_slice);
        let Some((column, values)) = &q.column_in else {
            return Ok(rows.to_vec());
        };
        let wanted: HashSet<&PyStr> = values
            .iter()
            .filter_map(|v| match v {
                PyValue::Str(t) => Some(t),
                _ => None,
            })
            .collect();
        let column = String::from_utf8(column.iter().map(|&c| c as u8).collect()).unwrap();
        Ok(rows
            .iter()
            .filter(|r| matches!(r.get(&column), Some(PyValue::Str(t)) if wanted.contains(t)))
            .cloned()
            .collect())
    }
    fn next_membership_id(&self, _: &str, _: &str) -> Result<PyStr, PyStr> {
        Err(cps("read only"))
    }
    fn next_membership_number(&self, _: &str, _: &str) -> Result<i64, PyStr> {
        Err(cps("read only"))
    }
}

fn model(t: BTreeMap<String, Vec<PyValue>>) -> Membership<Indexed> {
    let now = DateTime::from_isoformat(&cps("2026-03-04T05:06:07")).expect("a datetime");
    Membership::new(
        Indexed(t),
        cps("M1"),
        Options {
            liveness: LivenessSeam::Given(Box::new(|_: &Checkout, _: &View| cps("live"))),
            token_writer: None,
            now: Box::new(move || now),
            session: None,
        },
    )
}

fn header() -> PyValue {
    lines("admission_recorded.jsonl").swap_remove(0)
}

fn base(h: &PyValue, table: &str) -> Vec<(PyValue, PyValue)> {
    match &dec(field(field(h, "bases"), table)) {
        PyValue::Dict(items) => items.clone(),
        other => panic!("a base row: {other:?}"),
    }
}

fn with(mut row: Vec<(PyValue, PyValue)>, sets: Vec<(&str, PyValue)>) -> PyValue {
    for (k, v) in sets {
        let key = PyValue::str(k);
        match row.iter_mut().find(|(c, _)| *c == key) {
            Some(slot) => slot.1 = v,
            None => row.push((key, v)),
        }
    }
    PyValue::Dict(row)
}

/// One project, `n` checkouts of it, each with the views `paths(i)`.
fn tables(
    h: &PyValue,
    n: usize,
    paths: impl Fn(usize) -> Vec<(PyStr, i64)>,
) -> BTreeMap<String, Vec<PyValue>> {
    let (p, k, v) = (
        base(h, "projects"),
        base(h, "checkouts"),
        base(h, "checkout_views"),
    );
    let mut checkouts = Vec::with_capacity(n);
    let mut views = Vec::new();
    for i in 0..n {
        let kid = PyValue::str(&format!("K{i}"));
        checkouts.push(with(
            k.clone(),
            vec![("id", kid.clone()), ("project", PyValue::str("P1"))],
        ));
        for (path, order) in paths(i) {
            views.push(with(
                v.clone(),
                vec![
                    ("checkout", kid.clone()),
                    ("path", PyValue::Str(path)),
                    ("seen_order", PyValue::int(i128::from(order))),
                ],
            ));
        }
    }
    let mut t = BTreeMap::new();
    t.insert(
        "projects".into(),
        vec![with(p, vec![("id", PyValue::str("P1"))])],
    );
    t.insert("checkouts".into(), checkouts);
    t.insert("checkout_views".into(), views);
    t
}

fn ask(
    _h: &PyValue,
    t: BTreeMap<String, Vec<PyValue>>,
    path: &[u32],
    flavour: Flavour,
) -> Option<PyStr> {
    let mut m = model(t);
    recorded_caller_on(&mut m, path, flavour)
        .expect("no error")
        .map(|r| r.checkout.expect("a checkout"))
}

#[test]
fn many_views_in_linear_time() {
    let h = header();
    let make = |n: usize| {
        tables(&h, n, |i| {
            vec![
                (cps(&format!("/w/{i}")), 1),
                (cps(&format!("/w/{i}/sub/")), 2),
            ]
        })
    };
    let want = cps("/w/7/sub/x");
    assert_eq!(ask(&h, make(10), &want, Flavour::Posix), Some(cps("K7")));
    let (small, large) = (make(2_000), make(20_000));
    timing::grows_within(
        "recorded_caller: 4,000 and 40,000 views",
        timing::TENFOLD,
        &mut || {
            timing::once(|| {
                assert_eq!(
                    ask(&h, small.clone(), &want, Flavour::Posix),
                    Some(cps("K7"))
                );
            })
        },
        &mut || {
            timing::once(|| {
                assert_eq!(
                    ask(&h, large.clone(), &want, Flavour::Windows),
                    Some(cps("K7"))
                );
            })
        },
    );
}

#[test]
fn long_and_deep_paths() {
    let h = header();
    let deep: PyStr = "/a".chars().map(u32::from).cycle().take(200_000).collect();
    let mut below = deep.clone();
    below.extend(cps("/b"));
    let dots: PyStr = "/./.."
        .chars()
        .map(u32::from)
        .cycle()
        .take(500_000)
        .collect();
    let seps: PyStr = std::iter::repeat_n(u32::from(b'/'), 1_000_000).collect();
    let back: PyStr = std::iter::repeat_n(u32::from(b'\\'), 1_000_000).collect();
    for flavour in [Flavour::Posix, Flavour::Windows] {
        let t = tables(&h, 3, |i| match i {
            0 => vec![(deep.clone(), 1)],
            1 => vec![(seps.clone(), 1), (dots.clone(), 2)],
            _ => vec![(back.clone(), i64::MAX)],
        });
        assert_eq!(ask(&h, t.clone(), &below, flavour), Some(cps("K0")));
        assert!(ask(&h, t.clone(), &seps, flavour).is_some());
        let _ = ask(&h, t.clone(), &dots, flavour);
        let _ = ask(&h, t, &back, flavour);
    }
    let run = |n: usize| {
        let p: PyStr = "/a".chars().map(u32::from).cycle().take(n).collect();
        let t = tables(&h, 1, |_| vec![(p.clone(), 1)]);
        (p, t)
    };
    let (sp, st) = run(100_000);
    let (lp, lt) = run(1_000_000);
    timing::grows_within(
        "recorded_caller: a root of 100,000 and 1,000,000 code points",
        timing::TENFOLD,
        &mut || timing::once(|| assert!(ask(&h, st.clone(), &sp, Flavour::Posix).is_some())),
        &mut || timing::once(|| assert!(ask(&h, lt.clone(), &lp, Flavour::Posix).is_some())),
    );
}

#[test]
fn order_bounds_and_odd_code_points() {
    let h = header();
    let t = tables(&h, 3, |i| {
        let order = [i64::MIN, i64::MAX, i64::MAX][i];
        vec![(cps("/o"), order)]
    });
    // The highest order wins; of two at i64::MAX the first stays.
    assert_eq!(ask(&h, t, &cps("/o/x"), Flavour::Posix), Some(cps("K1")));
    let odd: PyStr = vec![0x2F, 0xD800, 0x00, 0xDFFF, 0x10FFFF, 0x2F, 0x61];
    let root: PyStr = odd[..5].to_vec();
    for flavour in [Flavour::Posix, Flavour::Windows] {
        let t = tables(&h, 1, |_| vec![(root.clone(), 1)]);
        assert_eq!(ask(&h, t, &odd, flavour), Some(cps("K0")));
    }
}
