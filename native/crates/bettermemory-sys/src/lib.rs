//! The OS calls the native build needs and the standard library does not
//! offer safely. This is the only crate of the native build that may hold
//! `unsafe`; `bettermemory-core` forbids it. Each function here is one
//! call, with its argument's validity guaranteed by a borrowed standard
//! library type, so nothing a caller passes can make it unsound.

#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

use std::fs::File;
use std::io;

pub mod child;
#[cfg(windows)]
pub mod console;
#[cfg(windows)]
pub mod job;
pub mod sqlite_status;
mod terminal;
pub use terminal::stdout_columns;

/// The platform's `O_NONBLOCK` open flag, as its C library defines it
/// (it differs between Linux architectures and between the BSDs).
#[cfg(unix)]
pub const O_NONBLOCK: i32 = libc::O_NONBLOCK;

/// The platform's `O_DIRECTORY` open flag, as its C library defines it
/// (0o200000 on most Linux targets, 0o40000 on arm and aarch64 Linux,
/// another value again on macOS and the BSDs).
#[cfg(unix)]
pub const O_DIRECTORY: i32 = libc::O_DIRECTORY;

/// `os.fsync(fd)`, the reference's `_fsutil.fsync_file`: flush a file (or
/// a directory opened for reading) to the disk with `fsync(2)`, tried
/// again when a signal interrupts it, as Python does.
///
/// Why not `File::sync_all`: on macOS and iOS the standard library's
/// `sync_all` and `sync_data` are `fcntl(F_FULLFSYNC)`, which also makes
/// the drive empty its cache. The reference does not ask for that, SQLite
/// does not either for the store's own commits (it would take `PRAGMA
/// fullfsync`), and it costs milliseconds a call: with it, a native write
/// moved the head checkpoint 23 times slower than the reference (87
/// against 1,988 writes a second). A head file flushed harder than the
/// commit it names is also the wrong way round.
///
/// On Windows `os.fsync` is `_commit`, which is `FlushFileBuffers`, and so
/// is `File::sync_all`; it needs a handle opened for writing.
pub fn fsync(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        loop {
            // SAFETY: `file` is borrowed, so its descriptor is open for the
            // length of the call, and `fsync` reads and writes no memory of
            // this process.
            let status = unsafe { libc::fsync(file.as_raw_fd()) };
            if status == 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
    #[cfg(not(unix))]
    {
        file.sync_all()
    }
}

/// The platform's `O_NOFOLLOW` open flag: a final symbolic link fails
/// with ELOOP (macOS and Linux alike) instead of being followed.
#[cfg(unix)]
pub const O_NOFOLLOW: i32 = libc::O_NOFOLLOW;

/// `fcntl.fcntl(fd, F_GETFL)`: the status flags of an open file, tried
/// again when a signal interrupts it, as Python does.
#[cfg(unix)]
pub fn status_flags(file: &File) -> io::Result<i32> {
    use std::os::fd::AsRawFd;
    loop {
        // SAFETY: `file` is borrowed, so its descriptor is open for the
        // length of the call; `F_GETFL` takes no argument and reads and
        // writes no memory of this process.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        if flags != -1 {
            return Ok(flags);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// `fcntl.fcntl(fd, F_SETFL, flags)`: set the status flags of an open
/// file, tried again when a signal interrupts it, as Python does. The
/// reads of the checkout token clear `O_NONBLOCK` with it.
#[cfg(unix)]
pub fn set_status_flags(file: &File, flags: i32) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    loop {
        // SAFETY: `file` is borrowed, so its descriptor is open for the
        // length of the call; `F_SETFL` takes its argument by value (the
        // kernel ignores the bits it does not know) and reads and writes
        // no memory of this process.
        let status = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags) };
        if status != -1 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// `os.close(fd)`: close a file and answer what `close(2)` answers, which
/// dropping a `File` hides. Not tried again on EINTR, as Python's is not
/// (the descriptor is gone either way).
#[cfg(unix)]
pub fn close(file: File) -> io::Result<()> {
    use std::os::fd::IntoRawFd;
    let fd = file.into_raw_fd();
    // SAFETY: `into_raw_fd` gave up the one owner of an open descriptor,
    // so nothing else closes or uses it; it is closed exactly once here,
    // and `close` reads and writes no memory of this process.
    let status = unsafe { libc::close(fd) };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Elsewhere the standard library closes the handle: its answer is not
/// read.
#[cfg(not(unix))]
pub fn close(file: File) -> io::Result<()> {
    drop(file);
    Ok(())
}

/// The modes `os.access` asks: read (`R_OK`), write (`W_OK`) and execute
/// or search (`X_OK`), any together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccessMode {
    /// `R_OK`.
    pub read: bool,
    /// `W_OK`.
    pub write: bool,
    /// `X_OK`.
    pub execute: bool,
}

/// `os.access(path, mode)` with its defaults (`effective_ids=False`,
/// `follow_symlinks=True`, no `dir_fd`): POSIX `access(2)`, which checks
/// with the real user and group ids, follows links, and asks search
/// permission of every folder on the way. True where it answers 0; False
/// for any error, as CPython answers (it raises nothing but ValueError,
/// for a NUL in the path, which `CStr` cannot hold, so the caller refuses
/// one first).
///
/// Elsewhere there is no `access(2)`: None, and the caller answers from
/// the attributes as CPython's `os.access` does there.
#[cfg(unix)]
pub fn access(path: &std::ffi::CStr, mode: AccessMode) -> Option<bool> {
    let mut bits = libc::F_OK;
    if mode.read {
        bits |= libc::R_OK;
    }
    if mode.write {
        bits |= libc::W_OK;
    }
    if mode.execute {
        bits |= libc::X_OK;
    }
    // SAFETY: `path` is a borrowed `CStr`, so the pointer is valid and
    // NUL-terminated for the length of the call; `access` only reads it
    // and writes no memory of this process. Every `bits` value is a valid
    // mode (an OR of the platform's own constants).
    let status = unsafe { libc::access(path.as_ptr(), bits) };
    Some(status == 0)
}

/// `os.utime(path)` with no times on POSIX: `utimensat(AT_FDCWD, path,
/// NULL, 0)`, which sets both times to the file system's own "now"
/// (`UTIME_NOW`: on NFS the server's clock, not this machine's). It
/// opens nothing, so it needs no read access, only ownership or write
/// access, as the reference does. A signal interruption is retried.
#[cfg(unix)]
pub fn utime_now(path: &std::ffi::CStr) -> io::Result<()> {
    loop {
        // SAFETY: `path` is a borrowed `CStr`, valid and NUL-terminated
        // for the call; a null `times` pointer is the documented request
        // for the current time, and the call writes no memory of this
        // process.
        let status = unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), std::ptr::null(), 0) };
        if status == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Not POSIX: no `access(2)` here (see the unix version).
#[cfg(not(unix))]
pub fn access(_path: &std::ffi::CStr, _mode: AccessMode) -> Option<bool> {
    None
}

/// The name `errno.errorcode` gives the error number `code` (an
/// `io::Error`'s raw OS error), for the errnos the native readers tell
/// apart. Names, not numbers, are what the fixtures record: ELOOP is 62 on
/// macOS and 40 on Linux. Safe code: it compares constants only.
///
/// None is the answer for any code it does not know, never a guessed
/// name. On macOS and Linux it also names every errno both share that
/// CPython raises as plain `OSError` (EMFILE, ENFILE, ENOMEM, EBUSY,
/// EOVERFLOW, EHOSTDOWN and the rest), so a read that fails with one is
/// worded as the reference words it. Left out are the errnos CPython
/// raises as a subclass `PyErr` has no class for (ESRCH, ECHILD,
/// EPIPE, the connection errors, EINPROGRESS, EALREADY), a number that
/// two names share on either platform (EAGAIN and EWOULDBLOCK, EDEADLK
/// and EDEADLOCK on Linux, ENOTSUP and EOPNOTSUPP on Linux), and the
/// names one platform alone has; the fixture generator refuses to record
/// a shared number. The shared list is `ERRNO_NAMES` in
/// `tests/contract/gen_fs_stat.py`, held equal by a native test.
///
/// macOS alone adds EOPNOTSUPP (102 there, ENOTSUP 45: no shared number),
/// what opening a socket answers; Linux answers ENXIO for that open,
/// which is in the shared list. On Linux an EOPNOTSUPP (= ENOTSUP, 95)
/// stays None: a caller sees an OSError with no errno name, the class
/// alone. A fixture shared with Linux records no socket.
#[cfg(unix)]
pub fn errno_name(code: i32) -> Option<&'static str> {
    Some(match code {
        libc::ENOENT => "ENOENT",
        libc::ENOTDIR => "ENOTDIR",
        libc::EISDIR => "EISDIR",
        libc::EACCES => "EACCES",
        libc::EPERM => "EPERM",
        libc::EEXIST => "EEXIST",
        libc::ELOOP => "ELOOP",
        libc::ENAMETOOLONG => "ENAMETOOLONG",
        libc::EIO => "EIO",
        libc::ENXIO => "ENXIO",
        libc::EINVAL => "EINVAL",
        libc::ENOTCONN => "ENOTCONN",
        libc::ESTALE => "ESTALE",
        libc::ETIMEDOUT => "ETIMEDOUT",
        libc::EINTR => "EINTR",
        libc::EBADF => "EBADF",
        libc::EILSEQ => "EILSEQ",
        #[cfg(target_os = "macos")]
        libc::EOPNOTSUPP => "EOPNOTSUPP",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::E2BIG => "E2BIG",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOEXEC => "ENOEXEC",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOMEM => "ENOMEM",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EFAULT => "EFAULT",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOTBLK => "ENOTBLK",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EBUSY => "EBUSY",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EXDEV => "EXDEV",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENODEV => "ENODEV",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENFILE => "ENFILE",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EMFILE => "EMFILE",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOTTY => "ENOTTY",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ETXTBSY => "ETXTBSY",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EFBIG => "EFBIG",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOSPC => "ENOSPC",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ESPIPE => "ESPIPE",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EROFS => "EROFS",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EMLINK => "EMLINK",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EDOM => "EDOM",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ERANGE => "ERANGE",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOTSOCK => "ENOTSOCK",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EDESTADDRREQ => "EDESTADDRREQ",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EMSGSIZE => "EMSGSIZE",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EPROTOTYPE => "EPROTOTYPE",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOPROTOOPT => "ENOPROTOOPT",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EPROTONOSUPPORT => "EPROTONOSUPPORT",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ESOCKTNOSUPPORT => "ESOCKTNOSUPPORT",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EPFNOSUPPORT => "EPFNOSUPPORT",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EAFNOSUPPORT => "EAFNOSUPPORT",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EADDRINUSE => "EADDRINUSE",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EADDRNOTAVAIL => "EADDRNOTAVAIL",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENETDOWN => "ENETDOWN",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENETUNREACH => "ENETUNREACH",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENETRESET => "ENETRESET",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOBUFS => "ENOBUFS",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EISCONN => "EISCONN",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ETOOMANYREFS => "ETOOMANYREFS",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EHOSTDOWN => "EHOSTDOWN",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EHOSTUNREACH => "EHOSTUNREACH",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOTEMPTY => "ENOTEMPTY",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EUSERS => "EUSERS",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EDQUOT => "EDQUOT",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EREMOTE => "EREMOTE",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOLCK => "ENOLCK",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOSYS => "ENOSYS",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EOVERFLOW => "EOVERFLOW",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ECANCELED => "ECANCELED",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EIDRM => "EIDRM",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOMSG => "ENOMSG",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EBADMSG => "EBADMSG",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EMULTIHOP => "EMULTIHOP",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENODATA => "ENODATA",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOLINK => "ENOLINK",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOSR => "ENOSR",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOSTR => "ENOSTR",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EPROTO => "EPROTO",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ETIME => "ETIME",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::ENOTRECOVERABLE => "ENOTRECOVERABLE",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        libc::EOWNERDEAD => "EOWNERDEAD",
        _ => return None,
    })
}

