//! The orphan store's save and the hand-off to a successor (`daemon.py`
//! 1201-1405): `_utc_stamp`, `_orphan_path`, `save_orphan` and
//! `_tell_successor`.
//!
//! When the store file the daemon holds open is removed or replaced, the
//! open copy is saved beside the path as
//! `<store>.orphaned-<UTC stamp>.sqlite` (T1: the file's name, its bytes,
//! which are SQLite's online backup through the daemon's own connection,
//! its mode 0600, and the owner-only folder made again), and a store
//! another process created at the path after the daemon's is told of it in
//! its `created_after_orphans` meta (T1: the value's `json.dumps` bytes).
//! The log lines are T3 (the daemon's log file), their own words kept.
//!
//! The file system is an argument: its reads ([`Fs`]: `os.stat`,
//! `Path.exists`) and its writes ([`OrphanFs`], a [`StateFs`] with the
//! temporary file and the folder sync), as are the clock's reading and
//! the daemon's store (its connection, path and id). SQLite runs on real
//! files, as the reference's does.

use std::path::Path;
use std::time::Duration;

use rusqlite::{backup, Connection, OpenFlags};

use crate::daemon_state::{replace_atomic, StateFs, StdStateFs};
use crate::datetime::{parse_event_ts, DateTime};
use crate::fsdata::{Flavour, Fs, Numbered, OsError, PyErr};
use crate::gitfile_rule::follow::fsencode;
use crate::json::{self, DumpOptions};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::admission::{self, AdmitError};
use crate::store::create::{orphan_order, CREATED_AFTER_ORPHANS};
use crate::store::schema::orphan_names;
use crate::store::upgrade::sqlite_class;
use crate::unicode::cps;
use crate::verify_anchoring::attest::pure_text;

/// `_SIBLINGS`: the files SQLite keeps beside a store in WAL mode.
pub const SIBLINGS: [&str; 2] = ["-wal", "-shm"];
/// `Connection.backup`'s default pause after a busy or locked step.
pub const BACKUP_SLEEP_SECONDS: f64 = 0.25;
/// The successor's connection's busy timeout (`timeout=5.0`).
pub const SUCCESSOR_TIMEOUT: Duration = Duration::from_secs(5);
/// `Path.exists`' `_IGNORED_ERRNOS`.
const IGNORED_ERRNOS: [&str; 4] = ["ENOENT", "ENOTDIR", "EBADF", "ELOOP"];
/// `Path.exists`' `_IGNORED_WINERRORS`.
const IGNORED_WINERRORS: [u32; 3] = [21, 123, 1921];

/// What the save and the hand-off ask of the machine beyond [`StateFs`].
pub trait OrphanFs: StateFs {
    /// `tempfile.mkstemp(prefix=, suffix=, dir=)` and the descriptor
    /// closed: a new file made 0600 under a random name, tried again while
    /// the name is taken; the path made.
    fn mkstemp(&mut self, dir: &[u8], prefix: &[u8], suffix: &[u8]) -> Result<Vec<u8>, OsError>;
    /// `_fsutil.fsync_dir`: every failure ignored; nothing on Windows.
    fn fsync_dir(&mut self, dir: &[u8]);
    /// `os.getcwd()`, asked only for a relative store path.
    fn cwd(&mut self) -> Result<Vec<u8>, OsError>;
}

/// An exception the reference lets escape: its class name, or
/// `"NotPorted"` where this build declines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Raised(pub &'static str);

/// Why a step failed, as the log line names it: the class and its text
/// (T3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cause {
    pub class: String,
    pub text: String,
}

impl Cause {
    fn os(e: &OsError) -> Cause {
        Cause {
            class: e.class.name().into(),
            text: e.errno.unwrap_or("").into(),
        }
    }

    fn sqlite(e: &rusqlite::Error) -> Cause {
        Cause {
            class: sqlite_class(e).into(),
            text: e.to_string(),
        }
    }

