//! `daemon_workers` under load and hostile jobs: thousands of jobs from
//! many threads, a panic in every job and in every callback, an opener
//! that always fails, a cancel storm, a job stuck past the close's
//! deadline, every close timeout, and no worker left running after a
//! close; the time a batch takes grows linearly.

mod common;
mod timing;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use bettermemory_core::daemon_workers::{
    close_pools, close_pools_within, Failed, Pool, Workers, WorkersLog, HOOK_WORKERS,
    WORKERS_CLOSE_SECONDS,
};
use common::daemon_workers::{quiet_panics, Book, Fake, Held, Logs};

type P = Workers<Fake>;

const BOUND: Duration = Duration::from_secs(20);

fn pool(book: &Arc<Book>, count: usize, logs: &Arc<Logs>) -> P {
    let log: Arc<dyn WorkersLog> = logs.clone();
    Workers::new(Fake(Arc::clone(book)), count, "hook", 2.5, log)
}

fn all_closed(p: &P, book: &Book) {
    assert!(p.living().is_empty(), "a worker still runs");
    assert_eq!(
        book.opened.load(Ordering::SeqCst),
        book.closed.load(Ordering::SeqCst),
        "a connection left open"
    );
}

#[test]
fn many_jobs_from_many_threads() {
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, HOOK_WORKERS, &logs);
    let done = Arc::new(AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for t in 0..8 {
            let p = p.clone();
            let done = Arc::clone(&done);
            scope.spawn(move || {
                let pending: Vec<_> = (0..1_000)
                    .map(|i| p.run(move |_: &mut Held| t * 1_000 + i).expect("runs"))
                    .collect();
                for (i, w) in pending.into_iter().enumerate() {
                    assert_eq!(
                        w.wait_timeout(BOUND).expect("answered").expect("ok"),
                        t * 1_000 + i
                    );
                    done.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
    });
    assert_eq!(done.load(Ordering::SeqCst), 8_000);
    assert!(book.opened.load(Ordering::SeqCst) <= HOOK_WORKERS);
    p.close(WORKERS_CLOSE_SECONDS);
    all_closed(&p, &book);
}

#[test]
fn a_panic_in_every_job_and_every_callback() {
    quiet_panics();
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, 3, &logs);
    let pending: Vec<_> = (0..300)
        .map(|i| {
            p.run(move |h: &mut Held| -> u32 {
                if i % 3 == 0 {
                    h.tx = true;
                }
                panic!("boom")
            })
            .expect("runs")
        })
        .collect();
    for w in pending {
        assert!(matches!(
            w.wait_timeout(BOUND).expect("answered"),
            Err(Failed::Raised(_))
        ));
    }
    let (send, got) = mpsc::channel();
    for _ in 0..100 {
        let send = send.clone();
        p.run_then(
            |_: &mut Held| 1,
            move |_| {
                send.send(()).expect("sent");
                panic!("boom")
            },
        )
        .expect("runs");
    }
    for _ in 0..100 {
        got.recv_timeout(BOUND).expect("every callback ran");
    }
    // The workers survived it all.
    p.run(|_: &mut Held| ()).expect("runs").wait().expect("ok");
    p.close(WORKERS_CLOSE_SECONDS);
    all_closed(&p, &book);
}

#[test]
fn an_opener_that_always_fails() {
    let script = vec!["fail"; 500];
    let (book, logs) = (Book::new(&script), Arc::new(Logs::default()));
    let p = pool(&book, 2, &logs);
    let pending: Vec<_> = (0..500)
        .map(|_| p.run(|_: &mut Held| ()).expect("runs"))
        .collect();
    for w in pending {
        assert!(matches!(
            w.wait_timeout(BOUND).expect("answered"),
            Err(Failed::Open(_))
        ));
    }
    p.close(WORKERS_CLOSE_SECONDS);
    all_closed(&p, &book);
    assert_eq!(book.opened.load(Ordering::SeqCst), 0);
}

#[test]
fn a_cancel_storm() {
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, 2, &logs);
    let ran = Arc::new(AtomicUsize::new(0));
    for _ in 0..5_000 {
        let ran = Arc::clone(&ran);
        drop(
            p.run(move |_: &mut Held| {
                ran.fetch_add(1, Ordering::SeqCst);
            })
            .expect("runs"),
        );
    }
    p.close(WORKERS_CLOSE_SECONDS);
    all_closed(&p, &book);
    assert!(ran.load(Ordering::SeqCst) <= 5_000);
}

#[test]
fn a_job_stuck_past_the_deadline_is_interrupted_until_it_ends() {
    let logs = Arc::new(Logs::default());
    let books: Vec<_> = (0..3).map(|_| Book::new(&[])).collect();
    let pools: Vec<P> = books.iter().map(|b| pool(b, 2, &logs)).collect();
    let jobs: Vec<_> = pools
        .iter()
        .map(|p| {
            p.run(|h: &mut Held| {
                h.book.add("stuck".into());
                h.interrupts.wait(3);
            })
            .expect("runs")
        })
        .collect();
    for b in &books {
        b.wait_for("stuck");
    }
    let all: Vec<&dyn Pool> = pools.iter().map(|p| p as &dyn Pool).collect();
    close_pools_within(&all, 0.05, logs.as_ref());
    for j in jobs {
        j.wait().expect("ended");
    }
    for (p, b) in pools.iter().zip(&books) {
        all_closed(p, b);
    }
    assert_eq!(logs.texts().len(), 1);
    // Closing again returns at once and says nothing.
    close_pools(&all, logs.as_ref());
    assert_eq!(logs.texts().len(), 1);
}

#[test]
fn every_close_timeout() {
    for timeout in [
        0.0,
        -1.0,
        f64::NAN,
        f64::NEG_INFINITY,
        f64::INFINITY,
        1e300,
        1e-9,
    ] {
        let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
        let p = pool(&book, 2, &logs);
        p.run(|_: &mut Held| ()).expect("runs").wait().expect("ok");
        p.close(timeout);
        all_closed(&p, &book);
    }
    // A pool never started closes at once.
    let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
    let p = pool(&book, 4, &logs);
    p.close(f64::INFINITY);
    all_closed(&p, &book);
}

#[test]
fn many_pools_closed_together() {
    let logs = Arc::new(Logs::default());
    let books: Vec<_> = (0..16).map(|_| Book::new(&[])).collect();
    let pools: Vec<P> = books.iter().map(|b| pool(b, 4, &logs)).collect();
    for p in &pools {
        p.run(|_: &mut Held| ()).expect("runs").wait().expect("ok");
    }
    let all: Vec<&dyn Pool> = pools.iter().map(|p| p as &dyn Pool).collect();
    close_pools(&all, logs.as_ref());
    for (p, b) in pools.iter().zip(&books) {
        all_closed(p, b);
    }
    assert!(logs.texts().is_empty());
}

#[test]
fn a_batch_of_jobs_grows_linearly() {
    let run = |n: usize| {
        let (book, logs) = (Book::new(&[]), Arc::new(Logs::default()));
        let p = pool(&book, 2, &logs);
        p.run(|_: &mut Held| ()).expect("runs").wait().expect("ok");
        let took = timing::wall(|| {
            let pending: Vec<_> = (0..n)
                .map(|i| p.run(move |_: &mut Held| i).expect("runs"))
                .collect();
            for w in pending {
                w.wait().expect("ok");
            }
        });
        p.close(WORKERS_CLOSE_SECONDS);
        took
    };
    timing::grows_within(
        "2,000 and 20,000 jobs",
        timing::TENFOLD,
        &mut || run(2_000),
        &mut || run(20_000),
    );
}
