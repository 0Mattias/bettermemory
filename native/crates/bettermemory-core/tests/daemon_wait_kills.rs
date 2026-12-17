//! Cases a plausible wrong `daemon_wait` fails, over a scripted machine,
//! on every platform: a pause before the first probe, the deadline read
//! again each round or the whole timeout handed to the wait,
//! `DAEMON_HELD_STATUS` raising, a status of 0 taken for a child still
//! running, the second `_answering` skipped once the child exits, a lock
//! file made by the probe, an encoding error read as free (or passed out
//! of `_held_elsewhere`), a warning repeated, `str(None)` dropped, a
//! warning that cannot be formatted raising, `max` over a NaN, a nonce
//! not drawn for each probe, a lock path holding a NUL taken for present;
//! and, on POSIX, the launcher's poll of a child a signal ended or one
//! reaped elsewhere.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use bettermemory_core::daemon_lock::{Clock, LockFs};
use bettermemory_core::daemon_proof::{health_proof, Probe, ProbeRaise, Raise};
use bettermemory_core::daemon_spawn::{LogFs, LogStat, Started};
use bettermemory_core::daemon_state::{file_for, Host, StateError, StateFile, StateFs};
use bettermemory_core::daemon_wait::{
    answering, held_elsewhere, lock_free, session_version, start_and_wait, wait_for_daemon,
    wait_timeout, Answered, Children, Client, SessionVersions, StdLaunch, WaitError,
};
use bettermemory_core::fsdata::{
    Access, Flavour, Fs, Kind, MemFs, Node, Numbered, OsError, PyErr, Stat, StatResult,
};
use bettermemory_core::pyvalue::{PyError, PyValue};
use bettermemory_core::unicode::cps;

type Log = Rc<RefCell<Vec<String>>>;

const STORE: &str = "/stores/a/memory.db";
const STATE: &str = r#"{"pid": 4242, "port": 7397, "token": "t0k", "version": "9.0.0", "store": "/stores/a/memory.db", "started": 1.5}"#;

/// A machine whose state file, probe, clock, lock, child and log answer
/// from scripts and write what was asked into one log.
struct Machine {
    log: Log,
    reads: VecDeque<bool>,
    probes: VecDeque<bool>,
    readings: VecDeque<f64>,
    held: VecDeque<bool>,
    polls: VecDeque<Option<i64>>,
}

impl Machine {
    fn new(reads: &[bool], probes: &[bool], readings: &[f64]) -> Machine {
        Machine {
            log: Log::default(),
            reads: reads.iter().copied().collect(),
            probes: probes.iter().copied().collect(),
            readings: readings.iter().copied().collect(),
            held: VecDeque::new(),
            polls: VecDeque::new(),
        }
    }
}

struct Part(Rc<RefCell<Machine>>);

impl Part {
    fn note(&self, what: String) {
        self.0.borrow().log.borrow_mut().push(what);
    }
}

impl StateFs for Part {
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
        self.note("read".into());
        let there = self.0.borrow_mut().reads.pop_front().expect("a read");
        if there {
            Ok(STATE.as_bytes().to_vec())
        } else {
            Err(OsError::new(PyErr::FileNotFound, "ENOENT"))
        }
    }
    fn win32(&self) -> bool {
        false
    }
    fn sleep(&mut self, _: f64) {
        unreachable!()
    }
}

impl Probe for Part {
    fn health(
        &mut self,
        _: &str,
        _: f64,
        nonce: Option<&str>,
    ) -> Result<Option<PyValue>, ProbeRaise> {
        self.note("probe".into());
        let ours = self.0.borrow_mut().probes.pop_front().expect("a probe");
        let proof = if ours {
            health_proof(&cps("t0k"), nonce.expect("a nonce")).expect("ASCII")
        } else {
            "0".repeat(64)
        };
        Ok(Some(PyValue::Dict(vec![(
            PyValue::Str(cps("proof")),
            PyValue::Str(cps(&proof)),
        )])))
    }
}

impl Clock for Part {
    fn monotonic(&mut self) -> f64 {
        let now = self.0.borrow_mut().readings.pop_front().expect("a reading");
        self.note(format!("clock {now}"));
        now
    }
    fn sleep(&mut self, seconds: f64) {
        self.note(format!("sleep {seconds}"));
    }
}

