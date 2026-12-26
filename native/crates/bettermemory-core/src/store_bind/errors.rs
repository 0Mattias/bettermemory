//! Each crate read error mapped, per variant, to the class the reference
//! raises there ([`BindError`]), and that class to the families the
//! objection reads' `except` clauses tell apart
//! ([`response_objections::ReadError`]).

use rusqlite::Connection;

use crate::digest_reads::ReadError as DigestReadError;
use crate::pyvalue::PyStr;
use crate::response_objections::ReadError as Family;
use crate::standing::ReadError as StandingError;
use crate::store::caller::ModelError;
use crate::store::event_reads::EventReadError;
use crate::store::provenance::ProvenanceError;
use crate::store::reads::{self, failure_of};
use crate::store::record_reads::{CandidateError, ReadError};
use crate::store::write::WriteError;
use crate::store::writers::RecordWriteError;
use crate::store::{sql_value, SqlValue, StoreError};
use crate::unicode;

/// What a bound read raises: the reference's exception, or a refusal
/// where this build does not answer as the reference does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindError {
    /// The class the reference raises and `str(exc)`, None where its
    /// wording is not reproduced (SQLite's and pydantic's texts, a held
    /// database error's). A caller that would show the text declines
    /// where it is None.
    Raised { class: String, text: Option<PyStr> },
    /// Not ported: what was met. Never one of the reference's classes.
    NotPorted(String),
}

impl BindError {
    fn class(class: &str) -> BindError {
        BindError::Raised {
            class: class.to_owned(),
            text: None,
        }
    }
}

/// The `OSError` family's built-in classes.
const OS_CLASSES: [&str; 18] = [
    "OSError",
    "BlockingIOError",
    "ChildProcessError",
    "ConnectionError",
    "BrokenPipeError",
    "ConnectionAbortedError",
    "ConnectionRefusedError",
    "ConnectionResetError",
    "FileExistsError",
    "FileNotFoundError",
    "InterruptedError",
    "IsADirectoryError",
    "NotADirectoryError",
    "PermissionError",
    "ProcessLookupError",
    "TimeoutError",
    "UnsupportedOperation",
    "EnvironmentError",
];

/// The `sqlite3.Error` family's classes.
const SQLITE_CLASSES: [&str; 9] = [
    "Error",
    "DatabaseError",
    "InterfaceError",
    "DataError",
    "OperationalError",
    "IntegrityError",
    "InternalError",
    "ProgrammingError",
    "NotSupportedError",
];

/// A class by the family the objection reads' `except` clauses catch it
/// as. `TombstonedError` and `MemoryNotFoundError` are `KeyError`s and
/// neither is the other's subclass.
pub fn family(class: &str) -> Family {
    match class {
        "MemoryNotFoundError" => Family::MemoryNotFound,
        "TombstonedError" => Family::Tombstoned,
        c if OS_CLASSES.contains(&c) => Family::Os,
        c if SQLITE_CLASSES.contains(&c) => Family::Sqlite,
        c => Family::Other(c.to_owned()),
    }
}

/// A rusqlite error by the class `sqlite3` raises for its result code.
fn sqlite(e: &rusqlite::Error) -> BindError {
    BindError::class(failure_of(e).map_or("DatabaseError", |(class, _)| class))
}

/// The removal's reason when `id` names a tombstone and no memory:
/// `load_one` raises TombstonedError there. None where the id names no
/// such tombstone, or the reason cannot be read.
fn tombstone_reason(conn: &Connection, id: &[u32]) -> Option<SqlValue> {
    let id = unicode::to_string(id)?;
    conn.query_row(
        "SELECT removed_reason FROM tombstones WHERE id = ?1 \
         AND NOT EXISTS (SELECT 1 FROM memories WHERE id = ?1)",
        [&id],
        |r| Ok(sql_value(r.get_ref(0)?)),
    )
    .ok()?
    .ok()
}

