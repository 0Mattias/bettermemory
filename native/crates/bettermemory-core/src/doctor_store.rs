//! `doctor_store.py`: the store and key checks of `bettermemory doctor`
//! (`check_store`), the restore check (`check_restore`) and the index
//! check over what the store check found (`check_index`).
//!
//! Every effect reaches the checks as an argument: what is at the store
//! file's path (`found`), whether its directory holds a bettermemory 8
//! store (`holds_v8`), the manifest of a backup bundle beside it
//! (`bundle_manifest`), whether an import from bettermemory 8 left it
//! unfinished (`unfinished`), the read-only open (`open`, answering an
//! [`OpenFailure`]), the reads made on the open store (`read`, answering
//! an [`Opened`]) and the restore state (`state_finding`). The open and
//! the reads are two seams because the reference catches what the open
//! raises and lets through what the reads raise.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use crate::config::Flavour;
use crate::doctor_model::{from_findings, not_checked, set_item, Check, Context, Finding, Status};
use crate::fsutil::fsdecode;
use crate::index_check::{
    doctor_check, sqlite_text, store_path, CheckError, Found, IndexReport, Unopened,
};
use crate::log::Head;
use crate::pyvalue::{PyError, PyStr, PyValue};
use crate::store::admission::SCHEMA_UNREADABLE;
use crate::store::create::{orphans_beside, STORE_FILENAME};
use crate::store::exception::StoreException;
use crate::store::reads::failure_of;
use crate::store::restore_lock::{self, State};
use crate::store::{sqlite_text_error, Stepped, StoreError, RESOLVE_STEP, SCHEMA_VERSION};
use crate::unicode::cps;

/// The flavour of the host's `Path`.
#[cfg(windows)]
const HOST: Flavour = Flavour::Windows;
#[cfg(not(windows))]
const HOST: Flavour = Flavour::Posix;

/// What `Store.open(path, read_only=True)` raised, as `check_store`
/// reads it: the class decides the remedy, and `str(exc)` is the
/// summary's tail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenFailure {
    /// `RestoreRunningError`: neither check runs.
    RestoreRunning,
    /// `LaterStoreError`: a refusal and a `StoreVersionError` naming the
    /// revision needed; `message` is its `str()`, the store path as
    /// `str(path)` spells it.
    Later {
        key: &'static str,
        needed: i64,
        message: PyStr,
    },
    /// `StoreRefusedError`; `schema_unreadable` when its cause is an
    /// SQLite error of code SQLITE_CORRUPT or SQLITE_NOTADB.
    Refused {
        why: String,
        timed_out: bool,
        schema_unreadable: bool,
    },
    /// `StoreVersionError`.
    Version {
        key: Option<&'static str>,
        needed: Option<i64>,
        message: String,
    },
    /// An `sqlite3.Error` of `class`.
    Sqlite { class: &'static str, message: PyStr },
    /// An `OSError`; `text` is its `str()`.
    Os { text: PyStr },
    /// Any other `ValueError`.
    Value { message: String },
    /// What the reference does not catch, by its class: it escapes
    /// `check_store`.
    Escapes(&'static str),
}

/// What the reference's exception says that a [`StoreError`] does not
/// carry. The open's binding reads it where the error arose, as
/// `cli::log_verify` reads the undecodable value back from the
/// connection.
#[derive(Clone, Copy, Debug, Default)]
pub struct Said<'a> {
    /// The value, as SQLite holds it, of the text column a
    /// `StoreError::NotUtf8` names: sqlite3's OperationalError quotes it
    /// (`Could not decode to UTF-8 column 'value' with text '...'`).
    /// Without it the value reads as empty.
    pub undecodable: Option<&'a [u8]>,
    /// `str(exc)` of the `ValueError` or Unicode error a
    /// `StoreError::Py` stands for. Without it the text is empty, as a
    /// bare `ValueError()`'s.
    pub message: Option<&'a str>,
}

