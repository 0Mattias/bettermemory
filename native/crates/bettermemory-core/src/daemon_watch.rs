//! `daemon._StoreWatch` and its constants (`daemon.py` 1066-1197): the
//! watch that stops the daemon once its store path no longer names the
//! file it opened.
//!
//! The reference records the device and inode the path names at `start`
//! (links followed, as SQLite follows them), with those of the `-wal` and
//! `-shm` siblings there, then stats the path every `interval` seconds on
//! a thread of its own. The path gone (FileNotFoundError or
//! NotADirectoryError), or naming another device or inode, fires the
//! callback once and ends the thread; a stat that fails any other way is
//! logged and the next tick checks again. Here the decisions are
//! [`StoreWatch`]'s methods over the effects handed in: the stat through
//! [`StoreStat`] (over the crate's file system, [`OnFs`]), the log through
//! [`WatchLog`], the clock as the value `start` records, and the stop
//! event's timed wait through [`Ticker`] ([`StopFlag`] is one over a
//! condition variable). The thread itself, its name ([`THREAD_NAME`]) and
//! the join of `stop` ([`STOP_JOIN_SECONDS`]) are the serve loop's
//! (daemon_min), which spawns the thread where `start` answers true and
//! runs [`StoreWatch::run`] on it.

use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::fsdata::realpath::abspath;
use crate::fsdata::{Flavour, Fs, PyErr};
use crate::git_process::exception_text;
use crate::gitsystem::record::surrogateescape;
use crate::pyvalue::PyStr;
use crate::unicode::cps;

/// `STORE_WATCH_SECONDS`: how often the serve loop's watch stats the
/// store path.
pub const STORE_WATCH_SECONDS: f64 = 30.0;

/// `OPTIMIZE_EVERY_SECONDS`: how often the daemon runs `PRAGMA optimize`
/// besides at start and at shutdown. Its schedule is the serve loop's.
pub const OPTIMIZE_EVERY_SECONDS: f64 = 3600.0;

/// `_SIBLINGS`: the files SQLite keeps beside a store in WAL mode, by
/// suffix.
pub const SIBLINGS: [&str; 2] = ["-wal", "-shm"];

/// The watch thread's name (`threading.Thread(name=...)`), a daemon
/// thread.
pub const THREAD_NAME: &str = "bettermemory-store-watch";

/// `stop`'s default join timeout, in seconds.
pub const STOP_JOIN_SECONDS: f64 = 1.0;

/// `(st_dev, st_ino)`.
pub type Identity = (u64, u64);

/// An exception `os.stat` raised: its class and `str(exc)`. A class that
/// is not an OSError (`PyErr::Value`, a NUL in the path) is raised on
/// through the watch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatFailure {
    pub class: PyErr,
    pub text: PyStr,
}

/// Why a stat gave no identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unstated {
    Failed(StatFailure),
    /// The file system gives no device or inode (Windows); the watch
    /// declines.
    NotPorted,
}

/// `os.stat(path)`'s device and inode.
pub trait StoreStat {
    fn stat(&mut self, path: &[u8]) -> Result<Identity, Unstated>;
}

/// The warnings the watch logs (`log.warning`), formatted.
pub trait WatchLog {
    fn warning(&mut self, text: PyStr);
}

impl WatchLog for Vec<PyStr> {
    fn warning(&mut self, text: PyStr) {
        self.push(text);
    }
}

/// The stop event's `wait(interval)`: true once the event is set.
pub trait Ticker {
    fn wait(&mut self, seconds: f64) -> bool;
}

/// Why the watch gives no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Declined {
    /// The reference raises this out of the watch (ValueError).
    Raised(PyErr),
    /// The file system gives no identity.
    NotPorted,
}