/// Elsewhere an `io::Error`'s raw code is the OS's own (a Windows error
/// code), which is no errno: None.
#[cfg(not(unix))]
pub fn errno_name(_code: i32) -> Option<&'static str> {
    None
}

/// CPython's OSError subclasses for a raw POSIX errno. The filename
/// and strerror belong to the operation that raised it.
#[cfg(unix)]
pub fn python_os_error_class(code: i32) -> &'static str {
    // EAGAIN and EWOULDBLOCK commonly name the same number.
    if [
        libc::EAGAIN,
        libc::EWOULDBLOCK,
        libc::EALREADY,
        libc::EINPROGRESS,
    ]
    .contains(&code)
    {
        return "BlockingIOError";
    }
    match code {
        libc::ECHILD => "ChildProcessError",
        libc::EPIPE | libc::ESHUTDOWN => "BrokenPipeError",
        libc::ECONNABORTED => "ConnectionAbortedError",
        libc::ECONNREFUSED => "ConnectionRefusedError",
        libc::ECONNRESET => "ConnectionResetError",
        libc::EEXIST => "FileExistsError",
        libc::ENOENT => "FileNotFoundError",
        libc::EINTR => "InterruptedError",
        libc::EISDIR => "IsADirectoryError",
        libc::ENOTDIR => "NotADirectoryError",
        libc::EACCES | libc::EPERM => "PermissionError",
        libc::ESRCH => "ProcessLookupError",
        libc::ETIMEDOUT => "TimeoutError",
        _ => "OSError",
    }
}

/// The processor time the calling thread has used so far, in user and
/// kernel mode alike: `clock_gettime(CLOCK_THREAD_CPUTIME_ID)`. Only
/// differences between two readings on the same thread mean anything.
///
/// The test suite's growth claims read it (`tests/timing` of
/// `bettermemory-core`): time the thread waits (on the scheduler while
/// other processes run, on a sleep, on another thread or process, on a
/// device) is not counted, so on a loaded machine it measures the work
/// itself where the wall clock measures the load too.
///
/// None where the clock is refused (the call fails, or answers a value
/// no `Duration` holds).
#[cfg(unix)]
pub fn thread_cpu_time() -> Option<std::time::Duration> {
    // SAFETY: `timespec` holds integers only (on some targets also an
    // integer padding field), for which all-zero bytes are a valid value.
    let mut now: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: `now` is a live `timespec` on this stack, borrowed mutably for
    // the length of the call, and `clock_gettime` writes that struct and no
    // other memory of this process.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
    if status != 0 {
        return None;
    }
    let seconds = u64::try_from(now.tv_sec).ok()?;
    let nanos = u32::try_from(now.tv_nsec)
        .ok()
        .filter(|n| *n < 1_000_000_000)?;
    Some(std::time::Duration::new(seconds, nanos))
}

