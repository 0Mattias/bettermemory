//! The live process behind [`GitProcess`]: `subprocess.run(command,
//! cwd=, input=, capture_output=True, timeout=, check=False, env=)` as
//! `_git.run_git` calls it (`_git.py` 331-339), over `std::process`, and
//! classified as its handlers read it (350-372).
//!
//! The refusals and the encoding belong to [`StdGitProcess`]'s `run`; the
//! private core takes what is already encoded. On POSIX the child is
//! `_posixsubprocess`'s: one fork, then `chdir` and `execve` on each of
//! [`candidates`] in turn ([`first_run`]), the environment exactly the one
//! given, descriptors from 3 up marked close-on-exec
//! (`bettermemory_sys::close_fds_on_exec`). Stdin, stdout and stderr go
//! through one `poll` loop as `communicate` runs them, within the time
//! left of the timeout ([`limit_of`], read before each wait and checked
//! again after it); past it the child is killed and reaped and every pipe
//! is closed. Windows keeps a thread per stream and waits within the
//! bounds of `Thread.join` and `WaitForSingleObject`
//! ([`windows_join_refuses`], [`windows_wait_ms`]).

#[cfg(not(unix))]
use std::ffi::OsStr;
use std::ffi::OsString;
#[cfg(not(unix))]
use std::io::{Read, Write};
use std::path::PathBuf;
#[cfg(not(unix))]
use std::process::ChildStdin;
use std::process::{Child, Command, ExitStatus, Stdio};
#[cfg(not(unix))]
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
#[cfg(not(unix))]
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::daemon_spawn::os_string;
use crate::git_run::{GitProcess, Spawned};
use crate::gitsystem::ask::Env;
use crate::pyvalue::{repr_str, PyStr};
use crate::unicode::cps;

pub use bettermemory_sys::child::{Origin, ENOENT, ENOTDIR};
/// The Windows codes CPython's `winerror_to_errno` maps to ENOENT:
/// FILE_NOT_FOUND, PATH_NOT_FOUND, INVALID_DRIVE, NO_MORE_FILES,
/// BAD_NETPATH, BAD_NET_NAME, BAD_PATHNAME, FILENAME_EXCED_RANGE.
pub const WINDOWS_NOT_FOUND: [i32; 8] = [2, 3, 15, 18, 53, 67, 161, 206];

/// `subprocess.run` with `std::process`: the process `run_git` starts.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdGitProcess;

/// Whether a spawn's error is FileNotFoundError: ENOENT on POSIX, a code
/// `winerror_to_errno` maps to ENOENT on Windows. Every other code is
/// another OSError.
pub fn not_found(code: i32, windows: bool) -> bool {
    if windows {
        WINDOWS_NOT_FOUND.contains(&code)
    } else {
        code == ENOENT
    }
}

/// `str(exc)` of an OSError: `[Errno n] <message>: '<filename>'`, the
/// message `os.strerror(n)`, and without a filename (a failed read or
/// write of `communicate`) `[Errno n] <message>`. Without a message (the
/// C runtime's table is not ported off POSIX) it is `[WinError n]` on
/// Windows and `[Errno n]` elsewhere, then `: '<filename>'` where there is
/// one. The Windows form is this build's own: CPython's `CreateProcess`
/// error carries the message and no filename.
pub fn exception_text(
    code: i32,
    message: Option<&str>,
    filename: Option<&[u32]>,
    windows: bool,
) -> PyStr {
    let head = match (message, windows) {
        (Some(m), _) => format!("[Errno {code}] {m}"),
        (None, true) => format!("[WinError {code}]"),
        (None, false) => format!("[Errno {code}]"),
    };
    let mut out = cps(&head);
    if let Some(name) = filename {
        out.extend(cps(": "));
        out.extend(repr_str(name));
    }
    out
}

/// The programs CPython's `_execute_child` tries for `argv0`: `argv0`
/// itself where it holds a slash, else `os.path.join(dir, argv0)` for
/// each absolute entry of `os.get_exec_path(env)` (the env's PATH,
/// `os.defpath` `/bin:/usr/bin` where it has none), in order. `run_git`
/// leaves no other on the PATH it gives, and where that leaves none it
/// starts nothing, as an empty list here does: `execve` would read a
/// relative entry in the child's working directory.
pub fn candidates(argv0: &[u8], path: Option<&[u8]>) -> Vec<Vec<u8>> {
    if argv0.contains(&b'/') {
        return vec![argv0.to_vec()];
    }
    let path = path.unwrap_or(b"/bin:/usr/bin");
    path.split(|&b| b == b':')
        .filter(|dir| dir.first() == Some(&b'/'))
        .map(|dir| {
            let mut c = dir.to_vec();
            if c.last() != Some(&b'/') {
                c.push(b'/');
            }
            c.extend_from_slice(argv0);
            c
        })
        .collect()
}

