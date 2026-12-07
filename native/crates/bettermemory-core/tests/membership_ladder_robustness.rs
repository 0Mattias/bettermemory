//! Hostile input for the ladder's plan and leaves: 10,000 checkouts and
//! views handed to the plan, 10,000 pairs prefetched (and 10,000 copies
//! of one), one checkout of 10,000 views read in one batch, a sighting
//! whose paths are a megabyte long, and a chain of 200 enclosing
//! folders. No panic, and the plan and the prefetch grow linearly.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
#[path = "common/membership_rung.rs"]
mod rung;
mod timing;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bettermemory_core::capture::location::Location;
use bettermemory_core::membership::ladder::Pair;
use bettermemory_core::membership::{Error, LivenessSeam};
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::membership_rows::{field, lines};

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

/// The model of a case with no tables beyond the projects.
fn empty() -> ladder::Model {
    let case = PyValue::Dict(vec![(s("f"), s("plan"))]);
    ladder::model(&case).0
}

/// The header's base checkout, read once.
fn base() -> &'static Checkout {
    static BASE: OnceLock<Checkout> = OnceLock::new();
    BASE.get_or_init(|| {
        let all = lines("membership_ladder.jsonl");
        let row = common::membership_rows::dec(field(field(&all[0], "base"), "checkout"));
        bettermemory_core::membership_rows::checkout_from(&row, &[]).expect("a checkout")
    })
}

fn checkout(i: usize, views: usize) -> Checkout {
    let mut k = base().clone();
    k.id = cps(&format!("K{i}"));
    k.project = cps(&format!("P{i}"));
    k.views = (0..views)
        .map(|j| View {
            checkout: k.id.clone(),
            machine: cps("M1"),
            path: cps(&format!("/w/{i}/{j}")),
            first_seen: cps("t1"),
            last_seen: cps("t2"),
            order: j as i64,
        })
        .collect();
    k
}

fn many(n: usize) -> Vec<Checkout> {
    (0..n).map(|i| checkout(i, 1)).collect()
}

/// The plan of a sighting with no object, the alias stub handing it
/// `held` and naming `n` projects.
fn plan(held: &[Checkout], loc: &Location) -> Vec<Pair> {
    let mut m = empty();
    let also: Vec<PyStr> = (0..held.len()).map(|i| cps(&format!("P{i}"))).collect();
    let mut remint = |_: &Checkout, _: &Location, _: Option<&PyStr>| Ok(false);
    let mut planned = |_: &mut ladder::Model, _: &[PyStr], _: &Location, _: Option<&Checkout>| {
        Ok::<_, Error<PyStr>>((also.clone(), held.to_vec()))
    };
    m.liveness_plan(loc, None, &mut remint, &mut planned)
}

fn sighting() -> Location {
    ladder::location(&PyValue::Dict(vec![(s("o"), PyValue::None)]))
}

#[test]
fn the_plan_grows_linearly_in_the_checkouts() {
    let loc = sighting();
    let (small, large) = (many(1_000), many(10_000));
    assert_eq!(plan(&large, &loc).len(), 10_000);
    let twice: Vec<Checkout> = large.iter().chain(large.iter()).cloned().collect();
    assert_eq!(plan(&twice, &loc).len(), 10_000);
    timing::grows_within(
        "liveness_plan",
        30,
        &mut || timing::once(|| plan(&small, &loc)),
        &mut || timing::once(|| plan(&large, &loc)),
    );
}

#[test]
fn one_checkout_with_ten_thousand_views_is_planned_whole() {
    // The pairs of one checkout share it: ten times the views cost ten
    // times as long, not a hundred (a copy of the checkout per view).
    let loc = sighting();
    let (small, large) = ([checkout(0, 1_000)], [checkout(0, 10_000)]);
    assert_eq!(plan(&large, &loc).len(), 10_000);
    timing::grows_within(
        "liveness_plan of one checkout",
        timing::TENFOLD,
        &mut || timing::once(|| plan(&small, &loc)),
        &mut || timing::once(|| plan(&large, &loc)),
    );
    timing::ends_within(
        "liveness_plan of one checkout of 10,000 views",
        TEN_TIMES_THE_REFERENCE,
        &mut || timing::wall(|| plan(&large, &loc)),
    );
}

/// Ten times the reference's `_liveness_plan` over one checkout of 10,000
/// views (1.8 ms on the machine the reference was timed on), and ten
/// times that again in an unoptimised build. The plan of a copy of the
/// checkout per view took 18 s there in an optimised build.
const TEN_TIMES_THE_REFERENCE: Duration = if cfg!(debug_assertions) {
    Duration::from_millis(180)
} else {
    Duration::from_millis(18)
};

fn pairs(n: usize) -> Vec<Pair> {
    (0..n)
        .map(|i| {
            let k = checkout(i, 1);
            let v = k.views[0].clone();
            (Arc::new(k), v)
        })
        .collect()
}

