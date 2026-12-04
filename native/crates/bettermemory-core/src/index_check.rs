//! The integrity and optimize half of `store_index.py`: a store's pages
//! (`quick_check`), its FTS5 index against its rows (`fts_integrity`) and
//! the tokenizer it is spelled by (`tokenizer_drift`), as doctor's index
//! check (`doctor_check`) and backup verify's problems (`index_problems`)
//! report them, and `PRAGMA optimize` for the daemon (`optimize`,
//! `optimize_apart`).
//!
//! Every check runs over a `rusqlite::Connection`, which may be
//! read-only: the integrity-check runs on a copy in memory made with the
//! store's own definition, and writes nothing beside the store. The clock,
//! the file system and the store's open reach the code as arguments.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rusqlite::fallible_iterator::FallibleIterator;
use rusqlite::types::{Value, ValueRef};
use rusqlite::{params_from_iter, Batch, Connection};

use crate::config::{pure_path, windows_splitroot, Flavour};
use crate::doctor_model::{from_findings, not_checked, Check, Finding, Status};
use crate::event_hook::BusyTimeout;
use crate::fsutil::fsdecode;
use crate::lexicon::python_tokenizer_fingerprint;
use crate::pyre::regex::Regex;
use crate::pyre::tree::IGNORECASE;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::open::WritableStore;
use crate::store::reads::{failure_of, ReadError};
use crate::store::{stored_tokenizer, StoreError};
use crate::unicode::cps;

/// How many problems `PRAGMA quick_check` is asked to list at most.
pub const QUICK_CHECK_MESSAGES: u32 = 20;

/// `_FTS_DEFINITION`: the start of an FTS5 table named `memories_fts` as
/// `sqlite_master` keeps its definition, with its flags.
pub const FTS_DEFINITION: (&str, u32) = (
    r#"\s*CREATE\s+VIRTUAL\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?[\"`\[]?memories_fts[\"`\]]?\s+USING\s+fts5\s*\("#,
    IGNORECASE,
);

/// The shadow tables FTS5 keeps an external-content table's index in.
pub const FTS_SHADOWS: [&str; 4] = ["data", "idx", "docsize", "config"];

/// What `fts_integrity` answers for a store without an FTS5 definition.
pub const NO_TABLE: &str = "the store has no FTS5 table memories_fts to check";
/// The prefix of a read that failed.
pub const NOT_READ: &str = "the index could not be read: ";
/// The prefix of a definition SQLite would not make again.
pub const NOT_MADE: &str = "the index's definition could not be made again: ";

/// The repairs the findings name.
pub const REPAIR_PAGES: &str =
    "a page of the store file is damaged: restore the newest bundle that \
`bettermemory backup verify` reads ok with `bettermemory backup restore`, which keeps the damaged \
file aside; `bettermemory log verify` reads what the file still holds";
pub const REPAIR_INDEX: &str = "run `bettermemory index rebuild`: it rebuilds the index from the \
memories, which a drift leaves as they are";
pub const REPAIR_TOKENIZER: &str = "the owner's next writing open re-spells it (the daemon's next \
start, or any writing command); `bettermemory index rebuild` does it now";

/// The bits `PRAGMA optimize` runs with: analyse the tables that may
/// benefit (0x02), looking at every table (0x10000).
pub const OPTIMIZE_MASK: u32 = 0x10002;

/// `IndexReport`: what the checks found on one store connection.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexReport {
    /// `PRAGMA quick_check`'s messages, empty when it reads ok.
    pub pages: Vec<String>,
    /// What FTS5's integrity-check said, None when the index matches.
    pub fts: Option<String>,
    /// `(stored, live)` when the store names another tokenizer.
    pub tokenizer: Option<(Option<PyStr>, String)>,
    /// The memory rows copied.
    pub memories: u64,
    /// How long the checks took, in seconds.
    pub seconds: f64,
}

/// An error the reference lets through a check: an sqlite3 error outside
/// the class it catches, or what the drift read raised besides
/// `sqlite3.DatabaseError`.
#[derive(Debug)]
pub enum CheckError {
    Sqlite(rusqlite::Error),
    Store(StoreError),
}

