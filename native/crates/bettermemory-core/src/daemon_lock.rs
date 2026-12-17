//! The store's advisory locks and the process probe (`_daemon_client.py`
//! 375-476 and 484-510): `try_lock`, `acquire_lock`, `release_lock`,
//! `daemon_locks` and `pid_alive`.
//!
//! The lock and spawn-lock files are the protocol a Python daemon and a
//! native client share, so they are made as the reference makes them:
//! `open(path, "a+b")` (read and append, created with mode 0o666 before
//! the umask, never truncated), then on POSIX `flock(LOCK_EX | LOCK_NB)`
//! on the whole file and on Windows `msvcrt.locking` of byte 0. The file
//! system is an argument ([`LockFs`]; [`StdLockFs`] is the machine's), as
//! are the clock and the pause of [`acquire_lock`] ([`Clock`]) and the
//! process calls of [`pid_alive`] ([`Processes`]).

use std::collections::HashSet;

use crate::daemon_state::{file_for, Host, StateError, StateFile, StateFs, POLL_SECONDS};
use crate::fsdata::{Flavour, Fs, Numbered, OsError, PyErr};
use crate::gitfile_rule::follow::fsencode;
use crate::pyvalue::{repr_str, PyStr, PyValue};
use crate::unicode::cps;
use crate::verify_anchoring::attest::pure_text;

/// What the locks ask of the machine. An OSError keeps the number the OS
/// gave, which `str(exc)` prints.
pub trait LockFs {
    type File;
    /// `Path(dir).mkdir(parents=True, exist_ok=True)`, default mode: the
    /// lock file's parent folder.
    fn make_dirs(&mut self, dir: &[u8]) -> Result<(), Numbered>;
    /// `open(path, "a+b")`: read and append, created 0o666 before the
    /// umask. A file that cannot seek (a FIFO) is refused with
    /// UnsupportedOperation, as the buffered file's check refuses it, the
    /// file closed.
    fn open_append(&mut self, path: &[u8]) -> Result<Self::File, Numbered>;
    /// `flock(fd, LOCK_EX | LOCK_NB)` on POSIX; `seek(0)` then
    /// `msvcrt.locking(fd, LK_NBLCK, 1)` on Windows.
    fn lock(&mut self, file: &Self::File) -> Result<(), OsError>;
    /// `msvcrt.locking(fd, LK_UNLCK, 1)` at byte 0 on Windows; nothing on
    /// POSIX, where the close gives the lock back.
    fn unlock(&mut self, file: &Self::File) -> Result<(), OsError>;
    /// `handle.close()`.
    fn close(&mut self, file: Self::File) {
        drop(file);
    }
}

/// A lock [`try_lock`] took: the open file that holds it.
#[derive(Debug)]
pub struct Lock<F>(pub F);

/// Whether this host's `open` and `mkdir` take a path as UTF-16
/// (Windows' wide calls, to which CPython passes a lone surrogate) rather
/// than as bytes.
pub const WIDE_PATHS: bool = cfg!(not(unix));

fn surrogate(c: u32) -> bool {
    (0xD800..=0xDFFF).contains(&c)
}

/// A path's bytes as `open` and `mkdir` are given them. Where paths are
/// bytes (`wide` false): UnicodeEncodeError for a lone surrogate no
/// `surrogateescape` carries, ValueError for a NUL. Where paths are wide
/// (`wide` true) a path holding a lone surrogate, which the reference
/// opens there, declines (NotPorted): this build passes paths as UTF-8.
pub fn encode_path(path: &[u32], wide: bool) -> Result<Vec<u8>, StateError> {
    if wide && path.iter().any(|&c| surrogate(c)) {
        return Err(StateError::NotPorted);
    }
    let bytes = fsencode(path).ok_or(StateError::Encode)?;
    if bytes.contains(&0) {
        return Err(StateError::Value);
    }
    Ok(bytes)
}

