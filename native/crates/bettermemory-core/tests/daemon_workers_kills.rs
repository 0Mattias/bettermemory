//! Plausible wrong pools that `daemon_workers` must not be: a connection
//! opened per job, a residue left in place, a worker lost to a panic or a
//! failed open, a cancelled job run, an interrupt landing between jobs, a
//! stop that returns with a connection open, one deadline per pool, an
//! interrupt sent once, the warning logged each round, a pool started
//! before its first job, a lifespan that skips the close on a panic.

mod common;
mod timing;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use bettermemory_core::daemon_workers::{
    close_pools_within, finish_pools, wait_for_workers, Failed, Interrupted, Lifespan, Pool,
    Refused, Workers, WorkersLog, WORKERS_CLOSE_SECONDS,
};
use common::daemon_workers::{quiet_panics, Book, Fake, Held, Logs};

type P = Workers<Fake>;

const BOUND: Duration = Duration::from_secs(10);

fn pool(book: &Arc<Book>, count: usize, logs: &Arc<Logs>) -> P {
    let log: Arc<dyn WorkersLog> = logs.clone();
    Workers::new(Fake(Arc::clone(book)), count, "hook", 2.5, log)
}

fn named(held: &mut Held) -> String {
    held.book.add(format!("body {}", held.name));
    held.name.clone()
}

fn ok(p: &P) -> String {
    p.run(named)
        .expect("runs")
        .wait_timeout(BOUND)
        .expect("answered")
        .expect("ok")
}

#[test]
fn a_worker_keeps_its_connection_between_jobs() {
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, 1, &logs);
    let names: Vec<String> = (0..5).map(|_| ok(&p)).collect();
    assert_eq!(names, vec!["c1"; 5]);
    assert_eq!(book.opened.load(Ordering::SeqCst), 1);
    p.close(WORKERS_CLOSE_SECONDS);
    assert_eq!(book.closed.load(Ordering::SeqCst), 1);
}

#[test]
fn a_residue_is_closed_before_the_next_open() {
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, 1, &logs);
    p.run(|h: &mut Held| h.batch = true)
        .expect("runs")
        .wait()
        .expect("ok");
    assert_eq!(ok(&p), "c2");
    let events = book.events();
    let close = events.iter().position(|e| e == "close c1").expect("closed");
    let open = events
        .iter()
        .position(|e| e.starts_with("open c2"))
        .expect("opened");
    assert!(close < open, "{events:?}");
    let residues = logs.residues.lock().unwrap().clone();
    assert_eq!(
        residues,
        vec![[
            "a hook worker's connection to /srv/bm/store.db".to_owned(),
            "it was closed and a new one opened".to_owned()
        ]]
    );
    p.close(WORKERS_CLOSE_SECONDS);
}

#[test]
fn a_failed_open_or_a_panic_keeps_the_worker() {
    quiet_panics();
    let (book, logs) = (Book::new(&["fail"]), Arc::new(Logs::default()));
    let p = pool(&book, 1, &logs);
    let first = p.run(named).expect("runs").wait();
    assert!(matches!(first, Err(Failed::Open(ref e)) if e == "unable to open database file"));
    let raised = p
        .run(|_: &mut Held| -> String { panic!("boom") })
        .expect("runs")
        .wait();
    assert!(matches!(raised, Err(Failed::Raised(_))));
    // The panic left the connection in place: no reopen.
    assert_eq!(ok(&p), "c1");
    p.close(WORKERS_CLOSE_SECONDS);
    assert_eq!(p.living(), Vec::<usize>::new());
}

#[test]
fn a_cancelled_job_never_runs_and_a_running_one_cannot_be() {
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, 1, &logs);
    let (release, gate) = mpsc::channel::<()>();
    let first = p
        .run(move |h: &mut Held| {
            h.book.add("held".into());
            gate.recv_timeout(BOUND).expect("released");
        })
        .expect("runs");
    book.wait_for("held");
    assert!(!first.cancel(), "a running job is not cancelled");
    let second = p.run(named).expect("runs");
    assert!(second.cancel());
    assert!(second.cancel(), "cancelled again answers true");
    let dropped = p.run(named).expect("runs");
    drop(dropped);
    release.send(()).expect("sent");
    first.wait().expect("ran");
    assert!(matches!(second.wait(), Err(Failed::Cancelled)));
    assert_eq!(ok(&p), "c1");
    assert_eq!(book.events(), vec!["open c1 2.5", "held", "body c1"]);
    p.close(WORKERS_CLOSE_SECONDS);
}

#[test]
fn an_interrupt_reaches_only_a_running_job() {
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, 1, &logs);
    ok(&p);
    p.interrupt(0);
    p.interrupt(7);
    assert!(!book.events().iter().any(|e| e.starts_with("interrupt")));
    let running = p
        .run(|h: &mut Held| {
            h.book.add("running".into());
            h.interrupts.wait(1);
        })
        .expect("runs");
    book.wait_for("running");
    p.interrupt(0);
    running.wait_timeout(BOUND).expect("ended").expect("ok");
    p.close(WORKERS_CLOSE_SECONDS);
}

#[test]
fn the_stop_returns_with_every_connection_closed() {
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, 4, &logs);
    let pending: Vec<_> = (0..40)
        .map(|_| {
            p.run(|h: &mut Held| {
                std::thread::sleep(Duration::from_millis(1 + (h.name.len() as u64)))
            })
            .expect("runs")
        })
        .collect();
    p.close(WORKERS_CLOSE_SECONDS);
    for w in pending {
        w.wait()
            .expect("each queued job ran before the stop's sentinels");
    }
    assert_eq!(
        book.opened.load(Ordering::SeqCst),
        book.closed.load(Ordering::SeqCst)
    );
    assert!(p.living().is_empty());
    assert!(logs.texts().is_empty(), "no interrupt for jobs that end");
}