impl From<rusqlite::Error> for CheckError {
    fn from(e: rusqlite::Error) -> Self {
        CheckError::Sqlite(e)
    }
}

/// The sqlite3 class of `e` (`ProgrammingError` for what rusqlite refuses
/// before SQLite runs, as `sqlite3` refuses it).
fn class_of(e: &rusqlite::Error) -> &'static str {
    failure_of(e).map_or("ProgrammingError", |(class, _)| class)
}

/// `isinstance(e, sqlite3.DatabaseError)`: every class of
/// `sqlite3.Error` but `InterfaceError`, and not `MemoryError`.
pub fn is_database_error(e: &rusqlite::Error) -> bool {
    !matches!(class_of(e), "MemoryError" | "InterfaceError")
}

/// `str(exc)` of an sqlite3 error: SQLite's own message, or the words
/// `sqlite3` refuses with before SQLite runs.
pub fn sqlite_text(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(_, Some(m)) => m.clone(),
        rusqlite::Error::SqliteFailure(f, None) => {
            rusqlite::ffi::code_to_str(f.extended_code).to_owned()
        }
        rusqlite::Error::SqlInputError { msg, .. } => msg.clone(),
        rusqlite::Error::MultipleStatement => ONE_STATEMENT.to_owned(),
        rusqlite::Error::NulError(_) => NULL_CHARACTER.to_owned(),
        other => other.to_string(),
    }
}

/// `sqlite3`'s OperationalError for a text column that is not UTF-8:
/// its words name the column and the text up to its first NUL, each
/// byte past ASCII written U+FFFD, a valid UTF-8 sequence included
/// (`PyErr_Format`'s `%s` as CPython 3.11 to 3.14 spell it).
fn not_utf8(column: &str, text: &[u8]) -> rusqlite::Error {
    let shown = text.split(|&b| b == 0).next().unwrap_or_default();
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
        Some(format!(
            "Could not decode to UTF-8 column '{}' with text '{}'",
            ascii_or_replaced(column.as_bytes()),
            ascii_or_replaced(shown)
        )),
    )
}

/// `bytes`, each byte past ASCII written U+FFFD.
fn ascii_or_replaced(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| {
            if b.is_ascii() {
                char::from(b)
            } else {
                '\u{fffd}'
            }
        })
        .collect()
}

