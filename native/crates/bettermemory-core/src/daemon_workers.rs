//! `daemon.py`'s worker pools (lines 399-698) and `_wire_app`'s lifespan,
//! `close_workers` and `finish_workers` (963-1016): the daemon's hook
//! bodies and tool bodies each run on a pool of long-lived threads, and
//! each thread holds its own connection to the store.
//!
//! [`Workers`] is `_Workers`, generic over an [`Opener`] that opens one
//! worker's [`Connection`] (`Store.reopen(busy_timeout=...)`). A worker
//! opens its connection on its first job, keeps it, replaces it when a job
//! starts with the connection inside a transaction (a residue, logged once
//! per process through [`WorkersLog::residue`]) and closes it as it ends.
//! A job is a closure over `&mut` the worker's connection; it answers its
//! caller through a [`Pending`] (`run`, the `concurrent.futures.Future`)
//! or a callback (`run_then`). A job cancelled before a worker takes it is
//! skipped (`set_running_or_notify_cancel`), and dropping its `Pending`
//! cancels it, as a cancelled request's task cancels the future it waits
//! on. A body that panics answers [`Failed::Raised`] and leaves the worker
//! and its connection in place, as an exception does in the reference.
//!
//! The stop is `stop`, `join` under one deadline and [`finish_pools`]:
//! the jobs still running are interrupted (the connection's
//! [`Interrupter`], `sqlite3.Connection.interrupt`) every
//! [`INTERRUPT_EVERY_SECONDS`] until every worker has ended, so that no
//! worker's connection is open once it returns. [`Lifespan`] is
//! `_wire_app`'s wrapper: the served app's lifespan, then the pools'
//! close however it ends.

use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::pin::pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use crate::daemon_watch::StopFlag;
use crate::store::reads::{note_residue, residue_message};

/// How many hook workers the daemon runs.
pub const HOOK_WORKERS: usize = 4;
/// How many tool workers the daemon runs (the second pool).
pub const TOOL_WORKERS: usize = 4;
/// How long a stopping daemon gives the requests in flight, in seconds.
pub const GRACEFUL_SHUTDOWN_SECONDS: u64 = 20;
/// How long the stop waits for the workers' current jobs, both pools
/// under one deadline, before it interrupts them.
pub const WORKERS_CLOSE_SECONDS: f64 = 10.0;
/// How often [`finish_pools`] interrupts the jobs still running.
pub const INTERRUPT_EVERY_SECONDS: f64 = 0.05;
/// `store.HOOK_BUSY_TIMEOUT_SECONDS`: the hook pool's busy timeout.
pub const HOOK_BUSY_TIMEOUT_SECONDS: f64 = 5.0;
/// `store.TOOL_BUSY_TIMEOUT_SECONDS`: the tool pool's busy timeout.
pub const TOOL_BUSY_TIMEOUT_SECONDS: f64 = 5.0;

/// `sqlite3.Connection.interrupt`, callable from any thread; a closed
/// connection's does nothing (the reference suppresses its
/// ProgrammingError).
pub type Interrupter = Arc<dyn Fn() + Send + Sync>;

/// One worker's connection to the store.
pub trait Connection: Send + 'static {
    /// `held.in_batch or held.conn.in_transaction`.
    fn in_transaction(&self) -> bool;
    /// `str(held.path)`, for the residue's log line.
    fn path(&self) -> String;
    /// What interrupts a statement this connection runs.
    fn interrupter(&self) -> Interrupter;
    /// `held.close()`.
    fn close(self);
}

/// `Store.reopen`: a new connection to the daemon's store.
pub trait Opener: Send + Sync + 'static {
    type Conn: Connection;
    type Error: Send + 'static;
    fn reopen(&self, busy_timeout: f64) -> Result<Self::Conn, Self::Error>;
}

/// The daemon's log, as the pools use it.
pub trait WorkersLog: Send + Sync {
    fn warning(&self, text: &str);
    /// `store.note_residue(connection, then)`: logged once per process.
    fn residue(&self, connection: &str, then: &str) {
        if note_residue() {
            self.warning(&residue_message(connection, then));
        }
    }
}

