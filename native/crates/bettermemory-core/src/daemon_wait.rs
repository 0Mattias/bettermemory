//! How a client waits for its store's daemon (`_daemon_client.py` 196,
//! 1038-1190 but `held_lock_reason`, 1285-1297): `_answering`, the
//! session's versions and the restart warning (`_session_version`),
//! `wait_for_daemon`, `start_and_wait`, `_held_elsewhere` and
//! `_lock_free`; and the machine's child launcher ([`StdLaunch`]), which
//! starts the daemon in a session of its own and answers `Popen.poll()`.
//!
//! Effects are arguments ([`Client`]): the state file through
//! `daemon_state::StateFs` over a [`Host`], the health probe through
//! `daemon_proof::Probe`, the nonce's bytes, the clock through
//! `daemon_lock::Clock`, the lock files through `LockFs`, the child
//! through [`Children`] and the spawn the caller hands in, the log through
//! `LogFs`. The module's two globals are a [`SessionVersions`] the caller
//! owns, and the warning is answered as its line: emitting it is the
//! caller's, as for `daemon_proof::warn_foreign`.

use std::collections::{HashMap, HashSet};

use crate::daemon_lock::{release_lock, try_lock, Clock, LockFs};
use crate::daemon_proof::{identify, Probe, Raise, HOST, IDENTIFY_TIMEOUT};
#[cfg(unix)]
use crate::daemon_spawn::Stream;
use crate::daemon_spawn::{
    last_log_line, spawn, ChildOptions, DaemonExited, Launch, LogFs, Paths, ProcessEnv,
    SpawnRequest, Started, StdLogFs,
};
use crate::daemon_state::{
    file_for, read_state, Host, StateError, StateFile, StateFs, DAEMON_HELD_STATUS, POLL_SECONDS,
};
use crate::fsdata::{Fs, Numbered};
use crate::gitfile_rule::follow::fsencode;
use crate::pyvalue::{py_str_limited, PyError, PyStr, PyValue};
use crate::unicode::cps;

/// What the waits ask of the client's machine.
pub struct Client<'c, 'h, F: Fs + ?Sized, S: StateFs> {
    /// Where the state file's name is derived and a lock file is looked
    /// for (`os.path.exists`).
    pub host: Host<'h, F>,
    pub sfs: &'c mut S,
    /// `health`, which `identify` asks.
    pub probe: &'c mut dyn Probe,
    /// The 16 bytes of each `identify`'s nonce (`secrets.token_hex(16)`);
    /// `daemon_proof::system_random` is the machine's.
    pub random: &'c mut dyn FnMut() -> std::io::Result<[u8; 16]>,
    pub clock: &'c mut dyn Clock,
    pub versions: &'c mut SessionVersions,
}

/// `_SESSION_VERSIONS` and `_RESTART_TOLD`: for each store, as its state
/// file names it, the version of the first daemon this process used, and
/// the versions found since that a restart was told for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionVersions {
    pub began: HashMap<PyStr, PyStr>,
    pub told: HashSet<(PyStr, PyStr)>,
}

/// The restart warning `_session_version` logs at WARNING on the logger
/// `bettermemory._daemon_client`: its line, or the class `msg % args`
/// raised, which `logging` reports in place of the line and never raises.
pub type Warning = Result<PyStr, PyError>;

/// A daemon that answered and proved itself: its state, and the restart
/// warning finding it gave, if any.
#[derive(Debug, PartialEq)]
pub struct Answered {
    pub state: PyValue,
    pub warning: Option<Warning>,
}

/// What escapes the waits, by the reference's class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitError {
    /// The state file's, a lock's, the log's or the spawn's error.
    State(StateError),
    /// What `identify` or `_session_version` raised.
    Raise(Raise),
    /// `DaemonExited`.
    Exited(DaemonExited),
}

impl From<StateError> for WaitError {
    fn from(error: StateError) -> WaitError {
        WaitError::State(error)
    }
}

impl From<Raise> for WaitError {
    fn from(error: Raise) -> WaitError {
        WaitError::Raise(error)
    }
}

/// `state[name]` of a dict, KeyError where it lacks the key.
fn key<'a>(state: &'a PyValue, name: &'static str) -> Result<&'a PyValue, Raise> {
    state.get(name).ok_or(Raise::KeyError(name))
}