/// `_StoreWatch`: `T` is what the clock answers (`datetime.now(utc)`).
#[derive(Clone, Debug, PartialEq)]
pub struct StoreWatch<T> {
    path: Vec<u8>,
    interval: f64,
    /// The device and inode the path named at `start`.
    pub identity: Option<Identity>,
    /// The same for the path (suffix `""`) and its siblings there at
    /// `start`, in the order recorded.
    pub files: Vec<(&'static str, Identity)>,
    /// When the watch started.
    pub started_at: Option<T>,
}

/// `log.warning(fmt, path, exc.__class__.__name__, exc)`.
fn failure_text(head: &str, path: &[u8], failure: &StatFailure) -> PyStr {
    let mut out = cps(head);
    out.extend(surrogateescape(path));
    out.extend(cps(": "));
    out.extend(cps(failure.class.name()));
    out.extend(cps(": "));
    out.extend(failure.text.iter().copied());
    out
}

impl<T> StoreWatch<T> {
    /// `_StoreWatch(path, on_removed, interval=interval)`: the path made
    /// absolute against `cwd` (`os.path.abspath`). Under the Windows
    /// flavour, where `start` answers false and nothing is stat'ed, the
    /// path is kept as given.
    pub fn new(flavour: Flavour, path: &[u8], cwd: &[u8], interval: f64) -> StoreWatch<T> {
        let path = abspath(flavour, path, cwd).unwrap_or_else(|_| path.to_vec());
        StoreWatch {
            path,
            interval,
            identity: None,
            files: Vec::new(),
            started_at: None,
        }
    }

    /// `self._path`.
    pub fn path(&self) -> &[u8] {
        &self.path
    }

    /// `self._interval`.
    pub fn interval(&self) -> f64 {
        self.interval
    }

    /// `start()` up to the thread: false on Windows and where the path
    /// cannot be stat'ed (logged); true once the identities and the start
    /// time are recorded, and the caller starts the thread. A sibling's
    /// failed stat leaves it out; a non-OSError raises with the path's
    /// identity already recorded.
    pub fn start<S: StoreStat + ?Sized, L: WatchLog + ?Sized>(
        &mut self,
        windows: bool,
        stat: &mut S,
        log: &mut L,
        now: impl FnOnce() -> T,
    ) -> Result<bool, Declined> {
        if windows {
            return Ok(false);
        }
        let found = match stat.stat(&self.path) {
            Ok(found) => found,
            Err(Unstated::NotPorted) => return Err(Declined::NotPorted),
            Err(Unstated::Failed(f)) if f.class == PyErr::Value => {
                return Err(Declined::Raised(f.class))
            }
            Err(Unstated::Failed(f)) => {
                log.warning(failure_text("cannot watch the store ", &self.path, &f));
                return Ok(false);
            }
        };
        self.identity = Some(found);
        self.files = vec![("", found)];
        for suffix in SIBLINGS {
            let mut sibling = self.path.clone();
            sibling.extend_from_slice(suffix.as_bytes());
            match stat.stat(&sibling) {
                Ok(id) => self.files.push((suffix, id)),
                Err(Unstated::Failed(f)) if f.class == PyErr::Value => {
                    return Err(Declined::Raised(f.class))
                }
                Err(Unstated::Failed(_)) => {}
                Err(Unstated::NotPorted) => return Err(Declined::NotPorted),
            }
        }
        self.started_at = Some(now());
        Ok(true)
    }

    /// `moved()`: whether the path is gone or names another file than the
    /// one recorded; false for a watch that never started, and for a stat
    /// that failed any other way (logged).
    pub fn moved<S: StoreStat + ?Sized, L: WatchLog + ?Sized>(
        &self,
        stat: &mut S,
        log: &mut L,
    ) -> Result<bool, Declined> {
        let Some(identity) = self.identity else {
            return Ok(false);
        };
        match stat.stat(&self.path) {
            Ok(found) => Ok(found != identity),
            Err(Unstated::NotPorted) => Err(Declined::NotPorted),
            Err(Unstated::Failed(f)) if f.class.missing() => Ok(true),
            Err(Unstated::Failed(f)) if f.class == PyErr::Value => Err(Declined::Raised(f.class)),
            Err(Unstated::Failed(f)) => {
                log.warning(failure_text("could not stat the store ", &self.path, &f));
                Ok(false)
            }
        }
    }

