//! What a store call raised, as the tool boundary meets it
//! (`_refusals_as_tool_errors`): a `KeyError` the store defines by its
//! kind and argument, a `ValueError` with its text, an operational SQLite
//! error with its code, anything else by its class.

use crate::attestation_paths::Raised as PathRaised;
use crate::handler_conflicts::sqlite_failure;
use crate::handler_log::{recorder_failure, VALUE_ERRORS};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::reads::{failure_of, STORE_BUSY};
use crate::store::record_reads::ReadError;
use crate::store::schema::Absent;
use crate::store::write::WriteError;
use crate::store::writers::RecordWriteError;
use crate::tool_handlers::{Failure, SqliteFailure, STORE_FULL};
use crate::unicode::cps;
use crate::verify_anchoring::detect::DriftError;

/// `store.retryable_code`: SQLITE_BUSY and SQLITE_LOCKED are
/// `store_busy`, SQLITE_FULL is `store_full`, by the primary code.
pub fn retryable_code(exc: &SqliteFailure) -> Option<&'static str> {
    match exc.code? & 0xFF {
        5 | 6 => Some(STORE_BUSY),
        13 => Some(STORE_FULL),
        _ => None,
    }
}

/// An exception of class `class` raised with `message`.
pub fn raised(class: &str, message: &[u32]) -> Failure {
    let absent = |kind| Failure::Absent(kind, vec![PyValue::Str(message.to_vec())]);
    match class {
        "NotFoundError" => absent(Absent::NotFound),
        "MemoryNotFoundError" | "TombstonedError" | "ForgottenError" | "NotTombstonedError" => {
            absent(Absent::Message)
        }
        "OperationalError" => Failure::Sqlite(SqliteFailure {
            code: None,
            text: message.to_vec(),
        }),
        c if VALUE_ERRORS.contains(&c) => Failure::Value(message.to_vec()),
        c => Failure::Other(cps(c)),
    }
}

/// What a read over the store's own connection raised.
pub fn sqlite(e: &rusqlite::Error) -> Failure {
    match failure_of(e) {
        Some(("OperationalError", _)) => Failure::Sqlite(sqlite_failure(e)),
        Some((class, _)) => Failure::Other(cps(class)),
        None => Failure::Other(cps("DatabaseError")),
    }
}

/// What a write transaction raised.
pub fn write(e: WriteError) -> Failure {
    match e {
        WriteError::Sqlite(e) => sqlite(&e),
        WriteError::Callback(e) => recorder_failure(e),
        // `sqlite3.OperationalError` in the reference.
        WriteError::RolledBack(_) => raised("OperationalError", &e.message_points()),
        // Its connection is held to reading, which the boundary reads by
        // the code (`_read_only`).
        WriteError::LaterWriter { .. } => Failure::Sqlite(SqliteFailure {
            code: Some(crate::tool_handlers::SQLITE_READONLY),
            text: e.message_points(),
        }),
        WriteError::Refused { class, .. } => raised(class, &e.message_points()),
        WriteError::Version(ref v) => Failure::Value(cps(&v.message)),
        other => Failure::Other(cps(other.class())),
    }
}

/// What a record writer raised.
pub fn record_write(e: RecordWriteError) -> Failure {
    match e {
        RecordWriteError::Raised { class, message } => raised(class, &message),
        RecordWriteError::Write(e) => write(e),
        other => {
            let text = other.text().unwrap_or_default();
            raised(&other.class(), &text)
        }
    }
}

/// What a record read raised.
pub fn read(e: ReadError) -> Failure {
    match e {
        ReadError::Raised { class, message } => raised(class, &message),
        ReadError::Sqlite(e) | ReadError::Bind { error: e, .. } => sqlite(&e),
        other => raised(&other.class(), &PyStr::new()),
    }
}

/// What a read of the paths a record names raised.
pub fn drift(e: DriftError) -> Failure {
    match e {
        DriftError::Raised(PathRaised::Value(text)) => Failure::Value(text),
        e => Failure::Other(cps(&format!("{e:?}"))),
    }
}