    fn admit(e: &AdmitError) -> Cause {
        match e {
            AdmitError::Sqlite(e) => Cause::sqlite(e),
            AdmitError::Refused(r) => Cause {
                class: if r.reference_raises.is_some() {
                    "OperationalError"
                } else if r.later.is_some() {
                    "LaterStoreError"
                } else {
                    "StoreRefusedError"
                }
                .into(),
                text: r.why.clone(),
            },
            AdmitError::Store(e) => Cause {
                class: "OperationalError".into(),
                text: format!("{e:?}"),
            },
        }
    }
}

/// One line logged on `bettermemory.daemon`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Logged {
    /// ERROR: the open copy could not be saved.
    NotSaved { store: PyStr, cause: Cause },
    /// ERROR: the open copy is saved at `orphan`.
    Saved { store: PyStr, orphan: PyStr },
    /// WARNING: `file` beside the store may still be the daemon's.
    MayBeOwn {
        orphan: PyStr,
        store: PyStr,
        file: PyStr,
    },
    /// WARNING: the successor could not be opened.
    NotOpened { store: PyStr, cause: Cause },
    /// WARNING: the successor could not be told.
    NotNamed {
        orphan: PyStr,
        store: PyStr,
        cause: Cause,
    },
    /// WARNING: the successor now names the orphan.
    Named { store: PyStr, orphan: PyStr },
}

impl Logged {
    /// The record's level name.
    pub fn level(&self) -> &'static str {
        match self {
            Logged::NotSaved { .. } | Logged::Saved { .. } => "ERROR",
            _ => "WARNING",
        }
    }

    /// The record's message, `cause_text` standing for each cause's text.
    pub fn message_with(&self, cause_text: impl Fn(&Cause) -> String) -> PyStr {
        let cause = |c: &Cause| cps(&format!("{}: {}", c.class, cause_text(c)));
        let parts: Vec<PyStr> = match self {
            Logged::NotSaved { store, cause: c } => vec![
                cps("the store "),
                store.clone(),
                cps(" was removed or replaced and its open copy could not be saved: "),
                cause(c),
            ],
            Logged::Saved { store, orphan } => vec![
                cps("the store "),
                store.clone(),
                cps(" was removed or replaced; the store this daemon had open is saved at "),
                orphan.clone(),
            ],
            Logged::MayBeOwn { orphan, store, file } => vec![
                cps("the saved store "),
                orphan.clone(),
                cps(" is not named in the store now at "),
                store.clone(),
                cps(": its "),
                file.clone(),
                cps(" may still be this daemon's"),
            ],
            Logged::NotOpened { store, cause: c } => vec![
                cps("could not open the store now at "),
                store.clone(),
                cps(": "),
                cause(c),
            ],
            Logged::NotNamed { orphan, store, cause: c } => vec![
                cps("could not name the saved store "),
                orphan.clone(),
                cps(" in the store now at "),
                store.clone(),
                cps(": "),
                cause(c),
            ],
            Logged::Named { store, orphan } => vec![
                cps("the store now at "),
                store.clone(),
                cps(" was created after the one this daemon had open; it now names the saved store "),
                orphan.clone(),
            ],
        };
        parts.concat()
    }

    /// The record's message.
    pub fn message(&self) -> PyStr {
        self.message_with(|c| c.text.clone())
    }
}

/// The daemon's open store: `store.conn`, `str(store.path)` and
/// `store.store_id`.
pub struct Held<'a> {
    pub conn: &'a Connection,
    pub path: &'a [u32],
    pub store_id: &'a str,
}

/// `own_files`: each sibling suffix (`""`, `"-wal"`, `"-shm"`) the daemon
/// holds open, with its `(st_dev, st_ino)`.
pub type OwnFiles = [(String, (u64, u64))];

/// `_utc_stamp(now)`: `20261012T053900Z`. A naive `now` is read as local
/// time by the reference, which is not ported.
pub fn utc_stamp(now: &DateTime) -> Result<String, Raised> {
    match now.compact_utc() {
        None => Err(Raised("NotPorted")),
        Some(Ok(text)) => Ok(text),
        Some(Err(e)) => Err(Raised(e.name())),
    }
}