/// Column `i` of `row` as `sqlite3` hands it over: a text not UTF-8
/// raises.
fn fetched(row: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Value> {
    Ok(match row.get_ref(i)? {
        ValueRef::Text(t) => Value::Text(
            std::str::from_utf8(t)
                .map_err(|_| not_utf8(row.as_ref().column_name(i).unwrap_or(""), t))?
                .to_owned(),
        ),
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::Integer(i),
        ValueRef::Real(f) => Value::Real(f),
        ValueRef::Blob(b) => Value::Blob(b.to_vec()),
    })
}

/// `str(value)` of column `i` of `row`.
fn py_text(row: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<String> {
    match fetched(row, i)? {
        Value::Text(t) => Ok(t),
        Value::Null => Ok("None".to_owned()),
        Value::Integer(n) => Ok(n.to_string()),
        Value::Real(f) => Ok(crate::float_repr::repr(f)),
        Value::Blob(b) => Ok(crate::store::SqlValue::Blob(b).py_str()),
    }
}

/// `quick_check`: `PRAGMA quick_check(20)`'s messages, none when the file
/// reads ok; a `DatabaseError` reads as its message.
pub fn quick_check(conn: &Connection) -> Result<Vec<String>, rusqlite::Error> {
    let run = || -> rusqlite::Result<Vec<String>> {
        let mut statement = conn.prepare(&format!("PRAGMA quick_check({QUICK_CHECK_MESSAGES})"))?;
        let mut rows = statement.query([])?;
        let mut messages = Vec::new();
        while let Some(row) = rows.next()? {
            messages.push(py_text(row, 0)?);
        }
        Ok(messages)
    };
    match run() {
        Ok(messages) if messages == ["ok"] => Ok(Vec::new()),
        Ok(messages) => Ok(messages),
        Err(e) if is_database_error(&e) => Ok(vec![sqlite_text(&e)]),
        Err(e) => Err(e),
    }
}

fn fts_definition() -> &'static Regex {
    static BUILT: OnceLock<Regex> = OnceLock::new();
    BUILT.get_or_init(|| {
        Regex::new_str(FTS_DEFINITION.0, FTS_DEFINITION.1)
            .expect("the engine builds _FTS_DEFINITION")
    })
}

/// `_FTS_DEFINITION.match(text)`: where the match ends, in code points.
pub fn definition_match(text: &[u32]) -> Option<usize> {
    let found = fts_definition()
        .r#match(text, 0, isize::MAX)
        .expect("a str pattern on str text");
    found.and_then(|m| m.span(0)).map(|(_, end)| end as usize)
}

/// The words `sqlite3` refuses a query holding a NUL with
/// (`ProgrammingError`), before SQLite sees it.
pub const NULL_CHARACTER: &str = "the query contains a null character";
/// The words `sqlite3` refuses a second statement with
/// (`ProgrammingError`).
pub const ONE_STATEMENT: &str = "You can only execute one statement at a time.";

/// `lstrip_sql` of CPython's `_sqlite/statement.c`: the text after
/// white space (space, tab, form feed, newline, carriage return), line
/// comments and C comments, or None when nothing else follows. A line
/// comment that reaches the end, or a C comment left open, ends the text.
fn lstrip_sql(tail: &[u8]) -> Option<usize> {
    let mut pos = 0;
    while pos < tail.len() {
        match tail[pos] {
            b' ' | b'\t' | 0x0c | b'\n' | b'\r' => pos += 1,
            b'-' if tail.get(pos + 1) == Some(&b'-') => {
                pos += 2;
                while pos < tail.len() && tail[pos] != b'\n' {
                    pos += 1;
                }
                if pos == tail.len() {
                    return None;
                }
                pos += 1;
            }
            b'/' if tail.get(pos + 1) == Some(&b'*') => {
                pos += 2;
                while pos < tail.len() && !(tail[pos] == b'*' && tail.get(pos + 1) == Some(&b'/')) {
                    pos += 1;
                }
                if pos == tail.len() {
                    return None;
                }
                pos += 2;
            }
            _ => return Some(pos),
        }
    }
    None
}

/// `scratch.execute(definition)` as `sqlite3` runs it
/// (`pysqlite_statement_create` of CPython 3.11 to 3.14): a text holding
/// a NUL is refused before SQLite sees it; the first statement is
/// prepared, and refused with SQLite's error; anything but white space
/// and comments after it (an empty statement `;` included) is refused
/// before it runs; then it runs. rusqlite's own `prepare` reads a text
/// only up to its first NUL and prepares the tail to judge it, so the
/// first statement is taken through `Batch` and its end read from its
/// own text (`sqlite3_sql`, which a statement without parameters gives
/// back unexpanded). A text that holds no statement runs as nothing,
/// and a statement that returns rows is stepped once, as `sqlite3`
/// steps it.
pub fn make_again(scratch: &Connection, definition: &str) -> rusqlite::Result<()> {
    if let Err(nul) = std::ffi::CString::new(definition) {
        return Err(rusqlite::Error::NulError(nul));
    }
    let mut batch = Batch::new(scratch, definition);
    // A text of white space and comments only prepares no statement,
    // which `sqlite3` runs as nothing.
    let Some(mut statement) = batch.next()? else {
        return Ok(());
    };
    let first = statement.expanded_sql().unwrap_or_default();
    let tail = definition
        .strip_prefix(first.as_str())
        .unwrap_or(definition);
    if lstrip_sql(tail.as_bytes()).is_some() {
        return Err(rusqlite::Error::MultipleStatement);
    }
    // `sqlite3` steps the statement once: a statement that returns rows
    // runs to its first row, and an error past it is not seen.
    statement.query([])?.next()?;
    Ok(())
}

/// The rows and the four shadow tables copied into `scratch`, counting
/// the memory rows in `copied`.
fn copy_index(conn: &Connection, scratch: &Connection, copied: &mut u64) -> rusqlite::Result<()> {
    let mut read = conn.prepare("SELECT rowid, body_fts, scopes_fts FROM memories")?;
    let mut rows = read.query([])?;
    let mut insert =
        scratch.prepare("INSERT INTO memories(rowid, body_fts, scopes_fts) VALUES (?, ?, ?)")?;
    // `sqlite3`'s cursor steps to the next row before it hands over the
    // current one, so a step that fails loses the row already read.
    let mut current = rows.next()?;
    while let Some(row) = current {
        let values = (0..3)
            .map(|i| fetched(row, i))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        current = rows.next()?;
        insert.execute(params_from_iter(values))?;
        *copied += 1;
    }
    for name in FTS_SHADOWS {
        let table = format!("memories_fts_{name}");
        let mut info = scratch.prepare(&format!("PRAGMA table_info({table})"))?;
        let mut columns = Vec::new();
        let mut infos = info.query([])?;
        while let Some(row) = infos.next()? {
            columns.push(py_text(row, 1)?);
        }
        // D1: a shadow table the store's own definition does not make
        // (columnsize=0 keeps no docsize) is not copied; the reference
        // reads it and reports the index unreadable.
        if columns.is_empty() {
            continue;
        }
        let listed = columns.join(", ");
        let marks = vec!["?"; columns.len()].join(", ");
        scratch.execute(&format!("DELETE FROM {table}"), [])?;
        let mut insert =
            scratch.prepare(&format!("INSERT INTO {table}({listed}) VALUES ({marks})"))?;
        let mut source = conn.prepare(&format!("SELECT {listed} FROM {table}"))?;
        let width = source.column_count();
        let mut rows = source.query([])?;
        while let Some(row) = rows.next()? {
            let values = (0..width)
                .map(|i| fetched(row, i))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            insert.execute(params_from_iter(values))?;
        }
    }
    Ok(())
}

/// `fts_integrity`: FTS5's integrity-check of `memories_fts` (`rank` 1:
/// the index against the rows it indexes) on a copy in memory made with
/// the store's own definition. Answers what the check said (None when
/// the index matches the rows, or why it could not be checked) and how
/// many memory rows were copied.
pub fn fts_integrity(conn: &Connection) -> Result<(Option<String>, u64), rusqlite::Error> {
    let read = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?",
        ["memories_fts"],
        |row| match fetched(row, 0)? {
            Value::Text(t) => Ok(Some(t)),
            // `str()` of a number or bytes never starts as the pattern does.
            _ => Ok(None),
        },
    );
    let definition = match read {
        Ok(definition) => definition,
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) if is_database_error(&e) => {
            return Ok((Some(format!("{NOT_READ}{}", sqlite_text(&e))), 0))
        }
        Err(e) => return Err(e),
    };
    let Some(definition) = definition.filter(|d| definition_match(&cps(d)).is_some()) else {
        return Ok((Some(NO_TABLE.to_owned()), 0));
    };
    let scratch = Connection::open_in_memory()?;
    let mut copied = 0;
    scratch.execute(
        "CREATE TABLE memories(rowid INTEGER PRIMARY KEY, body_fts TEXT, scopes_fts TEXT)",
        [],
    )?;
    match make_again(&scratch, &definition) {
        Ok(()) => {}
        Err(e) if class_of(&e) != "MemoryError" => {
            return Ok((Some(format!("{NOT_MADE}{}", sqlite_text(&e))), copied))
        }
        Err(e) => return Err(e),
    }
    scratch.execute("BEGIN", [])?;
    match copy_index(conn, &scratch, &mut copied) {
        Ok(()) => {}
        Err(e) if is_database_error(&e) => {
            return Ok((Some(format!("{NOT_READ}{}", sqlite_text(&e))), copied))
        }
        Err(e) => return Err(e),
    }
    scratch.execute("COMMIT", [])?;
    match scratch.execute(
        "INSERT INTO memories_fts(memories_fts, rank) VALUES ('integrity-check', 1)",
        [],
    ) {
        Ok(_) => Ok((None, copied)),
        Err(e) if is_database_error(&e) => Ok((Some(sqlite_text(&e)), copied)),
        Err(e) => Err(e),
    }
}