impl OpenFailure {
    /// The class of what `Store.open(path, read_only=True)` raised for
    /// `e`, and its `str()`; `version` is the reference's `__version__`,
    /// which a later store's message names, and `said` what `e` does not
    /// carry of the text.
    pub fn from(e: StoreError, path: &Path, version: &str, said: Said<'_>) -> Self {
        let name = fsdecode(path.as_os_str());
        match e {
            StoreError::RestoreRunning => OpenFailure::RestoreRunning,
            StoreError::Admission(r) => {
                if let Some(later) = &r.later {
                    // The path opens the message and nothing else in it
                    // names it: spliced in as `str(path)`, so an
                    // undecodable byte stays one character.
                    OpenFailure::Later {
                        key: later.key,
                        needed: later.needed,
                        message: [name, cps(&r.message("", version))].concat(),
                    }
                } else if let Some(raised) = r.reference_raises {
                    // The reference raises the read's OperationalError
                    // itself; the refusal's why only restates it.
                    OpenFailure::Sqlite {
                        class: "OperationalError",
                        message: cps(&raised),
                    }
                } else {
                    let schema_unreadable = r.unreadable_cause().is_some();
                    OpenFailure::Refused {
                        why: r.why,
                        timed_out: r.timed_out,
                        schema_unreadable,
                    }
                }
            }
            StoreError::Version(v) => OpenFailure::Version {
                key: v.key,
                needed: v.needed,
                message: v.message,
            },
            StoreError::Sqlite(e) => match failure_of(&e) {
                Some(("MemoryError", _)) => OpenFailure::Escapes("MemoryError"),
                Some((class, _)) => OpenFailure::Sqlite {
                    class,
                    message: cps(&sqlite_text(&e)),
                },
                None => OpenFailure::Sqlite {
                    class: "ProgrammingError",
                    message: cps(&sqlite_text(&e)),
                },
            },
            StoreError::NotUtf8 { column, .. } => OpenFailure::Sqlite {
                class: "OperationalError",
                message: cps(&sqlite_text_error(
                    column,
                    said.undecodable.unwrap_or_default(),
                )),
            },
            StoreError::Io(e) => OpenFailure::Os {
                text: os_text(&e, path, &name),
            },
            // `connect_read_only` gives up after its last copy with an
            // OperationalError (`store_schema.py` 1558).
            StoreError::Changed => OpenFailure::Sqlite {
                class: "OperationalError",
                message: [
                    name,
                    cps(" changed every time it was copied to be read; run the command again"),
                ]
                .concat(),
            },
            StoreError::Refused(message) => OpenFailure::Value { message },
            StoreError::Py(
                PyError::ValueError | PyError::UnicodeDecodeError | PyError::UnicodeEncodeError,
            ) => OpenFailure::Value {
                message: said.message.unwrap_or_default().to_owned(),
            },
            StoreError::Py(other) => OpenFailure::Escapes(other.name()),
            // Not raised by the read-only open: its only typed read is the
            // log's seq, the rowid alias of an admitted schema, always an
            // integer. What would raise it is `int()` of another type.
            StoreError::Type { .. } => OpenFailure::Escapes("TypeError"),
            // Raised by `verify_loading` alone, never by an open.
            StoreError::KeptChanging => OpenFailure::Escapes("KeptChanging"),
        }
    }

    /// The store check's summary, `{path} does not open: {exc}`, with
    /// `path` the store file's text.
    pub fn summary(&self, path: &[u32]) -> PyStr {
        [path, &cps(" does not open: "), &self.text(path)].concat()
    }

    /// `str(exc)` with `path` the store file's text.
    fn text(&self, path: &[u32]) -> PyStr {
        match self {
            OpenFailure::Refused { why, .. } => {
                [path, &cps(" is not opened: "), &cps(why)].concat()
            }
            OpenFailure::Later { message, .. } | OpenFailure::Sqlite { message, .. } => {
                message.clone()
            }
            OpenFailure::Version { message, .. } | OpenFailure::Value { message } => cps(message),
            OpenFailure::Os { text } => text.clone(),
            OpenFailure::Escapes(_) => Vec::new(),
            OpenFailure::RestoreRunning => cps(restore_lock::RESTORE_RUNNING_WHY),
        }
    }
}