/// `_posixsubprocess`'s exec loop: each candidate in turn until one
/// starts; ENOENT and ENOTDIR move on, the first other code is kept and
/// answered where none starts (else the last code). The child runs this
/// same loop (`bettermemory_sys::child::first_run`) over `execve`.
pub fn first_run<T>(
    candidates: &[Vec<u8>],
    mut attempt: impl FnMut(&[u8]) -> Result<T, i32>,
) -> Result<T, i32> {
    bettermemory_sys::child::first_run(candidates, |c| attempt(c))
}

/// What `communicate` makes of the time left before a wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// NaN, or a count of milliseconds `poll` refuses (past `INT_MAX`,
    /// infinity included): the selector raises, the child is killed.
    Refused,
    /// Zero or below: TimeoutExpired.
    Expired,
    /// The milliseconds `poll` may wait, from 1 up.
    Within(i32),
}

/// [`Limit`] of the time left, `remaining` seconds, as `_communicate`
/// reads it before each `select`: zero or below (`timeout <= 0`, negative
/// zero included) TimeoutExpired, else `PollSelector.select`'s
/// `math.ceil(remaining * 1e3)` milliseconds into a C `int`. The time left
/// is the timeout less the time since the spawn, so a timeout just past
/// `INT_MAX` milliseconds is waited on once that much time has passed, as
/// in the reference.
pub fn limit_of(remaining: f64) -> Limit {
    if remaining.is_nan() {
        return Limit::Refused;
    }
    if remaining <= 0.0 {
        return Limit::Expired;
    }
    let ms = (remaining * 1e3).ceil();
    if ms > f64::from(i32::MAX) {
        Limit::Refused
    } else {
        // In range: a whole number from 1 to `INT_MAX`.
        Limit::Within(ms as i32)
    }
}

/// Whether the time left, `remaining` seconds, is past the deadline as
/// `_communicate`'s `_check_timeout` reads it right after each `select`
/// (`_time() > endtime`): below zero, negative zero not.
pub fn past_deadline(remaining: f64) -> bool {
    remaining < 0.0
}

/// Whether CPython's Windows `_communicate` refuses the time left,
/// `remaining` seconds, before it waits: `Thread.join` takes it (below
/// zero as zero) as whole nanoseconds of a 64-bit integer, so NaN is its
/// ValueError and a time past that (infinity included) its OverflowError.
/// The child has started by then; `run` kills it.
pub fn windows_join_refuses(remaining: f64) -> bool {
    remaining.is_nan() || remaining * 1e9 >= 9_223_372_036_854_775_808.0
}

/// The milliseconds CPython's Windows `Popen._wait` passes
/// `WaitForSingleObject` for the time left, `remaining` seconds, once the
/// streams have ended: 0 for zero or below, else `int(remaining * 1000)`
/// into a DWORD; `None` past it (the OverflowError `run` kills the child
/// on). Between 2,147,483.648 s and that bound the reference waits, so the
/// Windows port does too, where POSIX `poll` refuses ([`limit_of`]).
pub fn windows_wait_ms(remaining: f64) -> Option<u32> {
    if remaining.is_nan() {
        return None;
    }
    if remaining <= 0.0 {
        return Some(0);
    }
    let ms = (remaining * 1e3).trunc();
    if ms > f64::from(u32::MAX) {
        None
    } else {
        // In range: a whole number from 0 to `u32::MAX`.
        Some(ms as u32)
    }
}