/// `tokenizer_drift`: `(stored, live)` when the tokenizer the store names
/// is not the reference's (`python_tokenizer_fingerprint`; the native
/// fingerprint is never compared), None when they agree.
pub fn tokenizer_drift(conn: &Connection) -> Result<Option<(Option<PyStr>, String)>, StoreError> {
    let stored = stored_tokenizer(conn)?;
    let live = python_tokenizer_fingerprint();
    Ok(if stored.as_deref() == Some(&cps(&live)[..]) {
        None
    } else {
        Some((stored, live))
    })
}

/// `index_report`: the three checks on `conn`, timed by `monotonic`. A
/// `sqlite3.DatabaseError` of the drift read answers no drift; anything
/// else it raises is the answer.
pub fn index_report(
    conn: &Connection,
    monotonic: &mut dyn FnMut() -> f64,
) -> Result<IndexReport, CheckError> {
    let started = monotonic();
    let pages = quick_check(conn)?;
    let (fts, memories) = fts_integrity(conn)?;
    let tokenizer = match tokenizer_drift(conn) {
        Ok(drift) => drift,
        Err(StoreError::Sqlite(e)) if is_database_error(&e) => None,
        Err(StoreError::NotUtf8 { .. }) => None,
        Err(e) => return Err(CheckError::Store(e)),
    };
    let seconds = monotonic() - started;
    Ok(IndexReport {
        pages,
        fts,
        tokenizer,
        memories,
        seconds,
    })
}