    /// `_run()`: until the ticker reports the stop, check after each
    /// interval; on a move, log, call `on_removed` once and return. A
    /// raise ends the loop with it, as it ends the reference's thread.
    pub fn run<S: StoreStat + ?Sized, K: Ticker + ?Sized, L: WatchLog + ?Sized>(
        &self,
        stat: &mut S,
        ticker: &mut K,
        log: &mut L,
        on_removed: impl FnOnce(),
    ) -> Result<(), Declined> {
        while !ticker.wait(self.interval) {
            if !self.moved(stat, log)? {
                continue;
            }
            let mut text = cps("the store ");
            text.extend(surrogateescape(&self.path));
            text.extend(cps(" was removed or replaced; the daemon stops"));
            log.warning(text);
            on_removed();
            return Ok(());
        }
        Ok(())
    }
}

/// [`StoreStat`] over the crate's file system: `os.stat` with links
/// followed. `str(exc)` is `[Errno n] <strerror>: '<path>'`; where the
/// file system names no number (one made in memory) the errno's name
/// stands in its place, and a NUL in the path is ValueError's "embedded
/// null byte".
pub struct OnFs<'a, F: Fs + ?Sized>(pub &'a F);

impl<F: Fs + ?Sized> StoreStat for OnFs<'_, F> {
    fn stat(&mut self, path: &[u8]) -> Result<Identity, Unstated> {
        match self.0.stat_numbered(path) {
            Ok(found) => match (found.dev, found.ino) {
                (Some(dev), Some(ino)) => Ok((dev, ino)),
                _ => Err(Unstated::NotPorted),
            },
            Err(numbered) => {
                let class = numbered.error.class;
                let text = if class == PyErr::Value {
                    cps("embedded null byte")
                } else {
                    let words = self.0.strerror(&numbered.error);
                    let name = surrogateescape(path);
                    match numbered.code {
                        Some(code) => {
                            exception_text(code, words.as_deref(), Some(name.as_slice()), false)
                        }
                        None => {
                            let mut out = cps("[Errno ");
                            out.extend(cps(numbered.error.errno.unwrap_or("?")));
                            out.extend(cps("]"));
                            if let Some(w) = words {
                                out.extend(cps(" "));
                                out.extend(cps(&w));
                            }
                            out.extend(cps(": "));
                            out.extend(crate::pyvalue::repr_str(&name));
                            out
                        }
                    }
                };
                Err(Unstated::Failed(StatFailure { class, text }))
            }
        }
    }
}

/// `threading.Event` as the watch uses it: `set` and a timed `wait`.
#[derive(Debug, Default)]
pub struct StopFlag {
    set: Mutex<bool>,
    changed: Condvar,
}

impl StopFlag {
    pub fn new() -> StopFlag {
        StopFlag::default()
    }

    /// `set()`: every waiter wakes.
    pub fn set(&self) {
        *self.set.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    /// `is_set()`.
    pub fn is_set(&self) -> bool {
        *self.set.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `wait(seconds)`: true at once where set; a timeout that is not
    /// positive (NaN too) answers the flag at once; else the flag once set
    /// or the time is out. A timeout past what a `Duration` holds waits
    /// until set (the reference raises OverflowError past
    /// `threading.TIMEOUT_MAX`; a stated difference).
    pub fn wait_for(&self, seconds: f64) -> bool {
        let mut set = self.set.lock().unwrap_or_else(PoisonError::into_inner);
        if *set || seconds.is_nan() || seconds <= 0.0 {
            return *set;
        }
        let deadline = Duration::try_from_secs_f64(seconds)
            .ok()
            .and_then(|d| Instant::now().checked_add(d));
        while !*set {
            match deadline {
                None => {
                    set = self
                        .changed
                        .wait(set)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                Some(at) => {
                    let left = at.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    set = self
                        .changed
                        .wait_timeout(set, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
            }
        }
        *set
    }
}

impl Ticker for &StopFlag {
    fn wait(&mut self, seconds: f64) -> bool {
        self.wait_for(seconds)
    }
}