/// Whether CPython's Windows `_stdin_write` closes stdin after a write
/// that failed with the Windows error `code`: the C library's `write` maps
/// it to an errno (`__acrt_errno_map_os_error`, ACCESS_DENIED read as
/// EBADF), and only EPIPE (BROKEN_PIPE) and EINVAL (INVALID_FUNCTION,
/// INVALID_ACCESS, INVALID_DATA, INVALID_PARAMETER, NEGATIVE_SEEK, the
/// second INVALID_HANDLE, and every code outside the table, NO_DATA among
/// them) are ignored; any other errno raises before the close.
pub fn windows_write_closes(code: i32) -> bool {
    !matches!(
        code,
        2..=11
            | 15..=36
            | 53
            | 65
            | 67
            | 80
            | 82
            | 83
            | 89
            | 108
            | 112
            | 114
            | 128..=130
            | 132
            | 145
            | 158
            | 161
            | 164
            | 167
            | 183
            | 188..=202
            | 206
            | 215
            | 1816
    )
}

/// `run_git`'s answer to a spawn that failed with `code`: FileNotFoundError
/// or another OSError ([`not_found`]), whose `str(exc)` ([`exception_text`],
/// `message` the C library's text) names the working directory where its
/// `chdir` failed, `argv0` where every `execve` failed, and no file where
/// the failure was this process's own, before the fork (a pipe, or the
/// fork: `os.pipe` and `fork_exec` raise without a filename).
pub fn spawn_error(
    code: i32,
    origin: Origin,
    argv0: &[u32],
    cwd: Option<&[u32]>,
    message: Option<&str>,
    windows: bool,
) -> Spawned {
    let filename = match (origin, cwd) {
        (Origin::Parent, _) => None,
        (Origin::Cwd, Some(c)) => Some(c),
        (Origin::Cwd | Origin::Exec, _) => Some(argv0),
    };
    classed(
        code,
        exception_text(code, message, filename, windows),
        windows,
    )
}

/// `run_git`'s answer to an OSError out of `communicate` (a write other
/// than a broken pipe, a read, or the wait failed with `code`): classed as
/// a spawn's, with `str(exc)` `[Errno n] <message>` and no file.
pub fn communicate_error(code: i32, message: Option<&str>, windows: bool) -> Spawned {
    classed(code, exception_text(code, message, None, windows), windows)
}

fn classed(code: i32, text: PyStr, windows: bool) -> Spawned {
    if not_found(code, windows) {
        Spawned::NotFound(text)
    } else {
        Spawned::OsError(text)
    }
}

/// A command already encoded for the machine.
struct Prepared {
    argv: Vec<OsString>,
    cwd: Option<PathBuf>,
    env: Vec<(OsString, OsString)>,
}

/// How the core ended, before `run` answers it ([`answer`]).
pub enum Ended {
    /// The process ran to its end: its exit status and both streams, a
    /// stream `None` where CPython's Windows reader thread raised and left
    /// its buffer empty (`communicate` then answers that stream `None`).
    Exited(ExitStatus, Option<Vec<u8>>, Option<Vec<u8>>),
    /// The spawn's code, and where it failed.
    NotStarted(i32, Origin),
    TimedOut,
    /// A write, a read or the wait failed with this code: an OSError out
    /// of `communicate`, which names no file.
    Failed(i32),
    /// The selector refused the timeout, or the call failed otherwise.
    Raised,
}

/// `run_git`'s answer to how the core ended, `strerror` the C library's
/// text for a code: the completed process; FileNotFoundError or another
/// OSError ([`spawn_error`] for a spawn's, [`communicate_error`] for
/// `communicate`'s, which names no file); TimeoutExpired; or an exception
/// that passes through. A stream `None` passes through too: `run_git`
/// decodes both streams in text mode, and `None.decode` raises
/// AttributeError.
pub fn answer(
    ended: Ended,
    argv0: &[u32],
    cwd: Option<&[u32]>,
    strerror: &dyn Fn(i32) -> Option<String>,
    windows: bool,
) -> Spawned {
    match ended {
        Ended::Exited(status, Some(stdout), Some(stderr)) => Spawned::Exited {
            returncode: returncode(status),
            stdout,
            stderr,
        },
        Ended::Exited(..) | Ended::Raised => Spawned::Other,
        Ended::NotStarted(code, origin) => {
            let message = strerror(code);
            spawn_error(code, origin, argv0, cwd, message.as_deref(), windows)
        }
        Ended::Failed(code) => {
            let message = strerror(code);
            communicate_error(code, message.as_deref(), windows)
        }
        Ended::TimedOut => Spawned::TimedOut,
    }
}