/// Not POSIX: no thread clock here (Windows has `GetThreadTimes`, which
/// the standard library does not reach), so None, and a caller times by
/// the wall clock.
#[cfg(not(unix))]
pub fn thread_cpu_time() -> Option<std::time::Duration> {
    None
}

/// The size of the buffer the reference hands `F_GETPATH`
/// (`origin_gitfiles._spelled_as_git`: `bytes(1024)`), which is macOS's
/// `MAXPATHLEN`: the kernel writes a path of at most 1,023 bytes and its
/// NUL, and fails with ENOSPC for a longer one.
pub const KERNEL_PATH_BUFFER: usize = 1024;

/// `fcntl.fcntl(fd, fcntl.F_GETPATH, bytes(1024))` up to its first NUL:
/// the path the kernel holds for an open file, each component in the case
/// and Unicode form the directory stores it in. Tried again when a signal
/// interrupts it, as Python's `fcntl` does.
///
/// macOS only: no other platform has `F_GETPATH`, and the reference calls
/// it nowhere else.
#[cfg(target_os = "macos")]
pub fn kernel_path(file: &File) -> io::Result<Vec<u8>> {
    use std::os::fd::AsRawFd;
    let mut buffer = [0u8; KERNEL_PATH_BUFFER];
    loop {
        // SAFETY: `file` is borrowed, so its descriptor is open for the
        // length of the call. `F_GETPATH` writes at most `MAXPATHLEN`
        // (1,024) bytes through the pointer, and `buffer` is 1,024 bytes
        // this frame owns for the length of the call; the call reads no
        // other memory of this process.
        let status = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buffer.as_mut_ptr()) };
        if status != -1 {
            let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
            return Ok(buffer[..end].to_vec());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// `os.strerror(code)` on POSIX: the C library's text for an error
/// number, read with the thread-safe `strerror_r` (CPython calls
/// `strerror`, which gives the same text). Every number has a text:
/// macOS, glibc and musl each write their own for a number they define
/// no error for (`Unknown error: 1000`, `Unknown error 1000`, `No error
/// information`), answering EINVAL beside it. None where the text does
/// not fit the buffer or is no UTF-8, never a cut or guessed one. The
/// texts are the C locale's in both processes: CPython takes `LC_CTYPE`
/// alone from the environment, and a Rust process sets no locale.
#[cfg(unix)]
pub fn strerror(code: i32) -> Option<String> {
    let mut buf = [0u8; 1024];
    // SAFETY: `buf` is a live, writable buffer of the length passed; the
    // XSI `strerror_r` (glibc's `__xpg_strerror_r`, which `libc` links
    // there) writes at most that many bytes into it, its NUL included, and
    // touches no other memory of this process. Any `code` is valid.
    let status = unsafe { libc::strerror_r(code, buf.as_mut_ptr().cast(), buf.len()) };
    if status == libc::ERANGE {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0)?;
    if end == 0 {
        return None;
    }
    String::from_utf8(buf[..end].to_vec()).ok()
}

/// The UCRT and CPython error projections used by physical Windows file operations.
#[cfg(windows)]
pub mod windows_file_error;

/// Elsewhere `os.strerror` is the C runtime's table, which is not
/// ported: None.
#[cfg(not(unix))]
pub fn strerror(_code: i32) -> Option<String> {
    None
}

/// `socket.gethostname()` on POSIX: `gethostname(2)` into a buffer of
/// 1,024 bytes, as CPython's `socket_gethostname` sizes it, the answer
/// cut at its first NUL. `Err` where the call fails (the reference's
/// OSError).
#[cfg(unix)]
pub fn hostname() -> io::Result<Vec<u8>> {
    let mut buf = [0u8; 1024];
    // SAFETY: `buf` is a live, writable buffer of the length passed less
    // one, so the call writes inside it and the last byte stays NUL.
    let status = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) };
    if status < 0 {
        return Err(io::Error::last_os_error());
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Ok(buf[..end].to_vec())
}

/// Not POSIX: the Windows call is not ported; the error is Unsupported.
#[cfg(not(unix))]
pub fn hostname() -> io::Result<Vec<u8>> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// This process's environment as the C library holds it: the bytes of
/// each entry of `environ`, in order, a repeated name and an entry
/// without `=` or with an empty name included. CPython's `os.environ`
/// is built from these entries (`convertenviron`); the standard
/// library's `env::vars_os` drops an entry whose name is empty and splits
/// one that starts with `=` at its second `=`.
///
/// The table is read without the standard library's environment lock,
/// so a variable set by another thread during the call races with it, as
/// a C library `getenv` does against `env::set_var`; a caller reads it
/// where no other thread sets a variable.
#[cfg(unix)]
pub fn environ_entries() -> Vec<Vec<u8>> {
    #[cfg(target_vendor = "apple")]
    // SAFETY: `_NSGetEnviron` takes no argument and answers the address of
    // the process's `environ`, which lives for the whole process.
    let table = unsafe { *libc::_NSGetEnviron() }
        .cast::<*const libc::c_char>()
        .cast_const();
    #[cfg(not(target_vendor = "apple"))]
    let table = {
        extern "C" {
            static environ: *const *const libc::c_char;
        }
        // SAFETY: `environ` is the C library's table, defined for every
        // process; it is read, never written.
        unsafe { environ }
    };
    let mut out = Vec::new();
    if table.is_null() {
        return out;
    }
    let mut at = table;
    loop {
        // SAFETY: `environ` is an array of pointers ended by a null one,
        // and `at` has not passed that null pointer.
        let entry = unsafe { *at };
        if entry.is_null() {
            return out;
        }
        // SAFETY: each pointer of `environ` before the null one is a
        // NUL-ended string that lives while the table holds it.
        out.push(
            unsafe { std::ffi::CStr::from_ptr(entry) }
                .to_bytes()
                .to_vec(),
        );
        // SAFETY: the entry just read was not the null one, so the next
        // slot is inside the table.
        at = unsafe { at.add(1) };
    }
}

/// `BY_HANDLE_FILE_INFORMATION`, as `fileapi.h` lays it out.
#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct ByHandleFileInformation {
    attributes: u32,
    /// Creation, last access and last write: three FILETIMEs.
    times: [u32; 6],
    volume_serial: u32,
    size_high: u32,
    size_low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetFileInformationByHandle(
        file: *mut core::ffi::c_void,
        info: *mut ByHandleFileInformation,
    ) -> i32;
}

