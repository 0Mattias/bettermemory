//! How a client starts a daemon (`_daemon_client.py` 816-1035): the
//! child's environment (`daemon_process_env`, `_pin_keys_dir`),
//! `enter_state_dir`, the spawn (`_spawn`, `start_daemon`, `_open_log`,
//! `Started`) and `DaemonExited` with `_last_log_line`. Effects are
//! arguments: paths resolve over [`Paths`], the state folder is made
//! owner-only through [`StateFs`], the log goes through [`LogFs`], the
//! child through [`Launch`] and this process's environment and folder
//! through [`ProcessEnv`]. The program and its leading arguments are the
//! caller's (the reference's `[sys.executable, "-m", "bettermemory"]`).
//! The Windows flavour declines: `fsdata` does not port `ntpath.realpath`
//! (ENG-124).

use crate::commit_anchors::{expanduser, Failure, PathHost};
use crate::daemon_state::{
    file_for, Host, StateError, StateFile, StateFs, KEYS_DIR_ENV, PATH_ENVS, STATE_DIR_ENV,
    STORE_DIR_ENV,
};
use crate::difflib::splitline_slices;
use crate::fsdata::realpath::{realpath, Unresolved};
use crate::fsdata::{Flavour, Fs, Numbered, OsError, PyErr};
use crate::gitfile_rule::follow::fsencode;
use crate::gitsystem::answers::fsdecode;
use crate::gitsystem::ask::SCRUBBED_ENV;
use crate::pyvalue::PyStr;
use crate::unicode::{cps, is_space};
use crate::verify_anchoring::attest::pure_text;
use crate::verify_candidates::scan::UserLookup;

const SLASH: u32 = b'/' as u32;
const TILDE: u32 = b'~' as u32;
const DOT: u32 = b'.' as u32;

/// `_LOG_TAIL_BYTES`: the most of a child's log read back.
pub const LOG_TAIL_BYTES: u64 = 1 << 16;
/// The most code points of the log line `_last_log_line` answers.
pub const LOG_LINE_CODE_POINTS: usize = 500;
/// `subprocess.CREATE_NEW_PROCESS_GROUP | subprocess.DETACHED_PROCESS`.
pub const WINDOWS_DETACHED_FLAGS: u32 = 0x0000_0200 | 0x0000_0008;

/// An environment: a `dict[str, str]`'s items in their order.
pub type Environ = Vec<(PyStr, PyStr)>;

/// Where a path is resolved: daemon_state's [`Host`] (the file system,
/// its flavour, `os.getcwd()`), the home `~` names (`$HOME`, else the
/// running user's password entry; None where neither is known) and
/// `pwd.getpwnam`.
pub struct Paths<'a, 'b, F: Fs + ?Sized> {
    pub host: Host<'a, F>,
    pub home: Option<&'a [u32]>,
    pub lookup: &'a mut UserLookup<'b>,
}

/// `str(Path(text).expanduser())` under POSIX: a first segment `~` or
/// `~name` that stays unexpanded is RuntimeError; a `~name` that cannot
/// be encoded is UnicodeEncodeError, one holding a NUL ValueError.
fn expand<F: Fs + ?Sized>(paths: &mut Paths<'_, '_, F>, text: &[u32]) -> Result<PyStr, StateError> {
    if paths.host.flavour == Flavour::Windows {
        return Err(StateError::NotPorted);
    }
    let path = pure_text(Flavour::Posix, text).map_err(|_| StateError::NotPorted)?;
    if path.first() != Some(&TILDE) {
        return Ok(path);
    }
    let end = path.iter().position(|&c| c == SLASH).unwrap_or(path.len());
    // `pwd.getpwnam(name)` encodes the name before it looks for a NUL.
    if end > 1 && fsencode(&path[1..end]).is_none() {
        return Err(StateError::Encode);
    }
    let host = PathHost {
        nt: false,
        cwd: Ok(Vec::new()),
    };
    let mut homedir =
        expanduser(&path[..end], &host, paths.home, paths.lookup).map_err(|e| match e {
            Failure::Value => StateError::Value,
            _ => StateError::NotPorted,
        })?;
    if homedir.first() == Some(&TILDE) {
        return Err(StateError::NoHome);
    }
    // `_from_parsed_parts`: the home's parts, then the rest's.
    let skip = usize::from(homedir.last() == Some(&SLASH));
    homedir.extend_from_slice(path.get(end + skip..).unwrap_or_default());
    pure_text(Flavour::Posix, &homedir).map_err(|_| StateError::NotPorted)
}