fn prefetched(p: &[Pair]) -> usize {
    let mut m = empty();
    m.liveness_held(|m| {
        m.prefetch_liveness(p).expect("no question");
        m.live_held().map_or(0, |l| l.len())
    })
}

#[test]
fn the_prefetch_grows_linearly_in_the_pairs() {
    let (small, large) = (pairs(1_000), pairs(10_000));
    assert_eq!(prefetched(&large), 10_000);
    timing::grows_within(
        "prefetch_liveness",
        30,
        &mut || timing::once(|| prefetched(&small)),
        &mut || timing::once(|| prefetched(&large)),
    );
}

#[test]
fn ten_thousand_copies_of_one_pair_read_it_once() {
    let one = pairs(1).remove(0);
    let copies = vec![one; 10_000];
    assert_eq!(prefetched(&copies), 1);
}

/// The pairs of one checkout of `n` views, sharing it.
fn views_of_one(n: usize) -> Vec<Pair> {
    let k = Arc::new(checkout(0, n));
    k.views
        .iter()
        .map(|v| (Arc::clone(&k), v.clone()))
        .collect()
}

/// The live map's size after the batch reader of a default seam, which
/// answers live for every pair, has read `p`.
fn prefetched_in_one_batch(p: &[Pair]) -> usize {
    let case = PyValue::Dict(vec![(s("f"), s("plan"))]);
    let mut m = ladder::model_with(
        &case,
        LivenessSeam::Default {
            one: Box::new(|_: &Checkout, _: &View| panic!("the batch reader reads every pair")),
            many: Box::new(|p: &[(&Checkout, &View)]| vec![Some(cps("live")); p.len()]),
        },
    );
    m.liveness_held(|m| {
        m.prefetch_liveness(p).expect("no question");
        m.live_held().map_or(0, |l| l.len())
    })
}

#[test]
fn one_checkout_with_ten_thousand_views_is_prefetched_in_one_batch() {
    // The batch reader borrows each pair's checkout: ten times the views
    // cost ten times as long, not a hundred (a copy of the checkout per
    // view handed to the reader).
    let (small, large) = (views_of_one(1_000), views_of_one(10_000));
    assert_eq!(prefetched_in_one_batch(&large), 10_000);
    timing::grows_within(
        "prefetch_liveness of one checkout in one batch",
        timing::TENFOLD,
        &mut || timing::once(|| prefetched_in_one_batch(&small)),
        &mut || timing::once(|| prefetched_in_one_batch(&large)),
    );
    timing::ends_within(
        "prefetch_liveness of one checkout of 10,000 views in one batch",
        TEN_TIMES_THE_BATCH_REFERENCE,
        &mut || timing::wall(|| prefetched_in_one_batch(&large)),
    );
}

/// Ten times the reference's `prefetch_liveness` over one checkout of
/// 10,000 views with a batch reader answering live for each (5.75 ms on
/// the machine the reference was timed on), and ten times that again in
/// an unoptimised build. A copy of the checkout per view handed to the
/// batch reader took 15.9 s there in an optimised build.
const TEN_TIMES_THE_BATCH_REFERENCE: Duration = if cfg!(debug_assertions) {
    Duration::from_millis(575)
} else {
    Duration::from_millis(58)
};

#[test]
fn a_megabyte_path_does_not_panic() {
    let long = format!("/{}", "q/".repeat(1 << 19));
    let spec = PyValue::Dict(vec![
        (s("r"), s(&long)),
        (s("cwd"), s(&long)),
        (s("t"), s(&long)),
        (s("mf"), s("m")),
        (
            s("files"),
            PyValue::List(vec![PyValue::List(vec![
                s("F1"),
                s(""),
                s(&long),
                PyValue::Bool(true),
                PyValue::List(vec![s("1"), s("2"), PyValue::None]),
            ])]),
        ),
    ]);
    let loc = ladder::location(&spec);
    assert!(plan(&many(3), &loc).len() == 3);
    let mut m = empty();
    let _ = m.enclosing(&loc);
    let _ = m.filed_tenant(&loc, None);
    let _ = m.folder_became_repository(&loc);
}

#[test]
fn a_deep_chain_of_folders_does_not_panic() {
    let files: Vec<PyValue> = (0..200)
        .map(|i| {
            let dir = format!("/{}", "d/".repeat(200 - i));
            PyValue::List(vec![
                s(&format!("F{i}")),
                s(&format!("n{i}")),
                s(&dir),
                PyValue::Bool(i % 7 == 0),
                PyValue::List(vec![s("1"), s(&i.to_string()), PyValue::None]),
            ])
        })
        .collect();
    let loc = ladder::location(&PyValue::Dict(vec![
        (s("r"), s("/elsewhere")),
        (s("files"), PyValue::List(files)),
    ]));
    let mut m = empty();
    let (chain, tenant, lines) = m.enclosing(&loc).expect("an answer");
    assert_eq!(chain.len(), 200);
    assert_eq!(lines.len(), 200);
    assert!(tenant.is_some());
}