impl LockFs for Part {
    type File = ();
    fn make_dirs(&mut self, _: &[u8]) -> Result<(), Numbered> {
        self.note("make_dirs".into());
        Ok(())
    }
    fn open_append(&mut self, _: &[u8]) -> Result<(), Numbered> {
        self.note("open".into());
        Ok(())
    }
    fn lock(&mut self, _: &()) -> Result<(), OsError> {
        let held = self.0.borrow_mut().held.pop_front().expect("a lock");
        self.note(format!("held {held}"));
        if held {
            Err(OsError::new(PyErr::BlockingIO, "EAGAIN"))
        } else {
            Ok(())
        }
    }
    fn unlock(&mut self, _: &()) -> Result<(), OsError> {
        Ok(())
    }
}

impl Children for Part {
    fn poll(&mut self, _: u32) -> Option<i64> {
        self.note("poll".into());
        self.0.borrow_mut().polls.pop_front().flatten()
    }
}

impl LogFs for Part {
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
        self.note("log".into());
        Ok(b"the last line\n".to_vec())
    }
}

fn started() -> Started {
    Started {
        pid: 9,
        log: cps("/state/daemon.log"),
        log_offset: 0,
    }
}

fn lock_path(fs: &MemFs) -> Vec<u32> {
    let host = Host {
        fs,
        flavour: Flavour::Posix,
        cwd: b"/",
        cached: false,
    };
    file_for(&host, &cps("/state"), &cps(STORE), StateFile::Lock).expect("a name")
}

/// Runs `wait_for_daemon` (no `held`) or `start_and_wait` over `m`.
fn run(
    m: Machine,
    timeout: f64,
    child: Option<Started>,
    start: bool,
) -> (Result<Option<Answered>, WaitError>, Vec<String>) {
    let log = m.log.clone();
    let shared = Rc::new(RefCell::new(m));
    let part = || Part(shared.clone());
    let mut fs = MemFs::new(Flavour::Posix);
    let path = lock_path(&fs);
    fs.insert(
        &String::from_iter(path.iter().map(|&c| char::from_u32(c).unwrap())).into_bytes(),
        Node::File(Vec::new()),
    );
    let (mut sfs, mut probe, mut clock, mut lfs, mut kids, mut logs) =
        (part(), part(), part(), part(), part(), part());
    let mut versions = SessionVersions::default();
    let mut random = || Ok([1u8; 16]);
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
    let got = if start {
        let note = log.clone();
        start_and_wait(
            &mut client,
            &mut lfs,
            &mut kids,
            &mut logs,
            &cps("/state"),
            &cps(STORE),
            timeout,
            |_| {
                note.borrow_mut().push("spawn".into());
                Ok(started())
            },
        )
    } else {
        wait_for_daemon(
            &mut client,
            &mut kids,
            &mut logs,
            &cps("/state"),
            &cps(STORE),
            timeout,
            child,
        )
    };
    let calls = log.borrow().clone();
    (got, calls)
}

fn calls(text: &str) -> Vec<String> {
    text.split(", ").map(str::to_owned).collect()
}

#[test]
fn the_first_round_probes_before_any_pause() {
    let (got, log) = run(Machine::new(&[true], &[true], &[100.0]), 0.5, None, false);
    assert!(matches!(got, Ok(Some(_))));
    assert_eq!(log, calls("clock 100, read, probe"));
}

#[test]
fn the_deadline_is_read_once() {
    // A deadline taken again each round would never be reached.
    let m = Machine::new(&[false, false, false], &[], &[100.0, 100.3, 100.6]);
    let (got, log) = run(m, 0.5, None, false);
    assert_eq!(got, Ok(None));
    assert_eq!(
        log,
        calls("clock 100, read, clock 100.3, sleep 0.02, read, clock 100.6")
    );
}

#[test]
fn the_wait_after_a_start_gets_what_is_left() {
    // 0.1 is left after the spawn: the wait stops at 100.5, where the
    // whole timeout would run to 100.9.
    let mut m = Machine::new(&[false], &[], &[100.0, 100.4, 100.4, 100.5]);
    m.held.push_back(false);
    let (got, log) = run(m, 0.5, None, true);
    assert_eq!(got, Ok(None));
    assert_eq!(
        log,
        calls("clock 100, make_dirs, open, held false, spawn, clock 100.4, clock 100.4, read, poll, clock 100.5")
    );
    assert_eq!(wait_timeout(100.5, 100.49), 0.02);
    assert!(
        wait_timeout(f64::NAN, 1.0).is_nan(),
        "max(nan, 0.02) is nan"
    );
}

#[test]
fn a_held_status_goes_on_waiting_without_a_pause() {
    let mut m = Machine::new(&[false, false, true], &[true], &[100.0]);
    m.polls.push_back(Some(75));
    let (got, log) = run(m, 0.5, Some(started()), false);
    assert!(matches!(got, Ok(Some(_))));
    assert_eq!(log, calls("clock 100, read, poll, read, read, probe"));
}