/// `str(Path(path).resolve())`: `os.path.realpath(strict=False)` as
/// 3.13.13 spells it. `os.lstat` meets the components in order, and the
/// first it cannot take raises: UnicodeEncodeError where it cannot be
/// encoded, else ValueError where it holds a NUL.
fn resolve<F: Fs + ?Sized>(host: &Host<'_, F>, path: &[u32]) -> Result<PyStr, StateError> {
    for part in path.split(|&c| c == SLASH) {
        if fsencode(part).is_none() {
            return Err(StateError::Encode);
        }
        if part.contains(&0) {
            return Err(StateError::Value);
        }
    }
    let encoded = fsencode(path).ok_or(StateError::Encode)?;
    let real = realpath(host.fs, host.flavour, &encoded, host.cwd).map_err(|e| match e {
        Unresolved::Raised(PyErr::Value) => StateError::Value,
        Unresolved::Raised(class) => StateError::Os(OsError::of_class(class)),
        Unresolved::NotPorted => StateError::NotPorted,
    })?;
    let text = fsdecode(Flavour::Posix, &real).map_err(|_| StateError::NotPorted)?;
    pure_text(Flavour::Posix, &text).map_err(|_| StateError::NotPorted)
}

/// `os.path.join(a, b)` over code points, `b` relative.
fn join(a: &[u32], b: &[u32]) -> PyStr {
    let mut out = a.to_vec();
    if !out.is_empty() && out.last() != Some(&SLASH) {
        out.push(SLASH);
    }
    out.extend_from_slice(b);
    out
}

/// Where the last component of a spelled path starts, None where the path
/// has none (a root, or `.`).
fn last_component(path: &[u32]) -> Option<usize> {
    let start = path.iter().rposition(|&c| c == SLASH).map_or(0, |i| i + 1);
    (start < path.len() && path != [DOT]).then_some(start)
}

/// `str(Path(path).parent)` of a spelled path.
fn parent(path: &[u32]) -> PyStr {
    match last_component(path) {
        None => path.to_vec(),
        Some(0) => vec![DOT],
        Some(start) => {
            let lead = path.iter().take_while(|&&c| c == SLASH).count();
            path[..(start - 1).max(lead)].to_vec()
        }
    }
}

/// `_pin_keys_dir(value)`: `Path(value).expanduser().absolute()`, resolved
/// whole where its name is `""`, `"."` or `".."`, else its parent resolved
/// and the name joined on, so a keys folder that is a link stays the link.
pub fn pin_keys_dir<F: Fs + ?Sized>(
    paths: &mut Paths<'_, '_, F>,
    value: &[u32],
) -> Result<PyStr, StateError> {
    let path = expand(paths, value)?;
    let path = if path.first() == Some(&SLASH) {
        path
    } else {
        let cwd = fsdecode(Flavour::Posix, paths.host.cwd).map_err(|_| StateError::NotPorted)?;
        pure_text(Flavour::Posix, &join(&cwd, &path)).map_err(|_| StateError::NotPorted)?
    };
    match last_component(&path) {
        Some(start) if path[start..] != [DOT, DOT] => {
            let base = resolve(&paths.host, &parent(&path))?;
            Ok(join(&base, &path[start..]))
        }
        _ => resolve(&paths.host, &path),
    }
}