/// The separators of `flavour`'s paths.
fn is_sep(flavour: Flavour, c: u32) -> bool {
    c == u32::from(b'/') || (flavour == Flavour::Windows && c == u32::from(b'\\'))
}

/// `(str(path.parent), path.name)` of a path [`pure_text`] spelled. The
/// parent of a bare `.` is `.` itself.
fn split(flavour: Flavour, path: &[u32]) -> (PyStr, PyStr) {
    let Some(i) = path.iter().rposition(|&c| is_sep(flavour, c)) else {
        // `Path(".").name` is empty.
        let name = if path == [u32::from(b'.')] {
            Vec::new()
        } else {
            path.to_vec()
        };
        return (cps("."), name);
    };
    let name = path[i + 1..].to_vec();
    let head = &path[..i];
    let parent = if head.iter().all(|&c| is_sep(flavour, c))
        || (flavour == Flavour::Windows && head.last() == Some(&u32::from(b':')))
    {
        path[..=i].to_vec()
    } else {
        head.to_vec()
    };
    (parent, name)
}

/// `path.with_name(name)`.
fn with_name(flavour: Flavour, path: &[u32], name: &[u32]) -> PyStr {
    let cut = path
        .iter()
        .rposition(|&c| is_sep(flavour, c))
        .map_or(0, |i| i + 1);
    [&path[..cut], name].concat()
}

fn bytes_of(path: &[u32]) -> Result<Vec<u8>, Raised> {
    let bytes = fsencode(path).ok_or(Raised("UnicodeEncodeError"))?;
    if bytes.contains(&0) {
        return Err(Raised("ValueError"));
    }
    Ok(bytes)
}

/// `Path(path).exists()`: an OSError other than "nothing there" raised.
fn exists<F: Fs + ?Sized>(fs: &F, path: &[u32]) -> Result<bool, OsError> {
    let Ok(bytes) = bytes_of(path) else {
        return Ok(false);
    };
    match fs.stat(&bytes) {
        Ok(_) => Ok(true),
        Err(e) if e.class == PyErr::Value => Ok(false),
        Err(e)
            if e.errno.is_some_and(|n| IGNORED_ERRNOS.contains(&n))
                || e.winerror.is_some_and(|w| IGNORED_WINERRORS.contains(&w)) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// `_orphan_path(store_path, stamp)`: `<name>.orphaned-<stamp>.sqlite`
/// beside the store, `-2`, `-3`, ... before `.sqlite` while one is there
/// (`Path.exists`: a folder or a link to one counts, a dangling link does
/// not). A path with no name (`/`, `.`) is `with_name`'s ValueError.
pub fn orphan_path<F: Fs + ?Sized>(
    fs: &F,
    flavour: Flavour,
    store_path: &[u32],
    stamp: &str,
) -> Result<PyStr, Failed> {
    let (_, name) = split(flavour, store_path);
    if name.is_empty() {
        return Err(Failed::Raised(Raised("ValueError")));
    }
    let taken = |p: &[u32]| exists(fs, p).map_err(|e| Failed::Logged(Cause::os(&e)));
    let base = [name, cps(&format!(".orphaned-{stamp}"))].concat();
    let mut candidate = with_name(flavour, store_path, &[&base[..], &cps(".sqlite")].concat());
    let mut counter = 2u64;
    while taken(&candidate)? {
        let tail = cps(&format!("-{counter}.sqlite"));
        candidate = with_name(flavour, store_path, &[&base[..], &tail].concat());
        counter += 1;
    }
    Ok(candidate)
}

/// Why a step inside the save's `try` failed: an OSError or a SQLite
/// error it logs, or an exception that escapes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failed {
    Logged(Cause),
    Raised(Raised),
}

/// What `save_orphan` is asked.
pub struct SaveArgs<'a> {
    /// The clock's reading (`now`, or `datetime.now(timezone.utc)`).
    pub now: &'a DateTime,
    /// `into`: an orphan saved earlier, written over.
    pub into: Option<&'a [u32]>,
    /// `successor_after`.
    pub successor_after: Option<&'a DateTime>,
    pub own_files: &'a OwnFiles,
}

