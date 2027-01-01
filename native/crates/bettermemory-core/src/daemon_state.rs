//! The daemon client's state files (`_daemon_client.py` 87-99, 139-144,
//! 185-209, 217-372, with `_fsutil.replace_atomic` 333-384): the state
//! directory, the canonical spelling of a store path, the
//! `daemon-<digest16>` names of the state, log, lock and spawn-lock
//! files, and the state file's read, owner-only atomic write and
//! pid-guarded removal, with the module's remaining constants.
//!
//! Paths are Python `str` values, code points ([`PyStr`]), so a lone
//! surrogate from `surrogateescape` passes through as the reference's
//! does. The file system is an argument: the walk of
//! [`canonical_store_path`] reads an [`Fs`] (`os.path.realpath`,
//! `os.listdir`, `os.lstat`) through a [`Host`], and the state file's
//! reads, writes, renames and removals go through a [`StateFs`]
//! ([`StdStateFs`] is the machine's). The process id is an argument.
//!
//! The Windows flavour declines ([`StateError::NotPorted`]) where the
//! reference asks Windows: `realpath` there is `ntpath`'s, which `fsdata`
//! does not port (ENG-124), and `ntpath.expanduser` reads `USERPROFILE`.

use std::sync::{LazyLock, Mutex, PoisonError};

use sha2::{Digest, Sha256};

use crate::caches;
use crate::commit_anchors::{expanduser, PathHost};
use crate::config::Locations;
use crate::fsdata::realpath::{realpath, Unresolved};
use crate::fsdata::{Flavour, Fs, Numbered, OsError, PyErr};
use crate::gitfile_rule::follow::fsencode;
use crate::gitsystem::answers::fsdecode;
use crate::json::{self, DumpOptions, LoadError};
use crate::pyvalue::{PyError, PyStr, PyValue};
use crate::unicode::{casefold, cps, normalize, Form};
use crate::verify_anchoring::attest::pure_text;
use crate::verify_candidates::scan::UserLookup;

/// `STATE_DIR_ENV`.
pub const STATE_DIR_ENV: &str = "BETTERMEMORY_STATE_DIR";
/// `_STORE_DIR_ENV`, `config.ENV_DIR_OVERRIDE` spelled again.
pub const STORE_DIR_ENV: &str = "BETTERMEMORY_DIR";
/// `_KEYS_DIR_ENV`, `config.KEYS_DIR_ENV` spelled again.
pub const KEYS_DIR_ENV: &str = "BETTERMEMORY_KEYS_DIR";
/// `_PATH_ENVS`: what `_spawn` hands a child absolute.
pub const PATH_ENVS: [&str; 2] = [STORE_DIR_ENV, KEYS_DIR_ENV];
/// `DEFAULT_PORT`.
pub const DEFAULT_PORT: u16 = 7397;
/// `SHUTDOWN_PATH`.
pub const SHUTDOWN_PATH: &str = "/api/v1/admin/shutdown";
/// `HOOK_PATH`.
pub const HOOK_PATH: &str = "/api/v1/hook/";
/// `HOOK_EVENTS`.
pub const HOOK_EVENTS: [&str; 4] = ["session-start", "stop", "prompt", "pre-tool"];
/// `_ALIASES`: each hook word to the event it posts, in the reference's
/// order.
pub const ALIASES: [(&str, &str); 3] = [
    ("session-start", "session-start"),
    ("audit-turn", "stop"),
    ("prompt-recall", "prompt"),
];
/// `SHUTDOWN_TIMEOUT_SECONDS`.
pub const SHUTDOWN_TIMEOUT_SECONDS: f64 = 30.0;
/// `UNINTERRUPTED_STEP_SECONDS`.
pub const UNINTERRUPTED_STEP_SECONDS: f64 = 20.0;
/// `_POLL_SECONDS`.
pub const POLL_SECONDS: f64 = 0.02;
/// `_STDIN_CAP_BYTES`.
pub const STDIN_CAP_BYTES: usize = 64 << 20;
/// `_STATE_KEYS`: the keys a state file must hold.
pub const STATE_KEYS: [&str; 6] = ["pid", "port", "token", "version", "store", "started"];
/// `DAEMON_HELD_STATUS` (EX_TEMPFAIL).
pub const DAEMON_HELD_STATUS: i32 = 75;
/// `LOCK_WAIT_SECONDS`.
pub const LOCK_WAIT_SECONDS: f64 = 2.0;
/// The size of `canonical_store_path`'s `lru_cache`.
pub const CACHE_SIZE: usize = 64;
/// The key the cache's clearer is registered under with [`caches`].
pub const CLEAR_KEY: &str = "_daemon_client.canonical_store_path";