#[test]
fn a_status_of_zero_has_exited() {
    let mut m = Machine::new(&[false, false], &[], &[100.0]);
    m.polls.push_back(Some(0));
    let (got, log) = run(m, 0.5, Some(started()), false);
    let Err(WaitError::Exited(e)) = got else {
        panic!("{got:?}")
    };
    assert_eq!((e.status, e.error), (0, Some(cps("the last line"))));
    assert_eq!(
        (e.store_path, e.log),
        (cps(STORE), cps("/state/daemon.log"))
    );
    assert_eq!(log, calls("clock 100, read, poll, read, log"));
}

#[test]
fn an_exited_child_asks_once_more_before_it_raises() {
    let mut m = Machine::new(&[false, true], &[true], &[100.0]);
    m.polls.push_back(Some(1));
    let (got, log) = run(m, 0.5, Some(started()), false);
    assert!(matches!(got, Ok(Some(_))));
    assert_eq!(log, calls("clock 100, read, poll, read, probe"));
}

#[test]
fn an_unproven_answer_is_not_the_daemon() {
    let (got, _) = run(
        Machine::new(&[true, true], &[false, true], &[100.0, 100.1]),
        0.5,
        None,
        false,
    );
    assert!(matches!(got, Ok(Some(_))));
}

#[test]
fn a_held_lock_is_waited_on_and_nothing_started() {
    let mut m = Machine::new(&[false, true], &[true], &[100.0, 100.1]);
    m.held.extend([true, true]);
    let (got, log) = run(m, 0.5, None, true);
    assert!(matches!(got, Ok(Some(_))));
    assert!(!log.contains(&"spawn".to_owned()), "{log:?}");
}