fn bytes_of(path: &[u32]) -> Result<Vec<u8>, StateError> {
    encode_path(path, WIDE_PATHS)
}

/// `PurePosixPath(path).parent` of a path [`pure_text`] spelled: `.` for
/// a bare name, the root for a name under it.
fn parent_of(path: &[u32]) -> PyStr {
    const SLASH: u32 = b'/' as u32;
    match path.iter().rposition(|&c| c == SLASH) {
        None => vec![u32::from(b'.')],
        Some(i) if path[..i].iter().all(|&c| c == SLASH) => path[..=i].to_vec(),
        Some(i) => path[..i].to_vec(),
    }
}

/// The flavour of the reference's `Path` on this host: `WindowsPath` on
/// Windows, whose `parent` splits at either slash and keeps the drive.
const HOST_FLAVOUR: Flavour = if cfg!(windows) {
    Flavour::Windows
} else {
    Flavour::Posix
};

/// `Path(path).parent` of a path [`pure_text`] spelled under `flavour`.
/// Under the Windows flavour the spelling holds no trailing or doubled
/// separator, so `ntpath.dirname` is the parent, `.` where it is empty.
fn parent_under(flavour: Flavour, path: &[u32]) -> PyStr {
    match flavour {
        Flavour::Posix => parent_of(path),
        Flavour::Windows => {
            let dir = crate::gitfile_rule::hostpath::text::dirname(Flavour::Windows, path);
            if dir.is_empty() {
                vec![u32::from(b'.')]
            } else {
                dir
            }
        }
    }
}

/// `str(Path(path))` under `flavour`: how [`daemon_locks`] spells the
/// state folder and each store file in its refusal, as [`try_lock`]
/// spells its lock path. A path the flavour cannot spell declines.
fn spelled(flavour: Flavour, path: &[u32]) -> Result<PyStr, StateError> {
    pure_text(flavour, path).map_err(|_| StateError::NotPorted)
}

/// What taking a lock raised: an OSError, with the path `str(exc)` names
/// (none for UnsupportedOperation), or another error.
enum Fault {
    Os(Numbered, Option<PyStr>),
    Other(StateError),
}

impl From<StateError> for Fault {
    fn from(error: StateError) -> Fault {
        Fault::Other(error)
    }
}

/// [`try_lock`], its OSError kept with its number and path.
fn take_lock<L: LockFs>(lfs: &mut L, path: &[u32]) -> Result<Option<Lock<L::File>>, Fault> {
    // A path the host's open is not given declines before a folder is made.
    if WIDE_PATHS && path.iter().any(|&c| surrogate(c)) {
        return Err(StateError::NotPorted.into());
    }
    let path = pure_text(HOST_FLAVOUR, path).map_err(|_| StateError::NotPorted)?;
    // The parent is made before the file's own name is encoded, so a NUL
    // or a lone surrogate in the last part raises after the folders exist.
    let dir = parent_under(HOST_FLAVOUR, &path);
    lfs.make_dirs(&bytes_of(&dir)?)
        .map_err(|e| Fault::Os(e, Some(dir)))?;
    let file = lfs
        .open_append(&bytes_of(&path)?)
        .map_err(|e| Fault::Os(e, Some(path.clone())))?;
    if lfs.lock(&file).is_err() {
        lfs.close(file);
        return Ok(None);
    }
    Ok(Some(Lock(file)))
}

/// `try_lock(path)`: the parent folder made, the file opened for append
/// (their OSError raised), then the lock: the open file that holds it, or
/// None where the lock step fails for any reason (another holder, in this
/// process or another, or any other error), the file closed.
pub fn try_lock<L: LockFs>(lfs: &mut L, path: &[u32]) -> Result<Option<Lock<L::File>>, StateError> {
    take_lock(lfs, path).map_err(|fault| match fault {
        Fault::Os(error, _) => StateError::Os(error.error),
        Fault::Other(error) => error,
    })
}

