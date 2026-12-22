//! Plausible wrong implementations of `daemon_loop` that the golden rows
//! refuse. Each mutant runs over the rows of its kind and must part from
//! the reference on at least one.

mod common;

use bettermemory_core::daemon_lock::{acquire_lock, release_lock};
use bettermemory_core::daemon_loop::{held_line, Holder, Served};
use bettermemory_core::daemon_serve::Fault;
use bettermemory_core::daemon_state::LOCK_WAIT_SECONDS;
use bettermemory_core::index_check::Logged;
use bettermemory_core::unicode::cps;
use common::daemon_serve_loop::{
    held_row, loop_row, recorded, Fx, Impl, JumpClock, ScriptLock, REFERENCE,
};
use serde_json::Value;

fn rows(kind: &str) -> (Value, Vec<Value>) {
    let lines = common::jsonl("daemon_serve_loop.jsonl");
    let header = lines[0].clone();
    let rows: Vec<Value> = lines
        .into_iter()
        .skip(1)
        .filter(|r| r["k"] == kind)
        .collect();
    assert!(!rows.is_empty(), "no {kind} row");
    (header, rows)
}

fn killed(imp: &Impl) -> bool {
    let (header, rows) = rows("loop");
    rows.iter().any(|row| {
        let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            loop_row(row, &header, imp).0
        }));
        built.map_or(true, |b| b != recorded(row))
    })
}

fn error(store: &[u32]) -> Logged {
    Logged {
        level: "error",
        text: [
            &cps("saving the removed store ")[..],
            store,
            &cps(" failed"),
        ]
        .concat(),
    }
}

#[test]
fn the_reference_passes() {
    assert!(!killed(&REFERENCE));
}

type Step = fn(&mut Holder, &mut Fx, &[u32], &mut Vec<Logged>) -> Result<(), Fault>;

/// The lifespan's end with its settle replaced, the stop's settle too.
fn with_settle(settle: Step, end: Step) -> Impl {
    Impl {
        settle,
        lifespan_end: end,
        ..REFERENCE
    }
}

fn end_then(h: &mut Holder, fx: &mut Fx) -> Result<(), Fault> {
    h.stopping = true;
    bettermemory_core::daemon_loop::Orphaning::stop_watch(fx)
}

fn warns_always(h: &mut Holder, fx: &mut Fx, s: &[u32], l: &mut Vec<Logged>) -> Result<(), Fault> {
    h.fired = false;
    h.settle(fx, s, l)
}

fn saves_anew(h: &mut Holder, fx: &mut Fx, s: &[u32], l: &mut Vec<Logged>) -> Result<(), Fault> {
    h.orphan = None;
    h.settle(fx, s, l)
}

fn unmarked(h: &mut Holder, fx: &mut Fx, s: &[u32], l: &mut Vec<Logged>) -> Result<(), Fault> {
    let answer = h.settle(fx, s, l);
    h.settled = false;
    answer
}

#[test]
fn a_settle_that_warns_though_the_watch_fired_is_killed() {
    let end: Step = |h, fx, s, l| {
        end_then(h, fx)?;
        warns_always(h, fx, s, l)
    };
    assert!(killed(&with_settle(warns_always, end)));
}

#[test]
fn a_settle_that_saves_anew_over_its_orphan_is_killed() {
    let end: Step = |h, fx, s, l| {
        end_then(h, fx)?;
        saves_anew(h, fx, s, l)
    };
    assert!(killed(&with_settle(saves_anew, end)));
}

#[test]
fn an_orphaned_that_skips_the_exit_on_a_failed_save_is_killed() {
    fn orphaned(h: &mut Holder, fx: &mut Fx, s: &[u32], l: &mut Vec<Logged>) -> Result<(), Fault> {
        h.fired = true;
        match bettermemory_core::daemon_loop::Orphaning::save(fx, None) {
            Ok(o) => {
                h.orphan = o;
                bettermemory_core::daemon_loop::Orphaning::shutdown(fx);
            }
            Err(_) => l.push(error(s)),
        }
        Ok(())
    }
    assert!(killed(&Impl {
        orphaned,
        ..REFERENCE
    }));
}

#[test]
fn an_orphaned_that_raises_its_save_is_killed() {
    fn orphaned(h: &mut Holder, fx: &mut Fx, _: &[u32], _: &mut Vec<Logged>) -> Result<(), Fault> {
        h.fired = true;
        let saved = bettermemory_core::daemon_loop::Orphaning::save(fx, None);
        bettermemory_core::daemon_loop::Orphaning::shutdown(fx);
        h.orphan = saved?;
        Ok(())
    }
    assert!(killed(&Impl {
        orphaned,
        ..REFERENCE
    }));
}

#[test]
fn a_lifespan_that_settles_before_the_watch_stops_is_killed() {
    let imp = Impl {
        lifespan_end: |h, fx, s, l| {
            h.stopping = true;
            h.settle(fx, s, l)?;
            bettermemory_core::daemon_loop::Orphaning::stop_watch(fx)
        },
        ..REFERENCE
    };
    assert!(killed(&imp));
}

#[test]
fn a_lifespan_that_leaves_the_settle_to_the_stop_is_killed() {
    let imp = Impl {
        lifespan_end: |_, fx, _, _| bettermemory_core::daemon_loop::Orphaning::stop_watch(fx),
        ..REFERENCE
    };
    assert!(killed(&imp));
}

#[test]
fn a_settle_that_does_not_mark_the_holder_is_killed() {
    let end: Step = |h, fx, s, l| {
        end_then(h, fx)?;
        unmarked(h, fx, s, l)
    };
    assert!(killed(&with_settle(unmarked, end)));
}

fn release_first(
    lfs: &mut ScriptLock,
    lock: &[u32],
    store: &[u32],
    log: &mut Vec<Logged>,
    body: &mut dyn FnMut(),
) -> Served<()> {
    match acquire_lock(lfs, &mut JumpClock(0), lock, LOCK_WAIT_SECONDS).expect("lock") {
        None => {
            log.push(held_line(store, lock));
            Served::Held
        }
        Some(held) => {
            release_lock(lfs, held);
            body();
            Served::Ran(())
        }
    }
}

fn release_on_return_only(
    lfs: &mut ScriptLock,
    lock: &[u32],
    store: &[u32],
    log: &mut Vec<Logged>,
    body: &mut dyn FnMut(),
) -> Served<()> {
    match acquire_lock(lfs, &mut JumpClock(0), lock, LOCK_WAIT_SECONDS).expect("lock") {
        None => {
            log.push(held_line(store, lock));
            Served::Held
        }
        Some(held) => {
            body();
            release_lock(lfs, held);
            Served::Ran(())
        }
    }
}

fn serve_held_anyway(
    lfs: &mut ScriptLock,
    lock: &[u32],
    store: &[u32],
    log: &mut Vec<Logged>,
    body: &mut dyn FnMut(),
) -> Served<()> {
    if acquire_lock(lfs, &mut JumpClock(0), lock, LOCK_WAIT_SECONDS)
        .expect("lock")
        .is_none()
    {
        log.push(held_line(store, lock));
    }
    body();
    Served::Ran(())
}

#[test]
fn every_wrong_lock_order_is_killed() {
    let (header, rows) = rows("held");
    for mutant in [release_first, release_on_return_only, serve_held_anyway] {
        let differs = rows
            .iter()
            .any(|row| held_row(row, &header, mutant) != *row);
        assert!(differs);
    }
}