impl GitProcess for StdGitProcess {
    fn run(
        &mut self,
        argv: &[PyStr],
        cwd: Option<&[u32]>,
        env: &Env,
        stdin: Option<&[u8]>,
        timeout: f64,
    ) -> Spawned {
        let Some(prepared) = prepare(argv, cwd, env) else {
            return Spawned::Other;
        };
        let argv0 = argv.first().map_or(&[][..], Vec::as_slice);
        answer(
            core(&prepared, stdin, timeout),
            argv0,
            cwd,
            &bettermemory_sys::strerror,
            cfg!(windows),
        )
    }
}

/// The ValueError and UnicodeEncodeError `subprocess` raises before it
/// starts anything: a NUL anywhere, a code point the file system encoding
/// refuses, an environment name holding `=` (POSIX: anywhere; Windows:
/// past its first character, and an empty name).
fn prepare(argv: &[PyStr], cwd: Option<&[u32]>, env: &Env) -> Option<Prepared> {
    if argv.is_empty() {
        return None;
    }
    let argv = argv
        .iter()
        .map(|a| os_string(a).ok())
        .collect::<Option<_>>()?;
    let cwd = match cwd {
        Some(c) => Some(PathBuf::from(os_string(c).ok()?)),
        None => None,
    };
    let mut pairs = Vec::with_capacity(env.len());
    for (name, value) in env {
        let equals = name.iter().position(|&c| c == u32::from(b'='));
        let refused = if cfg!(windows) {
            name.is_empty() || equals.is_some_and(|at| at > 0)
        } else {
            equals.is_some()
        };
        if refused {
            return None;
        }
        pairs.push((os_string(name).ok()?, os_string(value).ok()?));
    }
    Some(Prepared {
        argv,
        cwd,
        env: pairs,
    })
}

/// `Popen.returncode`: POSIX the exit code or `-signal`; Windows the
/// DWORD, unsigned.
fn returncode(status: ExitStatus) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        match (status.code(), status.signal()) {
            (Some(code), _) => i64::from(code),
            (None, Some(signal)) => -i64::from(signal),
            (None, None) => 0,
        }
    }
    #[cfg(not(unix))]
    {
        status.code().map_or(0, |c| i64::from(c as u32))
    }
}

fn killed(child: &mut Child, ended: Ended) -> Ended {
    let _ = child.kill();
    let _ = child.wait();
    ended
}

/// The child, started as `_posixsubprocess` starts it: one fork, then in
/// the child `chdir` and `execve` on each candidate in turn
/// (`bettermemory_sys::child::exec_as_cpython`), with `argv` and the
/// environment exactly as given; descriptors from 3 up close-on-exec.
#[cfg(unix)]
fn spawn(p: &Prepared, piped: bool) -> Result<Child, Ended> {
    use std::os::unix::ffi::OsStrExt;
    let path = p
        .env
        .iter()
        .find(|(name, _)| name.as_bytes() == b"PATH")
        .map(|(_, value)| value.as_bytes());
    let list = candidates(p.argv[0].as_bytes(), path);
    let mut cmd = Command::new(&p.argv[0]);
    cmd.stdin(if piped {
        Stdio::piped()
    } else {
        Stdio::inherit()
    });
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    bettermemory_sys::close_fds_on_exec(&mut cmd);
    let cwd = p.cwd.as_deref().map(std::path::Path::as_os_str);
    if bettermemory_sys::child::exec_as_cpython(&mut cmd, cwd, &list, &p.argv, &p.env).is_err() {
        return Err(Ended::Raised);
    }
    cmd.spawn().map_err(|e| {
        let (code, origin) = bettermemory_sys::child::spawn_failure(&e);
        Ended::NotStarted(code, origin)
    })
}