/// `time.monotonic()` and `time.sleep(seconds)`.
pub trait Clock {
    fn monotonic(&mut self) -> f64;
    fn sleep(&mut self, seconds: f64);
}

/// The machine's clock.
#[derive(Debug)]
pub struct StdClock(std::time::Instant);

impl Default for StdClock {
    fn default() -> StdClock {
        StdClock(std::time::Instant::now())
    }
}

impl Clock for StdClock {
    fn monotonic(&mut self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }

    fn sleep(&mut self, seconds: f64) {
        std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
    }
}

/// `acquire_lock(path, wait=wait)`: [`try_lock`] until it holds or the
/// clock has reached `monotonic() + wait` at an attempt's end, pausing
/// `_POLL_SECONDS` between attempts.
pub fn acquire_lock<L: LockFs, C: Clock>(
    lfs: &mut L,
    clock: &mut C,
    path: &[u32],
    wait: f64,
) -> Result<Option<Lock<L::File>>, StateError> {
    let deadline = clock.monotonic() + wait;
    loop {
        let handle = try_lock(lfs, path)?;
        if handle.is_some() || clock.monotonic() >= deadline {
            return Ok(handle);
        }
        clock.sleep(POLL_SECONDS);
    }
}

/// `release_lock(handle)`: on Windows byte 0 unlocked (its error
/// ignored), then the file closed.
pub fn release_lock<L: LockFs>(lfs: &mut L, lock: Lock<L::File>) {
    let _ = lfs.unlock(&lock.0);
    lfs.close(lock.0);
}

/// Why [`daemon_locks`] could not take the locks: the reference's text,
/// and for the OSError branch the error with the OS's number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub text: PyStr,
    /// None where a lock is held elsewhere.
    pub error: Option<Numbered>,
}

/// The `daemon_locks` block: its reason (None when every lock is held
/// here) and the locks taken, given back in reverse order on drop.
pub struct DaemonLocks<'a, L: LockFs> {
    pub reason: Option<Refusal>,
    lfs: &'a mut L,
    held: Vec<Lock<L::File>>,
}

impl<L: LockFs> DaemonLocks<'_, L> {
    /// How many locks the block holds.
    pub fn held(&self) -> usize {
        self.held.len()
    }
}

impl<L: LockFs> Drop for DaemonLocks<'_, L> {
    fn drop(&mut self) {
        while let Some(lock) = self.held.pop() {
            release_lock(self.lfs, lock);
        }
    }
}

/// ESRCH, 3 in the `errno.h` of Linux, macOS and the BSDs.
const ESRCH: i32 = 3;

/// `str(exc)` of an OSError on `path`: `[Errno n] strerror: 'path'`, the
/// number the OS gave (else the one its errno's name has here); the class
/// and the path where neither is known; UnsupportedOperation's own words.
fn exc_text(error: Numbered, path: Option<&[u32]>) -> PyStr {
    if error.error.class == PyErr::UnsupportedOperation {
        return cps("File or stream is not seekable.");
    }
    let number = error.code.or_else(|| {
        error
            .error
            .errno
            .and_then(|name| (1..256).find(|&n| bettermemory_sys::errno_name(n) == Some(name)))
    });
    let mut text = cps(
        &match number.and_then(|n| Some((n, bettermemory_sys::strerror(n)?))) {
            Some((n, words)) => format!("[Errno {n}] {words}"),
            None => error.error.class.name().to_owned(),
        },
    );
    if let Some(path) = path {
        text.extend(cps(": "));
        text.extend(repr_str(path));
    }
    text
}

/// The leading part of `dir` whose bytes are `at` (a folder `mkdir`
/// refused: `dir` or one of its ancestors); `dir` where none is.
fn ancestor_text(dir: &[u32], at: &[u8]) -> PyStr {
    let mut length = 0;
    for (i, &c) in dir.iter().enumerate() {
        if length == at.len() {
            return dir[..i].to_vec();
        }
        length += fsencode(&[c]).map_or(0, |b| b.len());
    }
    dir.to_vec()
}