/// A `LockFs` that only counts.
#[derive(Default)]
struct Counted(Vec<&'static str>);

impl LockFs for Counted {
    type File = ();
    fn make_dirs(&mut self, _: &[u8]) -> Result<(), Numbered> {
        self.0.push("make_dirs");
        Ok(())
    }
    fn open_append(&mut self, _: &[u8]) -> Result<(), Numbered> {
        self.0.push("open");
        Ok(())
    }
    fn lock(&mut self, _: &()) -> Result<(), OsError> {
        self.0.push("lock");
        Ok(())
    }
    fn unlock(&mut self, _: &()) -> Result<(), OsError> {
        self.0.push("unlock");
        Ok(())
    }
}

#[test]
fn a_missing_lock_file_is_free_and_not_made() {
    let fs = MemFs::new(Flavour::Posix);
    let mut lfs = Counted::default();
    assert_eq!(
        held_elsewhere(&fs, &mut lfs, &cps("/state/x.lock")),
        Ok(false)
    );
    assert!(lfs.0.is_empty());
}

#[test]
fn an_encoding_error_is_absent_to_the_probe_and_raised_by_the_lock() {
    let fs = MemFs::new(Flavour::Posix);
    let mut lfs = Counted::default();
    let path = [u32::from(b'/'), 0xD800];
    assert_eq!(held_elsewhere(&fs, &mut lfs, &path), Ok(false));
    assert!(lfs.0.is_empty());
    let nul = cps("/x\0");
    assert_eq!(held_elsewhere(&fs, &mut lfs, &nul), Ok(false));
    assert_eq!(lock_free(&mut lfs, &nul), Err(StateError::Value));
    // A lone surrogate cannot be encoded for a POSIX open; on Windows,
    // where the reference opens it, the lock declines it.
    let refused = if cfg!(unix) {
        StateError::Encode
    } else {
        StateError::NotPorted
    };
    assert_eq!(lock_free(&mut lfs, &path), Err(refused));
}

/// A `LockFs` whose open fails as the OS fails it.
struct Refusing;

impl LockFs for Refusing {
    type File = ();
    fn make_dirs(&mut self, _: &[u8]) -> Result<(), Numbered> {
        Ok(())
    }
    fn open_append(&mut self, _: &[u8]) -> Result<(), Numbered> {
        Err(Numbered::from(OsError::new(PyErr::Permission, "EACCES")))
    }
    fn lock(&mut self, _: &()) -> Result<(), OsError> {
        unreachable!()
    }
    fn unlock(&mut self, _: &()) -> Result<(), OsError> {
        unreachable!()
    }
}

#[test]
fn a_lock_that_cannot_be_opened_is_free_and_a_free_one_given_back() {
    assert_eq!(lock_free(&mut Refusing, &cps("/x.lock")), Ok(true));
    let mut lfs = Counted::default();
    assert_eq!(lock_free(&mut lfs, &cps("/x.lock")), Ok(true));
    assert_eq!(lfs.0, ["make_dirs", "open", "lock", "unlock"]);
}

fn state(version: Option<PyValue>) -> PyValue {
    let mut items = vec![
        (PyValue::Str(cps("store")), PyValue::Str(cps(STORE))),
        (PyValue::Str(cps("port")), PyValue::Int("7397".into())),
        (PyValue::Str(cps("pid")), PyValue::Int("1".into())),
    ];
    if let Some(v) = version {
        items.push((PyValue::Str(cps("version")), v));
    }
    PyValue::Dict(items)
}

#[test]
fn a_warning_is_given_once_and_none_is_spelled() {
    let mut v = SessionVersions::default();
    assert_eq!(session_version(&mut v, &state(None)), Ok(None));
    assert_eq!(
        session_version(&mut v, &state(Some(PyValue::None))),
        Ok(None)
    );
    assert_eq!(
        session_version(&mut v, &state(Some(PyValue::Str(cps("None"))))),
        Ok(None)
    );
    let first = session_version(&mut v, &state(Some(PyValue::Int("2".into()))));
    let Ok(Some(Ok(line))) = first else {
        panic!("{first:?}")
    };
    assert_eq!(
        String::from_iter(line.iter().map(|&c| char::from_u32(c).unwrap())),
        "the daemon at 127.0.0.1:7397 (pid 1) runs version 2, and this session began with the \
         daemon of version None, whose tools and instructions the MCP client still holds: \
         restart the MCP client to load version 2's"
    );
    assert_eq!(
        session_version(&mut v, &state(Some(PyValue::Str(cps("2"))))),
        Ok(None)
    );
}

#[test]
fn a_line_that_cannot_be_formatted_does_not_raise() {
    let mut v = SessionVersions::default();
    let mut s = state(Some(PyValue::Int("1".into())));
    session_version(&mut v, &s).unwrap();
    if let PyValue::Dict(items) = &mut s {
        items[1].1 = PyValue::Int("9".repeat(4301));
        items[3].1 = PyValue::Int("2".into());
    }
    assert_eq!(
        session_version(&mut v, &s),
        Ok(Some(Err(PyError::ValueError)))
    );
    // The pair is told before the port is read.
    let bare = PyValue::Dict(vec![
        (PyValue::Str(cps("store")), PyValue::Str(cps(STORE))),
        (PyValue::Str(cps("version")), PyValue::Int("3".into())),
    ]);
    assert_eq!(session_version(&mut v, &bare), Err(Raise::KeyError("port")));
    assert_eq!(session_version(&mut v, &bare), Ok(None));
}

#[test]
fn a_pid_not_started_here_polls_as_reaped() {
    let mut launch = StdLaunch::default();
    assert_eq!(launch.poll(u32::MAX), Some(0));
}

/// A probe that proves itself over whatever nonce it is given, and keeps
/// each nonce.
struct Nonces(Vec<String>);

impl Probe for Nonces {
    fn health(
        &mut self,
        _: &str,
        _: f64,
        nonce: Option<&str>,
    ) -> Result<Option<PyValue>, ProbeRaise> {
        let nonce = nonce.expect("a nonce").to_owned();
        let proof = health_proof(&cps("t0k"), &nonce).expect("ASCII");
        self.0.push(nonce);
        Ok(Some(PyValue::Dict(vec![(
            PyValue::Str(cps("proof")),
            PyValue::Str(cps(&proof)),
        )])))
    }
}

#[test]
fn each_probe_gets_the_bytes_drawn_for_it() {
    let shared = Rc::new(RefCell::new(Machine::new(&[true, true], &[], &[])));
    let mut sfs = Part(shared);
    let mut probe = Nonces(Vec::new());
    let mut draws = 0u8;
    let mut random = || {
        draws += 1;
        let mut bytes = [0u8; 16];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = draws.wrapping_mul(17).wrapping_add(i as u8);
        }
        Ok(bytes)
    };
    let mut clock = Part(Rc::new(RefCell::new(Machine::new(&[], &[], &[]))));
    let mut versions = SessionVersions::default();
    let fs = MemFs::new(Flavour::Posix);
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
    for _ in 0..2 {
        let got = answering(&mut client, &cps("/state"), &cps(STORE));
        assert!(matches!(got, Ok(Some(_))), "{got:?}");
    }
    let hex = |draw: u8| -> String {
        (0..16u8)
            .map(|i| format!("{:02x}", draw.wrapping_mul(17).wrapping_add(i)))
            .collect()
    };
    assert_eq!(probe.0, [hex(1), hex(2)]);
}

