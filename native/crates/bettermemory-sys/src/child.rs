//! The child `subprocess.Popen` makes on POSIX and the parent's side of
//! `communicate`, for the process `_git.run_git` starts.
//!
//! [`exec_as_cpython`] gives a `Command` the steps `_posixsubprocess`'s
//! `child_exec` takes after the fork: `chdir` into the working directory,
//! then `execve` on each candidate in turn ([`first_run`]), all in one
//! child, so the C library's `execvp` (its PATH search, and the `/bin/sh`
//! it runs a file that answers ENOEXEC with) is never reached.
//! [`communicate`] is `Popen._communicate` over `poll`: stdin written and
//! both streams read in one loop, within a limit the caller reads afresh
//! before each wait and checks again after it, so a timeout leaves no
//! reader behind and the pipes close with the call.

use std::io;

/// ENOENT on Linux, macOS and the BSDs.
pub const ENOENT: i32 = 2;
/// ENOTDIR on Linux, macOS and the BSDs.
pub const ENOTDIR: i32 = 20;

/// `_posixsubprocess`'s exec loop: each candidate in turn until one
/// starts; ENOENT and ENOTDIR move on, the first other code is kept
/// (`saved_errno`, where 0 is none) and answered where none starts, else
/// the last code. It allocates nothing, so the forked child runs it.
pub fn first_run<C, T>(
    candidates: &[C],
    mut attempt: impl FnMut(&C) -> Result<T, i32>,
) -> Result<T, i32> {
    let mut kept = 0;
    let mut last = ENOENT;
    for c in candidates {
        match attempt(c) {
            Ok(t) => return Ok(t),
            Err(code) => {
                if code != ENOENT && code != ENOTDIR && kept == 0 {
                    kept = code;
                }
                last = code;
            }
        }
    }
    Err(if kept != 0 { kept } else { last })
}

/// Set on the code a spawn reports when the child's `chdir` failed
/// (CPython's `noexec:chdir`): past every errno, below the sign bit.
const IN_CWD: i32 = 1 << 24;
/// Set on the code a spawn reports when every `execve` of the child
/// failed: past every errno and [`IN_CWD`], below the sign bit.
const IN_EXEC: i32 = 1 << 25;

/// Where a failed spawn of a command [`exec_as_cpython`] set up failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// In this process, before the fork: a pipe or the fork itself (an
    /// OSError of `os.pipe` or `fork_exec` that names no file).
    Parent,
    /// The child's `chdir` into the working directory (`noexec:chdir`,
    /// whose OSError names the directory).
    Cwd,
    /// The child's `execve` of every candidate (the OSError names the
    /// program).
    Exec,
}

/// What a failed spawn of a command [`exec_as_cpython`] set up reports:
/// the errno, and where it failed. A code without the child's mark is the
/// parent's own (a pipe, or the fork). An error that carries no errno is
/// ENOENT, the program's.
pub fn spawn_failure(e: &io::Error) -> (i32, Origin) {
    match e.raw_os_error() {
        Some(raw) if raw & IN_CWD != 0 => (raw & !(IN_CWD | IN_EXEC), Origin::Cwd),
        Some(raw) if raw & IN_EXEC != 0 => (raw & !IN_EXEC, Origin::Exec),
        Some(raw) => (raw, Origin::Parent),
        None => (ENOENT, Origin::Exec),
    }
}

#[cfg(unix)]
pub use posix::{communicate, exec_as_cpython, Stop, Streams};

/// Marks a code of the child's `execve` as such for [`spawn_failure`].
#[cfg(unix)]
fn exec_failure(code: i32) -> i32 {
    code | IN_EXEC
}

#[cfg(unix)]
mod posix {
    use std::ffi::{CString, OsStr, OsString};
    use std::io;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::process::Command;

    use super::{exec_failure, first_run, ENOENT, IN_CWD};

    /// What the child holds: every string and pointer array built in the
    /// parent, so the child allocates nothing.
    struct Held {
        cwd: Option<CString>,
        programs: Vec<CString>,
        // Owned here: `argp` and `envp` point into them.
        _args: Vec<CString>,
        _vars: Vec<CString>,
        argp: Vec<*const libc::c_char>,
        envp: Vec<*const libc::c_char>,
    }

    // SAFETY: the pointers point into the `CString`s the same value owns,
    // whose buffers never move or change while it lives; nothing writes
    // through them.
    unsafe impl Send for Held {}
    // SAFETY: as for `Send`; every use only reads.
    unsafe impl Sync for Held {}

    fn errno() -> i32 {
        io::Error::last_os_error().raw_os_error().unwrap_or(ENOENT)
    }