const SLASH: u32 = b'/' as u32;
const TILDE: u32 = b'~' as u32;

/// What escapes a function of this module, by the class the reference
/// raises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateError {
    /// An OSError of a file-system call.
    Os(OsError),
    /// ValueError: a NUL in a path `os.lstat` was given, or a `~user`
    /// name `pwd.getpwnam` refuses.
    Value,
    /// UnicodeEncodeError: a lone surrogate no UTF-8 can carry.
    Encode,
    /// RuntimeError("Could not determine home directory.").
    NoHome,
    /// KeyError: the state has no `"store"`.
    Key,
    /// TypeError: a store that is no path, or a state `json.dump` refuses.
    Type,
    /// Another error of `json.dump` (ValueError, OverflowError).
    Json(PyError),
    /// RecursionError: a state file nested past `json.loads`' budget.
    Recursion,
    /// IndexError: `subprocess.Popen` given no program
    /// (`daemon_wait::StdLaunch`).
    Index,
    /// The reference asks what is not ported here.
    NotPorted,
}

impl StateError {
    /// The class name the reference raises.
    pub fn name(self) -> &'static str {
        match self {
            StateError::Os(e) => e.class.name(),
            StateError::Value => "ValueError",
            StateError::Encode => "UnicodeEncodeError",
            StateError::NoHome => "RuntimeError",
            StateError::Key => "KeyError",
            StateError::Type => "TypeError",
            StateError::Json(e) => e.name(),
            StateError::Recursion => "RecursionError",
            StateError::Index => "IndexError",
            StateError::NotPorted => "NotPorted",
        }
    }
}

/// The flavour of a [`Locations`].
fn flavour_of(locations: &Locations) -> Flavour {
    match locations.flavour {
        crate::config::Flavour::Posix => Flavour::Posix,
        crate::config::Flavour::Windows => Flavour::Windows,
    }
}

/// `str(Path(text))`; Windows text holding both stand-in ranges declines.
fn spelled(flavour: Flavour, text: &[u32]) -> Result<PyStr, StateError> {
    pure_text(flavour, text).map_err(|_| StateError::NotPorted)
}

/// `resolve_state_dir()` with `os.environ.get(STATE_DIR_ENV)` answering
/// `value`: a falsy value is `Path(platformdirs.user_state_dir(...))`
/// (`locations.default_state_dir`); any other is `Path(value).expanduser()`,
/// whose `~` is `home` (`$HOME`, else the running user's password entry;
/// None where neither is known) and whose `~name` is `lookup`'s answer.
/// A first segment that stays unexpanded is RuntimeError, as pathlib
/// raises where `os.path.expanduser` would return the text.
pub fn resolve_state_dir(
    value: Option<&[u32]>,
    locations: &Locations,
    home: Option<&[u32]>,
    lookup: &mut UserLookup<'_>,
) -> Result<PyStr, StateError> {
    let flavour = flavour_of(locations);
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return spelled(flavour, &cps(&locations.default_state_dir));
    };
    let path = spelled(flavour, value)?;
    if path.first() != Some(&TILDE) {
        return Ok(path);
    }
    if flavour == Flavour::Windows {
        return Err(StateError::NotPorted);
    }
    let end = path.iter().position(|&c| c == SLASH).unwrap_or(path.len());
    let host = PathHost {
        nt: false,
        cwd: Ok(Vec::new()),
    };
    let mut homedir = expanduser(&path[..end], &host, home, lookup).map_err(|e| match e {
        crate::commit_anchors::Failure::Value => StateError::Value,
        _ => StateError::NotPorted,
    })?;
    if homedir.first() == Some(&TILDE) {
        return Err(StateError::NoHome);
    }
    // `_from_parsed_parts`: the home's parts, then the rest's.
    let skip = usize::from(homedir.last() == Some(&SLASH));
    homedir.extend_from_slice(path.get(end + skip..).unwrap_or_default());
    spelled(Flavour::Posix, &homedir)
}