fn stuck(p: &P) -> bettermemory_core::daemon_workers::Pending<(), String> {
    p.run(|h: &mut Held| {
        h.book.add("stuck".into());
        h.interrupts.wait(1);
    })
    .expect("runs")
}

#[test]
fn two_pools_share_one_deadline() {
    let logs = Arc::new(Logs::default());
    let bound = Duration::from_millis(550);
    timing::ends_within(
        "two pools closed under one 0.3 s deadline",
        bound,
        &mut || {
            let books = [Book::new(&[]), Book::new(&[])];
            let pools = [pool(&books[0], 1, &logs), pool(&books[1], 1, &logs)];
            let jobs: Vec<_> = pools.iter().map(stuck).collect();
            for b in &books {
                b.wait_for("stuck");
            }
            let all: Vec<&dyn Pool> = pools.iter().map(|p| p as &dyn Pool).collect();
            let took = timing::wall(|| close_pools_within(&all, 0.3, logs.as_ref()));
            for j in jobs {
                j.wait().expect("ended");
            }
            took
        },
    );
    let said = "WARNING 2 of the daemon's workers still run a job after the stop's 10 s; \
                interrupting them";
    assert!(logs.texts().iter().all(|t| t == said));
}

#[test]
fn the_interrupt_is_repeated_and_the_warning_said_once() {
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, 1, &logs);
    let job = p
        .run(|h: &mut Held| {
            h.book.add("stuck".into());
            h.interrupts.wait(5);
        })
        .expect("runs");
    book.wait_for("stuck");
    p.close(0.0);
    job.wait().expect("ended after five interrupts");
    assert_eq!(logs.texts().len(), 1);
    assert!(p.living().is_empty());
    // Closed again: nothing lives, nothing said.
    finish_pools(&[&p as &dyn Pool], logs.as_ref());
    assert_eq!(logs.texts().len(), 1);
}

#[test]
fn a_pool_starts_at_its_first_job_and_refuses_after_the_stop() {
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p: P = {
        let log: Arc<dyn WorkersLog> = logs.clone();
        Workers::new(Fake(Arc::clone(&book)), 3, "tool", 5.0, log)
    };
    assert!(p.thread_names().is_empty());
    assert_eq!(ok(&p), "c1");
    assert_eq!(
        p.thread_names(),
        vec![
            "bettermemory-tool-0",
            "bettermemory-tool-1",
            "bettermemory-tool-2"
        ]
    );
    Pool::stop(&p);
    Pool::stop(&p);
    assert_eq!(
        p.run(named).err(),
        Some(Refused::Stopped(
            "the daemon's tool workers are stopped".into()
        ))
    );
    p.finish();
    assert!(p.living().is_empty());
}

#[test]
fn a_hook_never_waits_behind_a_tool() {
    let logs = Arc::new(Logs::default());
    let (hb, tb) = (Book::new(&[]), Book::new(&[]));
    let (hooks, tools) = (pool(&hb, 1, &logs), pool(&tb, 1, &logs));
    let held = stuck(&tools);
    tb.wait_for("stuck");
    assert_eq!(ok(&hooks), "c1");
    tools.interrupt(0);
    held.wait().expect("ended");
    let all = [&hooks as &dyn Pool, &tools as &dyn Pool];
    close_pools_within(&all, 1.0, logs.as_ref());
}

#[test]
fn the_lifespan_closes_on_a_panic_and_raises_it_after() {
    quiet_panics();
    let logs = Arc::new(Logs::default());
    let book = Book::new(&[]);
    let hooks = pool(&book, 2, &logs);
    ok(&hooks);
    let log: Arc<dyn WorkersLog> = logs.clone();
    let life = Lifespan {
        pools: vec![Arc::new(hooks.clone())],
        log,
    };
    let ran = catch_unwind(AssertUnwindSafe(|| life.run(|| panic!("served"))));
    assert!(ran.is_err());
    assert!(hooks.living().is_empty());
    assert_eq!(
        book.opened.load(Ordering::SeqCst),
        book.closed.load(Ordering::SeqCst)
    );
    assert_eq!(life.run(|| 7), 7);
}

#[test]
fn the_stop_s_wait_goes_on_through_interrupts() {
    let logs = Logs::default();
    let mut calls = 0;
    wait_for_workers(
        || {
            calls += 1;
            if calls < 4 {
                Err(Interrupted)
            } else {
                Ok(())
            }
        },
        &logs,
    );
    assert_eq!((calls, logs.texts().len()), (4, 3));
}

#[test]
fn one_worker_takes_jobs_in_order() {
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, 1, &logs);
    let pending: Vec<_> = (0..20)
        .map(|i| {
            p.run(move |h: &mut Held| h.book.add(format!("job {i}")))
                .expect("runs")
        })
        .collect();
    for w in pending {
        w.wait().expect("ok");
    }
    let jobs: Vec<String> = book
        .events()
        .into_iter()
        .filter(|e| e.starts_with("job"))
        .collect();
    assert_eq!(
        jobs,
        (0..20).map(|i| format!("job {i}")).collect::<Vec<_>>()
    );
    p.close(WORKERS_CLOSE_SECONDS);
}