/// The restart warning's `msg % args`: `str()` of each argument, the
/// first that raises its class.
fn restart_line(port: &PyValue, pid: &PyValue, seen: &[u32], began: &[u32]) -> Warning {
    let (port, pid) = (py_str_limited(port)?, py_str_limited(pid)?);
    let mut out = cps("the daemon at ");
    out.extend(cps(HOST));
    out.push(u32::from(b':'));
    out.extend(port);
    out.extend(cps(" (pid "));
    out.extend(pid);
    out.extend(cps(") runs version "));
    out.extend_from_slice(seen);
    out.extend(cps(", and this session began with the daemon of version "));
    out.extend_from_slice(began);
    out.extend(cps(
        ", whose tools and instructions the MCP client still holds: \
         restart the MCP client to load version ",
    ));
    out.extend_from_slice(seen);
    out.extend(cps("'s"));
    Ok(out)
}

/// `_session_version(state)`: a store that is not a non-empty `str` is
/// skipped; `seen` is `str(state.get("version"))` (`"None"` where there
/// is none), whose raise passes out; the first version seen for a store
/// is the session's; any other is warned of once per (store, version).
/// The pair is noted told before `state["port"]` and `state["pid"]` are
/// read (their KeyError passes out); their `str()` fails only the line.
pub fn session_version(
    versions: &mut SessionVersions,
    state: &PyValue,
) -> Result<Option<Warning>, Raise> {
    let Some(PyValue::Str(store)) = state.get("store") else {
        return Ok(None);
    };
    if store.is_empty() {
        return Ok(None);
    }
    let seen = py_str_limited(state.get("version").unwrap_or(&PyValue::None)).map_err(Raise::Py)?;
    let began = versions
        .began
        .entry(store.clone())
        .or_insert_with(|| seen.clone())
        .clone();
    if began == seen || !versions.told.insert((store.clone(), seen.clone())) {
        return Ok(None);
    }
    let (port, pid) = (key(state, "port")?, key(state, "pid")?);
    Ok(Some(restart_line(port, pid, &seen, &began)))
}

/// `_answering(state_dir, store_path)`: the state file read; where there
/// is one, `identify` with a fresh nonce and a timeout of half a second;
/// a daemon that proved itself is noted (`_session_version`) and
/// answered. None where there is no state file or what answers is not
/// ours. Every raise passes out.
pub fn answering<F: Fs + ?Sized, S: StateFs>(
    client: &mut Client<'_, '_, F, S>,
    state_dir: &[u32],
    store: &[u32],
) -> Result<Option<Answered>, WaitError> {
    let Some(state) = read_state(&client.host, client.sfs, state_dir, store)? else {
        return Ok(None);
    };
    let nonce = (client.random)().map_err(|e| StateError::Os(Numbered::of_io(&e).error))?;
    if !identify(&state, IDENTIFY_TIMEOUT, &nonce, client.probe)?.ours {
        return Ok(None);
    }
    let warning = session_version(client.versions, &state)?;
    Ok(Some(Answered { state, warning }))
}

/// `Popen.poll()` of a child this process started: its returncode once
/// it has exited (on POSIX a signal is the negative signal number), None
/// while it runs.
pub trait Children {
    fn poll(&mut self, pid: u32) -> Option<i64>;
}

/// `wait_for_daemon(state_dir, store_path, timeout=, started=)`: the
/// deadline read once; each round asks [`answering`] first; with
/// `started`, a child that has exited asks once more, then
/// `DAEMON_HELD_STATUS` drops `started` and the next round begins without
/// a pause, and any other status raises `DaemonExited` with the log's
/// last line; then the deadline (`>=`), then a pause of `_POLL_SECONDS`.
/// `store` is the text `DaemonExited` names, as `str()` spells the
/// caller's path.
#[allow(clippy::too_many_arguments)]
pub fn wait_for_daemon<F, S, K, L>(
    client: &mut Client<'_, '_, F, S>,
    children: &mut K,
    logs: &mut L,
    state_dir: &[u32],
    store: &[u32],
    timeout: f64,
    started: Option<Started>,
) -> Result<Option<Answered>, WaitError>
where
    F: Fs + ?Sized,
    S: StateFs,
    K: Children + ?Sized,
    L: LogFs,
{
    let deadline = client.clock.monotonic() + timeout;
    let mut started = started;
    loop {
        if let Some(found) = answering(client, state_dir, store)? {
            return Ok(Some(found));
        }
        if let Some(child) = &started {
            if let Some(status) = children.poll(child.pid) {
                if let Some(found) = answering(client, state_dir, store)? {
                    return Ok(Some(found));
                }
                if status == i64::from(DAEMON_HELD_STATUS) {
                    started = None;
                    continue;
                }
                let error = last_log_line(logs, child)?;
                return Err(WaitError::Exited(DaemonExited {
                    store_path: store.to_vec(),
                    status,
                    error,
                    log: child.log.clone(),
                }));
            }
        }
        if client.clock.monotonic() >= deadline {
            return Ok(None);
        }
        client.clock.sleep(POLL_SECONDS);
    }
}

