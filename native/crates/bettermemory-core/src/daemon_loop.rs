//! The daemon's serve loop around its store (`daemon.py` 1443-1504,
//! 1563-1593 and 1695-1803, unit d_serve-2): what the loop decides, with
//! every effect an argument.
//!
//! - [`serve`]: `serve`'s lock. The store's lock is taken under
//!   `LOCK_WAIT_SECONDS` (`daemon_lock::acquire_lock`); held elsewhere,
//!   the line [`held_line`] is logged and the answer is [`Served::Held`]
//!   (`DAEMON_HELD_STATUS`) with nothing served; else the body runs and
//!   the lock is given back last, however the body ends (a panic too).
//! - [`Holder`]: `_serve_locked`'s holder and the closures `orphaned`,
//!   `settle` and `_watch_lifespan`'s end over an [`Orphaning`]: the
//!   watch's removal saved once and the server asked to exit, the save
//!   made again over the same orphan at the app's shutdown, or a removal
//!   no tick saw caught there.
//! - [`run_optimizer`]: `optimize` and `optimized`, the scheduled
//!   `PRAGMA optimize` run at the start and then every
//!   `OPTIMIZE_EVERY_SECONDS` until the stop, a failure logged.

use crate::daemon_lock::{acquire_lock, release_lock, Clock, Lock, LockFs};
use crate::daemon_proof::system_random;
use crate::daemon_serve::Fault;
use crate::daemon_state::{StateError, DAEMON_HELD_STATUS, LOCK_WAIT_SECONDS};
use crate::daemon_watch::{Ticker, OPTIMIZE_EVERY_SECONDS};
use crate::index_check::Logged;
use crate::pyvalue::PyStr;
use crate::unicode::cps;

/// `_version()`: the product's version, from the source tree's
/// `pyproject.toml` (the build script's).
pub const VERSION: &str = env!("BETTERMEMORY_VERSION");

fn line(level: &'static str, parts: &[&[u32]]) -> Logged {
    Logged {
        level,
        text: parts.concat(),
    }
}

/// The error `serve` logs when another daemon holds the lock.
pub fn held_line(store: &[u32], lock: &[u32]) -> Logged {
    line(
        "error",
        &[
            &cps("another bettermemory daemon already serves "),
            store,
            &cps(" (it holds "),
            lock,
            &cps("); this one exits"),
        ],
    )
}

/// How `serve` ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Served<T> {
    /// Another daemon holds the lock: `DAEMON_HELD_STATUS`.
    Held,
    /// The body's answer, the lock given back after it.
    Ran(T),
}

impl Served<i32> {
    /// The exit status.
    pub fn status(&self) -> i32 {
        match self {
            Served::Held => DAEMON_HELD_STATUS,
            Served::Ran(code) => *code,
        }
    }
}

/// Gives the lock back when dropped: after the body, on a panic too.
struct Release<'a, L: LockFs> {
    lfs: &'a mut L,
    lock: Option<Lock<L::File>>,
}

impl<L: LockFs> Drop for Release<'_, L> {
    fn drop(&mut self) {
        if let Some(lock) = self.lock.take() {
            release_lock(self.lfs, lock);
        }
    }
}

/// `serve`: the lock at `lock_path` (`lock_file_for(state_dir,
/// store.path)`) taken within `LOCK_WAIT_SECONDS`; held elsewhere,
/// [`held_line`] logged and [`Served::Held`]; else `body` (`_serve_locked`)
/// and the lock given back last. An error of the lock's file escapes, as
/// `acquire_lock`'s does.
pub fn serve<L: LockFs, C: Clock, T>(
    lfs: &mut L,
    clock: &mut C,
    lock_path: &[u32],
    store: &[u32],
    log: &mut Vec<Logged>,
    body: impl FnOnce() -> T,
) -> Result<Served<T>, StateError> {
    let Some(lock) = acquire_lock(lfs, clock, lock_path, LOCK_WAIT_SECONDS)? else {
        log.push(held_line(store, lock_path));
        return Ok(Served::Held);
    };
    let release = Release {
        lfs,
        lock: Some(lock),
    };
    let answer = body();
    drop(release);
    Ok(Served::Ran(answer))
}

/// `secrets.token_hex(32)` of the 32 random bytes it reads: the bearer
/// token `_serve_locked` makes.
pub fn token_hex(random: &[u8; 32]) -> String {
    random.iter().map(|b| format!("{b:02x}")).collect()
}

/// [`token_hex`] over the operating system's random source (`os.urandom`).
pub fn system_token() -> std::io::Result<String> {
    let (a, b) = (system_random()?, system_random()?);
    let mut random = [0u8; 32];
    random[..16].copy_from_slice(&a);
    random[16..].copy_from_slice(&b);
    Ok(token_hex(&random))
}