/// Where [`canonical_store_path`] reads: the file system, its flavour,
/// `os.getcwd()` and whether the process's cache answers.
pub struct Host<'a, F: Fs + ?Sized> {
    pub fs: &'a F,
    pub flavour: Flavour,
    pub cwd: &'a [u8],
    /// Whether the call goes through the process's `lru_cache` (the
    /// reference's always does; a scripted file system passes false).
    pub cached: bool,
}

/// `os.path.join(a, b)` over bytes.
fn join(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut out = a.to_vec();
    if !out.is_empty() && !out.ends_with(b"/") {
        out.push(b'/');
    }
    out.extend_from_slice(b);
    out
}

/// `unicodedata.normalize("NFC", text).casefold()` of a listed name.
fn folded(name: &[u8]) -> Result<PyStr, StateError> {
    let text = fsdecode(Flavour::Posix, name).map_err(|_| StateError::NotPorted)?;
    Ok(casefold(&normalize(Form::Nfc, &text)))
}

/// `_folded_entry(directory, name, entries)`: the entry that is the same
/// file as `name` (`os.lstat`'s device and inode) under a name equal to it
/// once folded, or None.
fn folded_entry<F: Fs + ?Sized>(
    fs: &F,
    directory: &[u8],
    name: &[u8],
    entries: &[Vec<u8>],
) -> Result<Option<Vec<u8>>, StateError> {
    let identity = |path: &[u8]| {
        fs.lstat_result(path)
            .ok()
            .map(|st| st.dev.zip(st.ino).ok_or(StateError::NotPorted))
            .transpose()
    };
    let Some(reached) = identity(&join(directory, name))? else {
        return Ok(None);
    };
    let wanted = folded(name)?;
    for entry in entries {
        if folded(entry)? == wanted && identity(&join(directory, entry))? == Some(reached) {
            return Ok(Some(entry.clone()));
        }
    }
    Ok(None)
}

/// The walk of `canonical_store_path` without the cache.
fn canonical_walk<F: Fs + ?Sized>(host: &Host<'_, F>, store: &[u32]) -> Result<PyStr, StateError> {
    // `realpath` hands `os.lstat` every component in order, and the first
    // it cannot take raises: UnicodeEncodeError where it cannot be
    // encoded, else ValueError where it holds a NUL.
    for part in store.split(|&c| c == SLASH) {
        if fsencode(part).is_none() {
            return Err(StateError::Encode);
        }
        if part.contains(&0) {
            return Err(StateError::Value);
        }
    }
    let encoded = fsencode(store).ok_or(StateError::Encode)?;
    let real = realpath(host.fs, host.flavour, &encoded, host.cwd).map_err(|e| match e {
        Unresolved::Raised(PyErr::Value) => StateError::Value,
        Unresolved::Raised(class) => StateError::Os(OsError::of_class(class)),
        Unresolved::NotPorted => StateError::NotPorted,
    })?;
    let lead = real.iter().take_while(|&&b| b == b'/').count();
    let mut current = if lead == 2 {
        b"//".to_vec()
    } else {
        b"/".to_vec()
    };
    let parts: Vec<&[u8]> = real
        .split(|&b| b == b'/')
        .filter(|p| !p.is_empty())
        .collect();
    let mut index = 0;
    while index < parts.len() {
        let mut name = parts[index].to_vec();
        let rest = || {
            parts[index..]
                .iter()
                .fold(current.clone(), |at, p| join(&at, p))
        };
        let Ok(entries) = host.fs.listdir(&current) else {
            current = rest();
            break;
        };
        if !entries.contains(&name) {
            match folded_entry(host.fs, &current, &name, &entries)? {
                Some(entry) => name = entry,
                None => {
                    current = rest();
                    break;
                }
            }
        }
        current = join(&current, &name);
        index += 1;
    }
    fsdecode(Flavour::Posix, &current).map_err(|_| StateError::NotPorted)
}