/// A record read's error (`store::record_reads`). `loading` is the id a
/// `load_one` asked for: a value it does not read is TombstonedError when
/// the id names a tombstone and no memory, its text `str(exc)` with the
/// reason as `str()` gives it (a BLOB's `repr(bytes)`), as
/// `_active_or_raise` formats it.
pub fn record(e: ReadError, conn: &Connection, loading: Option<&[u32]>) -> BindError {
    if let (ReadError::NotPorted(_), Some(id)) = (&e, loading) {
        if let Some(reason) = tombstone_reason(conn, id) {
            let id = unicode::to_string(id).unwrap_or_default();
            let raised = ReadError::raised(
                "TombstonedError",
                &format!("memory {id} was removed: {}", reason.py_str()),
            );
            return BindError::Raised {
                class: raised.class(),
                text: raised.text(),
            };
        }
    }
    match e {
        ReadError::Raised { class, .. } => BindError::Raised {
            class: class.to_owned(),
            text: e.text(),
        },
        ReadError::Record(r) => BindError::class(r.class()),
        ReadError::Sqlite(ref s) => sqlite(s),
        ReadError::Undecodable => BindError::class("OperationalError"),
        // The database error's class; its text would be rusqlite's
        // wording, not `str(exc)`.
        ReadError::Bind { .. } => BindError::class(&e.class()),
        ReadError::NotPorted(what) => BindError::NotPorted(what.to_owned()),
    }
}

/// A log read's error (`store::event_reads`, `use_reads`).
pub fn event(e: EventReadError) -> BindError {
    match e {
        EventReadError::NotPorted(what) => BindError::NotPorted(what.to_owned()),
        EventReadError::Store(StoreError::Sqlite(_) | StoreError::NotUtf8 { .. })
        | EventReadError::Sqlite(_)
        | EventReadError::Record(_)
        | EventReadError::Raised(_) => BindError::class(&e.class()),
        EventReadError::Store(other) => BindError::NotPorted(format!("a store read: {other:?}")),
    }
}

/// `scopes_for`'s error (`store::reads`).
pub fn scopes(e: reads::ReadError) -> BindError {
    match e {
        reads::ReadError::Worded(class, text) => BindError::Raised {
            class: class.to_owned(),
            text: Some(unicode::cps(&text)),
        },
        other => BindError::class(other.class()),
    }
}

/// The trust read's error (`store::provenance`).
pub fn provenance(e: ProvenanceError) -> BindError {
    match e {
        ProvenanceError::Raised { class, text } => BindError::Raised {
            class: class.to_owned(),
            text: text.map(|t| unicode::cps(&t)),
        },
        ProvenanceError::NotPorted(what) => BindError::NotPorted(what),
    }
}

/// A raised class, or a refusal where the class is the port's own
/// (`native:...`).
fn named(class: String) -> BindError {
    if class.starts_with("native:") {
        BindError::NotPorted(class)
    } else {
        BindError::class(&class)
    }
}

/// A digest read's error (`digest_reads`): the class it names.
pub fn digest(e: DigestReadError) -> BindError {
    BindError::class(e.class())
}

/// `standing_candidate_ids`' error: the digest's class, or the record
/// read's as [`record`] maps it.
pub fn candidate(e: CandidateError, conn: &Connection) -> BindError {
    match e {
        CandidateError::Digest(e) => digest(e),
        CandidateError::Read(e) => record(e, conn, None),
    }
}

/// `returned_rows`' error: a SQLite failure by the class `sqlite3` gives
/// its result code, any other by its class.
pub fn returned(e: RecordWriteError) -> BindError {
    match e {
        RecordWriteError::Write(WriteError::Sqlite(ref s)) => sqlite(s),
        other => named(other.class()),
    }
}

/// What `standing.out_of_force` raised: NotFoundError, UnicodeEncodeError,
/// the membership model's class or the date's; a naive `updated` and a
/// model read not ported are refusals.
pub fn standing(e: StandingError) -> BindError {
    match e {
        StandingError::NotFound(_) => BindError::class("NotFoundError"),
        StandingError::Unencodable => BindError::class("UnicodeEncodeError"),
        StandingError::Model(ModelError::Raised(class)) => BindError::class(class),
        StandingError::Model(ModelError::NotPorted(what)) => BindError::NotPorted(what.to_owned()),
        StandingError::Date(d) => BindError::class(d.name()),
        StandingError::NaiveUpdated => BindError::NotPorted("a naive updated".to_owned()),
    }
}