/// `os.fstat(fd)`'s `(st_dev, st_ino)` on Windows: the volume serial
/// number and the 64-bit file index `GetFileInformationByHandle` answers
/// for an open file, which name the file while it stays open.
#[cfg(windows)]
pub fn file_index(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    let mut info = ByHandleFileInformation::default();
    // SAFETY: `file` is borrowed, so its handle is open for the length of
    // the call; `info` is a live, writable struct of the layout the call
    // fills, which this frame owns, and the call touches no other memory.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let index = (u64::from(info.index_high) << 32) | u64::from(info.index_low);
    Ok((u64::from(info.volume_serial), index))
}

/// `os.fstat(fd).st_nlink` on Windows: the `nNumberOfLinks`
/// `GetFileInformationByHandle` answers for an open file, the count
/// `os.stat` reports there.
#[cfg(windows)]
pub fn file_links(file: &File) -> io::Result<u32> {
    use std::os::windows::io::AsRawHandle;
    let mut info = ByHandleFileInformation::default();
    // SAFETY: as in `file_index`: the borrowed handle is open for the
    // call and `info` is a live struct of the layout the call fills.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.links)
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LockFile(file: *mut core::ffi::c_void, lo: u32, hi: u32, len_lo: u32, len_hi: u32) -> i32;
    fn UnlockFile(file: *mut core::ffi::c_void, lo: u32, hi: u32, len_lo: u32, len_hi: u32) -> i32;
}