/// `max(deadline - now, _POLL_SECONDS)` as Python's `max` picks: the
/// first argument unless the pause is greater (a NaN stays).
pub fn wait_timeout(deadline: f64, now: f64) -> f64 {
    let rest = deadline - now;
    if POLL_SECONDS > rest {
        POLL_SECONDS
    } else {
        rest
    }
}

/// `start_and_wait(state_dir, store_path, port=, env=, timeout=)`: the
/// deadline read, the lock file's name derived (`lock_file_for`); while
/// the lock is held elsewhere a daemon that answers is the answer and
/// the deadline None, with a pause between rounds; once it is free,
/// `spawn` (the caller's `_spawn`, given the children), then
/// [`wait_for_daemon`] for what is left ([`wait_timeout`]) watching the
/// child. No spawn lock is taken here (`ensure_daemon` takes it).
#[allow(clippy::too_many_arguments)]
pub fn start_and_wait<F, S, M, K, L>(
    client: &mut Client<'_, '_, F, S>,
    lfs: &mut M,
    children: &mut K,
    logs: &mut L,
    state_dir: &[u32],
    store: &[u32],
    timeout: f64,
    spawn: impl FnOnce(&mut K) -> Result<Started, StateError>,
) -> Result<Option<Answered>, WaitError>
where
    F: Fs + ?Sized,
    S: StateFs,
    M: LockFs,
    K: Children,
    L: LogFs,
{
    let deadline = client.clock.monotonic() + timeout;
    let lock_path = file_for(&client.host, state_dir, store, StateFile::Lock)?;
    while held_elsewhere(client.host.fs, lfs, &lock_path)? {
        if let Some(found) = answering(client, state_dir, store)? {
            return Ok(Some(found));
        }
        if client.clock.monotonic() >= deadline {
            return Ok(None);
        }
        client.clock.sleep(POLL_SECONDS);
    }
    let started = spawn(children)?;
    let rest = wait_timeout(deadline, client.clock.monotonic());
    wait_for_daemon(
        client,
        children,
        logs,
        state_dir,
        store,
        rest,
        Some(started),
    )
}

/// `os.path.exists(path)`: whether `stat` succeeds; a path that cannot be
/// encoded or holds a NUL is absent, as the reference's ValueError is
/// caught there.
fn exists<F: Fs + ?Sized>(fs: &F, path: &[u32]) -> bool {
    match fsencode(path) {
        Some(bytes) if !bytes.contains(&0) => fs.stat(&bytes).is_ok(),
        _ => false,
    }
}

/// `_held_elsewhere(lock_path)`: a lock file that does not exist is free
/// and is not made; else held where [`lock_free`] says it is not free.
pub fn held_elsewhere<F: Fs + ?Sized, L: LockFs>(
    fs: &F,
    lfs: &mut L,
    lock_path: &[u32],
) -> Result<bool, StateError> {
    if !exists(fs, lock_path) {
        return Ok(false);
    }
    Ok(!lock_free(lfs, lock_path)?)
}

/// `_lock_free(path)`: the lock taken and given back at once. An OSError
/// of `try_lock` (its folder or its open) reads as free; any other error
/// (a path that cannot be encoded, a NUL) passes out.
pub fn lock_free<L: LockFs>(lfs: &mut L, path: &[u32]) -> Result<bool, StateError> {
    match try_lock(lfs, path) {
        Err(StateError::Os(_)) => Ok(true),
        Err(error) => Err(error),
        Ok(None) => Ok(false),
        Ok(Some(lock)) => {
            release_lock(lfs, lock);
            Ok(true)
        }
    }
}

