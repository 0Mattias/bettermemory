//! Cases a plausible wrong `daemon_lock` fails: a lock step error read as
//! held or raised, a lock file made 0600, a repeated lock path taken
//! twice, the locks given back in the wrong order or the daemon lock
//! taken before the spawn lock, ESRCH and EPERM swapped, a pid of 0
//! reaching `kill`, the poll's deadline off by one step, and the Windows
//! bound at 2**31. The file system, clock and processes are scripted (`MemFs` for
//! the store paths), so these run on every platform, but for the six that
//! state POSIX spellings of the state folder and the stores, which
//! `daemon_locks` spells under the host's flavour: those run on POSIX.

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::daemon_lock::{
    acquire_lock, daemon_locks, encode_path, pid_alive, try_lock, Clock, LockFs, PidError,
    Processes, WIDE_PATHS,
};
use bettermemory_core::daemon_state::{Host, StateError, StateFs};
use bettermemory_core::fsdata::{Flavour, MemFs, Numbered, OsError, PyErr};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};

type Log = Rc<RefCell<Vec<String>>>;

/// A scripted lock file system: each open is a numbered file; `refuse`
/// names the path suffixes whose lock is held elsewhere, `fail_open` the
/// one whose open raises `open_error`, `lock_error` the error of every
/// refused lock; `dirs` the folders made.
struct Script {
    log: Log,
    opened: usize,
    refuse: Vec<&'static str>,
    fail_open: Option<&'static str>,
    open_error: Numbered,
    lock_error: OsError,
    dirs: Vec<Vec<u8>>,
}

impl Script {
    fn new(log: &Log) -> Script {
        Script {
            log: Rc::clone(log),
            opened: 0,
            refuse: Vec::new(),
            fail_open: None,
            open_error: OsError::new(PyErr::Permission, "EACCES").into(),
            lock_error: OsError::new(PyErr::BlockingIO, "EAGAIN"),
            dirs: Vec::new(),
        }
    }
}

fn tail(path: &[u8]) -> String {
    let text = String::from_utf8_lossy(path);
    // `try_lock` spells the path as the host's `Path`: backslashes on
    // Windows.
    let name = text.rsplit(['/', '\\']).next().unwrap_or_default();
    // The digest is not what these cases read.
    name.split_once('.')
        .map_or(name.to_owned(), |(_, ext)| ext.to_owned())
}

impl LockFs for Script {
    type File = (usize, String);
    fn make_dirs(&mut self, dir: &[u8]) -> Result<(), Numbered> {
        self.dirs.push(dir.to_vec());
        Ok(())
    }
    fn open_append(&mut self, path: &[u8]) -> Result<(usize, String), Numbered> {
        let name = tail(path);
        if self.fail_open.is_some_and(|f| name == f) {
            return Err(self.open_error);
        }
        self.opened += 1;
        self.log
            .borrow_mut()
            .push(format!("open {} {name}", self.opened));
        Ok((self.opened, name))
    }
    fn lock(&mut self, file: &(usize, String)) -> Result<(), OsError> {
        if self.refuse.contains(&file.1.as_str()) {
            return Err(self.lock_error);
        }
        Ok(())
    }
    fn unlock(&mut self, file: &(usize, String)) -> Result<(), OsError> {
        self.log.borrow_mut().push(format!("unlock {}", file.0));
        Err(OsError::new(PyErr::Os, "EBADF"))
    }
    fn close(&mut self, file: (usize, String)) {
        self.log.borrow_mut().push(format!("close {}", file.0));
    }
}

