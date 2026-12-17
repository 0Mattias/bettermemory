//! Cases a plausible wrong `prefetch_declared` or span fails: the
//! declared spellings cleared with the views' liveness when the span ends
//! on an error and on an unwind, an inner span keeping the outer one's
//! spellings, nothing read inside the store's transaction or outside a
//! span, the reads run on a thread of their own while `beside` runs on
//! the calling one, the reads kept in `kept` before an unwind out of
//! `beside` goes on, each folder read under its own board key (a
//! backslash and a lone surrogate included), and the snapshot a copy.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_folder_cases;
mod membership_prefetch_cases;
mod membership_sight_cases;
#[path = "common/membership_rung.rs"]
mod rung;

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bettermemory_core::fsdata::Flavour;
use bettermemory_core::location_reads::{Board, Clock};
use bettermemory_core::membership_folder::DeclaredBatch;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::session::OrderedMap;
use bettermemory_core::unicode::cps;

use membership_prefetch_cases::{locations, never, recorder, template};
use membership_sight_cases::{model, Model};

fn c(t: &str) -> PyStr {
    cps(t)
}

fn abc() -> Vec<PyStr> {
    vec![c("/w/c"), c("/w/a"), c("/w/b")]
}

fn seeded(pairs: &[(&str, Option<&str>)]) -> OrderedMap<PyStr, Option<PyStr>> {
    let mut k = OrderedMap::default();
    for (d, v) in pairs {
        k.insert(c(d), v.map(c));
    }
    k
}

fn seed(m: &mut Model, pairs: &[(&str, &str)]) {
    let mut k = seeded(
        &pairs
            .iter()
            .map(|(d, v)| (*d, Some(*v)))
            .collect::<Vec<_>>(),
    );
    let r: Result<(), ()> =
        m.prefetch_declared_in(Flavour::Posix, &[], None, Some(&mut k), never());
    r.unwrap();
}

fn held(m: &Model) -> HashMap<PyStr, PyStr> {
    m.declared_spellings()
}

fn one(d: &str, v: &str) -> HashMap<PyStr, PyStr> {
    HashMap::from([(c(d), c(v))])
}

fn board() -> Board<String, PyStr, String> {
    let start = Instant::now();
    let clock: Clock = Arc::new(move || start.elapsed().as_secs_f64());
    Board::new(clock)
}

#[test]
fn an_error_out_of_the_span_clears_the_spellings_with_the_views() {
    let mut m = model(&template(&abc()));
    let r: Result<(), &str> = m.liveness_held(|m| {
        seed(m, &[("/w/a", "/r/a")]);
        assert_eq!(held(m), one("/w/a", "/r/a"));
        Err("raised")
    });
    assert_eq!(r, Err("raised"));
    assert!(m.live_held().is_none());
    assert!(held(&m).is_empty());
    // A span opened after holds nothing of the one before.
    m.liveness_held(|m| {
        assert!(held(m).is_empty(), "a new span starts without spellings");
        assert_eq!(m.live_held().map(HashMap::len), Some(0));
    });
}

#[test]
fn an_unwind_out_of_the_span_clears_the_spellings_with_the_views() {
    let mut m = model(&template(&abc()));
    let out = catch_unwind(AssertUnwindSafe(|| {
        m.liveness_held(|m| {
            seed(m, &[("/w/a", "/r/a")]);
            panic!("unwound");
        })
    }));
    assert!(out.is_err());
    assert!(m.live_held().is_none());
    assert!(held(&m).is_empty());
    m.liveness_held(|m| assert!(held(m).is_empty()));
}

#[test]
fn an_inner_span_keeps_the_outer_spellings() {
    let mut m = model(&template(&abc()));
    m.liveness_held(|m| {
        seed(m, &[("/w/a", "/r/a")]);
        m.liveness_held(|m| {
            assert_eq!(held(m), one("/w/a", "/r/a"));
            seed(m, &[("/w/b", "/r/b")]);
        });
        let mut want = one("/w/a", "/r/a");
        want.insert(c("/w/b"), c("/r/b"));
        assert_eq!(held(m), want, "the inner span's end clears nothing");
    });
    assert!(held(&m).is_empty());
}