/// Why a job answered no value.
pub enum Failed<E> {
    /// The worker's connection could not be opened.
    Open(E),
    /// The body (or the opener) panicked: the reference's exception.
    Raised(Box<dyn Any + Send>),
    /// The job was cancelled before a worker took it.
    Cancelled,
    /// The job was dropped unrun: its pool went away.
    Dropped,
}

impl<E: fmt::Debug> fmt::Debug for Failed<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failed::Open(e) => f.debug_tuple("Open").field(e).finish(),
            Failed::Raised(_) => f.write_str("Raised"),
            Failed::Cancelled => f.write_str("Cancelled"),
            Failed::Dropped => f.write_str("Dropped"),
        }
    }
}

/// A job's answer.
pub type Outcome<T, E> = Result<T, Failed<E>>;

/// Why `run` took no job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The reference's RuntimeError: `the daemon's <name> workers are
    /// stopped`.
    Stopped(String),
    /// A worker thread could not be started.
    Spawn(String),
}

const PENDING: u8 = 0;
const RUNNING: u8 = 1;
const CANCELLED: u8 = 2;

/// A job's state as its future holds it: pending, running or cancelled.
#[derive(Debug, Default)]
pub struct Claim(AtomicU8);

impl Claim {
    fn start(&self) -> bool {
        self.0
            .compare_exchange(PENDING, RUNNING, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// `Future.cancel()`: true where the job had not started (or was
    /// cancelled already), false once a worker runs it.
    pub fn cancel(&self) -> bool {
        match self
            .0
            .compare_exchange(PENDING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => true,
            Err(state) => state == CANCELLED,
        }
    }

    /// Whether the job was cancelled.
    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst) == CANCELLED
    }
}

/// A job's answer to come; dropping it cancels the job where no worker
/// took it yet.
pub struct Pending<T, E> {
    claim: Arc<Claim>,
    answer: mpsc::Receiver<Outcome<T, E>>,
}

impl<T, E> Pending<T, E> {
    /// See [`Claim::cancel`].
    pub fn cancel(&self) -> bool {
        self.claim.cancel()
    }

    fn missing(&self) -> Outcome<T, E> {
        Err(if self.claim.cancelled() {
            Failed::Cancelled
        } else {
            Failed::Dropped
        })
    }

    /// The job's answer, once it has one.
    pub fn wait(self) -> Outcome<T, E> {
        match self.answer.recv() {
            Ok(outcome) => outcome,
            Err(_) => self.missing(),
        }
    }

    /// The job's answer where it comes within `timeout`.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<Outcome<T, E>> {
        match self.answer.recv_timeout(timeout) {
            Ok(outcome) => Some(outcome),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => Some(self.missing()),
        }
    }
}

impl<T, E> Drop for Pending<T, E> {
    fn drop(&mut self) {
        self.claim.cancel();
    }
}

type Finish = Box<dyn FnOnce()>;
type Body<C, E> = Box<dyn FnOnce(Result<&mut C, Failed<E>>) -> Finish + Send>;

struct Job<C, E> {
    claim: Arc<Claim>,
    body: Body<C, E>,
}

struct Worker {
    name: String,
    ended: Arc<StopFlag>,
    handle: Option<JoinHandle<()>>,
}

struct State<C, E> {
    closed: bool,
    workers: Vec<Worker>,
    jobs: VecDeque<Option<Job<C, E>>>,
    running: Vec<Option<Interrupter>>,
}

struct Inner<O: Opener> {
    opener: O,
    count: usize,
    name: String,
    busy_timeout: f64,
    log: Arc<dyn WorkersLog>,
    state: Mutex<State<O::Conn, O::Error>>,
    ready: Condvar,
}

/// `_Workers`: a pool of `count` threads named `bettermemory-<name>-<i>`,
/// started at the first job.
pub struct Workers<O: Opener> {
    inner: Arc<Inner<O>>,
}