/// The machine's child launcher: `subprocess.Popen` as `_spawn` calls it,
/// keeping each child it started, by pid, to answer `poll`.
#[derive(Debug, Default)]
pub struct StdLaunch {
    children: HashMap<u32, std::process::Child>,
    /// The class `Popen` raised for the last spawn's arguments, where it
    /// refused them before any process started (ValueError,
    /// UnicodeEncodeError, IndexError; NotPorted off POSIX):
    /// [`spawn_daemon`] raises it in place of the launch's `io::Error`.
    refused: Option<StateError>,
}

/// An `io::Error` standing for a refusal the launcher records.
fn refusal(launch: &mut StdLaunch, error: StateError) -> std::io::Error {
    launch.refused = Some(error);
    std::io::Error::new(std::io::ErrorKind::InvalidInput, error.name())
}

#[cfg(unix)]
fn native(bytes: Vec<u8>) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(bytes)
}

/// What `Popen` checks of its arguments before it starts a process, in
/// CPython's order (`_execute_child`, then `_posixsubprocess.fork_exec`):
/// an empty argument list IndexError; each environment entry in turn, its
/// name encoded, a name holding `=` refused, its value encoded; the
/// program encoded, and a program named without a folder refused where
/// the environment's `PATH` holds a NUL; each argument in turn encoded,
/// then refused where it holds a NUL; a NUL in
/// an environment entry; the folder encoded, then refused where it holds
/// a NUL. UnicodeEncodeError, ValueError and IndexError are the
/// reference's.
#[cfg(unix)]
type Checked = (
    Vec<std::ffi::OsString>,
    Vec<(std::ffi::OsString, std::ffi::OsString)>,
    std::ffi::OsString,
);

#[cfg(unix)]
fn checked(argv: &[PyStr], env: &[(PyStr, PyStr)], cwd: &[u32]) -> Result<Checked, StateError> {
    let encode = |text: &[u32]| fsencode(text).ok_or(StateError::Encode);
    let encode_whole = |text: &[u32]| {
        let bytes = encode(text)?;
        if bytes.contains(&0) {
            return Err(StateError::Value);
        }
        Ok(bytes)
    };
    if argv.is_empty() {
        return Err(StateError::Index);
    }
    let mut pairs = Vec::with_capacity(env.len());
    for (name, value) in env {
        let name = encode(name)?;
        if name.contains(&b'=') {
            return Err(StateError::Value);
        }
        pairs.push((name, encode(value)?));
    }
    // `os.fsencode(executable)`, then, for a program named without a
    // folder, `executable_list`: each entry of `os.get_exec_path(env)`
    // joined with it, whose NULs `_fork_exec` refuses before it encodes
    // any argument. A NUL in the program itself is refused there too,
    // as it is by the argument loop below.
    let program = encode(&argv[0])?;
    if !program.contains(&b'/') {
        let path = env
            .iter()
            .rev()
            .find(|(name, _)| name.iter().copied().eq("PATH".chars().map(u32::from)));
        if path.is_some_and(|(_, value)| value.contains(&0)) {
            return Err(StateError::Value);
        }
    }
    let args = argv
        .iter()
        .map(|a| encode_whole(a))
        .collect::<Result<Vec<_>, _>>()?;
    if pairs.iter().any(|(n, v)| n.contains(&0) || v.contains(&0)) {
        return Err(StateError::Value);
    }
    let dir = encode_whole(cwd)?;
    let args = args.into_iter().map(native).collect();
    let pairs = pairs
        .into_iter()
        .map(|(n, v)| (native(n), native(v)))
        .collect();
    Ok((args, pairs, native(dir)))
}

/// The `Stdio` a stream names: `Stream::Stdout` (`subprocess.STDOUT`) is
/// where stdout goes, a second duplicate of the log's descriptor.
#[cfg(unix)]
fn stdio(
    stream: Stream,
    log: &std::fs::File,
    stdout: Stream,
) -> std::io::Result<std::process::Stdio> {
    match (stream, stdout) {
        (Stream::Log, _) | (Stream::Stdout, Stream::Log) => Ok(log.try_clone()?.into()),
        _ => Ok(std::process::Stdio::null()),
    }
}