/// The process's `lru_cache(maxsize=64)`, least recently used first.
static CACHE: LazyLock<Mutex<Vec<(PyStr, PyStr)>>> = LazyLock::new(|| {
    caches::register(CLEAR_KEY, clear_cache);
    Mutex::new(Vec::new())
});

/// `canonical_store_path.cache_clear()`.
pub fn clear_cache() {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

/// `canonical_store_path(store_path)`: `os.path.realpath`, then each
/// component spelled as its directory lists it where it is not listed as
/// given but a folded spelling there is the same file (`_folded_entry`);
/// a component not there, and one under a directory that cannot be
/// listed, keeps the rest as spelled. Cached per process by the store's
/// text alone, as the reference is: an answer is kept for the process's
/// life, whatever is renamed on disk or wherever the process stands after.
pub fn canonical_store_path<F: Fs + ?Sized>(
    host: &Host<'_, F>,
    store: &[u32],
) -> Result<PyStr, StateError> {
    if !host.cached {
        return canonical_walk(host, store);
    }
    let lock = || CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    {
        let mut cache = lock();
        if let Some(at) = cache.iter().position(|(key, _)| key == store) {
            let hit = cache.remove(at);
            let answer = hit.1.clone();
            cache.push(hit);
            return Ok(answer);
        }
    }
    let answer = canonical_walk(host, store)?;
    let mut cache = lock();
    if !cache.iter().any(|(key, _)| key == store) {
        if cache.len() == CACHE_SIZE {
            cache.remove(0);
        }
        cache.push((store.to_vec(), answer.clone()));
    }
    Ok(answer)
}

/// `daemon-` and the first 16 hex digits of the SHA-256 of a canonical
/// path's UTF-8: UnicodeEncodeError where it holds a lone surrogate.
pub fn name_stem(canonical: &[u32]) -> Result<String, StateError> {
    let text: String = canonical
        .iter()
        .map(|&c| char::from_u32(c).ok_or(StateError::Encode))
        .collect::<Result<_, _>>()?;
    let digest = Sha256::digest(text.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("daemon-{hex}"))
}

/// Which of a store's files: the suffix `with_suffix` gives the state
/// file's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateFile {
    /// `state_file_for`: `.json`.
    State,
    /// `log_file_for`: `.log`.
    Log,
    /// `lock_file_for`: `.lock`.
    Lock,
    /// `spawn_lock_file_for`: `.spawn.lock`.
    SpawnLock,
}

impl StateFile {
    pub fn suffix(self) -> &'static str {
        match self {
            StateFile::State => ".json",
            StateFile::Log => ".log",
            StateFile::Lock => ".lock",
            StateFile::SpawnLock => ".spawn.lock",
        }
    }
}

/// `Path(state_dir) / name` under POSIX.
fn under(state_dir: &[u32], name: &str) -> Result<PyStr, StateError> {
    let mut out = spelled(Flavour::Posix, state_dir)?;
    if out == [u32::from(b'.')] {
        out.clear();
    } else if out.last() != Some(&SLASH) {
        out.push(SLASH);
    }
    out.extend(cps(name));
    Ok(out)
}