impl From<Raised> for Failed {
    fn from(r: Raised) -> Failed {
        Failed::Raised(r)
    }
}

/// `conn.backup(target)` into the file at `temp`, then `target.close()`.
fn backup_into<S: OrphanFs>(sfs: &mut S, conn: &Connection, temp: &[u8]) -> Result<(), Cause> {
    let native = native(temp).map_err(|e| Cause::os(&e))?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut target = Connection::open_with_flags(native, flags).map_err(|e| Cause::sqlite(&e))?;
    let copied = (|| {
        let copy = backup::Backup::new(conn, &mut target)?;
        loop {
            match copy.step(-1)? {
                backup::StepResult::Done => return Ok(()),
                backup::StepResult::More => {}
                _ => sfs.sleep(BACKUP_SLEEP_SECONDS),
            }
        }
    })();
    let closed = target.close().map_err(|(_, e)| e);
    copied.and(closed).map_err(|e| Cause::sqlite(&e))
}

/// `save_orphan(store, now=, into=, successor_after=, own_files=)`: the
/// open copy backed up to a temporary file in the store's folder (made
/// again owner-only), renamed to the orphan's path (`into`, or
/// [`orphan_path`] of [`utc_stamp`]) and the folder synced. A failure of
/// the file system or SQLite is logged and answers None, the temporary
/// file removed. With `successor_after` the store now at the path is told
/// ([`tell_successor`]). A temporary name is joined to the folder as
/// given, where `mkstemp` makes it absolute; the file named is the same.
pub fn save_orphan<F: Fs + ?Sized, S: OrphanFs>(
    fs: &F,
    sfs: &mut S,
    flavour: Flavour,
    store: &Held<'_>,
    args: &SaveArgs<'_>,
    log: &mut Vec<Logged>,
) -> Result<Option<PyStr>, Raised> {
    let store_path = pure_text(flavour, store.path).map_err(|_| Raised("NotPorted"))?;
    let (directory, name) = split(flavour, &store_path);
    let mut temp: Option<Vec<u8>> = None;
    let saved = (|| -> Result<PyStr, Failed> {
        let dir = bytes_of(&directory)?;
        sfs.owner_only_dir(&dir)
            .map_err(|e| Failed::Logged(Cause::os(&e)))?;
        let prefix = bytes_of(&[cps("."), name.clone(), cps(".orphaned-")].concat())?;
        let made = sfs
            .mkstemp(&dir, &prefix, b".tmp")
            .map_err(|e| Failed::Logged(Cause::os(&e)))?;
        let made = temp.insert(made).clone();
        backup_into(sfs, store.conn, &made).map_err(Failed::Logged)?;
        let orphan = match args.into {
            Some(into) => pure_text(flavour, into).map_err(|_| Raised("NotPorted"))?,
            None => {
                let stamp = utc_stamp(args.now)?;
                orphan_path(fs, flavour, &store_path, &stamp)?
            }
        };
        replace_atomic(sfs, &made, &bytes_of(&orphan)?)
            .map_err(|e| Failed::Logged(Cause::os(&e)))?;
        temp = None;
        sfs.fsync_dir(&dir);
        Ok(orphan)
    })();
    if let Some(temp) = temp {
        let _ = sfs.unlink(&temp);
    }
    let orphan = match saved {
        Ok(orphan) => orphan,
        Err(Failed::Raised(r)) => return Err(r),
        Err(Failed::Logged(cause)) => {
            log.push(Logged::NotSaved {
                store: store_path,
                cause,
            });
            return Ok(None);
        }
    };
    if args.into.is_none() {
        log.push(Logged::Saved {
            store: store_path.clone(),
            orphan: orphan.clone(),
        });
    }
    if let Some(after) = args.successor_after {
        let told = Told {
            store_id: store.store_id,
            created_after: after,
            own_files: args.own_files,
        };
        tell_successor(fs, sfs, flavour, &store_path, &orphan, &told, log)?;
    }
    Ok(Some(orphan))
}

