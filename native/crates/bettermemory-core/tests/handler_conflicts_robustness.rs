//! Hostile input for `handler_conflicts`: a queue of tens of thousands
//! of rows, bodies of a million code points, similarities that are NaN or
//! infinite, a window at the integer bounds, a memory with ten thousand
//! links. Nothing panics, and the time grows with the input as the
//! reference's does (linear in the rows, the bodies and the links).

mod common;
mod timing;

use std::collections::HashMap;

use bettermemory_core::conflicts::{
    ConflictCandidate, ConflictRows, ConflictWrites, QueueError, QueueStore, RawRow,
};
use bettermemory_core::handler_conflicts::{
    memory_conflicts, sides, Args, ConflictStore, Deps, LoadError, MemberReads, MemberWrites,
    UpdateError,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{LinkType, Memory, MemoryLink};
use bettermemory_core::session::SessionState;
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::cps;
use common::conflicts_queue::{dt, memory};
use common::handler_conflicts::{Fx, Recorder};

const U: &str = "2024-03-01T12:00:00+00:00";

/// A store indexed by id, logging nothing: the stub's linear lookups
/// would time the stub.
#[derive(Clone, Default)]
struct Fast {
    mem: HashMap<PyStr, Memory>,
    table: Vec<RawRow>,
}

impl ConflictRows for Fast {
    fn list_conflicts(&mut self) -> Result<Vec<RawRow>, QueueError> {
        Ok(self.table.clone())
    }
    fn count_memories(&mut self) -> Result<i64, QueueError> {
        Ok(self.mem.len() as i64)
    }
}

impl ConflictWrites for Fast {
    fn put_conflict(&mut self, record: &PyValue, _: Option<&str>) -> Result<(), QueueError> {
        let PyValue::Dict(items) = record else {
            panic!("a dict")
        };
        let id = &items[0].1;
        match self.table.iter_mut().find(|r| &r[0].1 == id) {
            Some(slot) => *slot = items.clone(),
            None => self.table.push(items.clone()),
        }
        Ok(())
    }
    fn delete_conflict(&mut self, id: &[u32], _: Option<&str>) -> Result<(), QueueError> {
        let id = PyValue::Str(id.to_vec());
        self.table.retain(|r| r[0].1 != id);
        Ok(())
    }
}

impl QueueStore for Fast {
    type Batch<'t> = Fast;
    fn batch<R>(
        &mut self,
        body: impl FnOnce(&mut Fast) -> Result<R, QueueError>,
    ) -> Result<R, QueueError> {
        let saved = self.clone();
        body(self).inspect_err(|_| *self = saved)
    }
}

impl MemberReads for Fast {
    fn load_one(&mut self, id: &[u32]) -> Result<Memory, LoadError> {
        self.mem
            .get(id)
            .cloned()
            .ok_or_else(|| LoadError::Absent(vec![PyValue::str("gone")]))
    }
}

impl MemberWrites for Fast {
    fn update(&mut self, memory: Memory, _: bool) -> Result<(), UpdateError> {
        self.mem.insert(memory.fields.id.clone(), memory);
        Ok(())
    }
}

impl ConflictStore for Fast {
    fn load_all(&mut self) -> Result<Vec<Memory>, Failure> {
        Ok(self.mem.values().cloned().collect())
    }
}

fn mid(i: usize) -> PyStr {
    cps(&format!("01JF8ZQ{i:019}"))
}

fn row(i: usize, a: usize, b: usize, similarity: f64) -> RawRow {
    let c = ConflictCandidate {
        id: cps(&format!("cf-{i}")),
        a_id: mid(a),
        b_id: mid(b),
        summary_a: cps("sa"),
        summary_b: cps("sb"),
        similarity,
        method: cps("jaccard"),
        detector: cps("polarity"),
        created: cps("c0"),
        status: cps("pending"),
        verdict_ts: None,
        note: None,
        verdict_hash_a: None,
        verdict_hash_b: None,
    };
    match &c.to_dict() {
        PyValue::Dict(items) => items.clone(),
        other => panic!("a dict, not {other:?}"),
    }
}

/// `rows` pairs over `rows / 2` memories, every tenth member missing.
fn queue(rows: usize, sim: impl Fn(usize) -> f64) -> Fast {
    let members = (rows / 2).max(2);
    let mut store = Fast::default();
    for i in 0..members {
        if i % 10 != 9 {
            let body = cps(&format!("memory {i} says the port is {}", i % 7));
            store.mem.insert(mid(i), memory(mid(i), body, U));
        }
    }
    for i in 0..rows {
        store
            .table
            .push(row(i, i % members, (i * 7 + 1) % members, sim(i)));
    }
    store
}

fn call(store: &mut Fast, args: Args<'_>) -> Result<PyValue, Failure> {
    let state = SessionState::new(&mut Fx { n: 0 });
    let mut rec = Recorder::default();
    let now = dt("2026-02-03T04:05:06+00:00");
    let deps = Deps {
        state: &state,
        fx: &mut Fx { n: 0 },
        log: &mut rec,
        utcnow: &mut || now,
        warn: &mut |_| {},
    };
    memory_conflicts(deps, store, args)
}

fn total(v: &PyValue) -> String {
    let PyValue::Dict(items) = v else {
        panic!("a dict")
    };
    match items
        .iter()
        .find(|(k, _)| *k == PyValue::str("pending_total"))
    {
        Some((_, PyValue::Int(n))) => n.clone(),
        other => panic!("no total: {other:?}"),
    }
}

#[test]
fn twenty_thousand_rows_list_in_linear_time() {
    let mut big = queue(20_000, |i| (i % 13) as f64 / 13.0);
    let out = call(&mut big, Args::default()).expect("a listing");
    assert!(total(&out).parse::<usize>().expect("a count") > 10_000);
    let small = queue(2_000, |i| (i % 13) as f64 / 13.0);
    let large = queue(20_000, |i| (i % 13) as f64 / 13.0);
    timing::grows_within(
        "the listing of 20,000 rows against 2,000",
        timing::TENFOLD,
        &mut || {
            let mut s = small.clone();
            timing::once(|| call(&mut s, Args::default()))
        },
        &mut || {
            let mut s = large.clone();
            timing::once(|| call(&mut s, Args::default()))
        },
    );
}

#[test]
fn similarities_that_do_not_order_do_not_panic() {
    let odd = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -0.0,
        0.0,
        f64::MAX,
    ];
    let mut store = queue(600, |i| odd[i % odd.len()]);
    let out = call(
        &mut store,
        Args {
            max_results: i64::MAX,
            ..Args::default()
        },
    )
    .expect("a listing");
    let PyValue::Dict(items) = &out else { panic!() };
    let PyValue::List(rows) = &items[0].1 else {
        panic!("pending first")
    };
    assert_eq!(rows.len().to_string(), total(&out));
}