    impl Held {
        /// The child's steps: `chdir`, then each candidate through
        /// `execve`. Returns only where none starts.
        fn exec(&self) -> io::Result<()> {
            if let Some(cwd) = &self.cwd {
                // SAFETY: `cwd` is a live NUL-terminated string; `chdir`
                // is async-signal-safe and reads only it.
                if unsafe { libc::chdir(cwd.as_ptr()) } == -1 {
                    return Err(io::Error::from_raw_os_error(errno() | IN_CWD));
                }
            }
            let ran = first_run(&self.programs, |program| {
                // SAFETY: `program` is a live NUL-terminated string, and
                // `argp` and `envp` are NULL-terminated arrays of live
                // NUL-terminated strings; `execve` is async-signal-safe,
                // and returns only where it fails, writing `errno`.
                unsafe {
                    libc::execve(program.as_ptr(), self.argp.as_ptr(), self.envp.as_ptr());
                }
                Err::<(), i32>(errno())
            });
            match ran {
                Ok(()) => Ok(()),
                Err(code) => Err(io::Error::from_raw_os_error(exec_failure(code))),
            }
        }
    }

    fn c_string(bytes: &[u8]) -> io::Result<CString> {
        CString::new(bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
    }

    fn pointers(strings: &[CString]) -> Vec<*const libc::c_char> {
        let mut out: Vec<*const libc::c_char> = strings.iter().map(|s| s.as_ptr()).collect();
        out.push(std::ptr::null());
        out
    }

    /// Makes `cmd`'s child `_posixsubprocess`'s: after `std` has set up
    /// the streams (and after the `pre_exec` closures added before this
    /// one), it changes into `cwd`, then calls `execve(candidate, argv,
    /// env)` for each candidate in turn ([`first_run`]: ENOENT and ENOTDIR
    /// move on, the first other code is kept). A `chdir` that fails stops
    /// the child at once, and [`super::spawn_failure`] reads that code as
    /// the directory's, and a code of `execve` as the program's (any other
    /// failed spawn failed in this process, before the fork). The child never returns to `std`'s own `execvp`,
    /// so `cmd`'s program, arguments, environment and directory are not
    /// used; `std` reports the code that ends the child through its own
    /// pipe. A relative candidate names a file in `cwd`, as under
    /// `execve`. Every string is copied here, before the fork; InvalidInput
    /// where one holds a NUL.
    pub fn exec_as_cpython(
        cmd: &mut Command,
        cwd: Option<&OsStr>,
        candidates: &[Vec<u8>],
        argv: &[OsString],
        env: &[(OsString, OsString)],
    ) -> io::Result<()> {
        use std::os::unix::process::CommandExt;
        let cwd = cwd.map(|c| c_string(c.as_bytes())).transpose()?;
        let programs = candidates
            .iter()
            .map(|c| c_string(c))
            .collect::<io::Result<Vec<_>>>()?;
        let args = argv
            .iter()
            .map(|a| c_string(a.as_bytes()))
            .collect::<io::Result<Vec<_>>>()?;
        let vars = env
            .iter()
            .map(|(name, value)| {
                let mut pair = name.as_bytes().to_vec();
                pair.push(b'=');
                pair.extend_from_slice(value.as_bytes());
                c_string(&pair)
            })
            .collect::<io::Result<Vec<_>>>()?;
        let held = Held {
            cwd,
            argp: pointers(&args),
            envp: pointers(&vars),
            programs,
            _args: args,
            _vars: vars,
        };
        // SAFETY: the closure runs in the forked child before exec. It
        // calls only `chdir` and `execve`, which are async-signal-safe,
        // and reads `errno`; everything it reads was built before the
        // fork, so it allocates nothing and takes no lock.
        unsafe {
            cmd.pre_exec(move || held.exec());
        }
        Ok(())
    }

    /// Why [`communicate`] stopped before both streams ended.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Stop {
        /// The time is up: TimeoutExpired.
        Expired,
        /// The limit cannot be waited on (`poll`'s ValueError or
        /// OverflowError).
        Refused,
    }

    /// How [`communicate`] ended.
    #[derive(Debug, PartialEq, Eq)]
    pub enum Streams {
        /// Both streams to their end, and stdin written or broken.
        Done {
            /// Every byte of stdout.
            stdout: Vec<u8>,
            /// Every byte of stderr.
            stderr: Vec<u8>,
        },
        /// The limit stopped it.
        Stopped(Stop),
        /// A write other than a broken pipe, a read or `poll` failed with
        /// this errno (an OSError out of `communicate`).
        Failed(i32),
    }

    const READ: libc::c_short = libc::POLLIN;
    const WRITE: libc::c_short = libc::POLLOUT;