/// `env.get(name)`.
fn get<'e>(env: &'e [(PyStr, PyStr)], name: &[u32]) -> Option<&'e PyStr> {
    env.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

/// `env[name] = value`: an existing key keeps its place, a new one is
/// appended.
fn set(env: &mut Environ, name: &[u32], value: PyStr) {
    match env.iter_mut().find(|(k, _)| k == name) {
        Some(slot) => slot.1 = value,
        None => env.push((name.to_vec(), value)),
    }
}

/// `daemon_process_env(env, state_dir=..., store_path=...)`: a copy of
/// `env` in its order without the names of [`SCRUBBED_ENV`], which name one
/// repository while a daemon serves every one; `BETTERMEMORY_DIR` set to `str(Path(store_path).parent)`
/// where absent or empty; each of [`PATH_ENVS`] that is set and non-empty
/// made absolute (the keys folder through [`pin_keys_dir`], the store
/// folder `Path(value).expanduser().resolve()`); then
/// `BETTERMEMORY_STATE_DIR` set to the state folder, expanded and resolved.
pub fn daemon_process_env<F: Fs + ?Sized>(
    paths: &mut Paths<'_, '_, F>,
    env: &[(PyStr, PyStr)],
    state_dir: &[u32],
    store_path: &[u32],
) -> Result<Environ, StateError> {
    if paths.host.flavour == Flavour::Windows {
        return Err(StateError::NotPorted);
    }
    let scrubbed: Vec<PyStr> = SCRUBBED_ENV.iter().map(|name| cps(name)).collect();
    let mut pinned: Environ = env
        .iter()
        .filter(|(name, _)| !scrubbed.contains(name))
        .cloned()
        .collect();
    let store_dir = cps(STORE_DIR_ENV);
    if get(&pinned, &store_dir).is_none_or(Vec::is_empty) {
        let spelled = pure_text(Flavour::Posix, store_path).map_err(|_| StateError::NotPorted)?;
        set(&mut pinned, &store_dir, parent(&spelled));
    }
    for name in PATH_ENVS {
        let name = cps(name);
        let Some(value) = get(&pinned, &name).filter(|v| !v.is_empty()).cloned() else {
            continue;
        };
        let pinned_value = if name == cps(KEYS_DIR_ENV) {
            pin_keys_dir(paths, &value)?
        } else {
            pinned_path(paths, &value)?
        };
        set(&mut pinned, &name, pinned_value);
    }
    let state_dir = pinned_path(paths, state_dir)?;
    set(&mut pinned, &cps(STATE_DIR_ENV), state_dir);
    Ok(pinned)
}

/// `Path(text).expanduser().resolve()`.
fn pinned_path<F: Fs + ?Sized>(
    paths: &mut Paths<'_, '_, F>,
    text: &[u32],
) -> Result<PyStr, StateError> {
    let expanded = expand(paths, text)?;
    resolve(&paths.host, &expanded)
}

/// The state folder expanded, resolved and made or healed owner-only.
fn own_state_dir<F: Fs + ?Sized, S: StateFs>(
    paths: &mut Paths<'_, '_, F>,
    sfs: &mut S,
    state_dir: &[u32],
) -> Result<PyStr, StateError> {
    let state_dir = pinned_path(paths, state_dir)?;
    let bytes = fsencode(&state_dir).ok_or(StateError::Encode)?;
    sfs.owner_only_dir(&bytes).map_err(StateError::Os)?;
    Ok(state_dir)
}

/// This process's environment and working folder.
pub trait ProcessEnv {
    /// `os.environ`'s items in their order.
    fn environ(&self) -> Environ;
    /// `os.environ[name] = value`.
    fn set(&mut self, name: &[u32], value: &[u32]) -> Result<(), OsError>;
    /// `del os.environ[name]`.
    fn unset(&mut self, name: &[u32]) -> Result<(), OsError>;
    /// `os.chdir(path)`.
    fn chdir(&mut self, path: &[u32]) -> Result<(), OsError>;
}