/// `daemon_locks(state_dir, store_files, command=command)`: the state
/// folder made or healed owner-only, then for each store file its spawn
/// lock ("is starting") and its daemon lock ("serves"), a lock path
/// already taken skipped; the first held elsewhere gives the reason, word
/// for word, and an OSError anywhere in the taking gives "the daemon
/// locks under ... cannot be taken: " and `str(exc)`, the folder or file
/// it names and the OS's number. Any other error passes out, the locks
/// already taken given back. Paths are spelled as `str(Path)`.
pub fn daemon_locks<'a, F: Fs + ?Sized, S: StateFs, L: LockFs>(
    host: &Host<'_, F>,
    sfs: &mut S,
    lfs: &'a mut L,
    state_dir: &[u32],
    store_files: &[PyStr],
    command: &str,
) -> Result<DaemonLocks<'a, L>, StateError> {
    let dir = spelled(HOST_FLAVOUR, state_dir)?;
    let mut block = DaemonLocks {
        reason: None,
        lfs,
        held: Vec::new(),
    };
    match take(host, sfs, &mut block, &dir, store_files, command) {
        Ok(reason) => block.reason = reason,
        Err(Fault::Os(error, at)) => {
            let mut text = cps("the daemon locks under ");
            text.extend_from_slice(&dir);
            text.extend(cps(" cannot be taken: "));
            text.extend(exc_text(error, at.as_deref()));
            block.reason = Some(Refusal {
                text,
                error: Some(error),
            });
        }
        Err(Fault::Other(other)) => return Err(other),
    }
    Ok(block)
}

/// The taking of [`daemon_locks`].
fn take<F: Fs + ?Sized, S: StateFs, L: LockFs>(
    host: &Host<'_, F>,
    sfs: &mut S,
    block: &mut DaemonLocks<'_, L>,
    dir: &[u32],
    store_files: &[PyStr],
    command: &str,
) -> Result<Option<Refusal>, Fault> {
    sfs.owner_only_dir_at(&bytes_of(dir)?)
        .map_err(|(error, at)| Fault::Os(error, Some(ancestor_text(dir, &at))))?;
    let mut seen: HashSet<PyStr> = HashSet::new();
    for store in store_files {
        let store = spelled(HOST_FLAVOUR, store)?;
        let pair = [
            (
                file_for(host, dir, &store, StateFile::SpawnLock)?,
                "is starting",
            ),
            (file_for(host, dir, &store, StateFile::Lock)?, "serves"),
        ];
        for (lock_path, what) in pair {
            if !seen.insert(lock_path.clone()) {
                continue;
            }
            let Some(lock) = take_lock(block.lfs, &lock_path)? else {
                let mut text = cps(&format!("a bettermemory daemon {what} "));
                text.extend_from_slice(&store);
                text.extend(cps(" (it holds "));
                text.extend_from_slice(&lock_path);
                text.extend(cps(&format!(
                    "); close every session using bettermemory (Claude Code, Codex, ...), \
                     run `bettermemory down`, then run `bettermemory {command}` again"
                )));
                return Ok(Some(Refusal { text, error: None }));
            };
            block.held.push(lock);
        }
    }
    Ok(None)
}

/// What [`pid_alive`] asks of the machine.
pub trait Processes {
    /// `os.kill(pid, 0)`: the error's raw errno where it fails.
    fn kill_zero(&mut self, pid: i32) -> Result<(), Numbered>;
    /// Windows: `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False,
    /// pid)` and `GetExitCodeProcess` answering `STILL_ACTIVE`.
    fn still_active(&mut self, pid: u32) -> bool;
    /// `sys.platform == "win32"`.
    fn win32(&self) -> bool;
}

/// What [`pid_alive`] raises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PidError {
    /// POSIX: OverflowError, a pid past the C int.
    Overflow,
    /// Windows: `ctypes.ArgumentError`, a pid past what ctypes converts.
    Argument,
    /// TypeError: a pid that is no `int`.
    Type,
    /// The OSError of `os.kill` other than ESRCH and a PermissionError.
    Os(OsError),
}