    /// `Popen._communicate` on POSIX over `poll`: `input`'s bytes written
    /// to the child's stdin (the pipe closed at once where there are none,
    /// and after the last byte, a broken pipe closing it early), stdout
    /// and stderr read to their end, all in one loop. Before each wait it
    /// asks `limit` for the milliseconds `poll` may wait (`Err` stops the
    /// loop), as `_communicate` reads the time left before each `select`;
    /// right after each wait that returned, before any event is handled,
    /// it asks `past` whether the time is up (`true` stops the loop as
    /// [`Stop::Expired`]), as `_communicate` calls `_check_timeout` after
    /// each `select`. Every pipe is closed when it returns, whatever the way:
    /// after a stop no reader is left, and a grandchild that still writes
    /// meets a broken pipe. As `PollSelector`, an event other than
    /// readable wakes the writer, one other than writable a reader.
    pub fn communicate(
        input: Option<(OwnedFd, &[u8])>,
        stdout: OwnedFd,
        stderr: OwnedFd,
        mut limit: impl FnMut() -> Result<i32, Stop>,
        mut past: impl FnMut() -> bool,
    ) -> Streams {
        let mut writer: Option<(OwnedFd, &[u8])> = None;
        if let Some((pipe, bytes)) = input {
            if !bytes.is_empty() {
                // SAFETY: `pipe` is an open descriptor this value owns;
                // F_GETFL and F_SETFL read and set its status flags only.
                let set = unsafe {
                    let flags = libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL);
                    flags >= 0
                        && libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK)
                            >= 0
                };
                if !set {
                    return Streams::Failed(errno());
                }
                writer = Some((pipe, bytes));
            }
        }
        let mut readers = [Some(stdout), Some(stderr)];
        let mut got: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
        let mut buf = vec![0u8; 32_768];
        while writer.is_some() || readers.iter().any(Option::is_some) {
            let ms = match limit() {
                Ok(ms) => ms,
                Err(stop) => return Streams::Stopped(stop),
            };
            // Entry 0 the writer, 1 and 2 the readers; -1 is left out.
            let mut fds = [libc::pollfd {
                fd: -1,
                events: 0,
                revents: 0,
            }; 3];
            if let Some((pipe, _)) = &writer {
                fds[0].fd = pipe.as_raw_fd();
                fds[0].events = WRITE;
            }
            for (i, r) in readers.iter().enumerate() {
                if let Some(pipe) = r {
                    fds[i + 1].fd = pipe.as_raw_fd();
                    fds[i + 1].events = READ;
                }
            }
            // SAFETY: `fds` is a live array of three `pollfd`, the count
            // passed; `poll` writes only their `revents`.
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), 3, ms) };
            if ready < 0 {
                match errno() {
                    libc::EINTR => continue,
                    code => return Streams::Failed(code),
                }
            }
            if past() {
                return Streams::Stopped(Stop::Expired);
            }
            if fds[0].revents & !READ != 0 {
                if let Some((pipe, bytes)) = &mut writer {
                    // SAFETY: `pipe` is open and owned here; `bytes` is a
                    // live slice of the length passed.
                    let n = unsafe {
                        libc::write(pipe.as_raw_fd(), bytes.as_ptr().cast(), bytes.len())
                    };
                    if n >= 0 {
                        *bytes = &bytes[n.unsigned_abs()..];
                        if bytes.is_empty() {
                            writer = None;
                        }
                    } else {
                        match errno() {
                            libc::EPIPE => writer = None,
                            libc::EINTR | libc::EAGAIN => {}
                            code => return Streams::Failed(code),
                        }
                    }
                }
            }
            for i in 0..2 {
                if fds[i + 1].revents & !WRITE == 0 {
                    continue;
                }
                let Some(pipe) = &readers[i] else { continue };
                // SAFETY: `pipe` is open and owned here; `buf` is a live,
                // writable buffer of the length passed.
                let n = unsafe { libc::read(pipe.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
                if n > 0 {
                    got[i].extend_from_slice(&buf[..n.unsigned_abs()]);
                } else if n == 0 {
                    readers[i] = None;
                } else {
                    match errno() {
                        libc::EINTR | libc::EAGAIN => {}
                        code => return Streams::Failed(code),
                    }
                }
            }
        }
        let [stdout, stderr] = got;
        Streams::Done { stdout, stderr }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_directory_flag_round_trips_through_an_os_error() {
        let e = io::Error::from_raw_os_error(13 | IN_CWD);
        assert_eq!(spawn_failure(&e), (13, Origin::Cwd));
        let e = io::Error::from_raw_os_error(8 | IN_EXEC);
        assert_eq!(spawn_failure(&e), (8, Origin::Exec));
        // A pipe or the fork failing in this process carries no mark.
        let e = io::Error::from_raw_os_error(24);
        assert_eq!(spawn_failure(&e), (24, Origin::Parent));
        assert_eq!(
            spawn_failure(&io::Error::from(io::ErrorKind::InvalidInput)),
            (ENOENT, Origin::Exec)
        );
    }
}
