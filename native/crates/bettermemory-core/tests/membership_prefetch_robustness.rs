//! Hostile input for `prefetch_declared` and `_declared_todo`: 10,000
//! declared folders read and kept in time linear in their number, a read
//! that hangs past `PROBE_BUDGET` not kept while the call returns within
//! a small multiple of the budget (and a `beside` that waits as long costs
//! no second budget), a payload nested 100,000 deep that holds the file
//! id, and a folder a megabyte long. No panic.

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
mod timing;

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bettermemory_core::fsdata::Flavour;
use bettermemory_core::location_answer::PROBE_BUDGET;
use bettermemory_core::location_reads::{Board, Clock};
use bettermemory_core::membership_folder::Beside;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::OrderedMap;
use bettermemory_core::unicode::cps;

use membership_prefetch_cases::{locations, recorder, template, with};
use membership_sight_cases::{l, model, s, Model};

fn folders(n: usize) -> Vec<PyStr> {
    (0..n).map(|i| cps(&format!("/d/{i:05}"))).collect()
}

/// One call over `n` declared folders, each read answering its spelling:
/// how many were kept.
fn run_many(case: &PyValue, n: usize) -> usize {
    let mut m = model(case);
    let locs = locations(case);
    let jobs = Arc::new(Mutex::new(Vec::new()));
    let answer: Vec<Option<PyStr>> = folders(n).into_iter().map(Some).collect();
    let mut kept = OrderedMap::default();
    m.liveness_held(|m| {
        let r: Result<(), ()> = m.prefetch_declared_in(
            Flavour::Posix,
            &locs,
            None,
            Some(&mut kept),
            recorder(Arc::clone(&jobs), Some(answer)),
        );
        r.unwrap();
        m.declared_spellings().len()
    })
}

#[test]
fn ten_thousand_declared_folders_are_read_in_linear_time() {
    let (small, large) = (template(&folders(1_000)), template(&folders(10_000)));
    assert_eq!(run_many(&large, 10_000), 10_000);
    timing::grows_within(
        "declared folders, 1,000 and 10,000",
        timing::TENFOLD,
        &mut || timing::once(|| run_many(&small, 1_000)),
        &mut || timing::once(|| run_many(&large, 10_000)),
    );
}

fn board() -> Board<String, PyStr, String> {
    let start = Instant::now();
    let clock: Clock = Arc::new(move || start.elapsed().as_secs_f64());
    Board::new(clock)
}

/// One call whose read of `/w/slow` hangs until the test ends, with a
/// `beside` that sleeps `beside_for`: the spellings and `kept` after.
fn hung(
    beside_for: Option<Duration>,
    hold: &Mutex<Vec<mpsc::Sender<()>>>,
) -> (Vec<PyStr>, OrderedMap<PyStr, Option<PyStr>>) {
    let case = template(&[cps("/w/slow"), cps("/w/fast")]);
    let mut m = model(&case);
    let locs = locations(&case);
    let (tx, rx) = mpsc::channel::<()>();
    hold.lock().unwrap().push(tx);
    let rx = Mutex::new(rx);
    let read = Arc::new(move |folder: &[u32]| -> Result<PyStr, String> {
        if folder == cps("/w/slow").as_slice() {
            let _ = rx.lock().unwrap().recv();
            return Err("released".into());
        }
        Ok(cps("/r/fast"))
    });
    let mut kept = OrderedMap::default();
    let board = board();
    let spelled = m.liveness_held(|m| {
        let mut sleep = |_: &mut Model| -> Result<(), ()> {
            std::thread::sleep(beside_for.unwrap_or_default());
            Ok(())
        };
        let beside: Option<Beside<'_, _, ()>> = beside_for.map(|_| &mut sleep as Beside<'_, _, ()>);
        m.prefetch_declared(&locs, beside, Some(&mut kept), read, &board)
            .unwrap();
        let mut got: Vec<PyStr> = m.declared_spellings().into_keys().collect();
        got.sort();
        got
    });
    (spelled, kept)
}

#[test]
fn a_read_hung_past_the_budget_is_not_kept_and_the_call_returns() {
    let hold = Mutex::new(Vec::new());
    let (spelled, kept) = hung(None, &hold);
    assert_eq!(spelled, vec![cps("/w/fast")]);
    assert_eq!(kept.get(&cps("/w/slow")), Some(&None));
    assert_eq!(kept.get(&cps("/w/fast")), Some(&Some(cps("/r/fast"))));
    let budget = Duration::from_secs_f64(PROBE_BUDGET);
    timing::ends_within("a hung declared folder", budget * 3, &mut || {
        timing::wall(|| hung(None, &hold))
    });
    // `beside` waiting most of a budget runs beside the reads, not after.
    let beside = budget.mul_f64(0.9);
    timing::ends_within(
        "a hung declared folder beside a slow beside",
        budget + beside.mul_f64(0.8),
        &mut || timing::wall(|| hung(Some(beside), &hold)),
    );
    hold.lock().unwrap().clear();
}

#[test]
fn a_payload_nested_100000_deep_reads_nothing_without_a_panic() {
    let deep = format!(
        r#"{{"file_id": "F1", "evidence": "declaration:", "dir": "/w/a", "x": {}{}}}"#,
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    let case = with(
        &template(&[]),
        "log",
        l(vec![l(vec![s("project_file_bound"), s(&deep)])]),
    );
    let mut m = model(&case);
    let loc = locations(&case).remove(0);
    let todo = m.liveness_held(|m| m.declared_todo_in(Flavour::Posix, &loc));
    assert!(todo.is_empty(), "a raise of the log's read reads nothing");
}

#[test]
fn a_megabyte_folder_is_read_and_kept() {
    let mut long = cps("/w/");
    long.extend(std::iter::repeat_n(u32::from(b'\\'), 1 << 20));
    let case = template(&[long.clone()]);
    let mut m = model(&case);
    let locs = locations(&case);
    let read = Arc::new(|folder: &[u32]| -> Result<PyStr, String> { Ok(folder.to_vec()) });
    let board = board();
    let got = m.liveness_held(|m| {
        let r: Result<(), ()> = m.prefetch_declared(&locs, None, None, read, &board);
        r.unwrap();
        m.declared_spellings()
    });
    assert_eq!(got.get(&long), Some(&long));
}