impl Launch<std::fs::File> for StdLaunch {
    /// On POSIX, a `Command` given the environment (`env_clear` first),
    /// the folder, stdin null, stdout and stderr each a duplicate of the
    /// log; its own session where `new_session` is set
    /// (`bettermemory_sys::start_new_session`) and only descriptors 0 to
    /// 2 across exec where `close_fds` is
    /// (`bettermemory_sys::close_fds_above_stdio`). Elsewhere the spawn
    /// declines (NotPorted): Windows `Popen` (`list2cmdline`, its
    /// environment checks, the inherited handle list) is not ported.
    #[cfg(unix)]
    fn spawn(
        &mut self,
        argv: &[PyStr],
        env: &[(PyStr, PyStr)],
        cwd: &[u32],
        log: &std::fs::File,
        options: &ChildOptions,
    ) -> std::io::Result<u32> {
        self.refused = None;
        let (args, pairs, dir) = match checked(argv, env, cwd) {
            Ok(parts) => parts,
            Err(error) => return Err(refusal(self, error)),
        };
        let mut command = std::process::Command::new(&args[0]);
        command
            .args(&args[1..])
            .env_clear()
            .envs(pairs)
            .current_dir(dir)
            .stdin(stdio(options.stdin, log, options.stdout)?)
            .stdout(stdio(options.stdout, log, Stream::Null)?)
            .stderr(stdio(options.stderr, log, options.stdout)?);
        if options.new_session {
            bettermemory_sys::start_new_session(&mut command);
        }
        if options.close_fds {
            bettermemory_sys::close_fds_above_stdio(&mut command);
        }
        let child = command.spawn()?;
        let pid = child.id();
        self.children.insert(pid, child);
        Ok(pid)
    }

    #[cfg(not(unix))]
    fn spawn(
        &mut self,
        _argv: &[PyStr],
        _env: &[(PyStr, PyStr)],
        _cwd: &[u32],
        _log: &std::fs::File,
        _options: &ChildOptions,
    ) -> std::io::Result<u32> {
        Err(refusal(self, StateError::NotPorted))
    }

    fn uid(&self) -> u32 {
        #[cfg(unix)]
        {
            bettermemory_sys::getuid()
        }
        #[cfg(not(unix))]
        {
            0
        }
    }
}

/// A child's exit status as `Popen.returncode` spells it.
fn returncode(status: std::process::ExitStatus) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        match status.code() {
            Some(code) => i64::from(code),
            None => -i64::from(status.signal().unwrap_or(0)),
        }
    }
    #[cfg(not(unix))]
    {
        // `GetExitCodeProcess`'s DWORD.
        status.code().map_or(0, |code| i64::from(code as u32))
    }
}

impl Children for StdLaunch {
    /// `try_wait`: a status once the child has exited; an ECHILD (the
    /// child already reaped elsewhere) is 0, as `_internal_poll` sets it,
    /// and so is a pid this launcher did not start; any other error is
    /// None, the child taken for running.
    fn poll(&mut self, pid: u32) -> Option<i64> {
        let Some(child) = self.children.get_mut(&pid) else {
            return Some(0);
        };
        match child.try_wait() {
            Ok(status) => status.map(returncode),
            Err(error) => echild(&error).then_some(0),
        }
    }
}

#[cfg(unix)]
fn echild(error: &std::io::Error) -> bool {
    error
        .raw_os_error()
        .is_some_and(|code| bettermemory_sys::python_os_error_class(code) == "ChildProcessError")
}

#[cfg(not(unix))]
fn echild(_error: &std::io::Error) -> bool {
    false
}

/// `_spawn` over [`StdLaunch`] and [`StdLogFs`]: `daemon_spawn::spawn`,
/// with the class `Popen` raises for arguments it refuses (a name holding
/// `=`, a NUL, a lone surrogate, no program) in place of the launch's
/// error.
pub fn spawn_daemon<F: Fs + ?Sized, S: StateFs, P: ProcessEnv>(
    paths: &mut Paths<'_, '_, F>,
    sfs: &mut S,
    launch: &mut StdLaunch,
    process: &P,
    request: &SpawnRequest<'_>,
) -> Result<Started, StateError> {
    launch.refused = None;
    spawn(paths, sfs, &mut StdLogFs, launch, process, request)
        .map_err(|error| launch.refused.take().unwrap_or(error))
}