/// `enter_state_dir(state_dir, store_path)`: the state folder expanded and
/// resolved, made or healed owner-only, this environment updated with
/// [`daemon_process_env`] of itself (a name it left out removed, then
/// every key it answers set, in its order), then the process moved there; the folder is answered.
pub fn enter_state_dir<F: Fs + ?Sized, S: StateFs, P: ProcessEnv>(
    paths: &mut Paths<'_, '_, F>,
    sfs: &mut S,
    process: &mut P,
    state_dir: &[u32],
    store_path: &[u32],
) -> Result<PyStr, StateError> {
    let state_dir = own_state_dir(paths, sfs, state_dir)?;
    let found = process.environ();
    let pinned = daemon_process_env(paths, &found, &state_dir, store_path)?;
    for (name, _) in &found {
        if get(&pinned, name).is_none() {
            process.unset(name).map_err(StateError::Os)?;
        }
    }
    for (name, value) in &pinned {
        process.set(name, value).map_err(StateError::Os)?;
    }
    process.chdir(&state_dir).map_err(StateError::Os)?;
    Ok(state_dir)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogStat {
    pub uid: u32,
    pub mode: u32,
    pub size: u64,
}

/// The log's calls.
pub trait LogFs {
    type Handle;
    /// `os.open(path, O_WRONLY | O_CREAT | O_APPEND | O_BINARY, 0o600)`.
    fn open_append(&mut self, path: &[u8]) -> Result<Self::Handle, OsError>;
    /// `os.fstat(fd)`.
    fn fstat(&mut self, handle: &Self::Handle) -> Result<LogStat, OsError>;
    /// `os.fchmod(fd, mode)`.
    fn fchmod(&mut self, handle: &Self::Handle, mode: u32) -> Result<(), OsError>;
    /// The handle's `close()`.
    fn close(&mut self, handle: Self::Handle) -> Result<(), OsError>;
    /// `open(path, "rb")`, `os.fstat`'s size, a seek to `start(size)` and
    /// the rest read.
    fn read_tail(&mut self, path: &[u8], start: &dyn Fn(u64) -> u64) -> Result<Vec<u8>, OsError>;
}

/// `_open_log(path)`: opened for append, made 0o600; off Windows, a log
/// `uid` owns that carries any of 0o077 is narrowed to 0o600 through the
/// handle, an error of the fstat or the fchmod ignored; a log another
/// account owns is left.
pub fn open_log<L: LogFs>(
    logs: &mut L,
    win32: bool,
    uid: impl FnOnce() -> u32,
    path: &[u8],
) -> Result<L::Handle, OsError> {
    let handle = logs.open_append(path)?;
    if !win32 {
        if let Ok(found) = logs.fstat(&handle) {
            if found.uid == uid() && found.mode & 0o077 != 0 {
                let _ = logs.fchmod(&handle, 0o600);
            }
        }
    }
    Ok(handle)
}

/// Where one of the child's standard streams goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    /// `subprocess.DEVNULL`.
    Null,
    /// The log's handle.
    Log,
    /// `subprocess.STDOUT`: where stdout goes.
    Stdout,
}

/// `subprocess.Popen`'s keyword arguments besides the command, the
/// environment and the folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChildOptions {
    pub stdin: Stream,
    pub stdout: Stream,
    pub stderr: Stream,
    pub close_fds: bool,
    /// `start_new_session`, on POSIX.
    pub new_session: bool,
    /// `creationflags`, on Windows.
    pub windows_flags: u32,
}

/// Starts the child: `subprocess.Popen` with exactly `env`, `cwd` and
/// `options`, the log the handle a [`Stream::Log`] names.
pub trait Launch<Log> {
    /// The child's pid.
    fn spawn(
        &mut self,
        argv: &[PyStr],
        env: &[(PyStr, PyStr)],
        cwd: &[u32],
        log: &Log,
        options: &ChildOptions,
    ) -> std::io::Result<u32>;
    /// `os.getuid()`.
    fn uid(&self) -> u32;
    /// `sys.platform == "win32"`.
    fn win32(&self) -> bool {
        cfg!(windows)
    }
}