#[test]
fn nothing_is_read_in_the_store_transaction_and_beside_still_runs() {
    let case = template(&abc());
    let mut m = model(&case);
    m.store().inner.0.borrow_mut().outer = true;
    let locs = locations(&case);
    let mut kept = seeded(&[("/w/a", Some("/r/a"))]);
    let mut ran = 0;
    let mut beside = |_: &mut Model| -> Result<(), ()> {
        ran += 1;
        Ok(())
    };
    m.liveness_held(|m| {
        m.prefetch_declared_in(
            Flavour::Posix,
            &locs,
            Some(&mut beside),
            Some(&mut kept),
            never(),
        )
        .unwrap();
        assert!(held(m).is_empty(), "kept is not put in the span either");
    });
    assert_eq!(ran, 1);
    assert_eq!(kept.len(), 1);
    assert!(
        m.store().inner.0.borrow().log.is_empty(),
        "no table is read"
    );
}

#[test]
fn nothing_is_read_outside_a_span() {
    let case = template(&abc());
    let mut m = model(&case);
    let locs = locations(&case);
    let mut ran = 0;
    let mut beside = |_: &mut Model| -> Result<(), ()> {
        ran += 1;
        Ok(())
    };
    let mut kept = seeded(&[("/w/a", Some("/r/a"))]);
    m.prefetch_declared_in(
        Flavour::Posix,
        &locs,
        Some(&mut beside),
        Some(&mut kept),
        never(),
    )
    .unwrap();
    assert_eq!(ran, 1);
    assert!(held(&m).is_empty());
    assert!(m.store().inner.0.borrow().log.is_empty());
}

#[test]
fn the_reads_run_on_their_own_thread_while_beside_runs() {
    let case = template(&abc());
    let mut m = model(&case);
    let locs = locations(&case);
    let (tx, rx) = mpsc::channel::<()>();
    let seen = Arc::new(Mutex::new(None));
    let named = Arc::clone(&seen);
    let batch: DeclaredBatch<'static> = Box::new(move |todo: &[PyStr]| {
        *named.lock().unwrap() = std::thread::current().name().map(str::to_owned);
        rx.recv_timeout(Duration::from_secs(20)).ok()?;
        Some(
            todo.iter()
                .map(|d| Some(d.iter().rev().copied().collect()))
                .collect(),
        )
    });
    let mut beside = |_: &mut Model| -> Result<(), ()> {
        tx.send(()).unwrap();
        Ok(())
    };
    let mut kept = OrderedMap::default();
    m.liveness_held(|m| {
        m.prefetch_declared_in(
            Flavour::Posix,
            &locs,
            Some(&mut beside),
            Some(&mut kept),
            batch,
        )
        .unwrap();
        assert_eq!(held(m).len(), 3, "the reads waited on beside and were kept");
    });
    assert_eq!(
        seen.lock().unwrap().as_deref(),
        Some("bettermemory-declared")
    );
    let order: Vec<PyStr> = kept.keys().cloned().collect();
    assert_eq!(order, vec![c("/w/a"), c("/w/b"), c("/w/c")]);
}