/// `str(OSError)` for `e`, raised opening the store at `path` (`name`,
/// its `str()`): `[Errno N] strerror: 'file'` naming the file the failed
/// step was on (the store's `-wal` the copy could not read is that file's
/// error), the store file gone between the check's stat and the open as
/// `Store.open`'s `no store at {path}`, and the error's own words when it
/// carries no errno.
fn os_text(e: &std::io::Error, path: &Path, name: &[u32]) -> PyStr {
    let not_found = e.kind() == std::io::ErrorKind::NotFound;
    let gone = || [cps("no store at "), name.to_vec()].concat();
    let os =
        |e: &std::io::Error, at: &Path| StoreException::os(e, Some(at), None).exception.message;
    match e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<Stepped>())
    {
        Some(step) if step.what == RESOLVE_STEP && not_found => gone(),
        Some(Stepped {
            errno: Some(code),
            path: Some(at),
            ..
        }) => os(&std::io::Error::from_raw_os_error(*code), at),
        Some(_) => cps(&e.to_string()),
        None if e.raw_os_error().is_some() => os(e, path),
        None if not_found => gone(),
        None => cps(&e.to_string()),
    }
}

/// `_open_remedy(path, exc)`: the fix for a store the open refused, by
/// what refused it, tested in the reference's order, after a first test
/// the reference does not make (D1): an unreadable schema's refusal
/// whose SQLite message holds U+FFFD takes the copy remedy.
pub fn open_remedy(path: &[u32], failure: &OpenFailure) -> PyStr {
    let text = |t: &str| cps(t);
    let needed = |needed: i64, key: Option<&str>| {
        text(&format!(
            "open it with a bettermemory build that reads schema revision {needed} or later \
             (meta's {}), or run `bettermemory backup restore` under that build; doctor leaves \
             the file as it is",
            key.unwrap_or("None")
        ))
    };
    let copy = || text("restore the store from a copy; doctor leaves the file as it is");
    let upgrade = || text("upgrade bettermemory: a newer release wrote this store");
    let phrase = "this build reads up to";
    match failure {
        // D1: SQLite worded the error in bytes that are not UTF-8, which
        // the reference raises as UnicodeDecodeError (the copy remedy);
        // the message is read with U+FFFD, so one holding it is that
        // cause, whatever name it quotes.
        OpenFailure::Refused {
            why,
            schema_unreadable: true,
            ..
        } if unreadable_cause(why).contains(char::REPLACEMENT_CHARACTER) => copy(),
        OpenFailure::Refused {
            why,
            schema_unreadable: true,
            ..
        } => {
            // The cause, an sqlite3.DatabaseError, takes the refusal's
            // place: its text is what follows the prefix.
            if unreadable_cause(why).contains(phrase) {
                upgrade()
            } else {
                copy()
            }
        }
        OpenFailure::Later { key, needed: n, .. } => needed(*n, Some(key)),
        OpenFailure::Version {
            key,
            needed: Some(n),
            ..
        } => needed(*n, *key),
        OpenFailure::Refused {
            timed_out: true, ..
        } => [
            text("check the disk under "),
            path.to_vec(),
            text(
                " and run doctor again; a store this build wrote answers its first reads at \
                 once, and doctor leaves the file as it is",
            ),
        ]
        .concat(),
        OpenFailure::Refused { .. } => [
            text("move "),
            path.to_vec(),
            text(
                " aside and find out what wrote it: a store this build writes holds only its \
                 own schema's tables, indexes and triggers, and one a repository shipped is not \
                 yours to serve; doctor leaves the file as it is",
            ),
        ]
        .concat(),
        _ if contains(&failure.text(path), phrase) => upgrade(),
        OpenFailure::Version { key: Some(key), .. } => text(&format!(
            "set meta's {key} back to a whole number, or restore the store from a backup taken \
             before the edit; doctor leaves the file as it is"
        )),
        OpenFailure::Sqlite {
            class: "OperationalError",
            ..
        }
        | OpenFailure::Os { .. } => [
            text("check that "),
            path.to_vec(),
            text(
                " and its directory are readable and writable by this user and that no process \
                 holds the store locked, then run doctor again; doctor leaves the file as it is",
            ),
        ]
        .concat(),
        _ => copy(),
    }
}

/// The SQLite error's text an unreadable schema's refusal quotes: what
/// follows [`SCHEMA_UNREADABLE`] in `why`, without the closing `)`.
fn unreadable_cause(why: &str) -> &str {
    why.strip_prefix(SCHEMA_UNREADABLE)
        .map_or("", |rest| rest.strip_suffix(')').unwrap_or(rest))
}