/// What `_tell_successor` is told besides the paths.
pub struct Told<'a> {
    /// The orphan's `store_id`.
    pub store_id: &'a str,
    /// `created_after`.
    pub created_after: &'a DateTime,
    pub own_files: &'a OwnFiles,
}

/// A meta value as `sqlite3` gives it: text, bytes, or another type.
enum MetaValue {
    Text(PyStr),
    Bytes(Vec<u8>),
    Other,
}

/// `dict(conn.execute("SELECT key, value FROM meta WHERE key IN (...)"))`:
/// a text that is no UTF-8 fails the read, as `sqlite3`'s decode raises
/// OperationalError.
fn read_meta(conn: &Connection) -> Result<Vec<(PyStr, MetaValue)>, Cause> {
    use rusqlite::types::ValueRef;
    let undecodable = |column: &str| Cause {
        class: "OperationalError".into(),
        text: format!("Could not decode to UTF-8 column '{column}'"),
    };
    let text = |v: ValueRef<'_>, column: &str| -> Result<MetaValue, Cause> {
        Ok(match v {
            ValueRef::Text(t) => {
                MetaValue::Text(cps(std::str::from_utf8(t).map_err(|_| undecodable(column))?))
            }
            ValueRef::Blob(b) => MetaValue::Bytes(b.to_vec()),
            _ => MetaValue::Other,
        })
    };
    let mut statement = conn
        .prepare("SELECT key, value FROM meta WHERE key IN ('store_id', 'created', ?)")
        .map_err(|e| Cause::sqlite(&e))?;
    let mut rows = statement
        .query([CREATED_AFTER_ORPHANS])
        .map_err(|e| Cause::sqlite(&e))?;
    let mut meta: Vec<(PyStr, MetaValue)> = Vec::new();
    while let Some(row) = rows.next().map_err(|e| Cause::sqlite(&e))? {
        let key = text(row.get_ref(0).map_err(|e| Cause::sqlite(&e))?, "key")?;
        let value = text(row.get_ref(1).map_err(|e| Cause::sqlite(&e))?, "value")?;
        // A key that is not text matches none of the three.
        if let MetaValue::Text(key) = key {
            meta.retain(|(k, _)| *k != key);
            meta.push((key, value));
        }
    }
    Ok(meta)
}

/// The decision and the write inside the successor's transaction: Ok(true)
/// when it now names the orphan.
fn name_orphan(
    conn: &Connection,
    orphan_name: &[u32],
    told: &Told<'_>,
) -> Result<Result<bool, Cause>, Raised> {
    let sql = |r: rusqlite::Result<usize>| r.map(|_| ()).map_err(|e| Cause::sqlite(&e));
    if let Err(c) = sql(conn.execute("BEGIN IMMEDIATE", [])) {
        return Ok(Err(c));
    }
    let meta = match read_meta(conn) {
        Ok(meta) => meta,
        Err(c) => return Ok(Err(c)),
    };
    let get = |key: &str| meta.iter().find(|(k, _)| *k == cps(key)).map(|(_, v)| v);
    let created = match get("created") {
        Some(MetaValue::Text(t)) => parse_event_ts(t),
        _ => None,
    };
    let names = match get(CREATED_AFTER_ORPHANS) {
        None | Some(MetaValue::Other) => Vec::new(),
        Some(MetaValue::Text(t)) => orphan_names(Some(t), cfg!(windows)),
        Some(MetaValue::Bytes(b)) => crate::store::provenance::decode_json_bytes(b)
            .map(|t| orphan_names(Some(&t), cfg!(windows)))
            .unwrap_or_default(),
    };
    let same_store = match get("store_id") {
        None => true,
        Some(MetaValue::Text(t)) => *t == cps(told.store_id),
        Some(_) => false,
    };
    let stale = match (same_store, created) {
        (true, _) | (false, None) => true,
        (false, Some(created)) => {
            let after = told.created_after.instant_us().ok_or(Raised("TypeError"))?;
            created.instant_us().is_some_and(|c| c <= after)
        }
    };
    if stale || names.iter().any(|n| n == orphan_name) {
        return Ok(sql(conn.execute("ROLLBACK", [])).map(|()| false));
    }
    let mut keyed = Vec::with_capacity(names.len() + 1);
    for name in names.into_iter().chain([orphan_name.to_vec()]) {
        keyed.push((orphan_order(&name).map_err(|e| Raised(e.name()))?, name));
    }
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    let list = PyValue::List(keyed.into_iter().map(|(_, n)| PyValue::Str(n)).collect());
    let text = json::dumps(&list, DumpOptions::DEFAULT).map_err(|e| Raised(e.name()))?;
    let text: String = text.iter().filter_map(|&c| char::from_u32(c)).collect();
    if let Err(c) = sql(conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES (?, ?)",
        [CREATED_AFTER_ORPHANS, text.as_str()],
    )) {
        return Ok(Err(c));
    }
    Ok(sql(conn.execute("COMMIT", [])).map(|()| true))
}