/// `state_file_for`, `log_file_for`, `lock_file_for` and
/// `spawn_lock_file_for(state_dir, store_path)`: the file `which` of the
/// daemon that serves `store`, named after its canonical spelling.
pub fn file_for<F: Fs + ?Sized>(
    host: &Host<'_, F>,
    state_dir: &[u32],
    store: &[u32],
    which: StateFile,
) -> Result<PyStr, StateError> {
    let canonical = canonical_store_path(host, store)?;
    under(state_dir, &(name_stem(&canonical)? + which.suffix()))
}

/// What the state file's functions ask of the machine.
pub trait StateFs {
    type File;
    /// `_fsutil.ensure_owner_only_dir(path, parents=True)`.
    fn owner_only_dir(&mut self, path: &[u8]) -> Result<(), OsError>;
    /// [`StateFs::owner_only_dir`], its error with the OS's number and the
    /// folder whose `mkdir` raised it (an ancestor where that is what
    /// failed), as `str(exc)` names them. The default names `path` and
    /// knows no number.
    fn owner_only_dir_at(&mut self, path: &[u8]) -> Result<(), (Numbered, Vec<u8>)> {
        self.owner_only_dir(path)
            .map_err(|e| (Numbered::from(e), path.to_vec()))
    }
    /// `os.open(path, O_WRONLY | O_CREAT | O_TRUNC, 0o600)`.
    fn open_new(&mut self, path: &[u8]) -> Result<Self::File, OsError>;
    /// The data written, flushed, `os.fsync`ed (its error raised) and the
    /// file closed.
    fn write_synced(&mut self, file: Self::File, data: &[u8]) -> Result<(), OsError>;
    /// `os.unlink(path)`.
    fn unlink(&mut self, path: &[u8]) -> Result<(), OsError>;
    /// `os.replace(src, dst)`.
    fn replace(&mut self, src: &[u8], dst: &[u8]) -> Result<(), OsError>;
    /// The file's bytes (`open(path, "rb").read()`).
    fn read(&mut self, path: &[u8]) -> Result<Vec<u8>, OsError>;
    /// `sys.platform == "win32"`.
    fn win32(&self) -> bool;
    /// `time.sleep(seconds)`.
    fn sleep(&mut self, seconds: f64);
}

fn bytes_of(path: &[u32]) -> Result<Vec<u8>, StateError> {
    fsencode(path).ok_or(StateError::Encode)
}

/// `read_state_file(path)`: None where the path cannot be encoded (open's
/// UnicodeEncodeError is a ValueError), the file cannot be read or is no
/// UTF-8 JSON, or lacks a key of [`STATE_KEYS`], or its `pid` or `port`
/// is no `int` (a JSON `true` is one) or its `token` no non-empty `str`.
/// A text nested past `json.loads`' budget raises, as the reference's
/// RecursionError does.
pub fn read_state_file<S: StateFs>(
    sfs: &mut S,
    path: &[u32],
) -> Result<Option<PyValue>, StateError> {
    let Ok(bytes) = bytes_of(path) else {
        return Ok(None);
    };
    let Ok(data) = sfs.read(&bytes) else {
        return Ok(None);
    };
    let Ok(text) = std::str::from_utf8(&data) else {
        return Ok(None);
    };
    let raw = match json::loads_detailed(&cps(text)) {
        Ok(raw) => raw,
        Err(LoadError::Recursion) => return Err(StateError::Recursion),
        Err(_) => return Ok(None),
    };
    let PyValue::Dict(items) = &raw else {
        return Ok(None);
    };
    let get = |key: &str| {
        let key = PyValue::Str(cps(key));
        items.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    };
    let int = |v: Option<&PyValue>| matches!(v, Some(PyValue::Int(_) | PyValue::Bool(_)));
    let token = matches!(get("token"), Some(PyValue::Str(t)) if !t.is_empty());
    let whole = STATE_KEYS.iter().all(|k| get(k).is_some());
    Ok((whole && int(get("pid")) && int(get("port")) && token).then_some(raw))
}