/// A `MemFs` whose `stat` drops NULs from the path, as no file system of
/// the crate does: what `held_elsewhere` answers must not rest on `stat`
/// refusing a NUL.
struct Lenient(MemFs);

impl Fs for Lenient {
    type File = <MemFs as Fs>::File;
    fn open(&self, path: &[u8]) -> Result<Self::File, PyErr> {
        self.0.open(path)
    }
    fn fstat(&self, file: &mut Self::File) -> Result<Stat, PyErr> {
        self.0.fstat(file)
    }
    fn read(&self, file: &mut Self::File, max: usize) -> Result<Vec<u8>, PyErr> {
        self.0.read(file, max)
    }
    fn access(&self, path: &[u8], mode: Access) -> Result<bool, PyErr> {
        self.0.access(path, mode)
    }
    fn open_no_follow(&self, path: &[u8]) -> Result<Self::File, OsError> {
        self.0.open_no_follow(path)
    }
    fn lstat(&self, path: &[u8]) -> Result<Kind, PyErr> {
        self.0.lstat(path)
    }
    fn readlink(&self, path: &[u8]) -> Result<Vec<u8>, PyErr> {
        self.0.readlink(path)
    }
    fn stat(&self, path: &[u8]) -> Result<StatResult, OsError> {
        let kept: Vec<u8> = path.iter().copied().filter(|&b| b != 0).collect();
        self.0.stat(&kept)
    }
    fn lstat_result(&self, path: &[u8]) -> Result<StatResult, OsError> {
        self.0.lstat_result(path)
    }
    fn listdir(&self, path: &[u8]) -> Result<Vec<Vec<u8>>, OsError> {
        self.0.listdir(path)
    }
}

#[test]
fn a_lock_path_holding_a_nul_is_absent_whatever_stat_would_find() {
    // `os.path.exists` catches the ValueError of a NUL: the lock is free
    // and never opened.
    let mut mem = MemFs::new(Flavour::Posix);
    mem.insert(b"/x.lock", Node::File(Vec::new()));
    let fs = Lenient(mem);
    assert!(fs.stat(b"/x\0.lock").is_ok(), "the lenient stat finds it");
    let mut lfs = Counted::default();
    assert_eq!(held_elsewhere(&fs, &mut lfs, &cps("/x\0.lock")), Ok(false));
    assert!(lfs.0.is_empty(), "{:?}", lfs.0);
}

/// Starts `script` under `/bin/sh` through `StdLaunch`, as `_spawn`
/// would; its pid.
#[cfg(unix)]
fn shell_child(launch: &mut StdLaunch, script: &str) -> u32 {
    use bettermemory_core::daemon_spawn::{ChildOptions, Launch, Stream};
    let log = std::fs::File::open("/dev/null").expect("open");
    let options = ChildOptions {
        stdin: Stream::Null,
        stdout: Stream::Null,
        stderr: Stream::Null,
        close_fds: true,
        new_session: true,
        windows_flags: 0,
    };
    launch
        .spawn(
            &[cps("/bin/sh"), cps("-c"), cps(script)],
            &[],
            &cps("/"),
            &log,
            &options,
        )
        .expect("the spawn")
}

/// Polls until the child has exited, at most a minute.
#[cfg(unix)]
fn polled(launch: &mut StdLaunch, pid: u32) -> i64 {
    for _ in 0..6000 {
        if let Some(status) = launch.poll(pid) {
            return status;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the child did not exit");
}

#[cfg(unix)]
#[test]
fn a_child_a_signal_ended_polls_as_the_negative_signal() {
    let mut launch = StdLaunch::default();
    let pid = shell_child(&mut launch, "kill -TERM $$");
    assert_eq!(polled(&mut launch, pid), -15);
    let pid = shell_child(&mut launch, "exit 3");
    assert_eq!(polled(&mut launch, pid), 3);
}

#[cfg(unix)]
#[test]
fn a_child_reaped_elsewhere_polls_as_zero() {
    // `_internal_poll` sets 0 where `waitpid` answers ECHILD.
    let mut launch = StdLaunch::default();
    let pid = shell_child(&mut launch, "exit 3");
    bettermemory_sys::waitpid(pid).expect("reaped here");
    assert_eq!(launch.poll(pid), Some(0));
}