/// `_tell_successor(store_path, orphan, store_id=, created_after=,
/// own_files=)`: the orphan's name added, in [`orphan_order`], to the
/// `created_after_orphans` meta of the store now at the path, when another
/// store (its `store_id` not the orphan's) created after `created_after`
/// is there and does not name it yet. Nothing is opened with no file at
/// the path, with a `-wal` or `-shm` beside it whose owner is unknown, or
/// with any of them one of the daemon's own files. Failures are logged;
/// a counter past 4300 digits (ValueError) and a naive `created_after`
/// compared (TypeError) escape, as in the reference.
pub fn tell_successor<F: Fs + ?Sized, S: OrphanFs>(
    fs: &F,
    sfs: &mut S,
    flavour: Flavour,
    store_path: &[u32],
    orphan: &[u32],
    told: &Told<'_>,
    log: &mut Vec<Logged>,
) -> Result<(), Raised> {
    let (_, store_name) = split(flavour, store_path);
    for suffix in ["", SIBLINGS[0], SIBLINGS[1]] {
        let file = [store_path, &cps(suffix)].concat();
        let found = match fs.stat(&bytes_of(&file)?) {
            Ok(found) => found,
            Err(e) if e.class == PyErr::FileNotFound && suffix.is_empty() => return Ok(()),
            Err(e) if e.class == PyErr::FileNotFound => continue,
            Err(e) if e.class == PyErr::Value => return Err(Raised("ValueError")),
            Err(_) => return Ok(()),
        };
        let own = told
            .own_files
            .iter()
            .find(|(s, _)| s == suffix)
            .map(|(_, id)| *id);
        let id = (found.dev.unwrap_or(0), found.ino.unwrap_or(0));
        if (!suffix.is_empty() && own.is_none()) || own == Some(id) {
            log.push(Logged::MayBeOwn {
                orphan: orphan.to_vec(),
                store: store_path.to_vec(),
                file: [&store_name[..], &cps(suffix)].concat(),
            });
            return Ok(());
        }
    }
    let raw = bytes_of(store_path)?;
    let absolute = match flavour {
        // `ntpath.abspath` is not ported: a path with a drive and a root,
        // or a UNC path, is taken as it is.
        Flavour::Windows => {
            let rooted = |b: u8| b == b'\\' || b == b'/';
            let drive = raw.len() >= 3 && raw[1] == b':' && rooted(raw[2]);
            if !(drive || raw.len() >= 2 && rooted(raw[0]) && rooted(raw[1])) {
                return Err(Raised("NotPorted"));
            }
            raw
        }
        Flavour::Posix => {
            let cwd = if raw.starts_with(b"/") {
                Vec::new()
            } else {
                sfs.cwd().map_err(|e| Raised(e.class.name()))?
            };
            crate::fsdata::realpath::abspath(flavour, &raw, &cwd)
                .map_err(|_| Raised("NotPorted"))?
        }
    };
    let uri = format!("{}?mode=rw", crate::store::file_uri(&native_os(&absolute)?));
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let opened = Connection::open_with_flags(&uri, flags)
        .and_then(|c| c.busy_timeout(SUCCESSOR_TIMEOUT).map(|()| c));
    let mut conn = match opened {
        Ok(conn) => conn,
        Err(e) => {
            log.push(Logged::NotOpened {
                store: store_path.to_vec(),
                cause: Cause::sqlite(&e),
            });
            return Ok(());
        }
    };
    let (_, orphan_name) = split(flavour, orphan);
    let outcome = match admission::install(&mut conn).map_err(AdmitError::Sqlite) {
        Ok(deadline) => match admission::admit(&conn, &deadline) {
            Ok(()) => name_orphan(&conn, &orphan_name, told)?,
            Err(e) => Err(Cause::admit(&e)),
        },
        Err(e) => Err(Cause::admit(&e)),
    };
    match outcome {
        Ok(true) => log.push(Logged::Named {
            store: store_path.to_vec(),
            orphan: orphan.to_vec(),
        }),
        Ok(false) => {}
        Err(cause) => {
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK");
            }
            log.push(Logged::NotNamed {
                orphan: orphan.to_vec(),
                store: store_path.to_vec(),
                cause,
            });
        }
    }
    Ok(())
}