/// `msvcrt.locking(fd, LK_NBLCK, 1)` with the file position at `offset`:
/// `LockFile` on the one byte at `offset`, exclusive and failing at once
/// when any handle (of this process or another) holds it. The CRT's
/// `_locking` makes this same call.
#[cfg(windows)]
pub fn lock_byte(file: &File, offset: u64) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: `file` is borrowed, so its handle is open for the call; the
    // call takes only integers besides it and touches no memory.
    let ok = unsafe {
        LockFile(
            file.as_raw_handle().cast(),
            offset as u32,
            (offset >> 32) as u32,
            1,
            0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `msvcrt.locking(fd, LK_UNLCK, 1)` at `offset`: `UnlockFile` on the
/// byte [`lock_byte`] locked.
#[cfg(windows)]
pub fn unlock_byte(file: &File, offset: u64) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: as for `lock_byte`.
    let ok = unsafe {
        UnlockFile(
            file.as_raw_handle().cast(),
            offset as u32,
            (offset >> 32) as u32,
            1,
            0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `os.kill(pid, 0)`: whether a signal could be sent to `pid`, the
/// error's errno kept (ESRCH: no such process; EPERM: one this user may
/// not signal).
#[cfg(unix)]
pub fn kill_zero(pid: i32) -> io::Result<()> {
    // SAFETY: `kill` takes two integers and reads and writes no memory of
    // this process; signal 0 sends nothing, it only checks.
    let status = unsafe { libc::kill(pid, 0) };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `getuid()`: the real user id of this process.
#[cfg(unix)]
pub fn getuid() -> u32 {
    // SAFETY: `getuid` takes no argument, always succeeds and touches no
    // memory of this process.
    unsafe { libc::getuid() }
}

/// `termios.tcflush(terminal, TCIFLUSH)`: drop what was typed there and not
/// read yet.
#[cfg(unix)]
pub fn drop_typed(terminal: &impl std::os::fd::AsRawFd) -> io::Result<()> {
    // SAFETY: `tcflush` takes a descriptor, which the borrow keeps open, and
    // a number, and touches no memory of this process.
    match unsafe { libc::tcflush(terminal.as_raw_fd(), libc::TCIFLUSH) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(windows)]
pub use console::drop_typed;

/// `subprocess.Popen(..., start_new_session=True)`: the child calls
/// `setsid()` between fork and exec, so it leads a session (and a process
/// group) of its own; a failing `setsid` is the error the spawn reports.
#[cfg(unix)]
pub fn start_new_session(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the forked child before exec; it calls
    // only `setsid`, which is async-signal-safe, and reads `errno` through
    // `last_os_error`, allocating nothing and taking no lock.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

/// Kill `child`, which was started by [`start_new_session`], and all it
/// started that stayed in its process group. One that ended is left alone,
/// since its number can be another's by now.
#[cfg(unix)]
pub fn kill_session(child: &mut std::process::Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    let pid =
        libc::pid_t::try_from(child.id()).map_err(|_| io::Error::from_raw_os_error(libc::ESRCH))?;
    // SAFETY: `kill` takes two integers and touches no memory. The child was
    // not reaped, so its number, and the group's, is still its own.
    if unsafe { libc::kill(-pid, libc::SIGKILL) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `subprocess.Popen(..., close_fds=True)`: the child marks every
/// descriptor from 3 up close-on-exec between fork and exec, so exec
/// leaves it none but its standard streams, a descriptor this process
/// inherited without the flag and a pipe end another thread made in the
/// same moment included. It marks rather than closes, so the spawn's own
/// error pipe keeps working until exec. The bound is read here, before
/// the fork: the highest descriptor `/dev/fd` lists plus 1,024 (room for
/// descriptors other threads open meanwhile, each taking the lowest free
/// number), whatever the soft `RLIMIT_NOFILE`, so a descriptor opened
/// before the limit was lowered is marked too (CPython closes every
/// descriptor `/dev/fd` lists on macOS, and all from 3 up with
/// `close_range` on Linux); 65,536 within the soft limit where nothing
/// lists.
#[cfg(unix)]
pub fn close_fds_on_exec(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    let listed = std::fs::read_dir("/dev/fd").ok().and_then(|dir| {
        dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<i64>().ok())
            .max()
    });
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `getrlimit` writes one `rlimit` into the live local passed
    // and touches no other memory of this process.
    let soft = match unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } {
        0 => i64::try_from(limit.rlim_cur).unwrap_or(i64::MAX),
        _ => i64::MAX,
    };
    let bound = close_bound(listed, soft);
    // SAFETY: the closure runs in the forked child before exec; it calls
    // only `fcntl` with F_GETFD and F_SETFD, which are async-signal-safe,
    // allocates nothing and takes no lock. A number that is no open
    // descriptor answers EBADF and is passed over.
    unsafe {
        cmd.pre_exec(move || {
            for fd in 3..bound {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
                    libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                }
            }
            Ok(())
        });
    }
}

/// `subprocess.Popen(..., close_fds=True)` on POSIX: the child keeps only
/// descriptors 0, 1 and 2 across exec. Between fork and exec every
/// descriptor from 3 up to a bound that lacks `FD_CLOEXEC` is closed; one
/// that has it closes at exec anyway, and is left open until then (the
/// standard library reports a failed exec through such a pipe). The cost
/// follows the descriptors open, not the descriptor limit, which may be
/// unlimited (`ulimit -n unlimited` makes `sysconf(_SC_OPEN_MAX)` 2**63 - 1
/// on macOS), as CPython's own walk does:
/// - Linux and Android: `close_range(3, ~0, CLOSE_RANGE_CLOEXEC)` marks
///   every descriptor from 3 to close at exec (Linux 5.11); where the
///   kernel refuses it, the descriptors `getdents64` lists in
///   `/proc/self/fd` (into a buffer on the stack, as CPython's
///   `_close_open_fds_safe` reads it); where that cannot be opened, the
///   walk below.
/// - Elsewhere, and the last resort on Linux: every descriptor from 3 up
///   to a bound read here, before the fork: `sysconf(_SC_OPEN_MAX)` (256
///   where it is indeterminate) no higher than `getdtablesize()` (the
///   kernel's own ceiling on a new descriptor: macOS clamps it to
///   `kern.maxfilesperproc`; not on Linux, where it is the soft limit), or
///   one past the highest descriptor `/dev/fd` lists, where that is
///   higher (a descriptor opened before the limit was lowered).
#[cfg(unix)]
pub fn close_fds_above_stdio(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    let bound = close_fds_bound();
    // SAFETY: the closure runs in the forked child before exec; it makes
    // only system calls (`close_range`, `open`, `getdents64`, `fcntl`,
    // `close`), which are async-signal-safe, on integers and a buffer on
    // its own stack, allocating nothing and taking no lock.
    unsafe {
        cmd.pre_exec(move || {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            if close_fds_linux() {
                return Ok(());
            }
            close_fds_walk(bound);
            Ok(())
        });
    }
}

/// The bound [`close_fds_on_exec`] marks up to, exclusive: the highest
/// descriptor listed plus 1 and 1,024 more (room for descriptors other
/// threads open between the listing and the fork, each taking the lowest
/// free number), not held to `soft` (a descriptor opened before the soft
/// `RLIMIT_NOFILE` was lowered sits above it); where nothing listed,
/// 65,536 within `soft`. Always from 0 to a C `int`'s largest.
pub fn close_bound(listed: Option<i64>, soft: i64) -> i32 {
    let bound = match listed {
        Some(top) => top.saturating_add(1 + 1_024),
        None => soft.min(65_536),
    };
    // Always in range after the clamp.
    i32::try_from(bound.clamp(0, i64::from(i32::MAX))).unwrap_or(i32::MAX)
}

/// Closes, in the child, every descriptor from 3 to `bound` that lacks
/// `FD_CLOEXEC`.
#[cfg(unix)]
fn close_fds_walk(bound: libc::c_int) {
    for fd in 3..bound {
        close_unless_cloexec(fd);
    }
}

/// Closes `fd` in the child unless it closes at exec anyway.
#[cfg(unix)]
fn close_unless_cloexec(fd: libc::c_int) {
    // SAFETY: `fcntl` and `close` take integers; a descriptor that is not
    // open answers -1 and is left.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags != -1 && flags & libc::FD_CLOEXEC == 0 {
            libc::close(fd);
        }
    }
}

/// `close_range` with `CLOSE_RANGE_CLOEXEC`, else the descriptors listed
/// in `/proc/self/fd`, in the child: whether either ran.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn close_fds_linux() -> bool {
    /// `CLOSE_RANGE_CLOEXEC` of `<linux/close_range.h>`.
    const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
    let low: libc::c_uint = 3;
    // SAFETY: `close_range` takes integers and touches no memory.
    let marked = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            low,
            libc::c_uint::MAX,
            CLOSE_RANGE_CLOEXEC,
        )
    };
    if marked == 0 {
        return true;
    }
    // SAFETY: the path is a NUL-terminated literal.
    let dir = unsafe {
        libc::open(
            c"/proc/self/fd".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if dir == -1 {
        return false;
    }
    let mut buffer = [0u8; 4096];
    loop {
        // SAFETY: `buffer` is a live array of the length given, which the
        // call writes.
        let read =
            unsafe { libc::syscall(libc::SYS_getdents64, dir, buffer.as_mut_ptr(), buffer.len()) };
        let Ok(read) = usize::try_from(read) else {
            break;
        };
        if read == 0 {
            break;
        }
        let mut at = 0;
        // A `linux_dirent64`: d_ino (8 bytes), d_off (8), d_reclen (2),
        // d_type (1), then the NUL-terminated name.
        while at + 19 < read {
            let length = usize::from(u16::from_ne_bytes([buffer[at + 16], buffer[at + 17]]));
            if length == 0 {
                break;
            }
            let mut fd: libc::c_int = 0;
            let mut digits = 0;
            for &byte in &buffer[at + 19..read.min(at + length)] {
                if !byte.is_ascii_digit() {
                    break;
                }
                fd = fd
                    .saturating_mul(10)
                    .saturating_add(libc::c_int::from(byte - b'0'));
                digits += 1;
            }
            if digits > 0 && fd >= 3 && fd != dir {
                close_unless_cloexec(fd);
            }
            at += length;
        }
    }
    // SAFETY: `dir` is the descriptor opened above.
    unsafe { libc::close(dir) };
    true
}

/// The walk's bound, read in the parent: see [`close_fds_above_stdio`].
#[cfg(unix)]
fn close_fds_bound() -> libc::c_int {
    // SAFETY: `sysconf` takes an integer and touches no memory of this
    // process.
    let open_max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    let open_max = if open_max < 0 { 256 } else { open_max };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let open_max = {
        // SAFETY: `getdtablesize` takes nothing and touches no memory.
        let table = unsafe { libc::getdtablesize() };
        if table > 0 {
            open_max.min(libc::c_long::from(table))
        } else {
            open_max
        }
    };
    let listed = std::fs::read_dir("/dev/fd")
        .map(|entries| {
            entries
                .filter_map(|entry| {
                    entry
                        .ok()?
                        .file_name()
                        .to_str()?
                        .parse::<libc::c_long>()
                        .ok()
                })
                .max()
                .map_or(0, |fd| fd.saturating_add(1))
        })
        .unwrap_or(0);
    libc::c_int::try_from(open_max.max(listed)).unwrap_or(libc::c_int::MAX)
}

/// `os.set_inheritable(fd, inheritable)`: `FD_CLOEXEC` cleared or set on
/// the descriptor `file` holds.
#[cfg(unix)]
pub fn set_inheritable(file: &File, inheritable: bool) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is the open descriptor `file` borrows; `fcntl` with
    // F_GETFD and F_SETFD reads and writes only the descriptor's flags.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags == -1 {
        return Err(io::Error::last_os_error());
    }
    let flags = if inheritable {
        flags & !libc::FD_CLOEXEC
    } else {
        flags | libc::FD_CLOEXEC
    };
    // SAFETY: as above.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `os.getsid(pid)`: the session id of process `pid`.
#[cfg(unix)]
pub fn getsid(pid: u32) -> io::Result<u32> {
    let pid = libc::pid_t::try_from(pid).map_err(|_| io::Error::from_raw_os_error(libc::ESRCH))?;
    // SAFETY: `getsid` takes an integer and touches no memory of this
    // process.
    let sid = unsafe { libc::getsid(pid) };
    u32::try_from(sid).map_err(|_| io::Error::last_os_error())
}

/// `os.waitpid(pid, 0)`: waits for child `pid` to exit and reaps it; its
/// raw wait status. A child the standard library started is then gone to
/// its `Child::try_wait`, which answers ECHILD.
#[cfg(unix)]
pub fn waitpid(pid: u32) -> io::Result<i32> {
    let pid = libc::pid_t::try_from(pid).map_err(|_| io::Error::from_raw_os_error(libc::ECHILD))?;
    let mut status: libc::c_int = 0;
    loop {
        // SAFETY: `status` is a live c_int the call writes.
        if unsafe { libc::waitpid(pid, &mut status, 0) } != -1 {
            return Ok(status);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
    fn GetExitCodeProcess(process: *mut core::ffi::c_void, code: *mut u32) -> i32;
}

/// `pid_alive`'s Windows branch: `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,
/// False, pid)`; a null handle is false, a failing `GetExitCodeProcess` is
/// false, else whether the exit code is `STILL_ACTIVE` (259). The handle
/// is closed.
#[cfg(windows)]
pub fn process_still_active(pid: u32) -> bool {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: `OpenProcess` takes integers and touches no memory of this
    // process.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut code: u32 = 0;
    // SAFETY: `handle` is the open process handle just returned and
    // `code` a live u32 the call writes; the handle is closed once, after.
    let active = unsafe { GetExitCodeProcess(handle, &mut code) } != 0 && code == STILL_ACTIVE;
    // SAFETY: as above; nothing uses the handle after this.
    unsafe { CloseHandle(handle) };
    active
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn FindFirstFileW(name: *const u16, data: *mut Win32FindData) -> *mut core::ffi::c_void;
    fn FindClose(handle: *mut core::ffi::c_void) -> i32;
    fn GetFinalPathNameByHandleW(
        file: *mut core::ffi::c_void,
        buf: *mut u16,
        len: u32,
        flags: u32,
    ) -> u32;
    fn GetFullPathNameW(name: *const u16, len: u32, buf: *mut u16, part: *mut *mut u16) -> u32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut core::ffi::c_void,
        disposition: u32,
        flags: u32,
        template: *mut core::ffi::c_void,
    ) -> *mut core::ffi::c_void;
    fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
}

// WIN32_FIND_DATAW. Each FILETIME is two DWORDs, with DWORD alignment.
#[cfg(windows)]
#[repr(C)]
struct Win32FindData {
    attributes: u32,
    creation_time: [u32; 2],
    last_access_time: [u32; 2],
    last_write_time: [u32; 2],
    size_high: u32,
    size_low: u32,
    reserved: [u32; 2],
    name: [u16; 260],
    alternate_name: [u16; 14],
}

/// Return the actual final component, as CPython's nt._findfirstfile does.
#[cfg(windows)]
pub fn find_first_name(path: &[u16]) -> io::Result<Vec<u16>> {
    if path.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
    }
    let mut input = path.to_vec();
    input.push(0);
    let mut data = std::mem::MaybeUninit::<Win32FindData>::zeroed();
    // SAFETY: input is NUL-terminated and data points to a writable WIN32_FIND_DATAW.
    let handle = unsafe { FindFirstFileW(input.as_ptr(), data.as_mut_ptr()) };
    if handle as isize == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful search returned this valid search handle and initialized data.
    let data = unsafe {
        FindClose(handle);
        data.assume_init()
    };
    let len = data
        .name
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(data.name.len());
    Ok(data.name[..len].to_vec())
}

/// Calls `fill(buf, len)` with a buffer of `len` wide characters until
/// the answer fits: the Win32 convention where a call too short answers
/// the length it needs (with its NUL), and 0 on failure.
#[cfg(windows)]
fn wide_answer(mut fill: impl FnMut(&mut [u16]) -> u32) -> io::Result<Vec<u16>> {
    let mut buf = vec![0u16; 260];
    loop {
        let n = fill(&mut buf) as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        if n < buf.len() {
            buf.truncate(n);
            return Ok(buf);
        }
        buf.resize(n, 0);
    }
}

/// `nt._getfinalpathname(path)`: the path passed to `CreateFileW`
/// unchanged, as CPython passes it (no access, no sharing,
/// `OPEN_EXISTING`, `FILE_FLAG_BACKUP_SEMANTICS`, so a folder opens), and
/// `GetFinalPathNameByHandleW` with `VOLUME_NAME_DOS`. The standard
/// library's open is not used: it rewrites a long path into the `\\?\`
/// form, which resolves where CPython meets error 3 or 206 on a host
/// without long-path support. `path` is wide text without a NUL; the
/// error carries the Windows code.
#[cfg(windows)]
pub fn final_path_name(path: &[u16]) -> io::Result<Vec<u16>> {
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let mut name = path.to_vec();
    name.push(0);
    // SAFETY: `name` is NUL-terminated and lives across the call; the
    // security and template arguments may be null.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            0,
            0,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    // INVALID_HANDLE_VALUE is -1.
    if handle as isize == -1 {
        return Err(io::Error::last_os_error());
    }
    let answer = wide_answer(|buf| {
        // SAFETY: `handle` is open until the close below; `buf` is a live,
        // writable buffer of the length passed, which the call writes
        // within.
        unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, 0) }
    });
    // SAFETY: `handle` came from `CreateFileW` above and is closed once.
    unsafe { CloseHandle(handle) };
    answer
}