/// `read_state(state_dir, store_path)`.
pub fn read_state<F: Fs + ?Sized, S: StateFs>(
    host: &Host<'_, F>,
    sfs: &mut S,
    state_dir: &[u32],
    store: &[u32],
) -> Result<Option<PyValue>, StateError> {
    let path = file_for(host, state_dir, store, StateFile::State)?;
    read_state_file(sfs, &path)
}

/// `_fsutil.replace_atomic(src, dst)`: one `os.replace` off Windows; on
/// Windows a PermissionError tried again up to five times in all after a
/// pause from 10 ms doubling, the last error raised.
pub fn replace_atomic<S: StateFs>(sfs: &mut S, src: &[u8], dst: &[u8]) -> Result<(), OsError> {
    use crate::fsutil::{REPLACE_ATTEMPTS, REPLACE_BACKOFF_S};
    let mut delay = REPLACE_BACKOFF_S;
    for attempt in 0.. {
        match sfs.replace(src, dst) {
            Err(e)
                if sfs.win32()
                    && e.class == PyErr::Permission
                    && attempt + 1 < REPLACE_ATTEMPTS =>
            {
                sfs.sleep(delay);
                delay *= 2.0;
            }
            other => return other,
        }
    }
    unreachable!("the loop returns")
}

/// `Path.unlink(missing_ok=True)`.
fn unlink_missing_ok<S: StateFs>(sfs: &mut S, path: &[u8]) -> Result<(), StateError> {
    match sfs.unlink(path) {
        Err(e) if e.class != PyErr::FileNotFound => Err(StateError::Os(e)),
        _ => Ok(()),
    }
}

/// `write_state(state_dir, state)` with `os.getpid()` answering `pid`:
/// the state directory made or healed owner-only, then `<name>.<pid>.tmp`
/// opened 0600, `json.dump(state, sort_keys=True)` written, flushed and
/// fsynced, then renamed over the state file; where any of these raises
/// the temporary file is removed and the error raised. The reference
/// leaves it after a failed rename (D1). Returns the state file's path.
pub fn write_state<F: Fs + ?Sized, S: StateFs>(
    host: &Host<'_, F>,
    sfs: &mut S,
    state_dir: &[u32],
    state: &PyValue,
    pid: u32,
) -> Result<PyStr, StateError> {
    let dir = spelled(Flavour::Posix, state_dir)?;
    sfs.owner_only_dir(&bytes_of(&dir)?)
        .map_err(StateError::Os)?;
    let PyValue::Dict(items) = state else {
        return Err(StateError::Type);
    };
    let key = PyValue::Str(cps("store"));
    let store = match items.iter().rev().find(|(k, _)| *k == key) {
        Some((_, PyValue::Str(s) | PyValue::Path(s))) => s,
        Some(_) => return Err(StateError::Type),
        None => return Err(StateError::Key),
    };
    let path = file_for(host, &dir, store, StateFile::State)?;
    let mut tmp = path.clone();
    tmp.extend(cps(&format!(".{pid}.tmp")));
    let tmp = bytes_of(&tmp)?;
    let file = sfs.open_new(&tmp).map_err(StateError::Os)?;
    let options = DumpOptions {
        sort_keys: true,
        ..DumpOptions::DEFAULT
    };
    let written = match json::dumps(state, options) {
        Ok(text) => {
            let data: Vec<u8> = text.iter().map(|&c| c as u8).collect();
            sfs.write_synced(file, &data).map_err(StateError::Os)
        }
        Err(PyError::TypeError) => Err(StateError::Type),
        Err(PyError::RecursionError) => Err(StateError::Recursion),
        Err(e) => Err(StateError::Json(e)),
    };
    if let Err(error) = written {
        unlink_missing_ok(sfs, &tmp)?;
        return Err(error);
    }
    let target = bytes_of(&path)?;
    if let Err(error) = replace_atomic(sfs, &tmp, &target) {
        unlink_missing_ok(sfs, &tmp)?;
        return Err(StateError::Os(error));
    }
    Ok(path)
}