/// A path's bytes as the machine's path, or OSError's ValueError.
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

fn native_os(path: &[u8]) -> Result<std::path::PathBuf, Raised> {
    native(path).map_err(|_| Raised("NotPorted"))
}

/// `tempfile`'s `_RandomNameSequence` characters.
const NAME_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
/// `tempfile.TMP_MAX`.
const TMP_MAX: usize = 10000;

impl OrphanFs for StdStateFs {
    fn mkstemp(&mut self, dir: &[u8], prefix: &[u8], suffix: &[u8]) -> Result<Vec<u8>, OsError> {
        let io = |e: &std::io::Error| Numbered::of_io(e).error;
        for attempt in 0..TMP_MAX {
            let mut random = [0u8; 8];
            getrandom::fill(&mut random).map_err(|_| OsError::value())?;
            let mut path = dir.to_vec();
            if !path.is_empty() && !path.ends_with(b"/") {
                path.push(if cfg!(windows) { b'\\' } else { b'/' });
            }
            path.extend_from_slice(prefix);
            path.extend(
                random
                    .iter()
                    .map(|b| NAME_CHARS[usize::from(*b) % NAME_CHARS.len()]),
            );
            path.extend_from_slice(suffix);
            let mut options = std::fs::OpenOptions::new();
            options.read(true).write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            match options.open(native(&path)?) {
                Ok(file) => {
                    drop(file);
                    return Ok(path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e)
                    if cfg!(windows)
                        && e.kind() == std::io::ErrorKind::PermissionDenied
                        && Path::new(&native(dir)?).is_dir()
                        && attempt + 1 < TMP_MAX => {}
                Err(e) => return Err(io(&e)),
            }
        }
        Err(OsError::new(PyErr::FileExists, "EEXIST"))
    }

    fn fsync_dir(&mut self, dir: &[u8]) {
        #[cfg(unix)]
        if let Ok(file) =
            native(dir).and_then(|d| std::fs::File::open(d).map_err(|e| Numbered::of_io(&e).error))
        {
            let _ = bettermemory_sys::fsync(&file);
        }
        #[cfg(not(unix))]
        let _ = dir;
    }

    fn cwd(&mut self) -> Result<Vec<u8>, OsError> {
        let cwd = std::env::current_dir().map_err(|e| Numbered::of_io(&e).error)?;
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Ok(cwd.as_os_str().as_bytes().to_vec())
        }
        #[cfg(not(unix))]
        cwd.to_str()
            .map(|t| t.as_bytes().to_vec())
            .ok_or_else(OsError::value)
    }
}