/// `subprocess.run` over an encoded command on POSIX: start it, then
/// `communicate` (stdin written and both streams read in one `poll` loop,
/// `bettermemory_sys::child::communicate`) and `Popen.wait`, each wait
/// within the time left of `timeout` counted from the spawn, and the time
/// checked again after each `poll` returns, before what it found is read
/// (`_check_timeout`), so a `poll` that wakes late answers TimedOut. Past
/// it, or
/// on any error, the child is killed and reaped; the pipes are closed by
/// then, so nothing reads on for a grandchild.
#[cfg(unix)]
fn core(p: &Prepared, stdin: Option<&[u8]>, timeout: f64) -> Ended {
    use bettermemory_sys::child::{communicate, Stop, Streams};
    use std::os::fd::OwnedFd;
    let mut child = match spawn(p, stdin.is_some()) {
        Ok(child) => child,
        Err(ended) => return ended,
    };
    let started = Instant::now();
    let left = || timeout - started.elapsed().as_secs_f64();
    let input = match (child.stdin.take(), stdin) {
        (Some(pipe), Some(bytes)) => Some((OwnedFd::from(pipe), bytes)),
        _ => None,
    };
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return killed(&mut child, Ended::Raised);
    };
    let streams = communicate(
        input,
        out.into(),
        err.into(),
        || match limit_of(left()) {
            Limit::Within(ms) => Ok(ms),
            Limit::Expired => Err(Stop::Expired),
            Limit::Refused => Err(Stop::Refused),
        },
        || past_deadline(left()),
    );
    let (stdout, stderr) = match streams {
        Streams::Done { stdout, stderr } => (stdout, stderr),
        Streams::Stopped(Stop::Expired) => return killed(&mut child, Ended::TimedOut),
        Streams::Stopped(Stop::Refused) => return killed(&mut child, Ended::Raised),
        Streams::Failed(code) => return killed(&mut child, Ended::Failed(code)),
    };
    // `Popen.wait(timeout=remaining)`: a look, then sleeps of 1 ms
    // doubling to 50 ms, none past the time left.
    let mut delay = 0.000_5_f64;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ended::Exited(status, Some(stdout), Some(stderr)),
            Ok(None) => {}
            Err(_) => return killed(&mut child, Ended::Raised),
        }
        let remaining = left();
        if remaining <= 0.0 {
            return killed(&mut child, Ended::TimedOut);
        }
        delay = (delay * 2.0).min(remaining).min(0.05);
        thread::sleep(Duration::from_secs_f64(delay));
    }
}

#[cfg(not(unix))]
fn command(p: &Prepared, program: &OsStr, piped: bool) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(&p.argv[1..]);
    cmd.env_clear();
    for (name, value) in &p.env {
        cmd.env(name, value);
    }
    if let Some(cwd) = &p.cwd {
        cmd.current_dir(cwd);
    }
    cmd.stdin(if piped {
        Stdio::piped()
    } else {
        Stdio::inherit()
    });
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd
}

/// Whether the working directory is what stopped the spawn: it cannot be
/// read, or is no directory (Windows).
#[cfg(not(unix))]
fn cwd_fault(p: &Prepared) -> bool {
    p.cwd
        .as_deref()
        .is_some_and(|c| std::fs::metadata(c).map_or(true, |m| !m.is_dir()))
}

/// The child, the program found by `std` (Windows).
#[cfg(not(unix))]
fn spawn(p: &Prepared, piped: bool) -> Result<Child, Ended> {
    command(p, &p.argv[0], piped).spawn().map_err(|e| {
        let origin = if cwd_fault(p) {
            Origin::Cwd
        } else {
            Origin::Exec
        };
        Ended::NotStarted(e.raw_os_error().unwrap_or(2), origin)
    })
}

/// What a thread of the Windows core sends when it ends: the stream it
/// read (0 stdout, 1 stderr) and its bytes or the read's code (which
/// stays the thread's own), or the writer (2), done.
#[cfg(not(unix))]
type Sent = (usize, Result<Vec<u8>, i32>);

/// Reads `stream` to its end on a thread of its own and sends what it
/// read as `which`, or the read's code (Windows).
#[cfg(not(unix))]
fn drain(mut stream: impl Read + Send + 'static, which: usize, tx: Sender<Sent>) -> bool {
    thread::Builder::new()
        .spawn(move || {
            let mut out = Vec::new();
            let mut buf = vec![0u8; 65_536];
            let got = loop {
                match stream.read(&mut buf) {
                    Ok(0) => break Ok(out),
                    Ok(n) => out.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => break Err(e.raw_os_error().unwrap_or(5)),
                }
            };
            let _ = tx.send((which, got));
        })
        .is_ok()
}

/// `run`'s way out of a TimeoutExpired on Windows: the child killed, then
/// `process.communicate()` with no timeout, which joins every thread, so
/// the answer waits until a grandchild holding a pipe lets it end; then
/// the child is reaped.
#[cfg(not(unix))]
fn timed_out(child: &mut Child, rx: &Receiver<Sent>) -> Ended {
    let _ = child.kill();
    // Every sender is a thread's: the loop ends when the last one has.
    for _ in rx.iter() {}
    let _ = child.wait();
    Ended::TimedOut
}