/// The effects the holder's closures reach.
pub trait Orphaning {
    /// `save(into)`: `save_orphan(store, into=into, successor_after=
    /// watch.started_at, own_files=watch.files)`.
    fn save(&mut self, into: Option<&[u32]>) -> Result<Option<PyStr>, Fault>;
    /// `watch.moved()`.
    fn moved(&mut self) -> Result<bool, Fault>;
    /// `shutdown()`: the server asked to exit.
    fn shutdown(&mut self);
    /// The optimizer's timer cancelled and a run in flight waited for.
    fn stop_optimizer(&mut self);
    /// `watch.stop()`.
    fn stop_watch(&mut self) -> Result<(), Fault>;
}

/// `_serve_locked`'s `holder`: whether the app's shutdown has settled the
/// store, whether the watch fired, the orphan saved and whether the
/// lifespan is stopping.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Holder {
    pub settled: bool,
    pub fired: bool,
    pub orphan: Option<PyStr>,
    pub stopping: bool,
}

impl Holder {
    /// `orphaned()`, the watch's callback on the loop: nothing once
    /// settled; else the store saved (an `Exception` logged, the orphan
    /// left unset) and the server asked to exit whatever the save did. A
    /// `BaseException` of the save goes on after the exit is asked.
    pub fn orphaned<O: Orphaning + ?Sized>(
        &mut self,
        fx: &mut O,
        store: &[u32],
        log: &mut Vec<Logged>,
    ) -> Result<(), Fault> {
        if self.settled {
            return Ok(());
        }
        self.fired = true;
        let saved = match fx.save(None) {
            Ok(orphan) => {
                self.orphan = orphan;
                Ok(())
            }
            Err(Fault::Exception(_)) => {
                log.push(line(
                    "error",
                    &[&cps("saving the removed store "), store, &cps(" failed")],
                ));
                Ok(())
            }
            Err(base) => Err(base),
        };
        fx.shutdown();
        saved
    }

    /// `settle()`, at the app's shutdown: the orphan saved again over the
    /// same file; with none, a store the path no longer names saved now,
    /// warned of where the watch never fired. Its faults go on.
    pub fn settle<O: Orphaning + ?Sized>(
        &mut self,
        fx: &mut O,
        store: &[u32],
        log: &mut Vec<Logged>,
    ) -> Result<(), Fault> {
        self.settled = true;
        if let Some(orphan) = self.orphan.clone() {
            fx.save(Some(&orphan))?;
        } else if fx.moved()? {
            if !self.fired {
                log.push(line(
                    "warning",
                    &[
                        &cps("the store "),
                        store,
                        &cps(" was removed or replaced; the daemon was already stopping"),
                    ],
                ));
            }
            self.orphan = fx.save(None)?;
        }
        Ok(())
    }

    /// `_watch_lifespan`'s `finally`: stopping, the optimizer stopped and
    /// waited for, the watch stopped, then [`Holder::settle`].
    pub fn lifespan_end<O: Orphaning + ?Sized>(
        &mut self,
        fx: &mut O,
        store: &[u32],
        log: &mut Vec<Logged>,
    ) -> Result<(), Fault> {
        self.stopping = true;
        fx.stop_optimizer();
        fx.stop_watch()?;
        self.settle(fx, store, log)
    }
}

/// The warning `optimized` logs for a run that raised: `PRAGMA optimize
/// on <store> failed: <exc>`.
pub fn optimize_failed(store: &[u32], exc: &[u32]) -> Logged {
    line(
        "warning",
        &[&cps("PRAGMA optimize on "), store, &cps(" failed: "), exc],
    )
}

/// `optimize` and `optimized` on the optimizer's own thread: a run at the
/// start (`call_soon`) unless the stop came first, then one each
/// `OPTIMIZE_EVERY_SECONDS` while the ticker reports no stop; the next is
/// armed only once a run is done, so two never overlap. A run's failure
/// (`run_in_executor`'s exception, `str(exc)`) is logged. `wait(0.0)`
/// answers the flag at once.
pub fn run_optimizer<K: Ticker + ?Sized>(
    ticker: &mut K,
    store: &[u32],
    mut run: impl FnMut() -> Result<(), PyStr>,
    mut log: impl FnMut(Logged),
) {
    let mut every = 0.0;
    while !ticker.wait(every) {
        if let Err(exc) = run() {
            log(optimize_failed(store, &exc));
        }
        every = OPTIMIZE_EVERY_SECONDS;
    }
}