/// `pid_alive(pid)` for an `int` (a `bool` is one): False for a pid of 0
/// or less; POSIX `os.kill(pid, 0)` (ESRCH False, a PermissionError,
/// EPERM or EACCES, True); Windows
/// whether the process is still active, a pid ctypes converts (through
/// `unsigned long`, then `long`) passed as its DWORD.
pub fn pid_alive<P: Processes>(procs: &mut P, pid: &PyValue) -> Result<bool, PidError> {
    let digits = match pid {
        PyValue::Bool(b) => if *b { "1" } else { "0" }.to_owned(),
        PyValue::Int(text) => text.clone(),
        _ => return Err(PidError::Type),
    };
    if digits.starts_with('-') || digits == "0" {
        return Ok(false);
    }
    // Canonical digits: more than ten are past every bound here.
    let value: u64 = if digits.len() > 10 {
        u64::MAX
    } else {
        digits.parse().map_err(|_| PidError::Type)?
    };
    if procs.win32() {
        let dword = u32::try_from(value).map_err(|_| PidError::Argument)?;
        return Ok(procs.still_active(dword));
    }
    let pid = i32::try_from(value).map_err(|_| PidError::Overflow)?;
    match procs.kill_zero(pid) {
        Ok(()) => Ok(true),
        Err(e) if e.code == Some(ESRCH) => Ok(false),
        // `except PermissionError`: EPERM and EACCES alike.
        Err(e) if e.error.class == PyErr::Permission => Ok(true),
        Err(e) => Err(PidError::Os(e.error)),
    }
}

/// The machine's process calls.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdProcesses;

impl Processes for StdProcesses {
    #[cfg(unix)]
    fn kill_zero(&mut self, pid: i32) -> Result<(), Numbered> {
        bettermemory_sys::kill_zero(pid).map_err(|e| Numbered::of_io(&e))
    }

    #[cfg(not(unix))]
    fn kill_zero(&mut self, _pid: i32) -> Result<(), Numbered> {
        Err(OsError::of_class(PyErr::Os).into())
    }

    #[cfg(windows)]
    fn still_active(&mut self, pid: u32) -> bool {
        bettermemory_sys::process_still_active(pid)
    }

    #[cfg(not(windows))]
    fn still_active(&mut self, _pid: u32) -> bool {
        false
    }

    fn win32(&self) -> bool {
        cfg!(windows)
    }
}

/// The machine's [`LockFs`].
#[derive(Clone, Copy, Debug, Default)]
pub struct StdLockFs;

fn native(path: &[u8]) -> Result<std::path::PathBuf, OsError> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(std::ffi::OsStr::from_bytes(path).into())
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(path)
            .map(Into::into)
            .map_err(|_| OsError::value())
    }
}

fn io(error: &std::io::Error) -> OsError {
    Numbered::of_io(error).error
}

impl LockFs for StdLockFs {
    type File = std::fs::File;

    fn make_dirs(&mut self, dir: &[u8]) -> Result<(), Numbered> {
        std::fs::create_dir_all(native(dir)?).map_err(|e| Numbered::of_io(&e))
    }