/// `_more(items)` for `count` items.
fn more(count: usize) -> String {
    if count > 1 {
        format!(" (and {} more)", count - 1)
    } else {
        String::new()
    }
}

fn dict(items: &[(&str, &str)]) -> PyValue {
    PyValue::Dict(
        items
            .iter()
            .map(|(k, v)| (PyValue::str(k), PyValue::str(v)))
            .collect(),
    )
}

/// `index_problems` over a report: backup verify's problems, a damaged
/// page as `snapshot_unreadable`, an index that does not match its rows
/// as `index_drift`.
pub fn problems_of(report: &IndexReport) -> Vec<PyValue> {
    let mut problems = Vec::new();
    if !report.pages.is_empty() {
        let shown = report
            .pages
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ");
        let rest = report.pages.len().saturating_sub(2);
        problems.push(dict(&[
            ("problem", "snapshot_unreadable"),
            ("check", "quick_check"),
            ("detail", &format!("{shown}{}", more(rest))),
        ]));
    }
    if let Some(fts) = &report.fts {
        problems.push(dict(&[
            ("problem", "index_drift"),
            ("detail", fts),
            (
                "repair",
                "restore it, then run `bettermemory index rebuild`",
            ),
        ]));
    }
    problems
}

/// `index_problems`: `index_report` on the bundle's snapshot, as problems.
pub fn index_problems(
    conn: &Connection,
    monotonic: &mut dyn FnMut() -> f64,
) -> Result<Vec<PyValue>, CheckError> {
    Ok(problems_of(&index_report(conn, monotonic)?))
}

/// What is at the store file's path: `is_file()`, else `exists()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    File,
    Absent,
    NotAFile,
}

/// Why the read-only open `doctor_check` makes gave no report.
#[derive(Debug)]
pub enum Unopened {
    /// `RestoreRunningError`.
    RestoreRunning,
    /// `ValueError`, `sqlite3.Error` or `OSError`.
    DoesNotOpen,
    /// What `index_report` raised on the open store, which the reference
    /// lets through.
    Raised(CheckError),
}

/// Python's `round(x, 6)`: the correctly rounded decimal, read back.
fn round6(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.6}").parse().unwrap_or(x)
}