impl<O: Opener> Clone for Workers<O> {
    fn clone(&self) -> Self {
        Workers {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<O: Opener> Inner<O> {
    fn lock(&self) -> MutexGuard<'_, State<O::Conn, O::Error>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `_connection`: the held connection, unless it is inside a
    /// transaction, which is closed and replaced.
    fn connection(&self, held: Option<O::Conn>) -> Result<O::Conn, Failed<O::Error>> {
        if let Some(held) = held {
            if !held.in_transaction() {
                return Ok(held);
            }
            self.log.residue(
                &format!("a {} worker's connection to {}", self.name, held.path()),
                "it was closed and a new one opened",
            );
            held.close();
        }
        self.opener.reopen(self.busy_timeout).map_err(Failed::Open)
    }

    fn next(&self) -> Option<Job<O::Conn, O::Error>> {
        let mut state = self.lock();
        loop {
            if let Some(job) = state.jobs.pop_front() {
                return job;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn set_running(&self, index: usize, to: Option<Interrupter>) {
        self.lock().running[index] = to;
    }
}

/// Sets a worker's ended flag however its loop ends.
struct Ended(Arc<StopFlag>);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.set();
    }
}

/// `_loop`: one worker's jobs until the stop's sentinel.
fn work<O: Opener>(inner: &Inner<O>, index: usize) {
    let mut held: Option<O::Conn> = None;
    while let Some(job) = inner.next() {
        if !job.claim.start() {
            continue;
        }
        let current = held.take();
        let opened = catch_unwind(AssertUnwindSafe(|| inner.connection(current)))
            .unwrap_or_else(|panic| Err(Failed::Raised(panic)));
        let finish = match opened {
            Ok(conn) => {
                let conn = held.insert(conn);
                inner.set_running(index, Some(conn.interrupter()));
                let finish = (job.body)(Ok(conn));
                inner.set_running(index, None);
                finish
            }
            Err(failed) => (job.body)(Err(failed)),
        };
        // A callback that panics loses its own answer, not the worker.
        let _ = catch_unwind(AssertUnwindSafe(finish));
    }
    if let Some(conn) = held {
        let _ = catch_unwind(AssertUnwindSafe(|| conn.close()));
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// The worker's own loop: `future` polled to completion on this thread.
fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        thread::park();
    }
}

impl<O: Opener> Workers<O> {
    /// `_Workers(store, count=..., name=..., busy_timeout=...)`.
    pub fn new(
        opener: O,
        count: usize,
        name: &str,
        busy_timeout: f64,
        log: Arc<dyn WorkersLog>,
    ) -> Workers<O> {
        Workers {
            inner: Arc::new(Inner {
                opener,
                count,
                name: name.to_owned(),
                busy_timeout,
                log,
                state: Mutex::new(State {
                    closed: false,
                    workers: Vec::new(),
                    jobs: VecDeque::new(),
                    running: Vec::new(),
                }),
                ready: Condvar::new(),
            }),
        }
    }

    /// The pool's name (`hook`, `tool`).
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// The started workers' thread names, in order.
    pub fn thread_names(&self) -> Vec<String> {
        self.inner
            .lock()
            .workers
            .iter()
            .map(|w| w.name.clone())
            .collect()
    }

    /// `_start` and the job's put, under one lock: a pool stopped refuses,
    /// a pool not started starts its threads.
    fn submit(&self, job: Job<O::Conn, O::Error>) -> Result<(), Refused> {
        let inner = &self.inner;
        let mut state = inner.lock();
        if state.closed {
            return Err(Refused::Stopped(format!(
                "the daemon's {} workers are stopped",
                inner.name
            )));
        }
        if state.workers.is_empty() {
            for index in 0..inner.count {
                let ended = Arc::new(StopFlag::new());
                let mine = Ended(Arc::clone(&ended));
                let shared = Arc::clone(inner);
                let name = format!("bettermemory-{}-{index}", inner.name);
                let handle = thread::Builder::new()
                    .name(name.clone())
                    .spawn(move || {
                        let _ended = mine;
                        work(&shared, index);
                    })
                    .map_err(|e| Refused::Spawn(e.to_string()))?;
                state.workers.push(Worker {
                    name,
                    ended,
                    handle: Some(handle),
                });
                state.running.push(None);
            }
        }
        state.jobs.push_back(Some(job));
        inner.ready.notify_one();
        Ok(())
    }

    /// `run` with a callback: `done` gets the answer on the worker, unless
    /// the job is cancelled first. Answers the job's [`Claim`].
    pub fn run_then<T: 'static>(
        &self,
        body: impl FnOnce(&mut O::Conn) -> T + Send + 'static,
        done: impl FnOnce(Outcome<T, O::Error>) + Send + 'static,
    ) -> Result<Arc<Claim>, Refused> {
        let claim = Arc::new(Claim::default());
        let body: Body<O::Conn, O::Error> = Box::new(move |conn| {
            let outcome = match conn {
                Ok(conn) => catch_unwind(AssertUnwindSafe(|| body(conn))).map_err(Failed::Raised),
                Err(failed) => Err(failed),
            };
            Box::new(move || done(outcome))
        });
        self.submit(Job {
            claim: Arc::clone(&claim),
            body,
        })?;
        Ok(claim)
    }

    /// `run`: `body` on a worker, with that worker's connection.
    pub fn run<T: Send + 'static>(
        &self,
        body: impl FnOnce(&mut O::Conn) -> T + Send + 'static,
    ) -> Result<Pending<T, O::Error>, Refused> {
        let (send, answer) = mpsc::channel();
        let claim = self.run_then(body, move |outcome| {
            let _ = send.send(outcome);
        })?;
        Ok(Pending { claim, answer })
    }

    /// `run_coroutine`: the future `make` answers, polled to completion on
    /// the worker.
    pub fn run_coroutine<T: Send + 'static, F: Future<Output = T>>(
        &self,
        make: impl FnOnce(&mut O::Conn) -> F + Send + 'static,
    ) -> Result<Pending<T, O::Error>, Refused> {
        self.run(move |conn| block_on(make(conn)))
    }

    /// `close(timeout)`: `stop`, `join` within `timeout` seconds, then
    /// `finish`.
    pub fn close(&self, timeout: f64) {
        Pool::stop(self);
        Pool::join(self, deadline(timeout));
        self.finish();
    }

    /// `finish`: [`finish_pools`] for this pool alone.
    pub fn finish(&self) {
        finish_pools(&[self as &dyn Pool], self.inner.log.as_ref());
    }
}

fn deadline(seconds: f64) -> Instant {
    let now = Instant::now();
    Duration::try_from_secs_f64(seconds.max(0.0))
        .ok()
        .and_then(|d| now.checked_add(d))
        .unwrap_or(now + Duration::from_secs(86_400 * 365))
}

/// A pool as the stop sees it.
pub trait Pool: Send + Sync {
    /// `stop`: every worker ends after its job; again does nothing.
    fn stop(&self);
    /// `join(deadline)`: wait for the stopped workers until `deadline`.
    fn join(&self, deadline: Instant);
    /// `_living`: the workers that have not ended, by index.
    fn living(&self) -> Vec<usize>;
    /// `_interrupt`: the worker's connection while its job runs.
    fn interrupt(&self, worker: usize);
    /// `thread.join(seconds)` of one worker.
    fn wait_worker(&self, worker: usize, seconds: f64);
}

impl<O: Opener> Pool for Workers<O> {
    fn stop(&self) {
        let mut state = self.inner.lock();
        if state.closed {
            return;
        }
        state.closed = true;
        for _ in 0..state.workers.len() {
            state.jobs.push_back(None);
        }
        self.inner.ready.notify_all();
    }