/// A state file system whose owner-only folder answers the first field;
/// the second, where set, the folder its error names.
struct Folder(Result<(), OsError>, Option<&'static [u8]>);

impl StateFs for Folder {
    type File = ();
    fn owner_only_dir(&mut self, _path: &[u8]) -> Result<(), OsError> {
        self.0
    }
    fn owner_only_dir_at(&mut self, path: &[u8]) -> Result<(), (Numbered, Vec<u8>)> {
        self.0
            .map_err(|e| (Numbered::from(e), self.1.unwrap_or(path).to_vec()))
    }
    fn open_new(&mut self, _path: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn write_synced(&mut self, _file: (), _data: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn unlink(&mut self, _path: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn replace(&mut self, _src: &[u8], _dst: &[u8]) -> Result<(), OsError> {
        unreachable!()
    }
    fn read(&mut self, _path: &[u8]) -> Result<Vec<u8>, OsError> {
        unreachable!()
    }
    fn win32(&self) -> bool {
        false
    }
    fn sleep(&mut self, _seconds: f64) {}
}

const STATE: &str = "/nonexistent-bm-fixture/state";

/// A POSIX-spelled path as `try_lock` spells it, `str(Path(path))` on
/// this host: `WindowsPath` turns each slash into a backslash.
fn host_spelled(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\")
    } else {
        path.to_owned()
    }
}

/// The bytes of [`host_spelled`].
fn host_bytes(path: &str) -> Vec<u8> {
    host_spelled(path).into_bytes()
}

fn stores(names: &[&str]) -> Vec<PyStr> {
    names
        .iter()
        .map(|n| cps(&format!("/nonexistent-bm-fixture/{n}")))
        .collect()
}

fn host(fs: &MemFs) -> Host<'_, MemFs> {
    Host {
        fs,
        flavour: Flavour::Posix,
        cwd: b"/",
        cached: false,
    }
}

#[test]
fn a_lock_step_error_is_none_and_closes_the_file() {
    let log = Log::default();
    let mut lfs = Script::new(&log);
    lfs.refuse = vec!["lock"];
    lfs.lock_error = OsError::new(PyErr::Os, "EBADF");
    let got = try_lock(&mut lfs, &cps("/s/daemon-x.lock")).expect("no raise");
    assert!(got.is_none());
    assert_eq!(*log.borrow(), ["open 1 lock", "close 1"]);
}

#[test]
fn an_open_error_raises() {
    let log = Log::default();
    let mut lfs = Script::new(&log);
    lfs.fail_open = Some("lock");
    let got = try_lock(&mut lfs, &cps("/s/daemon-x.lock"));
    assert!(matches!(got, Err(StateError::Os(e)) if e.class == PyErr::Permission));
}

#[test]
fn the_spawn_lock_is_taken_first_and_given_back_last_in_reverse() {
    let log = Log::default();
    let fs = MemFs::new(Flavour::Posix);
    let mut lfs = Script::new(&log);
    let block = daemon_locks(
        &host(&fs),
        &mut Folder(Ok(()), None),
        &mut lfs,
        &cps(STATE),
        &stores(&["a.sqlite", "b.sqlite"]),
        "key rotate",
    )
    .expect("no raise");
    assert_eq!(block.reason, None);
    assert_eq!(block.held(), 4);
    drop(block);
    assert_eq!(
        *log.borrow(),
        [
            "open 1 spawn.lock",
            "open 2 lock",
            "open 3 spawn.lock",
            "open 4 lock",
            "unlock 4",
            "close 4",
            "unlock 3",
            "close 3",
            "unlock 2",
            "close 2",
            "unlock 1",
            "close 1",
        ]
    );
}

// POSIX spellings over a POSIX `MemFs`: `daemon_locks` spells under the
// host's flavour, so on Windows these paths are spelled another way.
#[cfg(unix)]
#[test]
fn a_lock_path_already_taken_is_skipped() {
    let log = Log::default();
    let fs = MemFs::new(Flavour::Posix);
    let mut lfs = Script::new(&log);
    let block = daemon_locks(
        &host(&fs),
        &mut Folder(Ok(()), None),
        &mut lfs,
        &cps(STATE),
        &stores(&[
            "a.sqlite",
            "a.sqlite",
            "x/../a.sqlite",
            "b.sqlite",
            "a.sqlite",
        ]),
        "key rotate",
    )
    .expect("no raise");
    assert_eq!(block.held(), 4);
}

// POSIX spellings over a POSIX `MemFs`: `daemon_locks` spells under the
// host's flavour, so on Windows these paths are spelled another way.
#[cfg(unix)]
#[test]
fn a_held_daemon_lock_names_the_store_and_gives_back_the_spawn_lock() {
    let log = Log::default();
    let fs = MemFs::new(Flavour::Posix);
    let mut lfs = Script::new(&log);
    lfs.refuse = vec!["lock"];
    let block = daemon_locks(
        &host(&fs),
        &mut Folder(Ok(()), None),
        &mut lfs,
        &cps(STATE),
        &stores(&["a.sqlite", "b.sqlite"]),
        "backup restore",
    )
    .expect("no raise");
    let reason = block.reason.clone().expect("a reason");
    assert_eq!(reason.error, None);
    let text = to_string(&reason.text).expect("text");
    assert!(
        text.starts_with("a bettermemory daemon serves /nonexistent-bm-fixture/a.sqlite (it holds /nonexistent-bm-fixture/state/daemon-"),
        "{text}"
    );
    assert!(text.ends_with(
        ".lock); close every session using bettermemory (Claude Code, Codex, ...), run `bettermemory down`, then run `bettermemory backup restore` again"
    ));
    assert_eq!(block.held(), 1);
    drop(block);
    assert_eq!(
        *log.borrow(),
        [
            "open 1 spawn.lock",
            "open 2 lock",
            "close 2",
            "unlock 1",
            "close 1"
        ]
    );
}

// POSIX spellings over a POSIX `MemFs`: `daemon_locks` spells under the
// host's flavour, so on Windows these paths are spelled another way.
#[cfg(unix)]
#[test]
fn an_os_error_of_the_folder_or_an_open_is_the_os_reason() {
    let fs = MemFs::new(Flavour::Posix);
    let log = Log::default();
    let mut lfs = Script::new(&log);
    let refused = OsError::new(PyErr::FileExists, "EEXIST");
    let block = daemon_locks(
        &host(&fs),
        &mut Folder(Err(refused), None),
        &mut lfs,
        &cps("/x//state/"),
        &stores(&["a.sqlite"]),
        "key rotate",
    )
    .expect("no raise");
    let reason = block.reason.clone().expect("a reason");
    assert_eq!(reason.error, Some(refused.into()));
    let text = to_string(&reason.text).expect("text");
    let words = if cfg!(unix) {
        "[Errno 17] File exists"
    } else {
        "FileExistsError"
    };
    assert_eq!(
        text,
        format!("the daemon locks under /x/state cannot be taken: {words}: '/x/state'")
    );
    drop(block);
    assert!(log.borrow().is_empty());

    let log = Log::default();
    let mut lfs = Script::new(&log);
    lfs.fail_open = Some("lock");
    let block = daemon_locks(
        &host(&fs),
        &mut Folder(Ok(()), None),
        &mut lfs,
        &cps(STATE),
        &stores(&["a.sqlite"]),
        "key rotate",
    )
    .expect("no raise");
    let reason = block.reason.clone().expect("a reason");
    assert_eq!(reason.error.map(|e| e.error.class), Some(PyErr::Permission));
    // The error names the lock file whose open failed, not the folder.
    let text = to_string(&reason.text).expect("text");
    let words = if cfg!(unix) {
        "[Errno 13] Permission denied"
    } else {
        "PermissionError"
    };
    // `str(exc)` names the lock file as `try_lock` spelled it, in its
    // `repr`: on Windows each backslash shows doubled.
    let file = host_spelled(&format!("{STATE}/daemon-")).replace('\\', "\\\\");
    let head = format!("the daemon locks under {STATE} cannot be taken: {words}: '{file}");
    assert!(text.starts_with(&head), "{text}");
    assert!(
        text.ends_with(".lock'") && !text.ends_with(".spawn.lock'"),
        "{text}"
    );
    drop(block);
    assert_eq!(*log.borrow(), ["open 1 spawn.lock", "unlock 1", "close 1"]);
}

#[test]
fn another_error_passes_out_and_gives_back_what_was_taken() {
    let fs = MemFs::new(Flavour::Posix);
    let log = Log::default();
    let mut lfs = Script::new(&log);
    let mut list = stores(&["a.sqlite"]);
    list.push(vec![u32::from(b'/'), 0xD800]);
    let got = daemon_locks(
        &host(&fs),
        &mut Folder(Ok(()), None),
        &mut lfs,
        &cps(STATE),
        &list,
        "key rotate",
    );
    assert!(matches!(got, Err(StateError::Encode)));
    assert_eq!(
        *log.borrow(),
        [
            "open 1 spawn.lock",
            "open 2 lock",
            "unlock 2",
            "close 2",
            "unlock 1",
            "close 1"
        ]
    );
}

/// A clock that reads `readings` in turn.
struct Readings(Vec<f64>, usize);

impl Clock for Readings {
    fn monotonic(&mut self) -> f64 {
        self.1 += 1;
        self.0[self.1 - 1]
    }
    fn sleep(&mut self, _seconds: f64) {}
}

#[test]
fn the_wait_ends_at_the_deadline_not_a_step_after() {
    let log = Log::default();
    let mut lfs = Script::new(&log);
    lfs.refuse = vec!["lock"];
    let mut clock = Readings(vec![1.0, 1.5], 0);
    let got = acquire_lock(&mut lfs, &mut clock, &cps("/s/x.lock"), 0.5).expect("no raise");
    assert!(got.is_none());
    assert_eq!(clock.1, 2);
    assert_eq!(log.borrow().len(), 2, "one attempt");

    let log = Log::default();
    let mut lfs = Script::new(&log);
    lfs.refuse = vec!["lock"];
    let mut clock = Readings(vec![1.0, 1.25, 1.5], 0);
    let got = acquire_lock(&mut lfs, &mut clock, &cps("/s/x.lock"), 0.5).expect("no raise");
    assert!(got.is_none());
    assert_eq!(log.borrow().len(), 4, "two attempts");
}

/// Scripted processes: `kill` answers `answer` and is counted.
struct Procs {
    win32: bool,
    answer: Result<(), Numbered>,
    kills: Vec<i32>,
    queried: Vec<u32>,
}

impl Procs {
    fn posix(answer: Result<(), Numbered>) -> Procs {
        Procs {
            win32: false,
            answer,
            kills: Vec::new(),
            queried: Vec::new(),
        }
    }
}

impl Processes for Procs {
    fn kill_zero(&mut self, pid: i32) -> Result<(), Numbered> {
        self.kills.push(pid);
        self.answer
    }
    fn still_active(&mut self, pid: u32) -> bool {
        self.queried.push(pid);
        true
    }
    fn win32(&self) -> bool {
        self.win32
    }
}

fn int(text: &str) -> PyValue {
    PyValue::Int(text.to_owned())
}

fn failed(errno: &'static str, code: i32) -> Result<(), Numbered> {
    Err(Numbered {
        error: OsError::new(PyErr::of_errno(errno), errno),
        code: Some(code),
    })
}

#[test]
fn esrch_is_gone_and_eperm_is_alive() {
    let mut p = Procs::posix(failed("ESRCH", 3));
    assert_eq!(pid_alive(&mut p, &int("42")), Ok(false));
    let mut p = Procs::posix(failed("EPERM", 1));
    assert_eq!(pid_alive(&mut p, &int("42")), Ok(true));
    // `except PermissionError` holds EACCES as well.
    let mut p = Procs::posix(failed("EACCES", 13));
    assert_eq!(pid_alive(&mut p, &int("42")), Ok(true));
    let mut p = Procs::posix(Ok(()));
    assert_eq!(pid_alive(&mut p, &int("42")), Ok(true));
    let mut p = Procs::posix(failed("EINVAL", 22));
    assert!(
        matches!(pid_alive(&mut p, &int("42")), Err(PidError::Os(e)) if e.errno == Some("EINVAL"))
    );
    assert_eq!(p.kills, [42]);
}

#[test]
fn no_pid_of_zero_or_less_reaches_kill() {
    let mut p = Procs::posix(Ok(()));
    for pid in [
        int("0"),
        int("-1"),
        int("-2147483649"),
        PyValue::Bool(false),
    ] {
        assert_eq!(pid_alive(&mut p, &pid), Ok(false));
    }
    assert!(p.kills.is_empty());
    assert_eq!(pid_alive(&mut p, &PyValue::Bool(true)), Ok(true));
    assert_eq!(p.kills, [1]);
}

#[test]
fn the_posix_bound_is_the_c_int() {
    let mut p = Procs::posix(Ok(()));
    assert_eq!(pid_alive(&mut p, &int("2147483647")), Ok(true));
    assert_eq!(
        pid_alive(&mut p, &int("2147483648")),
        Err(PidError::Overflow)
    );
    assert_eq!(p.kills, [2147483647]);
}

#[test]
fn the_windows_bound_is_the_dword() {
    let mut p = Procs::posix(Ok(()));
    p.win32 = true;
    assert_eq!(pid_alive(&mut p, &int("2147483648")), Ok(true));
    assert_eq!(pid_alive(&mut p, &int("4294967295")), Ok(true));
    assert_eq!(
        pid_alive(&mut p, &int("4294967296")),
        Err(PidError::Argument)
    );
    assert_eq!(pid_alive(&mut p, &int("-5")), Ok(false));
    assert_eq!(p.queried, [2147483648, 4294967295]);
    assert!(p.kills.is_empty());
}

/// The lock file is made as `open(path, "a+b")` makes it: the mode of a
/// file `File::create` makes (0o666 under this process's umask), and its
/// bytes kept.
#[cfg(unix)]
#[test]
fn the_lock_file_is_made_as_open_a_plus_b_makes_it() {
    use bettermemory_core::daemon_lock::StdLockFs;
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("bm-daemon-lock-kills-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let plain = dir.join("plain");
    std::fs::File::create(&plain).expect("create");
    let lock = dir.join("daemon-x.lock");
    std::fs::write(&lock, b"").expect("seed");
    std::fs::remove_file(&lock).expect("unseed");
    let mut lfs = StdLockFs;
    let held = try_lock(&mut lfs, &cps(lock.to_str().expect("text")))
        .expect("no raise")
        .expect("held");
    let mode =
        |p: &std::path::Path| std::fs::metadata(p).expect("stat").permissions().mode() & 0o777;
    assert_eq!(mode(&lock), mode(&plain));
    drop(held);
    std::fs::write(&lock, b"abc").expect("write");
    let again = try_lock(&mut lfs, &cps(lock.to_str().expect("text")))
        .expect("no raise")
        .expect("held");
    assert_eq!(std::fs::read(&lock).expect("read"), b"abc");
    drop(again);
    std::fs::remove_dir_all(&dir).expect("remove");
}

/// The folder `mkdir` refused is the one the reason names: an ancestor
/// of the state folder where that is what failed.
// POSIX spellings over a POSIX `MemFs`: `daemon_locks` spells under the
// host's flavour, so on Windows these paths are spelled another way.
#[cfg(unix)]
#[test]
fn the_reason_names_the_folder_mkdir_refused() {
    let fs = MemFs::new(Flavour::Posix);
    let log = Log::default();
    let mut lfs = Script::new(&log);
    let refused = OsError::new(PyErr::FileExists, "EEXIST");
    let block = daemon_locks(
        &host(&fs),
        &mut Folder(Err(refused), Some(b"/x/a")),
        &mut lfs,
        &cps("/x/a/s"),
        &stores(&["a.sqlite"]),
        "key rotate",
    )
    .expect("no raise");
    let text = to_string(&block.reason.clone().expect("a reason").text).expect("text");
    assert!(text.starts_with("the daemon locks under /x/a/s cannot be taken: "));
    assert!(text.ends_with(": '/x/a'"), "{text}");
}

/// An errno the name table does not hold (EROFS, 30 on Linux and macOS)
/// keeps its number from the OS through the reason and the refusal.
#[test]
fn an_errno_without_a_name_keeps_its_number() {
    let fs = MemFs::new(Flavour::Posix);
    let log = Log::default();
    let mut lfs = Script::new(&log);
    lfs.fail_open = Some("spawn.lock");
    lfs.open_error = Numbered {
        error: OsError::of_class(PyErr::Os),
        code: Some(30),
    };
    let block = daemon_locks(
        &host(&fs),
        &mut Folder(Ok(()), None),
        &mut lfs,
        &cps(STATE),
        &stores(&["a.sqlite"]),
        "backup restore",
    )
    .expect("no raise");
    let reason = block.reason.clone().expect("a reason");
    assert_eq!(reason.error.and_then(|e| e.code), Some(30));
    let text = to_string(&reason.text).expect("text");
    if cfg!(unix) {
        let head = format!(
            "the daemon locks under {STATE} cannot be taken: [Errno 30] Read-only file system: '{STATE}/daemon-"
        );
        assert!(text.starts_with(&head), "{text}");
        assert!(text.ends_with(".spawn.lock'"), "{text}");
    }
}

/// A lock file that cannot seek (a FIFO): the open raises
/// UnsupportedOperation, which `daemon_locks` reports in its own words,
/// not as a lock held elsewhere.
// POSIX spellings over a POSIX `MemFs`: `daemon_locks` spells under the
// host's flavour, so on Windows these paths are spelled another way.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_seek_raises_and_is_no_holder() {
    let unseekable = || -> Numbered { OsError::of_class(PyErr::UnsupportedOperation).into() };
    let log = Log::default();
    let mut lfs = Script::new(&log);
    lfs.fail_open = Some("lock");
    lfs.open_error = unseekable();
    let got = try_lock(&mut lfs, &cps("/s/daemon-x.lock"));
    assert!(
        matches!(got, Err(StateError::Os(e)) if e.class == PyErr::UnsupportedOperation && e.errno.is_none())
    );

    let fs = MemFs::new(Flavour::Posix);
    let log = Log::default();
    let mut lfs = Script::new(&log);
    lfs.fail_open = Some("lock");
    lfs.open_error = unseekable();
    let block = daemon_locks(
        &host(&fs),
        &mut Folder(Ok(()), None),
        &mut lfs,
        &cps(STATE),
        &stores(&["a.sqlite"]),
        "backup restore",
    )
    .expect("no raise");
    let reason = block.reason.clone().expect("a reason");
    assert_eq!(reason.error, Some(unseekable()));
    assert_eq!(
        to_string(&reason.text).expect("text"),
        format!("the daemon locks under {STATE} cannot be taken: File or stream is not seekable.")
    );
}

/// The held reason spells a respelled store as `str(Path)` does.
// POSIX spellings over a POSIX `MemFs`: `daemon_locks` spells under the
// host's flavour, so on Windows these paths are spelled another way.
#[cfg(unix)]
#[test]
fn the_held_reason_spells_the_store_as_a_path() {
    let fs = MemFs::new(Flavour::Posix);
    let log = Log::default();
    let mut lfs = Script::new(&log);
    lfs.refuse = vec!["lock"];
    let block = daemon_locks(
        &host(&fs),
        &mut Folder(Ok(()), None),
        &mut lfs,
        &cps(STATE),
        &stores(&["/a.sqlite"]),
        "backup restore",
    )
    .expect("no raise");
    let text = to_string(&block.reason.clone().expect("a reason").text).expect("text");
    assert!(
        text.starts_with(
            "a bettermemory daemon serves /nonexistent-bm-fixture/a.sqlite (it holds "
        ),
        "{text}"
    );
}

/// A NUL raises ValueError, from `try_lock` with nothing opened and from
/// `daemon_locks` for a state folder holding one.
#[test]
fn a_nul_in_a_path_is_a_value_error() {
    let log = Log::default();
    let mut lfs = Script::new(&log);
    let got = try_lock(&mut lfs, &cps("/s/x\u{0}y.lock"));
    assert!(matches!(got, Err(StateError::Value)));
    assert!(log.borrow().is_empty(), "nothing opened");

    let fs = MemFs::new(Flavour::Posix);
    let log = Log::default();
    let mut lfs = Script::new(&log);
    let got = daemon_locks(
        &host(&fs),
        &mut Folder(Ok(()), None),
        &mut lfs,
        &cps("/s\u{0}t"),
        &stores(&["a.sqlite"]),
        "key rotate",
    );
    assert!(matches!(got, Err(StateError::Value)));
    assert!(log.borrow().is_empty());
}

/// As `path.parent.mkdir(...)` runs before `open(path, "a+b")`, a NUL or
/// a lone surrogate in the last part raises after the parent folder is
/// made. Where paths are wide (Windows) a lone surrogate declines first,
/// no folder made.
#[test]
fn the_parent_is_made_before_the_last_part_is_encoded() {
    let log = Log::default();
    let mut lfs = Script::new(&log);
    let got = try_lock(&mut lfs, &cps("/s/a/x\u{0}y"));
    assert!(matches!(got, Err(StateError::Value)));
    assert_eq!(lfs.dirs, [host_bytes("/s/a")]);
    assert!(log.borrow().is_empty());

    let log = Log::default();
    let mut lfs = Script::new(&log);
    let mut path = cps("/s/a/q");
    path.push(0xD800);
    let got = try_lock(&mut lfs, &path);
    if WIDE_PATHS {
        assert!(matches!(got, Err(StateError::NotPorted)));
        assert!(lfs.dirs.is_empty());
    } else {
        assert!(matches!(got, Err(StateError::Encode)));
        assert_eq!(lfs.dirs, [host_bytes("/s/a")]);
    }
    assert!(log.borrow().is_empty());

    // The parent of a name under the root, and of a bare name. On Windows
    // `//x.lock` is a UNC drive with no share, its own parent (3.12 on).
    let log = Log::default();
    let mut lfs = Script::new(&log);
    try_lock(&mut lfs, &cps("/x.lock")).expect("no raise");
    try_lock(&mut lfs, &cps("//x.lock")).expect("no raise");
    try_lock(&mut lfs, &cps("x.lock")).expect("no raise");
    let unc = if cfg!(windows) { "//x.lock" } else { "//" };
    assert_eq!(lfs.dirs, [host_bytes("/"), host_bytes(unc), b".".to_vec()]);
}

/// Both branches of the path rule: bytes paths carry an escaped byte and
/// refuse another lone surrogate; wide paths decline every lone surrogate.
#[test]
fn a_path_is_encoded_for_the_host_s_calls() {
    let with = |c: u32| {
        let mut p = cps("/s/");
        p.push(c);
        p
    };
    assert_eq!(
        encode_path(&cps("/s/é"), false),
        Ok("/s/é".as_bytes().to_vec())
    );
    assert_eq!(
        encode_path(&cps("/s/é"), true),
        Ok("/s/é".as_bytes().to_vec())
    );
    assert_eq!(encode_path(&with(0xDC80), false), Ok(b"/s/\x80".to_vec()));
    assert_eq!(encode_path(&with(0xDC80), true), Err(StateError::NotPorted));
    assert_eq!(encode_path(&with(0xD800), false), Err(StateError::Encode));
    assert_eq!(encode_path(&with(0xD800), true), Err(StateError::NotPorted));
    for wide in [false, true] {
        assert_eq!(encode_path(&with(0), wide), Err(StateError::Value));
    }
}