fn joined(parts: &[&[u32]]) -> PyStr {
    parts.concat()
}

/// The decision of `doctor_check` once it holds a report: its details,
/// each problem a finding naming its repair, and the check from them.
pub fn doctor_decision(path: &[u32], report: &IndexReport) -> Check {
    let live = python_tokenizer_fingerprint();
    let str_of = |t: &str| PyValue::str(t);
    let stored = match &report.tokenizer {
        None => str_of(&live),
        Some((stored, _)) => stored.clone().map_or(PyValue::None, PyValue::Str),
    };
    let pages = if report.pages.is_empty() {
        str_of("ok")
    } else {
        PyValue::List(report.pages.iter().map(|p| str_of(p)).collect())
    };
    let fts = report
        .fts
        .as_deref()
        .filter(|f| !f.is_empty())
        .unwrap_or("ok");
    let details = vec![
        (str_of("path"), PyValue::Str(path.to_vec())),
        (str_of("quick_check"), pages),
        (str_of("fts_integrity"), str_of(fts)),
        (str_of("tokenizer_fingerprint"), str_of(&live)),
        (str_of("stored_tokenizer_fingerprint"), stored),
        (
            str_of("memories"),
            PyValue::int(i128::from(report.memories)),
        ),
        (str_of("seconds"), PyValue::Float(round6(report.seconds))),
    ];
    let mut findings = Vec::new();
    if let Some(first) = report.pages.first() {
        let text = format!(
            " has a damaged page (SQLite's quick_check: {first}{})",
            more(report.pages.len())
        );
        findings.push(Finding {
            status: Status::Fail,
            summary: joined(&[path, &cps(&text)]),
            remedy: Some(cps(REPAIR_PAGES)),
        });
    }
    if let Some(fts) = &report.fts {
        let text = format!(
            "'s search index does not match its memories (FTS5 integrity-check: {fts}): a search \
             can miss a memory, or offer one for words it does not hold"
        );
        findings.push(Finding {
            status: Status::Warn,
            summary: joined(&[path, &cps(&text)]),
            remedy: Some(cps(REPAIR_INDEX)),
        });
    }
    if let Some((stored, _)) = &report.tokenizer {
        let named = match stored {
            Some(s) if !s.is_empty() => s.clone(),
            _ => cps("none"),
        };
        let live16: String = live.chars().take(16).collect();
        findings.push(Finding {
            status: Status::Warn,
            summary: joined(&[
                path,
                &cps("'s search index is spelled by tokenizer "),
                &named[..named.len().min(16)],
                &cps(&format!(
                    " and this build's is {live16}: a search misses the memories the old one spelled"
                )),
            ]),
            remedy: Some(cps(REPAIR_TOKENIZER)),
        });
    }
    let ok_summary = joined(&[
        path,
        &cps(&format!(
            ": every page reads (quick_check) and the search index matches its {} memories \
             (FTS5 integrity-check)",
            report.memories
        )),
    ]);
    from_findings("index", &findings, ok_summary, &details)
}

/// The flavour of the host's `Path`.
#[cfg(windows)]
const HOST: Flavour = Flavour::Windows;
#[cfg(not(windows))]
const HOST: Flavour = Flavour::Posix;

/// `directory / STORE_FILENAME` as `pathlib` of CPython 3.13 spells it
/// under `flavour`: the directory's own text joined with the name by
/// `posixpath.join` or `ntpath.join`, then read as `config::pure_path`
/// reads a text. Under Windows the join adds no separator after a drive
/// without a root (`C:`), and a drive that is an incomplete UNC (`//a`)
/// gains one, so the name becomes the UNC's share and the path a share
/// with a root. A directory that is not UTF-8 keeps its spelling, with
/// the components Rust reads in it.
pub fn store_path(directory: &Path, flavour: Flavour) -> PathBuf {
    let name = crate::store::create::STORE_FILENAME;
    match directory.to_str() {
        Some(text) => PathBuf::from(pure_path(&joined_name(text, name, flavour), flavour)),
        None => directory.components().collect::<PathBuf>().join(name),
    }
}