/// `subprocess.run` over an encoded command (Windows), as CPython's
/// Windows `_communicate` runs it: stdin written on a thread and both
/// streams read on a thread each, all joined within the time left of
/// `timeout` ([`windows_join_refuses`] the join's own refusal), then
/// `Popen.wait` within what is left ([`windows_wait_ms`]). Past the
/// timeout the child is killed and every thread awaited, as `run` does
/// after a timeout; any other error of the core kills and reaps the
/// child. A thread's error is its own: a raising write leaves stdin open
/// ([`windows_write_closes`]), and a failed read leaves its stream `None`
/// while the rest runs on.
#[cfg(not(unix))]
fn core(p: &Prepared, stdin: Option<&[u8]>, timeout: f64) -> Ended {
    let mut child = match spawn(p, stdin.is_some()) {
        Ok(child) => child,
        Err(ended) => return ended,
    };
    let started = Instant::now();
    let left = || timeout - started.elapsed().as_secs_f64();
    if windows_join_refuses(timeout) {
        return killed(&mut child, Ended::Raised);
    }
    let (tx, rx) = mpsc::channel::<Sent>();
    // The pipe a raising write left open, closed when the core returns, as
    // `run`'s `with` block closes stdin on its way out.
    let kept: Arc<Mutex<Option<ChildStdin>>> = Arc::default();
    // Whether stdin is written: at once where there is no writer.
    let mut wrote = true;
    if let (Some(mut pipe), Some(bytes)) = (child.stdin.take(), stdin) {
        let bytes = bytes.to_vec();
        let done = tx.clone();
        let keep = Arc::clone(&kept);
        // Every error of the write is the thread's own, as an exception in
        // CPython's writer thread never reaches the caller. `_stdin_write`
        // closes the pipe after the write, or after a write the C library
        // answers EPIPE or EINVAL ([`windows_write_closes`]); any other
        // error raises before the close, and the pipe stays open.
        let started = thread::Builder::new().spawn(move || {
            match pipe.write_all(&bytes) {
                Err(e) if !windows_write_closes(e.raw_os_error().unwrap_or(0)) => {
                    if let Ok(mut slot) = keep.lock() {
                        *slot = Some(pipe);
                    }
                }
                _ => drop(pipe),
            }
            let _ = done.send((2, Ok(Vec::new())));
        });
        if started.is_err() {
            return killed(&mut child, Ended::Raised);
        }
        wrote = false;
    }
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return killed(&mut child, Ended::Raised);
    };
    if !drain(out, 0, tx.clone()) || !drain(err, 1, tx) {
        return killed(&mut child, Ended::Raised);
    }
    // A stream's bytes, `None` where its reader raised: CPython's
    // `_readerthread` dies before it appends, and `communicate` answers
    // that stream `None`.
    let mut streams: [Option<Vec<u8>>; 2] = [None, None];
    let mut read = [false; 2];
    while !(wrote && read.iter().all(|r| *r)) {
        let remaining = left();
        if remaining <= 0.0 {
            return timed_out(&mut child, &rx);
        }
        match rx.recv_timeout(Duration::from_secs_f64(remaining)) {
            Ok((2, _)) => wrote = true,
            Ok((which, got)) => {
                read[which] = true;
                streams[which] = got.ok();
            }
            Err(RecvTimeoutError::Timeout) => return timed_out(&mut child, &rx),
            Err(RecvTimeoutError::Disconnected) => return killed(&mut child, Ended::Raised),
        }
    }
    let [stdout, stderr] = streams;
    let Some(ms) = windows_wait_ms(left()) else {
        return killed(&mut child, Ended::Raised);
    };
    let until = Instant::now() + Duration::from_millis(u64::from(ms));
    let mut delay = Duration::from_micros(500);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ended::Exited(status, stdout, stderr),
            Ok(None) => {}
            Err(_) => return killed(&mut child, Ended::Raised),
        }
        let wait = until.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            return timed_out(&mut child, &rx);
        }
        delay = (delay * 2).min(Duration::from_millis(50)).min(wait);
        thread::sleep(delay);
    }
}
