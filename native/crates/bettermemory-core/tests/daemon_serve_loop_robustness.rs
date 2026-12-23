//! `daemon_loop` under hostile input: store paths of a megabyte and of
//! code points no file system takes, a hundred thousand removals, an
//! optimizer that fails every run, a lock refused for ever; no panic, and
//! the work linear in its size.

mod common;
mod timing;

use bettermemory_core::daemon_loop::{held_line, run_optimizer, Holder, Orphaning};
use bettermemory_core::daemon_watch::Ticker;
use bettermemory_core::index_check::Logged;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use common::daemon_serve_loop::{reference_serve, Fx, ScriptLock};
use serde_json::json;

fn fx(saves: usize, moved: usize) -> Fx {
    Fx {
        events: Vec::new(),
        saves: (0..saves).map(|i| json!(format!("/o{i}"))).collect(),
        moved: vec![true; moved],
    }
}

#[test]
fn megabyte_and_foreign_store_paths_are_carried_whole() {
    let mut store: PyStr = vec![u32::from('x'); 1 << 20];
    store.extend([0xD800, 0x10FFFF, 0]);
    let line = held_line(&store, &store);
    assert_eq!(line.text.len(), 2 * store.len() + 71);
    let (mut holder, mut log) = (Holder::default(), Vec::new());
    let mut fx = fx(0, 1);
    fx.saves.push(json!("raise"));
    holder.orphaned(&mut fx, &store, &mut log).expect("logged");
    assert!(log[0].text.ends_with(&cps(" failed")));
    holder
        .lifespan_end(&mut fx, &store, &mut log)
        .expect("settled");
}

#[test]
fn a_hundred_thousand_removals_after_the_settle_save_nothing() {
    let (mut holder, mut log) = (Holder::default(), Vec::new());
    let mut fx = fx(1, 1);
    holder
        .lifespan_end(&mut fx, &cps("/s"), &mut log)
        .expect("settled");
    let before = fx.events.len();
    for _ in 0..100_000 {
        holder
            .orphaned(&mut fx, &cps("/s"), &mut log)
            .expect("nothing");
    }
    assert_eq!(fx.events.len(), before);
}

struct Ticks(usize);

impl Ticker for Ticks {
    fn wait(&mut self, _: f64) -> bool {
        if self.0 == 0 {
            return true;
        }
        self.0 -= 1;
        false
    }
}

fn optimize_fails(runs: usize) -> usize {
    let mut said = 0usize;
    run_optimizer(
        &mut Ticks(runs),
        &cps("/s"),
        || Err(vec![u32::from('e'); 64]),
        |_: Logged| said += 1,
    );
    said
}

#[test]
fn an_optimizer_failing_every_run_logs_each_in_linear_time() {
    assert_eq!(optimize_fails(10_000), 10_000);
    timing::grows_within(
        "20,000 and 200,000 failed runs",
        timing::TENFOLD,
        &mut || timing::once(|| optimize_fails(20_000)),
        &mut || timing::once(|| optimize_fails(200_000)),
    );
}

#[test]
fn a_lock_held_elsewhere_serves_nothing_whatever_the_paths() {
    for len in [0usize, 1, 1 << 16] {
        let path: PyStr = vec![u32::from('l'); len];
        let mut lfs = ScriptLock {
            grant: false,
            calls: Default::default(),
            wait: Some(2.0),
            taken: false,
        };
        let mut log = Vec::new();
        let mut ran = false;
        let served = reference_serve(&mut lfs, &path, &path, &mut log, &mut || ran = true);
        assert!(!ran);
        assert_eq!(served, bettermemory_core::daemon_loop::Served::Held);
        assert_eq!(log.len(), 1);
    }
}

#[test]
fn a_settle_over_a_save_that_always_fails_ends_in_its_fault() {
    let (mut holder, mut log) = (Holder::default(), Vec::new());
    let mut fx = fx(0, 1);
    fx.saves = vec![json!("raise"); 3];
    holder
        .orphaned(&mut fx, &cps("/s"), &mut log)
        .expect("logged");
    let ended = holder.lifespan_end(&mut fx, &cps("/s"), &mut log);
    assert!(ended.is_err() && holder.settled);
    assert!(Orphaning::save(&mut fx, None).is_err());
}