/// `posixpath.join(text, name)` or `ntpath.join(text, name)` for a
/// relative `name` without a drive.
fn joined_name(text: &str, name: &str, flavour: Flavour) -> String {
    match flavour {
        Flavour::Posix => {
            if text.is_empty() || text.ends_with('/') {
                format!("{text}{name}")
            } else {
                format!("{text}/{name}")
            }
        }
        Flavour::Windows => {
            let path = text.replace('/', "\\");
            let (drive, root, rest) = windows_splitroot(&path);
            let rest = if rest.is_empty() || rest.ends_with('\\') {
                format!("{rest}{name}")
            } else {
                format!("{rest}\\{name}")
            };
            if root.is_empty() && !drive.is_empty() && !drive.ends_with([':', '\\']) {
                format!("{drive}\\{rest}")
            } else {
                format!("{drive}{root}{rest}")
            }
        }
    }
}

/// `doctor_check`: doctor's `index` check. `report` is the store check's
/// own when it ran one; else `open_report` opens the store read-only and
/// runs `index_report` on it. `found` answers what is at the store file's
/// path and `is_bundle` whether it is a backup bundle's file
/// (`bundle_manifest_beside`). A store that does not open, or that sits
/// in a bundle, reads "not checked".
pub fn doctor_check(
    directory: Option<&Path>,
    report: Option<IndexReport>,
    found: impl FnOnce(&Path) -> Found,
    is_bundle: impl FnOnce(&Path) -> bool,
    open_report: impl FnOnce(&Path) -> Result<IndexReport, Unopened>,
) -> Result<Check, CheckError> {
    let Some(directory) = directory else {
        return Ok(not_checked(
            "index",
            "the store's directory is not known",
            "fix the config first",
        ));
    };
    let path = store_path(directory, HOST);
    match found(&path) {
        Found::File => {}
        Found::NotAFile => {
            return Ok(not_checked(
                "index",
                "the store does not open",
                "fix the store first",
            ))
        }
        Found::Absent => {
            return Ok(Check {
                id: "index".to_owned(),
                status: Status::Ok,
                summary: cps("no store yet; its index is written with it"),
                remedy: None,
                details: Vec::new(),
            })
        }
    }
    if is_bundle(&path) {
        return Ok(not_checked(
            "index",
            "the store is a backup bundle's file",
            "copy it out first",
        ));
    }
    let report = match report {
        Some(report) => report,
        None => match open_report(&path) {
            Ok(report) => report,
            Err(Unopened::RestoreRunning) => {
                return Ok(not_checked(
                    "index",
                    "a restore of the store is running",
                    "run `bettermemory doctor` again when the restore has finished",
                ))
            }
            Err(Unopened::DoesNotOpen) => {
                return Ok(not_checked(
                    "index",
                    "the store does not open",
                    "fix the store first",
                ))
            }
            Err(Unopened::Raised(e)) => return Err(e),
        },
    };
    Ok(doctor_decision(&fsdecode(path.as_os_str()), &report))
}

/// The classes of `sqlite3.Error`.
const SQLITE_CLASSES: [&str; 8] = [
    "OperationalError",
    "DatabaseError",
    "IntegrityError",
    "ProgrammingError",
    "DataError",
    "InternalError",
    "NotSupportedError",
    "InterfaceError",
];

/// What `optimize` asks of an error: its `str()` when the reference
/// catches it (`sqlite3.Error` or `ValueError`), None when it lets it
/// through.
pub trait Caught {
    fn caught(&self) -> Option<String>;
}

impl Caught for ReadError {
    fn caught(&self) -> Option<String> {
        match self {
            ReadError::Sqlite(e) => (class_of(e) != "MemoryError").then(|| sqlite_text(e)),
            ReadError::Worded("ValueError", text) => Some(text.clone()),
            ReadError::Worded(..) => None,
            // The class `sqlite3` raises for a text not UTF-8, or another
            // the reference does not catch here.
            ReadError::Raised(class) => SQLITE_CLASSES.contains(class).then(|| (*class).to_owned()),
        }
    }
}

