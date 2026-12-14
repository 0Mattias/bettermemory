//! Hostile inputs to `daemon_wait`, over a scripted machine: 100,000
//! rounds of a wait in linear time (against 10,000), a clock that jumps
//! past the deadline (to infinity included), and versions of a megabyte
//! and of more digits than `str()` writes. No panic, in debug or release.

mod timing;

use bettermemory_core::daemon_lock::Clock;
use bettermemory_core::daemon_proof::{Probe, ProbeRaise, Raise};
use bettermemory_core::daemon_spawn::{LogFs, LogStat, Started};
use bettermemory_core::daemon_state::{Host, StateFs};
use bettermemory_core::daemon_wait::{
    session_version, wait_for_daemon, Answered, Children, Client, SessionVersions, WaitError,
};
use bettermemory_core::fsdata::{Flavour, MemFs, OsError, PyErr};
use bettermemory_core::pyvalue::{PyError, PyValue};
use bettermemory_core::unicode::cps;

/// No state file, ever.
struct Empty;

impl StateFs for Empty {
    type File = ();
    fn owner_only_dir(&mut self, _: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn open_new(&mut self, _: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn write_synced(&mut self, _: (), _: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn unlink(&mut self, _: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn replace(&mut self, _: &[u8], _: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn read(&mut self, _: &[u8]) -> Result<Vec<u8>, OsError> {
        Err(OsError::new(PyErr::FileNotFound, "ENOENT"))
    }
    fn win32(&self) -> bool {
        false
    }
    fn sleep(&mut self, _: f64) {
        unreachable!()
    }
}

impl Probe for Empty {
    fn health(&mut self, _: &str, _: f64, _: Option<&str>) -> Result<Option<PyValue>, ProbeRaise> {
        unreachable!("no state file, no probe")
    }
}

impl LogFs for Empty {
    type Handle = ();
    fn open_append(&mut self, _: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn fstat(&mut self, _: &()) -> Result<LogStat, OsError> {
        unreachable!()
    }
    fn fchmod(&mut self, _: &(), _: u32) -> Result<(), OsError> {
        unreachable!()
    }
    fn close(&mut self, _: ()) -> Result<(), OsError> {
        unreachable!()
    }
    fn read_tail(&mut self, _: &[u8], _: &dyn Fn(u64) -> u64) -> Result<Vec<u8>, OsError> {
        Err(OsError::new(PyErr::FileNotFound, "ENOENT"))
    }
}

/// A clock that answers `readings` in turn and counts the pauses.
struct Steps {
    readings: Box<dyn Iterator<Item = f64>>,
    sleeps: usize,
}

impl Clock for Steps {
    fn monotonic(&mut self) -> f64 {
        self.readings.next().expect("a reading")
    }
    fn sleep(&mut self, _: f64) {
        self.sleeps += 1;
    }
}

/// A child that runs for `rounds` polls, then exits with 1.
struct Runs(usize);

impl Children for Runs {
    fn poll(&mut self, _: u32) -> Option<i64> {
        if self.0 == 0 {
            return Some(1);
        }
        self.0 -= 1;
        None
    }
}

fn wait(
    readings: Box<dyn Iterator<Item = f64>>,
    timeout: f64,
    child: Option<usize>,
) -> (Result<Option<Answered>, WaitError>, usize) {
    let fs = MemFs::new(Flavour::Posix);
    let (mut sfs, mut probe, mut logs) = (Empty, Empty, Empty);
    let mut clock = Steps {
        readings,
        sleeps: 0,
    };
    let mut versions = SessionVersions::default();
    let mut random = || Ok([0u8; 16]);
    let mut client = Client {
        host: Host {
            fs: &fs,
            flavour: Flavour::Posix,
            cwd: b"/",
            cached: false,
        },
        sfs: &mut sfs,
        probe: &mut probe,
        random: &mut random,
        clock: &mut clock,
        versions: &mut versions,
    };
    let mut kids = Runs(child.unwrap_or(0));
    let started = child.map(|_| Started {
        pid: 1,
        log: cps("/l"),
        log_offset: 0,
    });
    let got = wait_for_daemon(
        &mut client,
        &mut kids,
        &mut logs,
        &cps("/s"),
        &cps("/st/m.db"),
        timeout,
        started,
    );
    (got, clock.sleeps)
}

/// `rounds` rounds before the child exits; the clock never reaches the
/// deadline.
fn rounds(n: usize) {
    let (got, sleeps) = wait(Box::new(std::iter::repeat(0.0)), 1.0, Some(n));
    assert!(matches!(got, Err(WaitError::Exited(_))));
    assert_eq!(sleeps, n);
}

#[test]
fn a_hundred_thousand_rounds_take_linear_time() {
    rounds(100_000);
    timing::grows_within(
        "daemon_wait rounds",
        timing::TENFOLD,
        &mut || timing::once(|| rounds(10_000)),
        &mut || timing::once(|| rounds(100_000)),
    );
}

#[test]
fn a_clock_that_jumps_past_the_deadline_ends_the_wait() {
    for jump in [100.6, 1e300, f64::INFINITY, f64::MAX] {
        let (got, sleeps) = wait(Box::new([100.0, jump].into_iter()), 0.5, None);
        assert_eq!((got, sleeps), (Ok(None), 0), "{jump}");
    }
    // A clock that goes back: the wait goes on until it passes again.
    let (got, sleeps) = wait(
        Box::new([100.0, 50.0, -1e300, 100.5].into_iter()),
        0.5,
        None,
    );
    assert_eq!((got, sleeps), (Ok(None), 2));
    // An infinite timeout with an infinite reading: inf >= inf.
    let (got, _) = wait(
        Box::new([0.0, f64::INFINITY].into_iter()),
        f64::INFINITY,
        None,
    );
    assert_eq!(got, Ok(None));
}

fn versioned(version: PyValue) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::Str(cps("store")), PyValue::Str(cps("/s"))),
        (PyValue::Str(cps("port")), PyValue::Int("1".into())),
        (PyValue::Str(cps("pid")), PyValue::Int("2".into())),
        (PyValue::Str(cps("version")), version),
    ])
}

#[test]
fn huge_versions_are_named_or_raised() {
    let mut v = SessionVersions::default();
    session_version(&mut v, &versioned(PyValue::Str(cps("1")))).unwrap();
    let mega = PyValue::Str(vec![u32::from(b'v'); 1 << 20]);
    let Ok(Some(Ok(line))) = session_version(&mut v, &versioned(mega)) else {
        panic!()
    };
    assert!(line.len() > 2 << 20);
    let edge = PyValue::Int("9".repeat(4300));
    assert!(matches!(
        session_version(&mut v, &versioned(edge)),
        Ok(Some(Ok(_)))
    ));
    let past = PyValue::Int("9".repeat(1 << 20));
    assert_eq!(
        session_version(&mut v, &versioned(past)),
        Err(Raise::Py(PyError::ValueError))
    );
    let deep = (0..100_000).fold(PyValue::Int("1".into()), |inner, _| {
        PyValue::List(vec![inner])
    });
    assert_eq!(
        session_version(&mut v, &versioned(deep)),
        Err(Raise::Py(PyError::RecursionError))
    );
}