    fn open_append(&mut self, path: &[u8]) -> Result<std::fs::File, Numbered> {
        use std::io::Seek;
        let mut options = std::fs::OpenOptions::new();
        options.read(true).append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o666);
        let file = options
            .open(native(path)?)
            .map_err(|e| Numbered::of_io(&e))?;
        // `BufferedRandom` asks `seekable()`, an `lseek` from the current
        // place, and refuses a file where it fails.
        if (&file).stream_position().is_err() {
            return Err(OsError::of_class(PyErr::UnsupportedOperation).into());
        }
        Ok(file)
    }

    #[cfg(unix)]
    fn lock(&mut self, file: &std::fs::File) -> Result<(), OsError> {
        file.try_lock().map_err(|e| io(&e.into()))
    }

    #[cfg(windows)]
    fn lock(&mut self, file: &std::fs::File) -> Result<(), OsError> {
        bettermemory_sys::lock_byte(file, 0).map_err(|e| io(&e))
    }

    #[cfg(not(any(unix, windows)))]
    fn lock(&mut self, _file: &std::fs::File) -> Result<(), OsError> {
        Err(OsError::of_class(PyErr::Os))
    }

    #[cfg(windows)]
    fn unlock(&mut self, file: &std::fs::File) -> Result<(), OsError> {
        bettermemory_sys::unlock_byte(file, 0).map_err(|e| io(&e))
    }

    #[cfg(not(windows))]
    fn unlock(&mut self, _file: &std::fs::File) -> Result<(), OsError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn under(flavour: Flavour, text: &str) -> String {
        let spelled = pure_text(flavour, &cps(text)).expect("spelled");
        let parent = parent_under(flavour, &spelled);
        parent
            .iter()
            .map(|&c| char::from_u32(c).expect("char"))
            .collect()
    }

    /// `str(PureWindowsPath(p).parent)` and `str(PurePosixPath(p).parent)`.
    #[test]
    fn the_parent_is_the_host_paths_parent() {
        let w = Flavour::Windows;
        assert_eq!(under(w, r"C:\Users\a\Temp\d\x.lock"), r"C:\Users\a\Temp\d");
        assert_eq!(under(w, "C:/Users/a/x.lock"), r"C:\Users\a");
        assert_eq!(under(w, r"C:\x.lock"), r"C:\");
        assert_eq!(under(w, "C:x.lock"), "C:");
        assert_eq!(under(w, "x.lock"), ".");
        assert_eq!(under(w, r"d\x.lock"), "d");
        assert_eq!(under(w, r"\\srv\share\x.lock"), r"\\srv\share\");
        let p = Flavour::Posix;
        assert_eq!(under(p, "/tmp/d/x.lock"), "/tmp/d");
        assert_eq!(under(p, r"C:\d\x.lock"), ".");
        assert_eq!(under(p, "/x.lock"), "/");
        assert_eq!(under(p, "x.lock"), ".");
    }

    fn text(flavour: Flavour, path: &str) -> String {
        spelled(flavour, &cps(path))
            .expect("spelled")
            .iter()
            .map(|&c| char::from_u32(c).expect("char"))
            .collect()
    }

    /// `str(WindowsPath(p))` and `str(PosixPath(p))` of a state folder and
    /// a store file, as the refusal of `daemon_locks` spells them.
    #[test]
    fn the_state_folder_and_store_are_spelled_as_the_hosts_path() {
        let w = Flavour::Windows;
        assert_eq!(text(w, "C:/Users/a/state/"), r"C:\Users\a\state");
        assert_eq!(text(w, r"C:\Users\a\\state\."), r"C:\Users\a\state");
        assert_eq!(text(w, "c:/s/./memory.db"), r"c:\s\memory.db");
        assert_eq!(text(w, "//srv/share/s"), r"\\srv\share\s");
        assert_eq!(text(w, ""), ".");
        let p = Flavour::Posix;
        assert_eq!(text(p, "/tmp/a//state/"), "/tmp/a/state");
        assert_eq!(text(p, r"C:\Users\a\state"), r"C:\Users\a\state");
        assert_eq!(text(p, "//s/./memory.db"), "//s/memory.db");
        assert_eq!(text(p, ""), ".");
        // The host's flavour is the one `try_lock` spells its lock path in.
        let host = if cfg!(windows) { w } else { p };
        assert_eq!(HOST_FLAVOUR, host);
        let parent = parent_under(
            HOST_FLAVOUR,
            &spelled(HOST_FLAVOUR, &cps("s/d/x.lock")).expect("spelled"),
        );
        assert_eq!(parent, spelled(HOST_FLAVOUR, &cps("s/d")).expect("spelled"));
    }
}