/// The store's side of `optimize`: `Store.busy_timeout` and
/// `Store.set_busy_timeout` (the seam `event_hook::within_hook_budget`
/// takes too), its connection and its path.
pub trait OptimizeSide<E>: BusyTimeout<E> {
    fn connection(&self) -> &Connection;
    fn path(&self) -> &Path;
}

impl OptimizeSide<ReadError> for WritableStore {
    fn connection(&self) -> &Connection {
        WritableStore::connection(self)
    }
    fn path(&self) -> &Path {
        WritableStore::path(self)
    }
}

/// A line `optimize` logs, as data: its level and its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Logged {
    pub level: &'static str,
    pub text: PyStr,
}

fn skipped(path: &Path, why: &str, text: &str) -> Logged {
    Logged {
        level: "info",
        text: joined(&[
            &cps("store "),
            &fsdecode(path.as_os_str()),
            &cps(&format!(": PRAGMA optimize ({why}) skipped: {text}")),
        ]),
    }
}

/// `optimize`: `PRAGMA optimize(0x10002)` on the store's connection with
/// its busy timeout 0 for the call and restored after, so a store another
/// connection is writing is skipped rather than waited on. Answers
/// whether it ran and the line it logs; an error outside `sqlite3.Error`
/// and `ValueError` is the answer. A store that holds no busy timeout
/// (no implementation does) runs with its timeout untouched.
pub fn optimize<E: Caught + From<rusqlite::Error>>(
    store: &mut dyn OptimizeSide<E>,
    why: &str,
    monotonic: &mut dyn FnMut() -> f64,
) -> Result<(bool, Logged), E> {
    let started = monotonic();
    let run = |store: &mut dyn OptimizeSide<E>| -> Result<(), E> {
        let wait = store.busy_timeout();
        if wait.is_some() {
            store.set_busy_timeout(0.0)?;
        }
        let ran = store
            .connection()
            .execute_batch(&format!("PRAGMA optimize({OPTIMIZE_MASK})"))
            .map_err(E::from);
        let restored = match wait {
            Some(wait) => store.set_busy_timeout(wait),
            None => Ok(()),
        };
        restored.and(ran)
    };
    match run(store) {
        Ok(()) => {
            let took = monotonic() - started;
            let text = joined(&[
                &cps("store "),
                &fsdecode(store.path().as_os_str()),
                &cps(&format!(": PRAGMA optimize ({why}) in {took:.6} s")),
            ]);
            Ok((
                true,
                Logged {
                    level: "debug",
                    text,
                },
            ))
        }
        Err(e) => match e.caught() {
            Some(text) => Ok((false, skipped(store.path(), why, &text))),
            None => Err(e),
        },
    }
}

/// How the reopen `optimize_apart` asks for failed.
#[derive(Debug)]
pub enum Reopen<E> {
    /// `sqlite3.Error`, `ValueError` or `OSError`, by its `str()`.
    Skipped(String),
    /// Anything else, which the reference lets through.
    Raised(E),
}

/// `optimize_apart`: `optimize` on a connection of its own (`reopen`,
/// `Store.reopen(busy_timeout=0)`), closed after by `close`. `path` is
/// the store's, for the line a failed reopen logs.
pub fn optimize_apart<S, E>(
    path: &Path,
    why: &str,
    reopen: impl FnOnce() -> Result<S, Reopen<E>>,
    close: impl FnOnce(S) -> Result<(), E>,
    monotonic: &mut dyn FnMut() -> f64,
) -> Result<(bool, Logged), E>
where
    S: OptimizeSide<E>,
    E: Caught + From<rusqlite::Error>,
{
    let mut other = match reopen() {
        Ok(other) => other,
        Err(Reopen::Skipped(text)) => return Ok((false, skipped(path, why, &text))),
        Err(Reopen::Raised(e)) => return Err(e),
    };
    let answer = optimize(&mut other, why, monotonic);
    let closed = close(other);
    match closed {
        Ok(()) => answer,
        Err(e) => Err(e),
    }
}