    fn join(&self, deadline: Instant) {
        let flags: Vec<Arc<StopFlag>> = self
            .inner
            .lock()
            .workers
            .iter()
            .map(|w| Arc::clone(&w.ended))
            .collect();
        for flag in flags {
            let left = deadline.saturating_duration_since(Instant::now());
            flag.wait_for(left.as_secs_f64());
        }
    }

    fn living(&self) -> Vec<usize> {
        let mut living = Vec::new();
        let mut ended = Vec::new();
        for (index, worker) in self.inner.lock().workers.iter_mut().enumerate() {
            if worker.ended.is_set() {
                ended.extend(worker.handle.take());
            } else {
                living.push(index);
            }
        }
        // An ended worker's thread returns right after its flag is set.
        for handle in ended {
            let _ = handle.join();
        }
        living
    }

    fn interrupt(&self, worker: usize) {
        let state = self.inner.lock();
        if let Some(Some(interrupt)) = state.running.get(worker) {
            interrupt();
        }
    }

    fn wait_worker(&self, worker: usize, seconds: f64) {
        let flag = self
            .inner
            .lock()
            .workers
            .get(worker)
            .map(|w| Arc::clone(&w.ended));
        if let Some(flag) = flag {
            flag.wait_for(seconds);
        }
    }
}

/// `_finish_pools`: interrupt every living worker of `pools` each round
/// and wait `INTERRUPT_EVERY_SECONDS` on the first, until none lives.
pub fn finish_pools(pools: &[&dyn Pool], log: &dyn WorkersLog) {
    let mut told = false;
    loop {
        let living: Vec<(&dyn Pool, usize)> = pools
            .iter()
            .flat_map(|pool| pool.living().into_iter().map(move |w| (*pool, w)))
            .collect();
        let Some(&(first, worker)) = living.first() else {
            return;
        };
        if !told {
            told = true;
            log.warning(&format!(
                "{} of the daemon's workers still run a job after the stop's {:.0} s; \
                 interrupting them",
                living.len(),
                WORKERS_CLOSE_SECONDS
            ));
        }
        for (pool, w) in &living {
            pool.interrupt(*w);
        }
        first.wait_worker(worker, INTERRUPT_EVERY_SECONDS);
    }
}

/// `_close_pools` with the join's bound given: stop every pool, join them
/// all under one deadline `timeout` seconds away, then [`finish_pools`].
pub fn close_pools_within(pools: &[&dyn Pool], timeout: f64, log: &dyn WorkersLog) {
    for pool in pools {
        pool.stop();
    }
    let until = deadline(timeout);
    for pool in pools {
        pool.join(until);
    }
    finish_pools(pools, log);
}

/// `_close_pools`: [`close_pools_within`] `WORKERS_CLOSE_SECONDS`.
pub fn close_pools(pools: &[&dyn Pool], log: &dyn WorkersLog) {
    close_pools_within(pools, WORKERS_CLOSE_SECONDS, log);
}

/// The reference's KeyboardInterrupt during the stop's wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interrupted;

/// `_wait_for_workers`: `finish` again until it returns, each interrupt
/// logged.
pub fn wait_for_workers(mut finish: impl FnMut() -> Result<(), Interrupted>, log: &dyn WorkersLog) {
    while finish().is_err() {
        log.warning(
            "interrupted while the daemon's workers end; the store's lock is kept until they have",
        );
    }
}

/// `_wire_app`'s lifespan over the hook and tool pools, with
/// `close_workers` and `finish_workers` (the app's state).
#[derive(Clone)]
pub struct Lifespan {
    pub pools: Vec<Arc<dyn Pool>>,
    pub log: Arc<dyn WorkersLog>,
}

impl Lifespan {
    fn refs(&self) -> Vec<&dyn Pool> {
        self.pools.iter().map(|p| p.as_ref()).collect()
    }

    /// `close_workers`: [`close_pools`] over the pools.
    pub fn close_workers(&self) {
        close_pools(&self.refs(), self.log.as_ref());
    }

    /// `finish_workers`: the pools stopped again, then the wait alone.
    pub fn finish_workers(&self) {
        let pools = self.refs();
        for pool in &pools {
            pool.stop();
        }
        finish_pools(&pools, self.log.as_ref());
    }

    /// `lifespan`: `served` (the app's own lifespan), then
    /// `close_workers` however it ends; a panic goes on after the close.
    pub fn run<T>(&self, served: impl FnOnce() -> T) -> T {
        let answer = catch_unwind(AssertUnwindSafe(served));
        self.close_workers();
        answer.unwrap_or_else(|panic| resume_unwind(panic))
    }
}