/// `nt._getfullpathname(path)`: `GetFullPathNameW`. `path` is wide text
/// without a NUL; the error carries the Windows code.
#[cfg(windows)]
pub fn full_path_name(path: &[u16]) -> io::Result<Vec<u16>> {
    let mut name = path.to_vec();
    name.push(0);
    wide_answer(|buf| {
        // SAFETY: `name` is NUL-terminated and lives across the call; `buf`
        // is a live, writable buffer of the length passed; the last
        // argument may be null.
        unsafe {
            GetFullPathNameW(
                name.as_ptr(),
                buf.len() as u32,
                buf.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        }
    })
}

/// `gethostuuid(3)` with a zero timespec, as `machine._darwin_hardware`
/// calls it: the host's 16 bytes, None where the call returns non-zero.
#[cfg(target_os = "macos")]
pub fn gethostuuid() -> Option<[u8; 16]> {
    let mut id = [0u8; 16];
    let wait = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `id` is a live, writable buffer of the 16 bytes the call
    // writes, and `wait` a live timespec it only reads.
    let status = unsafe { libc::gethostuuid(id.as_mut_ptr(), &wait) };
    (status == 0).then_some(id)
}

/// Not macOS: no `gethostuuid`.
#[cfg(not(target_os = "macos"))]
pub fn gethostuuid() -> Option<[u8; 16]> {
    None
}

#[cfg(test)]
mod tests {
    use super::fsync;

    /// macOS answers 16 bytes, the same on each call, not all zero; any
    /// other system answers None.
    #[test]
    fn gethostuuid_answers_the_same_bytes_on_macos_only() {
        let first = super::gethostuuid();
        if cfg!(target_os = "macos") {
            let id = first.expect("gethostuuid on macOS");
            assert_ne!(id, [0u8; 16]);
            assert_eq!(super::gethostuuid(), Some(id));
        } else {
            assert_eq!(first, None);
        }
    }

    /// The thread clock moves with work done on this thread and not while
    /// the thread sleeps or waits on another thread's work.
    #[cfg(unix)]
    #[test]
    fn the_thread_clock_counts_this_threads_work_only() {
        use super::thread_cpu_time;
        use std::hint::black_box;
        use std::time::{Duration, Instant};
        let spin = |d: Duration| {
            let until = Instant::now() + d;
            let mut n = 0u64;
            while Instant::now() < until {
                n = black_box(n.wrapping_add(1));
            }
            n
        };
        // Spun for 100 ms of the wall clock: the thread runs for some of it
        // however loaded the machine is, and for no more than all of it.
        let wall = Instant::now();
        let start = thread_cpu_time().expect("a thread clock on unix");
        black_box(spin(Duration::from_millis(100)));
        let worked = thread_cpu_time().expect("a thread clock") - start;
        let elapsed = wall.elapsed();
        assert!(
            worked > Duration::ZERO && worked <= elapsed + Duration::from_millis(1),
            "{worked:?} of the thread's time in {elapsed:?}"
        );
        let before = thread_cpu_time().expect("a thread clock");
        std::thread::sleep(Duration::from_millis(300));
        std::thread::spawn(move || spin(Duration::from_millis(300)))
            .join()
            .expect("the other thread");
        let waited = thread_cpu_time().expect("a thread clock") - before;
        assert!(
            waited < Duration::from_millis(100),
            "300 ms asleep and 300 ms waiting on another thread moved it {waited:?}"
        );
    }

    #[cfg(not(unix))]
    #[test]
    fn there_is_no_thread_clock_elsewhere() {
        assert_eq!(super::thread_cpu_time(), None);
    }

    /// The kernel's path of an open directory is where it was made, and
    /// a closed-over missing path is an error at the open, not here.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_kernel_names_an_open_directory() {
        use super::kernel_path;
        let made =
            std::env::temp_dir().join(format!("bettermemory-sys-path-{}", std::process::id()));
        std::fs::create_dir(&made).expect("dir");
        let real = std::fs::canonicalize(&made).expect("resolved");
        let dir = std::fs::File::open(&made).expect("open");
        let path = kernel_path(&dir).expect("F_GETPATH");
        assert_eq!(path, real.as_os_str().as_encoded_bytes());
        let root = std::fs::File::open("/").expect("open the root");
        assert_eq!(kernel_path(&root).expect("F_GETPATH"), b"/");
        std::fs::remove_dir(&made).expect("remove");
    }

    /// `access` on this test's own file: the bits as set, a missing path
    /// false. Root reads and writes past the bits, so only the execute
    /// answer (root needs one x bit too) and missing paths are asserted
    /// for any user.
    #[cfg(unix)]
    #[test]
    fn access_answers_by_the_bits() {
        use super::{access, AccessMode};
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("bettermemory-sys-access-{}", std::process::id()));
        std::fs::create_dir(&dir).expect("dir");
        let file = dir.join("f");
        std::fs::write(&file, b"x").expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        let c = |p: &std::path::Path| {
            std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).expect("no NUL")
        };
        let x = AccessMode {
            execute: true,
            ..AccessMode::default()
        };
        let r = AccessMode {
            read: true,
            ..AccessMode::default()
        };
        assert_eq!(access(&c(&file), x), Some(false));
        assert_eq!(access(&c(&file), AccessMode::default()), Some(true));
        assert_eq!(access(&c(&dir.join("missing")), r), Some(false));
        assert_eq!(access(&c(&dir), x), Some(true));
        std::fs::remove_dir_all(&dir).expect("remove");
    }

    /// A file opened non-blocking for appending carries both flags;
    /// `O_NONBLOCK` cleared, the append flag stays; `close` answers 0
    /// for an open file.
    #[cfg(unix)]
    #[test]
    fn status_flags_are_read_and_set_and_a_file_closes() {
        use super::{close, set_status_flags, status_flags, O_NONBLOCK};
        use std::os::unix::fs::OpenOptionsExt;
        let dir =
            std::env::temp_dir().join(format!("bettermemory-sys-flags-{}", std::process::id()));
        std::fs::create_dir(&dir).expect("dir");
        let file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .custom_flags(O_NONBLOCK)
            .open(dir.join("f"))
            .expect("open");
        let flags = status_flags(&file).expect("F_GETFL");
        assert_eq!(flags & O_NONBLOCK, O_NONBLOCK);
        assert_eq!(flags & libc::O_APPEND, libc::O_APPEND);
        set_status_flags(&file, flags & !O_NONBLOCK).expect("F_SETFL");
        assert_eq!(status_flags(&file).expect("F_GETFL"), flags & !O_NONBLOCK);
        close(file).expect("close");
        std::fs::remove_dir_all(&dir).expect("remove");
    }
    use std::io::Write;

    /// `strerror` against CPython 3.13's `os.strerror` of the same
    /// numbers: a named errno, errno 0, a hole in the list where the
    /// platform has one, and numbers past the list, negative ones too
    /// (macOS with CPython 3.13.13; glibc 2.36 and 2.39; musl).
    #[cfg(unix)]
    #[test]
    fn strerror_spells_every_number_as_the_c_library() {
        use super::strerror;
        assert_eq!(
            strerror(libc::ENOENT).as_deref(),
            Some("No such file or directory")
        );
        assert_eq!(strerror(libc::EHOSTDOWN).as_deref(), Some("Host is down"));
        let texts: &[(i32, &str)] = if cfg!(target_os = "macos") {
            &[
                (0, "Undefined error: 0"),
                (1000, "Unknown error: 1000"),
                (-1, "Unknown error: -1"),
                (i32::MAX, "Unknown error: 2147483647"),
            ]
        } else if cfg!(all(target_os = "linux", target_env = "gnu")) {
            &[
                (0, "Success"),
                (41, "Unknown error 41"),
                (1000, "Unknown error 1000"),
                (-1, "Unknown error -1"),
                (i32::MAX, "Unknown error 2147483647"),
            ]
        } else if cfg!(all(target_os = "linux", target_env = "musl")) {
            &[(0, "No error information"), (1000, "No error information")]
        } else {
            &[]
        };
        for &(code, text) in texts {
            assert_eq!(strerror(code).as_deref(), Some(text), "{code}");
        }
    }

    /// Off POSIX nothing is ported: no text for any number.
    #[cfg(not(unix))]
    #[test]
    fn strerror_is_not_ported_elsewhere() {
        assert_eq!(super::strerror(2), None);
    }

    /// Signal 0 reaches this process, not a reaped child (ESRCH), and
    /// pid 1 answers EPERM to a user and success to root.
    #[cfg(unix)]
    #[test]
    fn kill_zero_tells_a_live_pid_from_a_gone_one() {
        use super::{getuid, kill_zero};
        kill_zero(std::process::id() as i32).expect("this process");
        let mut child = std::process::Command::new("true").spawn().expect("spawn");
        let pid = child.id() as i32;
        child.wait().expect("wait");
        let gone = kill_zero(pid).expect_err("a reaped child");
        assert_eq!(gone.raw_os_error(), Some(libc::ESRCH));
        match kill_zero(1) {
            Ok(()) => assert_eq!(getuid(), 0),
            Err(e) => {
                assert_ne!(getuid(), 0);
                assert_eq!(e.raw_os_error(), Some(libc::EPERM));
            }
        }
    }

    /// `getuid` is the owner of a file this process creates.
    #[cfg(unix)]
    #[test]
    fn getuid_owns_a_file_made_here() {
        use std::os::unix::fs::MetadataExt;
        let path =
            std::env::temp_dir().join(format!("bettermemory-sys-uid-{}", std::process::id()));
        std::fs::write(&path, b"x").expect("write");
        let owner = std::fs::metadata(&path).expect("stat").uid();
        std::fs::remove_file(&path).expect("remove");
        assert_eq!(super::getuid(), owner);
    }

    /// A child started in a new session leads it (its session id is its
    /// pid) and this process's session is unchanged.
    #[cfg(unix)]
    #[test]
    fn a_new_session_child_leads_its_own_session() {
        // SAFETY (test): `getsid` takes an integer and touches no memory.
        let before = unsafe { libc::getsid(0) };
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("5");
        super::start_new_session(&mut cmd);
        let mut child = cmd.spawn().expect("spawn");
        let pid = child.id() as i32;
        // SAFETY (test): as above.
        let sid = unsafe { libc::getsid(pid) };
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(sid, pid);
        // SAFETY (test): as above.
        assert_eq!(unsafe { libc::getsid(0) }, before);
        assert_ne!(before, pid);
        assert_eq!(
            super::getsid(std::process::id()).expect("getsid") as i32,
            before
        );
        assert!(super::getsid(u32::MAX).is_err());
    }

    /// A descriptor made inheritable reaches a child unless
    /// `close_fds_above_stdio` closes it; the standard library's own
    /// exec-error pipe stays open (a missing program is still an error of
    /// the spawn).
    #[cfg(unix)]
    #[test]
    fn close_fds_keeps_only_stdio_across_exec() {
        use std::os::unix::io::AsRawFd;
        let file = std::fs::File::open("/dev/null").expect("open");
        super::set_inheritable(&file, true).expect("inheritable");
        let probe = format!("true >&{} 2>/dev/null", file.as_raw_fd());
        let run = |close: bool| {
            let mut cmd = std::process::Command::new("/bin/sh");
            cmd.args(["-c", &probe]);
            if close {
                super::close_fds_above_stdio(&mut cmd);
            }
            cmd.status().expect("spawn").success()
        };
        assert!(run(false), "an inheritable descriptor reaches the child");
        assert!(!run(true), "close_fds closes it");
        let mut missing = std::process::Command::new("/no/such/program");
        super::close_fds_above_stdio(&mut missing);
        let error = missing.spawn().expect_err("a missing program");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        super::set_inheritable(&file, false).expect("not inheritable");
        assert!(!run(false), "a CLOEXEC descriptor does not reach the child");
    }

    /// The cost of `close_fds_above_stdio` follows the descriptors open,
    /// not the limit: with the soft descriptor limit raised to the hard
    /// one (unlimited where the hard one is, as macOS accepts), a spawn
    /// still closes an inheritable descriptor and returns within seconds.
    /// A walk to `sysconf(_SC_OPEN_MAX)` took about 0.13 s at 1,048,576
    /// and minutes at unlimited (2**31 - 1 descriptors after the clamp).
    /// Seen on macOS (hard limit unlimited); on Linux the hard limit of
    /// the machine sets how far this reaches.
    #[cfg(unix)]
    #[test]
    fn close_fds_at_a_raised_limit_takes_no_walk_to_it() {
        use std::os::unix::io::AsRawFd;
        let mut old = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY (test): `old` is a live rlimit the call writes.
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut old) }, 0);
        let raised = libc::rlimit {
            rlim_cur: old.rlim_max,
            rlim_max: old.rlim_max,
        };
        // SAFETY (test): `raised` is a live rlimit the call reads.
        let set = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) };
        let bound = super::close_fds_bound();
        // SAFETY (test): `getdtablesize` takes nothing.
        let table = unsafe { libc::getdtablesize() };
        let file = std::fs::File::open("/dev/null").expect("open");
        super::set_inheritable(&file, true).expect("inheritable");
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", &format!("true >&{} 2>/dev/null", file.as_raw_fd())]);
        super::close_fds_above_stdio(&mut cmd);
        let began = std::time::Instant::now();
        let status = cmd.status();
        let took = began.elapsed();
        // SAFETY (test): `old` is the rlimit read above.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &old) };
        assert!(!status.expect("spawn").success(), "close_fds closes it");
        assert!(
            took < std::time::Duration::from_secs(10),
            "spawn at soft limit {} (set {set}) took {took:?}",
            raised.rlim_cur
        );
        // macOS: under an unlimited soft limit `sysconf(_SC_OPEN_MAX)` is
        // 2**63 - 1 and `getdtablesize` is kern.maxfilesperproc, which
        // bounds the walk (a few descriptors listed above it aside).
        #[cfg(target_os = "macos")]
        if set == 0 && raised.rlim_cur == libc::RLIM_INFINITY {
            assert!(table > 0 && table < libc::c_int::MAX, "{table}");
            assert!(bound < libc::c_int::MAX, "{bound}");
        }
        let _ = (bound, table);
    }

    /// What a child started goes with it, and one that ended is no error.
    #[cfg(unix)]
    #[test]
    fn kill_session_takes_what_the_child_started() {
        use std::io::Read;
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", "sleep 60 & echo up; wait"])
            .stdout(std::process::Stdio::piped());
        super::start_new_session(&mut cmd);
        let mut child = cmd.spawn().expect("spawn");
        let mut out = child.stdout.take().expect("piped");
        let mut up = [0; 3];
        out.read_exact(&mut up).expect("it is up");
        super::kill_session(&mut child).expect("killed");
        // The sleep holds the pipe open for as long as it runs.
        assert_eq!(out.read(&mut up).expect("read"), 0);
        assert!(!child.wait().expect("wait").success());
        super::kill_session(&mut child).expect("nothing to kill");
    }

    /// `waitpid` reaps a child behind the standard library's back.
    #[cfg(unix)]
    #[test]
    fn waitpid_reaps_a_child() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 3"])
            .spawn()
            .expect("spawn");
        let status = super::waitpid(child.id()).expect("waitpid");
        assert!(libc::WIFEXITED(status));
        assert_eq!(libc::WEXITSTATUS(status), 3);
        let error = child.try_wait().expect_err("reaped already");
        assert_eq!(error.raw_os_error(), Some(libc::ECHILD));
    }

    /// This process is still active; pid 0 (the idle process, which
    /// `OpenProcess` refuses) is not.
    #[cfg(windows)]
    #[test]
    fn this_process_is_still_active() {
        assert!(super::process_still_active(std::process::id()));
        assert!(!super::process_still_active(0));
    }

    #[test]
    fn a_written_file_and_its_directory_sync() {
        let dir = std::env::temp_dir().join(format!("bettermemory-sys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("f");
        let mut file = std::fs::File::create(&path).expect("create");
        file.write_all(b"x").expect("write");
        fsync(&file).expect("fsync a file");
        drop(file);
        // A handle opened for reading, and a directory: `fsync(2)` takes
        // both. `FlushFileBuffers` wants write access ("Access is denied"
        // on the Windows runner), and no caller syncs such a handle there.
        #[cfg(unix)]
        {
            let read_only = std::fs::File::open(&path).expect("open");
            fsync(&read_only).expect("fsync a file opened for reading");
            fsync(&std::fs::File::open(&dir).expect("open dir")).expect("fsync a directory");
        }
        std::fs::remove_dir_all(&dir).expect("remove");
    }
}

#[cfg(unix)]
mod passwd;
#[cfg(unix)]
pub use passwd::account_home;

#[cfg(any(windows, test))]
mod known_folder;
#[cfg(windows)]
pub use known_folder::{local_app_data, WindowsFolderError};