#[test]
fn an_unwind_out_of_beside_keeps_the_reads_first() {
    let case = template(&abc());
    let mut m = model(&case);
    let locs = locations(&case);
    let jobs = Arc::new(Mutex::new(Vec::new()));
    let batch = recorder(
        Arc::clone(&jobs),
        Some(vec![Some(c("/r/a")), None, Some(c("/r/c"))]),
    );
    let mut kept = seeded(&[("/w/z", None)]);
    let out = catch_unwind(AssertUnwindSafe(|| {
        m.liveness_held(|m| {
            let mut beside = |_: &mut Model| -> Result<(), ()> { panic!("beside unwound") };
            m.prefetch_declared_in(
                Flavour::Posix,
                &locs,
                Some(&mut beside),
                Some(&mut kept),
                batch,
            )
        })
    }));
    assert!(out.is_err());
    let got: Vec<(PyStr, Option<PyStr>)> =
        kept.iter().map(|(d, v)| (d.clone(), v.clone())).collect();
    assert_eq!(
        got,
        vec![
            (c("/w/z"), None),
            (c("/w/a"), Some(c("/r/a"))),
            (c("/w/b"), None),
            (c("/w/c"), Some(c("/r/c"))),
        ]
    );
    assert!(held(&m).is_empty(), "the span ended on the unwind");
}

#[test]
fn each_folder_is_read_under_its_own_board_key() {
    // `/w/x\` followed by `x{d800}` spells, unescaped, what the lone
    // surrogate's escape would: each must be read under its own key.
    let mut lone = c("/w/x");
    lone.push(0xd800);
    let literal = c("/w/x\\x{d800}");
    let doubled = c("/w/x\\\\x{d800}");
    let dirs = vec![lone.clone(), literal.clone(), doubled.clone(), c("/w/e")];
    let case = template(&dirs);
    let mut m = model(&case);
    let locs = locations(&case);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    let read = Arc::new(move |folder: &[u32]| -> Result<PyStr, String> {
        log.lock().unwrap().push(folder.to_vec());
        if folder == c("/w/e").as_slice() {
            return Err("unreadable".into());
        }
        let mut v = c("/r");
        v.extend_from_slice(folder);
        Ok(v)
    });
    let board = board();
    let mut kept = OrderedMap::default();
    m.liveness_held(|m| {
        let r: Result<(), ()> = m.prefetch_declared(&locs, None, Some(&mut kept), read, &board);
        r.unwrap();
        let spelled = held(m);
        for d in [&lone, &literal, &doubled] {
            let mut want = c("/r");
            want.extend_from_slice(d);
            assert_eq!(spelled.get(d), Some(&want), "{d:?}");
        }
        assert!(
            !spelled.contains_key(&c("/w/e")),
            "a read that raised is not kept"
        );
    });
    assert_eq!(kept.get(&c("/w/e")), Some(&None));
    assert_eq!(kept.len(), 4);
    let mut asked = asked.lock().unwrap().clone();
    asked.sort();
    let mut want = dirs.clone();
    want.sort();
    assert_eq!(asked, want, "each folder read once, as stored");
}

#[test]
fn the_snapshot_is_a_copy_and_empty_outside_the_span() {
    let mut m = model(&template(&abc()));
    let snap = m.liveness_held(|m| {
        seed(m, &[("/w/a", "/r/a")]);
        let snap = m.declared_spellings();
        seed(m, &[("/w/b", "/r/b")]);
        assert_eq!(held(m).len(), 2);
        snap
    });
    assert_eq!(snap, one("/w/a", "/r/a"));
    assert!(m.declared_spellings().is_empty());
}

#[test]
fn a_failing_batch_keeps_nothing_and_leaves_kept_alone() {
    let case = template(&abc());
    let mut m = model(&case);
    let locs = locations(&case);
    let jobs = Arc::new(Mutex::new(Vec::new()));
    let mut kept = seeded(&[("/w/z", Some("/r/z"))]);
    m.liveness_held(|m| {
        let r: Result<(), ()> = m.prefetch_declared_in(
            Flavour::Posix,
            &locs,
            None,
            Some(&mut kept),
            recorder(Arc::clone(&jobs), None),
        );
        r.unwrap();
        assert_eq!(held(m), one("/w/z", "/r/z"), "only kept's own spelling");
    });
    assert_eq!(jobs.lock().unwrap().len(), 3);
    assert_eq!(kept.len(), 1);
}