pub struct SpawnRequest<'a> {
    pub state_dir: &'a [u32],
    pub store_path: &'a [u32],
    pub port: Option<u16>,
    /// The child's environment before pinning; None: this process's.
    pub env: Option<&'a [(PyStr, PyStr)]>,
    /// The program and its leading arguments, before `up --foreground`.
    pub program: &'a [PyStr],
}

/// `Started`: the child's pid, its log and the log's size before it
/// started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Started {
    pub pid: u32,
    pub log: PyStr,
    pub log_offset: u64,
}

/// `_spawn(state_dir, store_path, port=..., env=...)`.
pub fn spawn<F, S, L, X, P>(
    paths: &mut Paths<'_, '_, F>,
    sfs: &mut S,
    logs: &mut L,
    launch: &mut X,
    process: &P,
    request: &SpawnRequest<'_>,
) -> Result<Started, StateError>
where
    F: Fs + ?Sized,
    S: StateFs,
    L: LogFs,
    X: Launch<L::Handle>,
    P: ProcessEnv,
{
    let state_dir = own_state_dir(paths, sfs, request.state_dir)?;
    let source = match request.env {
        Some(env) => env.to_vec(),
        None => process.environ(),
    };
    let child_env = daemon_process_env(paths, &source, &state_dir, request.store_path)?;
    let mut argv = request.program.to_vec();
    argv.extend([cps("up"), cps("--foreground")]);
    if let Some(port) = request.port {
        argv.extend([cps("--port"), cps(&port.to_string())]);
    }
    let log = file_for(&paths.host, &state_dir, request.store_path, StateFile::Log)?;
    let log_bytes = fsencode(&log).ok_or(StateError::Encode)?;
    let win32 = launch.win32();
    let handle = open_log(logs, win32, || launch.uid(), &log_bytes).map_err(StateError::Os)?;
    let options = ChildOptions {
        stdin: Stream::Null,
        stdout: Stream::Log,
        stderr: Stream::Stdout,
        close_fds: true,
        new_session: !win32,
        windows_flags: if win32 { WINDOWS_DETACHED_FLAGS } else { 0 },
    };
    let started = logs
        .fstat(&handle)
        .map_err(StateError::Os)
        .and_then(|found| {
            let pid = launch.spawn(&argv, &child_env, &state_dir, &handle, &options);
            pid.map(|pid| (pid, found.size))
                .map_err(|e| StateError::Os(io(&e)))
        });
    logs.close(handle).map_err(StateError::Os)?;
    let (pid, log_offset) = started?;
    Ok(Started {
        pid,
        log,
        log_offset,
    })
}

/// `start_daemon(...)`: the pid [`spawn`] started.
pub fn start_daemon<F, S, L, X, P>(
    paths: &mut Paths<'_, '_, F>,
    sfs: &mut S,
    logs: &mut L,
    launch: &mut X,
    process: &P,
    request: &SpawnRequest<'_>,
) -> Result<u32, StateError>
where
    F: Fs + ?Sized,
    S: StateFs,
    L: LogFs,
    X: Launch<L::Handle>,
    P: ProcessEnv,
{
    spawn(paths, sfs, logs, launch, process, request).map(|started| started.pid)
}