/// `remove_state(state_dir, store_path, pid=pid)`: with a pid, nothing is
/// removed where a well-formed state file names another (`!=`, so a pid
/// of `true` is 1); an absent file is no error.
pub fn remove_state<F: Fs + ?Sized, S: StateFs>(
    host: &Host<'_, F>,
    sfs: &mut S,
    state_dir: &[u32],
    store: &[u32],
    pid: Option<i64>,
) -> Result<(), StateError> {
    let path = file_for(host, state_dir, store, StateFile::State)?;
    if let Some(pid) = pid {
        if let Some(PyValue::Dict(items)) = &read_state_file(sfs, &path)? {
            let key = PyValue::Str(cps("pid"));
            let same = match items.iter().find(|(k, _)| *k == key).map(|(_, v)| v) {
                Some(PyValue::Int(text)) => *text == pid.to_string(),
                Some(PyValue::Bool(b)) => i64::from(*b) == pid,
                _ => false,
            };
            if !same {
                return Ok(());
            }
        }
    }
    unlink_missing_ok(sfs, &bytes_of(&path)?)
}

/// The machine's [`StateFs`].
#[derive(Clone, Copy, Debug, Default)]
pub struct StdStateFs;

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

/// The bytes of `at`, a folder [`native`] made of `path` or one of its
/// ancestors; `path` itself where they are not to be had.
fn native_bytes(at: &std::path::Path, path: &[u8]) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let _ = path;
        at.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        at.to_str()
            .map_or_else(|| path.to_vec(), |text| text.as_bytes().to_vec())
    }
}

impl StateFs for StdStateFs {
    type File = std::fs::File;

    fn owner_only_dir(&mut self, path: &[u8]) -> Result<(), OsError> {
        crate::store::create::owner_only_dir(&native(path)?).map_err(|e| io(&e))
    }

    fn owner_only_dir_at(&mut self, path: &[u8]) -> Result<(), (Numbered, Vec<u8>)> {
        let dir = native(path).map_err(|e| (Numbered::from(e), path.to_vec()))?;
        crate::store::create::owner_only_dir_at(&dir)
            .map_err(|(e, at)| (Numbered::of_io(&e), native_bytes(at, path)))
    }

    fn open_new(&mut self, path: &[u8]) -> Result<std::fs::File, OsError> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(native(path)?).map_err(|e| io(&e))
    }

    fn write_synced(&mut self, mut file: std::fs::File, data: &[u8]) -> Result<(), OsError> {
        use std::io::Write;
        file.write_all(data).map_err(|e| io(&e))?;
        bettermemory_sys::fsync(&file).map_err(|e| io(&e))?;
        bettermemory_sys::close(file).map_err(|e| io(&e))
    }

    fn unlink(&mut self, path: &[u8]) -> Result<(), OsError> {
        std::fs::remove_file(native(path)?).map_err(|e| crate::fsutil::unlink_error(&e))
    }

    fn replace(&mut self, src: &[u8], dst: &[u8]) -> Result<(), OsError> {
        std::fs::rename(native(src)?, native(dst)?).map_err(|e| io(&e))
    }

    fn read(&mut self, path: &[u8]) -> Result<Vec<u8>, OsError> {
        std::fs::read(native(path)?).map_err(|e| io(&e))
    }

    fn win32(&self) -> bool {
        cfg!(windows)
    }

    fn sleep(&mut self, seconds: f64) {
        std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
    }
}