#[test]
fn the_window_at_the_integer_bounds() {
    let mut store = queue(10, |_| 0.5);
    for bad in [i64::MIN, -1, 0] {
        let args = Args {
            max_results: bad,
            ..Args::default()
        };
        assert_eq!(
            call(&mut store, args),
            Err(Failure::Value(cps(
                "max_results must be a positive integer"
            )))
        );
    }
    let args = Args {
        max_results: i64::MAX,
        ..Args::default()
    };
    assert!(call(&mut store, args).is_ok());
}

#[test]
fn bodies_of_a_million_code_points() {
    let id = cps("01JF8ZQ0000000000000000001");
    let make = |n: usize| {
        let mut stem: Vec<u32> = (0..n)
            .map(|i| [0x61, 0x20, 0x1F600, 0xDC80][i % 4])
            .collect();
        let mut b = stem.clone();
        stem.push(0x31);
        b.push(0x32);
        (stem, b)
    };
    let (a, b) = make(1_000_000);
    let PyValue::Dict(pair) = &sides((&id, &a), (&id, &b)) else {
        panic!("a dict")
    };
    assert_eq!(pair.len(), 2);
    let (sa, sb) = make(100_000);
    let (la, lb) = make(1_000_000);
    timing::grows_within(
        "_sides over bodies of 1,000,000 code points against 100,000",
        timing::TENFOLD,
        &mut || timing::once(|| sides((&id, &sa), (&id, &sb))),
        &mut || timing::once(|| sides((&id, &la), (&id, &lb))),
    );
}

fn linked(n: usize) -> Fast {
    let mut store = queue(2, |_| 0.5);
    let (a, b) = (mid(0), mid(1));
    let m = store.mem.get_mut(&a).expect("a member");
    for i in 0..n {
        m.links.push(MemoryLink {
            link_type: if i % 2 == 0 {
                LinkType::Contradicts
            } else {
                LinkType::Extends
            },
            target_id: if i % 3 == 0 { b.clone() } else { mid(i + 5) },
            note: None,
        });
    }
    store.table = vec![row(0, 0, 1, 0.5)];
    store
}

#[test]
fn a_memory_with_ten_thousand_links() {
    let args = Args {
        resolve: Some(&[0x63, 0x66, 0x2D, 0x30]),
        verdict: Some(&[0x63, 0x6F, 0x6D, 0x70, 0x61, 0x74, 0x69, 0x62, 0x6C, 0x65]),
        ..Args::default()
    };
    let mut store = linked(10_000);
    call(&mut store, args).expect("a verdict");
    let left = &store.mem[&mid(0)].links;
    assert!(left
        .iter()
        .all(|l| !(l.link_type == LinkType::Contradicts && l.target_id == mid(1))));
    let (small, large) = (linked(2_000), linked(20_000));
    timing::grows_within(
        "a compatible verdict over 20,000 links against 2,000",
        timing::TENFOLD,
        &mut || {
            let mut s = small.clone();
            timing::once(|| call(&mut s, args))
        },
        &mut || {
            let mut s = large.clone();
            timing::once(|| call(&mut s, args))
        },
    );
}