/// `_last_log_line(started)`: the log read from `max(offset, size -
/// 65,536)`, decoded as UTF-8 with replacement, its last line
/// (`str.splitlines`) whose `strip()` is not empty, stripped and cut to
/// 500 code points; None where there is none or any OSError is raised.
/// A path that cannot be encoded or holds a NUL raises, as `open` does.
pub fn last_log_line<L: LogFs>(
    logs: &mut L,
    started: &Started,
) -> Result<Option<PyStr>, StateError> {
    let path = fsencode(&started.log).ok_or(StateError::Encode)?;
    let offset = started.log_offset;
    let start = |size: u64| offset.max(size.saturating_sub(LOG_TAIL_BYTES));
    let tail = match logs.read_tail(&path, &start) {
        Ok(tail) => tail,
        Err(e) if e.class == PyErr::Value => return Err(StateError::Value),
        Err(_) => return Ok(None),
    };
    let text = cps(&String::from_utf8_lossy(&tail));
    let lines: Vec<&[u32]> = splitline_slices(&text).collect();
    Ok(lines.into_iter().rev().find_map(|line| {
        let start = line.iter().position(|&c| !is_space(c))?;
        let end = line.iter().rposition(|&c| !is_space(c))? + 1;
        Some(line[start..end.min(start + LOG_LINE_CODE_POINTS)].to_vec())
    }))
}

/// `DaemonExited`: the daemon a client started exited before any daemon
/// answered. `store_path` and `log` are spelled as `str()` spells them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonExited {
    pub store_path: PyStr,
    pub status: i64,
    pub error: Option<PyStr>,
    pub log: PyStr,
}

impl DaemonExited {
    /// The exception's message: the reason `": {error}"` where `error` is
    /// not empty.
    pub fn message(&self) -> PyStr {
        let mut out = cps("the daemon started for ");
        out.extend_from_slice(&self.store_path);
        out.extend(cps(&format!(
            " exited with status {} before it answered",
            self.status
        )));
        if let Some(error) = self.error.as_ref().filter(|e| !e.is_empty()) {
            out.extend(cps(": "));
            out.extend_from_slice(error);
        }
        out.extend(cps(" (log "));
        out.extend_from_slice(&self.log);
        out.push(u32::from(b')'));
        out
    }
}

/// A path's bytes as the machine's path; ValueError where it holds a NUL,
/// as `open` raises.
fn native(path: &[u8]) -> Result<std::path::PathBuf, OsError> {
    if path.contains(&0) {
        return Err(OsError::value());
    }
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

/// The machine's [`LogFs`].
#[derive(Clone, Copy, Debug, Default)]
pub struct StdLogFs;

impl LogFs for StdLogFs {
    type Handle = std::fs::File;

    fn open_append(&mut self, path: &[u8]) -> Result<std::fs::File, OsError> {
        let mut options = std::fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(native(path)?).map_err(|e| io(&e))
    }

    fn fstat(&mut self, handle: &std::fs::File) -> Result<LogStat, OsError> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let found = handle.metadata().map_err(|e| io(&e))?;
        #[cfg(unix)]
        let (uid, mode) = (found.uid(), found.mode());
        #[cfg(not(unix))]
        let (uid, mode) = (0, 0);
        let size = found.len();
        Ok(LogStat { uid, mode, size })
    }

    fn fchmod(&mut self, handle: &std::fs::File, mode: u32) -> Result<(), OsError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            handle
                .set_permissions(std::fs::Permissions::from_mode(mode))
                .map_err(|e| io(&e))
        }
        #[cfg(not(unix))]
        {
            let _ = (handle, mode);
            Ok(())
        }
    }

    fn close(&mut self, handle: std::fs::File) -> Result<(), OsError> {
        bettermemory_sys::close(handle).map_err(|e| io(&e))
    }

    fn read_tail(&mut self, path: &[u8], start: &dyn Fn(u64) -> u64) -> Result<Vec<u8>, OsError> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(native(path)?).map_err(|e| io(&e))?;
        let size = file.metadata().map_err(|e| io(&e))?.len();
        file.seek(SeekFrom::Start(start(size)))
            .map_err(|e| io(&e))?;
        let mut out = Vec::new();
        file.read_to_end(&mut out).map_err(|e| io(&e))?;
        Ok(out)
    }
}

/// The machine's [`ProcessEnv`]: `std::env`. Setting a variable while
/// another thread reads the environment races in the C library; the
/// daemon enters its state folder on its single-threaded start path,
/// before any thread is started.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdProcessEnv;