fn contains(haystack: &[u32], needle: &str) -> bool {
    let needle = cps(needle);
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// `_ROLLBACK_REMEDY`.
pub const ROLLBACK_REMEDY: &str = "run `bettermemory log verify`; to go back to a backup, \
`bettermemory backup restore`; for an older copy put back on purpose, `bettermemory log \
accept-history --yes` accepts its history on the record";

/// `head_seq` (a Python int's decimal text) against the log's last seq.
fn cmp_seq(head_seq: &str, last: i64) -> Ordering {
    match head_seq.parse::<i128>() {
        Ok(h) => h.cmp(&i128::from(last)),
        // Past 128 bits only the sign decides.
        Err(_) if head_seq.starts_with('-') => Ordering::Less,
        Err(_) => Ordering::Greater,
    }
}

/// The decimal text of an int, or the value's JSON for anything else.
fn int_text(value: &PyValue) -> String {
    match value {
        PyValue::Int(text) => text.clone(),
        other => crate::json::utf8_text(
            &crate::json::dumps(other, crate::json::DumpOptions::DEFAULT).unwrap_or_default(),
        ),
    }
}

/// `_head_finding`: the head checkpoint against the log's last row.
pub fn head_finding(
    head: Option<&Head>,
    tail: Option<&(i64, PyStr)>,
    head_path: &[u32],
) -> Option<Finding> {
    let warn = |summary: PyStr, remedy: PyStr| Finding {
        status: Status::Warn,
        summary,
        remedy: Some(remedy),
    };
    let Some(head) = head else {
        return Some(warn(
            [
                cps("no head checkpoint at "),
                head_path.to_vec(),
                cps(": `bettermemory log verify` cannot check the log's end"),
            ]
            .concat(),
            cps("the next write records one; nothing in the keys directory is placed by hand"),
        ));
    };
    let seq = int_text(&head.seq);
    match tail {
        None => Some(warn(
            cps(&format!(
                "the head checkpoint names seq {seq}, but the log has no rows"
            )),
            cps(ROLLBACK_REMEDY),
        )),
        Some((last, _)) if cmp_seq(&seq, *last) == Ordering::Greater => Some(warn(
            cps(&format!(
                "the head checkpoint names seq {seq}, but the log ends at seq {last}"
            )),
            cps(ROLLBACK_REMEDY),
        )),
        Some((last, mac)) if cmp_seq(&seq, *last) == Ordering::Equal && head.mac != *mac => {
            Some(warn(
                cps(&format!(
                    "the head checkpoint names seq {seq} with another MAC than the log's"
                )),
                cps(ROLLBACK_REMEDY),
            ))
        }
        Some(_) => None,
    }
}

/// The key as the open read it (`store.key_state`): whether it is
/// present, its words, and its facts (`KeyState.details()`, in order).
#[derive(Clone, Debug, PartialEq)]
pub struct KeyView {
    pub present: bool,
    pub summary: PyStr,
    pub remedy: Option<PyStr>,
    pub details: Vec<(PyValue, PyValue)>,
}

/// What `check_store` reads from the open store: `status()`'s fields it
/// renders, the orphans, the key, the head (`keyring.read_head()`), the
/// log's last row and the index report.
#[derive(Clone, Debug, PartialEq)]
pub struct Opened {
    pub store_id: PyStr,
    /// `int(meta["schema_version"])`, a Python int.
    pub schema_version: PyValue,
    pub memories: i64,
    pub tombstones: i64,
    pub episodes: i64,
    pub log_rows: i64,
    pub size_bytes: u64,
    /// `status()["head_seq"]`: the head `status()` read itself.
    pub status_head_seq: Option<PyValue>,
    pub orphans: Vec<PathBuf>,
    pub key: KeyView,
    pub keys_dir: PathBuf,
    /// `keyring.head_path()`.
    pub head_path: PathBuf,
    pub head: Option<Head>,
    /// `SELECT seq, mac FROM log ORDER BY seq DESC LIMIT 1`.
    pub tail: Option<(i64, PyStr)>,
    pub index: IndexReport,
}

/// What escapes `check_store`, as the reference lets it through.
#[derive(Debug)]
pub enum Escaped {
    /// The open raised what the reference does not catch: its class.
    Open(&'static str),
    /// A read on the open store raised.
    Read(CheckError),
}

fn text_of(path: &Path) -> PyStr {
    fsdecode(path.as_os_str())
}

fn name_of(path: &Path) -> PyStr {
    path.file_name().map(fsdecode).unwrap_or_default()
}

fn check(
    id: &str,
    status: Status,
    summary: PyStr,
    remedy: Option<PyStr>,
    details: Vec<(PyValue, PyValue)>,
) -> Check {
    Check {
        id: id.to_owned(),
        status,
        summary,
        remedy,
        details,
    }
}

fn no_store_key() -> Check {
    check(
        "key",
        Status::Ok,
        cps("no store yet; its key is written with it"),
        None,
        Vec::new(),
    )
}

/// `_missing_store_checks`: the store and key checks for a directory
/// whose store path holds no file. A saved copy of a lost store beside
/// the path (`orphans_beside`) comes ahead of a first run and of 8.x files.
fn missing_store_checks(
    directory: &Path,
    path: &[u32],
    found: Found,
    holds_v8: impl FnOnce(&Path) -> bool,
    details: Vec<(PyValue, PyValue)>,
) -> Vec<Check> {
    if found == Found::NotAFile {
        return vec![
            check(
                "store",
                Status::Fail,
                [path, &cps(" is not a file")].concat(),
                Some([&cps("move whatever is at ")[..], path, &cps(" aside")].concat()),
                details,
            ),
            not_checked("key", "the store does not open", "fix the store first"),
        ];
    }
    let orphans = orphans_beside(&directory.join(STORE_FILENAME));
    if let Some(last) = orphans.last() {
        let mut details = details;
        let sep = cps(std::path::MAIN_SEPARATOR_STR);
        let beside =
            |name: &PyStr| PyValue::Str([&text_of(directory)[..], &sep[..], &name[..]].concat());
        set_item(
            &mut details,
            "orphans",
            PyValue::List(orphans.iter().map(beside).collect()),
        );
        let name = STORE_FILENAME;
        return vec![
            check(
                "store",
                Status::Fail,
                [
                    path,
                    &cps(" is gone: the store that was there is saved beside it as "),
                    last,
                ]
                .concat(),
                Some(cps(&format!(
                    "to restore it: close every session using bettermemory, run `bettermemory \
                     down`, move {name}, {name}-wal and {name}-shm to another folder if they are \
                     there by then, then copy the saved file to {name}; delete the saved file to \
                     start with an empty store"
                ))),
                details,
            ),
            not_checked("key", "the store is gone", "restore the store first"),
        ];
    }
    if holds_v8(directory) {
        return vec![
            check(
                "store",
                Status::Fail,
                [
                    text_of(directory),
                    cps(&format!(
                        " holds a bettermemory 8 store and no {}: no daemon starts there",
                        STORE_FILENAME
                    )),
                ]
                .concat(),
                Some(cps("run `bettermemory migrate v8` to import it")),
                details,
            ),
            no_store_key(),
        ];
    }
    vec![
        check(
            "store",
            Status::Ok,
            [
                &cps("no store yet at ")[..],
                path,
                &cps("; the first session creates it"),
            ]
            .concat(),
            None,
            details,
        ),
        no_store_key(),
    ]
}

/// `_bundle_check`'s failure for a store file beside a bundle manifest.
fn bundle_checks(path: &Path, manifest: &Path, mut details: Vec<(PyValue, PyValue)>) -> Vec<Check> {
    let (shown, manifest) = (text_of(path), text_of(manifest));
    set_item(
        &mut details,
        "bundle_manifest",
        PyValue::Str(manifest.clone()),
    );
    vec![
        check(
            "store",
            Status::Fail,
            [
                &shown[..],
                &cps(" is in a backup bundle ("),
                &manifest,
                &cps(
                    " is beside it); doctor does not open it, since opening it would change it \
                     and fail the bundle's hash",
                ),
            ]
            .concat(),
            Some(
                [
                    cps("copy "),
                    name_of(path),
                    cps(
                        " out of the bundle to a directory of its own first and point the store \
                         directory at the copy; `bettermemory backup verify` checks a bundle \
                         where it is",
                    ),
                ]
                .concat(),
            ),
            details,
        ),
        not_checked(
            "key",
            "the store is a backup bundle's file",
            "copy it out first",
        ),
    ]
}

/// `_unfinished_check`'s failure for a store file whose import from
/// bettermemory 8 did not finish.
fn unfinished_checks(path: &[u32], details: Vec<(PyValue, PyValue)>) -> Vec<Check> {
    vec![
        check(
            "store",
            Status::Fail,
            [
                path,
                &cps(
                    " is empty, and the bettermemory 8 store beside it is not imported: nobody \
                     ran the import, or it did not finish, and no daemon starts there",
                ),
            ]
            .concat(),
            Some(cps("run `bettermemory migrate v8` to bring it in")),
            details,
        ),
        not_checked("key", "the import is still to do", "run the import first"),
    ]
}

/// `_key_check`: the key the open read and, when it is present, the
/// head against the log's last row.
fn key_check(opened: &Opened) -> Check {
    let key = &opened.key;
    let mut details = vec![(
        PyValue::str("keys_dir"),
        PyValue::Str(text_of(&opened.keys_dir)),
    )];
    // `{"keys_dir": ..., **state.details(), "head_seq": ...}`: the state's
    // keys are a dict's, so only "keys_dir" can be met again.
    let keys_dir = PyValue::str("keys_dir");
    for (k, v) in &key.details {
        if *k == keys_dir {
            details[0].1 = v.clone();
        } else {
            details.push((k.clone(), v.clone()));
        }
    }
    let head_seq = opened.status_head_seq.clone().unwrap_or(PyValue::None);
    set_item(&mut details, "head_seq", head_seq);
    if !key.present {
        return check(
            "key",
            Status::Fail,
            key.summary.clone(),
            key.remedy.clone(),
            details,
        );
    }
    let finding = head_finding(
        opened.head.as_ref(),
        opened.tail.as_ref(),
        &text_of(&opened.head_path),
    );
    let findings: Vec<Finding> = finding.into_iter().collect();
    from_findings("key", &findings, key.summary.clone(), &details)
}

/// The store check's verdict on an opened store, and the key's.
fn opened_checks(path: &Path, opened: &Opened, mut details: Vec<(PyValue, PyValue)>) -> Vec<Check> {
    let shown = text_of(path);
    let int = |n: i64| PyValue::int(i128::from(n));
    let orphans: Vec<PyValue> = opened
        .orphans
        .iter()
        .map(|o| PyValue::Str(text_of(o)))
        .collect();
    for (k, v) in [
        ("store_id", PyValue::Str(opened.store_id.clone())),
        ("schema_version", opened.schema_version.clone()),
        ("memories", int(opened.memories)),
        ("tombstones", int(opened.tombstones)),
        ("episodes", int(opened.episodes)),
        ("log_rows", int(opened.log_rows)),
        ("size_bytes", PyValue::int(i128::from(opened.size_bytes))),
        ("orphans", PyValue::List(orphans)),
    ] {
        set_item(&mut details, k, v);
    }
    let schema = int_text(&opened.schema_version);
    let mut findings = Vec::new();
    if opened.schema_version != PyValue::int(i128::from(SCHEMA_VERSION)) {
        findings.push(Finding {
            status: Status::Warn,
            summary: [
                &shown[..],
                &cps(&format!(
                    " is schema {schema}; this build writes schema {SCHEMA_VERSION}"
                )),
            ]
            .concat(),
            remedy: Some(cps(&format!(
                "no release writes schema {schema}: run `bettermemory log verify` to check the \
                 store"
            ))),
        });
    }
    if let Some(last) = opened.orphans.last() {
        let name = name_of(path);
        let name_text = crate::json::utf8_text(&name);
        findings.push(Finding {
            status: Status::Warn,
            summary: [
                &shown[..],
                &cps(" was created fresh after the previous store was lost; that store is saved beside it as "),
                &name_of(last),
            ]
            .concat(),
            remedy: Some(cps(&format!(
                "to restore it: close every session using bettermemory, run `bettermemory down`, \
                 move {name_text}, {name_text}-wal and {name_text}-shm to another folder (what \
                 was saved since the loss is only in them), then copy the saved file to \
                 {name_text}; delete the saved file to keep the fresh store"
            ))),
        });
    }
    let ok_summary = [
        &shown[..],
        &cps(&format!(
            " opens: schema {schema}, {} memories, {} log rows",
            opened.memories, opened.log_rows
        )),
    ]
    .concat();
    vec![
        from_findings("store", &findings, ok_summary, &details),
        key_check(opened),
    ]
}

/// `check_store`: the store file (`store`) and its key (`key`) from one
/// read-only open. `found` answers `path.is_file()`, else
/// `path.exists()`; `holds_v8` is `store.holds_v8_files(directory)`;
/// `bundle_manifest` is `backup.bundle_manifest_beside(path)`;
/// `unfinished` is `store_unfinished.unfinished_at(path)`; `open` is
/// `Store.open(path, read_only=True)` and `read` the reads made on what
/// it opened (status, orphans, key, head, the log's last row and
/// `index_report`, which becomes `ctx.index`). What the open raises
/// outside `ValueError`, `sqlite3.Error` and `OSError`, and anything a
/// read raises, escapes as `Err`.
pub fn check_store<O>(
    ctx: &mut Context,
    found: impl FnOnce(&Path) -> Found,
    holds_v8: impl FnOnce(&Path) -> bool,
    bundle_manifest: impl FnOnce(&Path) -> Option<PathBuf>,
    unfinished: impl FnOnce(&Path) -> bool,
    open: impl FnOnce(&Path) -> Result<O, OpenFailure>,
    read: impl FnOnce(O) -> Result<Opened, CheckError>,
) -> Result<Vec<Check>, Escaped> {
    let Some(directory) = ctx.directory.clone() else {
        let (why, remedy) = ("the store's directory is not known", "fix the config first");
        return Ok(vec![
            not_checked("store", why, remedy),
            not_checked("key", why, remedy),
        ]);
    };
    let path = store_path(&directory, HOST);
    let shown = text_of(&path);
    let details = vec![(PyValue::str("path"), PyValue::Str(shown.clone()))];
    match found(&path) {
        Found::File => {}
        other => {
            return Ok(missing_store_checks(
                &directory, &shown, other, holds_v8, details,
            ));
        }
    }
    if let Some(manifest) = bundle_manifest(&path) {
        return Ok(bundle_checks(&path, &manifest, details));
    }
    if unfinished(&path) {
        return Ok(unfinished_checks(&shown, details));
    }
    let store = match open(&path) {
        Ok(store) => store,
        Err(OpenFailure::RestoreRunning) => {
            let why = "a restore of the store is running";
            let again = "run `bettermemory doctor` again when the restore has finished";
            return Ok(vec![
                not_checked("store", why, again),
                not_checked("key", why, again),
            ]);
        }
        Err(OpenFailure::Escapes(class)) => return Err(Escaped::Open(class)),
        Err(failure) => {
            return Ok(vec![
                check(
                    "store",
                    Status::Fail,
                    failure.summary(&shown),
                    Some(open_remedy(&shown, &failure)),
                    details,
                ),
                not_checked("key", "the store does not open", "fix the store first"),
            ]);
        }
    };
    let opened = read(store).map_err(Escaped::Read)?;
    ctx.index = Some(opened.index.clone());
    Ok(opened_checks(&path, &opened, details))
}

/// `check_restore`: a restore that did not finish (fail) or one running
/// (warn). `state_finding` is `restore_lock.state_finding`
/// ([`restore_lock::state_finding`]); what it raises escapes as `Err`.
pub fn check_restore<E>(
    ctx: &Context,
    state_finding: impl FnOnce(&Path) -> Result<restore_lock::Finding, E>,
) -> Result<Check, E> {
    let Some(directory) = &ctx.directory else {
        return Ok(not_checked(
            "restore",
            "the store's directory is not known",
            "fix the config first",
        ));
    };
    let finding = state_finding(&store_path(directory, HOST))?;
    let status = match finding.state {
        State::Clear => Status::Ok,
        State::Running => Status::Warn,
        State::Unfinished => Status::Fail,
    };
    Ok(check(
        "restore",
        status,
        finding.summary,
        finding.remedy,
        finding.details,
    ))
}

/// `check_index`: `index_check::doctor_check` on what the store check's
/// open found (`ctx.index`), with the same closures.
pub fn check_index(
    ctx: &Context,
    found: impl FnOnce(&Path) -> Found,
    is_bundle: impl FnOnce(&Path) -> bool,
    open_report: impl FnOnce(&Path) -> Result<IndexReport, Unopened>,
) -> Result<Check, CheckError> {
    doctor_check(
        ctx.directory.as_deref(),
        ctx.index.clone(),
        found,
        is_bundle,
        open_report,
    )
}