/// A text as the machine's string; ValueError where `os.environ` or
/// `os.chdir` refuse it (a NUL, or a lone surrogate that cannot be
/// encoded, whose UnicodeEncodeError is a ValueError).
pub(crate) fn os_string(text: &[u32]) -> Result<std::ffi::OsString, OsError> {
    if text.contains(&0) {
        return Err(OsError::value());
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(
            fsencode(text).ok_or_else(OsError::value)?,
        ))
    }
    #[cfg(not(unix))]
    {
        use std::os::windows::ffi::OsStringExt;
        let mut wide = Vec::with_capacity(text.len());
        for &c in text {
            match char::from_u32(c) {
                Some(ch) => wide.extend_from_slice(ch.encode_utf16(&mut [0; 2])),
                None => wide.push(u16::try_from(c).map_err(|_| OsError::value())?),
            }
        }
        Ok(std::ffi::OsString::from_wide(&wide))
    }
}

/// `os.environ` built from the environment's entries as CPython's
/// `convertenviron` builds it: each entry split at its first `=` (an
/// entry without one left out, so one that starts with `=` has the empty
/// name), and of a name given more than once the first value kept
/// (`PyDict_SetDefault`).
pub fn environ_of(entries: impl IntoIterator<Item = (PyStr, PyStr)>) -> Environ {
    let mut out: Environ = Vec::new();
    for (name, value) in entries {
        if get(&out, &name).is_none() {
            out.push((name, value));
        }
    }
    out
}

/// One entry of the C library's environment, split at its first `=`;
/// None where it has none.
#[cfg(unix)]
fn entry_of(entry: &[u8]) -> Option<(PyStr, PyStr)> {
    let at = entry.iter().position(|&b| b == b'=')?;
    Some((
        crate::gitsystem::record::surrogateescape(&entry[..at]),
        crate::gitsystem::record::surrogateescape(&entry[at + 1..]),
    ))
}

impl ProcessEnv for StdProcessEnv {
    fn environ(&self) -> Environ {
        #[cfg(unix)]
        {
            environ_of(
                bettermemory_sys::environ_entries()
                    .iter()
                    .filter_map(|entry| entry_of(entry)),
            )
        }
        #[cfg(not(unix))]
        {
            environ_of(
                std::env::vars_os()
                    .map(|(k, v)| (crate::fsutil::fsdecode(&k), crate::fsutil::fsdecode(&v))),
            )
        }
    }

    /// `os.putenv` as `os.environ[name] = value` calls it: the name and
    /// the value encoded and refused with a NUL (ValueError), then a name
    /// holding `=` refused (ValueError); on POSIX an empty name reaches
    /// `setenv`, which refuses it with EINVAL (OSError), on Windows it is
    /// ValueError.
    fn set(&mut self, name: &[u32], value: &[u32]) -> Result<(), OsError> {
        let name_os = os_string(name)?;
        let value_os = os_string(value)?;
        if name.contains(&u32::from(b'=')) {
            return Err(OsError::value());
        }
        if name.is_empty() {
            return Err(if cfg!(unix) {
                OsError::new(PyErr::Os, "EINVAL")
            } else {
                OsError::value()
            });
        }
        std::env::set_var(name_os, value_os);
        Ok(())
    }

    /// `os.unsetenv` as `del os.environ[name]` calls it, with the names
    /// [`Self::set`] refuses refused.
    fn unset(&mut self, name: &[u32]) -> Result<(), OsError> {
        let name_os = os_string(name)?;
        if name.is_empty() || name.contains(&u32::from(b'=')) {
            return Err(OsError::value());
        }
        std::env::remove_var(name_os);
        Ok(())
    }

    fn chdir(&mut self, path: &[u32]) -> Result<(), OsError> {
        std::env::set_current_dir(os_string(path)?).map_err(|e| io(&e))
    }
}
