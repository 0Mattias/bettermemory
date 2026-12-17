//! The log half of `host_capture_log`: the handlers' event log
//! ([`UseLog`]) bound to the telemetry recorder over the signed store and
//! the store's backward event read (`handlers/_shared.py` 536-733,
//! `handlers/search.py` `_record_search`, `events.py` 825-951).
//!
//! [`HostLog`] records through [`Recorder::record_typed`], so what the
//! recorder raises (a state row's failure, the declaration's and the
//! capture's errors on either row class, the keyword `TypeError`, the
//! warning handler's error) reaches the handler as the exception itself,
//! and a busy or full store is still a `RetryableRefusal` at the tool
//! boundary ([`recorder_failure`]). The backward read is
//! `store.iter_events_backward()` over the sink's connection, or over the
//! keyless connection when the sink holds none, one row at a time and
//! no row after the scan's `break`; the rows read before a raise are
//! handed over first, then the raise ([`read_error`]), as the reference's
//! generator raises mid-iteration.

use std::ops::ControlFlow;

use rusqlite::Connection;

use crate::event_hook::HookScope;
use crate::event_recorder::{EventSink, PyException, Recorder, RecorderLogger};
use crate::identity::Published;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::event_reads::{visit_events_backward, EventReadError};
use crate::store::exception::{ExceptionFamily, StoreException};
use crate::store::reads::failure_of;
use crate::store::record_event::EventTransaction;
use crate::store::recorder::StoreEventSink;
use crate::store::StoreError;
use crate::tool_handlers::{Failure, SqliteFailure};
use crate::unicode::cps;
use crate::use_tokens::{Row, UseLog};

/// `ValueError` and its subclasses a store, a validator or the reference
/// itself defines: what `_refusals_as_tool_errors`' `except ValueError`
/// turns into a `RefusedError` with its text. The reference's own are
/// every `ValueError` subclass under `bettermemory` but the three
/// `ToolError`s, which that wrapper re-raises as they are.
pub const VALUE_ERRORS: [&str; 19] = [
    "ValueError",
    "UnicodeError",
    "UnicodeEncodeError",
    "UnicodeDecodeError",
    "UnicodeTranslateError",
    "JSONDecodeError",
    "ValidationError",
    // `anchor.py`, `control_tokens.py`, `key_lifecycle.py`, `mirror.py`,
    // `policy.py`, `review.py`.
    "AnchorFileError",
    "ControlTokenError",
    "_ImportFileError",
    "MirrorRefused",
    "PolicyRefusal",
    "ReviewAnswerError",
    // `restore_lock.py`, `store_admission.py`, `store_schema.py`,
    // `store_versions.py`.
    "RestoreLockedError",
    "RestoreRunningError",
    "LaterStoreError",
    "StoreRefusedError",
    "UnknownFieldsError",
    "StoreVersionError",
];

/// The class of a native decline, as `EventReadError::class` spells it.
pub const NOT_PORTED: &str = "native:not_ported";

/// The text `str(exc)` of a `sqlite3` error: SQLite's own message where
/// there is one. None when that message holds U+FFFD: rusqlite reads
/// `sqlite3_errmsg()` lossily, so the bytes SQLite gave are lost, and
/// where they were not UTF-8 the reference's strict decode raises
/// `UnicodeDecodeError` with the byte and its offset instead.
fn sqlite_text(e: &rusqlite::Error) -> Option<PyStr> {
    let text = match e {
        rusqlite::Error::SqliteFailure(_, Some(m)) => m.as_str(),
        rusqlite::Error::SqlInputError { msg, .. } => msg.as_str(),
        other => return Some(cps(&other.to_string())),
    };
    (!text.contains('\u{FFFD}')).then(|| cps(text))
}

/// An event read's raise as the exception the reference raises: a SQLite
/// failure keeps its class, its family and its `sqlite_errorcode` (so
/// `database is locked` and a full disk are retryable), a text that is
/// not UTF-8 is an `OperationalError`, a record's error and a raise by
/// class keep their class. A SQLite message rusqlite could not read whole
/// (see `sqlite_text`) is declined: [`NOT_PORTED`].
pub fn read_error(e: EventReadError) -> StoreException {
    let class = e.class();
    let (message, code) = match &e {
        EventReadError::Sqlite(x) | EventReadError::Store(StoreError::Sqlite(x)) => {
            let Some(text) = sqlite_text(x) else {
                return raised(NOT_PORTED, "a SQLite message that may not be UTF-8");
            };
            (text, failure_of(x).and_then(|(_, code)| code))
        }
        EventReadError::Store(other) => (cps(&other.to_string()), None),
        EventReadError::Record(_) | EventReadError::Raised(_) => (Vec::new(), None),
        EventReadError::NotPorted(what) => (cps(what), None),
    };
    let mut raised = StoreException::from(PyException { class, message });
    raised.sqlite_code = code;
    raised
}

/// What `_refusals_as_tool_errors` meets when the recorder or the event
/// read raised: an `OperationalError` with its code and text (a busy or
/// full store becomes a `RetryableRefusal` there), a `ValueError` with
/// its text, anything else by its class.
pub fn recorder_failure(e: StoreException) -> Failure {
    if e.family == ExceptionFamily::Operational {
        return Failure::Sqlite(SqliteFailure {
            code: e.sqlite_code,
            text: e.exception.message,
        });
    }
    if VALUE_ERRORS.contains(&e.exception.class.as_str()) {
        return Failure::Value(e.exception.message);
    }
    Failure::Other(cps(&e.exception.class))
}

/// What [`EventsBackward::events_backward`] hands its visitor: a row
/// read, newest first.
pub type Visit<'v> = dyn FnMut(PyValue) -> ControlFlow<()> + 'v;

/// `store.iter_events_backward()` over a connection a value holds, one
/// row at a time ([`visit_events_backward`]): None when it holds none (a
/// sink without a signing key), else the raise that stopped the read
/// before `visit` broke, if any.
pub trait EventsBackward {
    fn events_backward(&self, visit: &mut Visit<'_>) -> Option<Option<EventReadError>>;
}

impl EventsBackward for Connection {
    fn events_backward(&self, visit: &mut Visit<'_>) -> Option<Option<EventReadError>> {
        Some(visit_events_backward(self, visit))
    }
}

impl EventsBackward for StoreEventSink<'_, '_> {
    fn events_backward(&self, visit: &mut Visit<'_>) -> Option<Option<EventReadError>> {
        match &self.target {
            Ok(EventTransaction::Store(store, _)) => {
                Some(visit_events_backward(store.connection(), visit))
            }
            Ok(EventTransaction::Joined(tx)) => Some(visit_events_backward(tx.connection(), visit)),
            Err(_) => None,
        }
    }
}

/// The handlers' [`UseLog`] over the request's recorder: its scope (a
/// tool call's is unsuppressed), the published caller, the event
/// logger's warning handler, and the connection the keyless sink lacks.
pub struct HostLog<'h, 'w, S: EventSink + EventsBackward> {
    pub recorder: &'h mut Recorder<S>,
    pub scope: &'h HookScope,
    pub published: &'h Published,
    pub warn: &'h mut RecorderLogger<'w>,
    /// The store's connection, read only when the sink holds none.
    pub keyless: Option<&'h dyn EventsBackward>,
}

fn raised(class: &str, message: &str) -> StoreException {
    StoreException::from(PyException {
        class: class.to_owned(),
        message: cps(message),
    })
}

fn as_row(mut event: PyValue) -> Row {
    match &mut event {
        PyValue::Dict(items) => std::mem::take(items),
        _ => Vec::new(),
    }
}

impl<S: EventSink + EventsBackward> UseLog for HostLog<'_, '_, S> {
    fn record(&mut self, kind: &str, fields: Row) -> Result<(), StoreException> {
        let mut keywords = Vec::with_capacity(fields.len());
        for (mut key, value) in fields {
            match &mut key {
                PyValue::Str(name) => keywords.push((std::mem::take(name), value)),
                _ => return Err(raised("TypeError", "keywords must be strings")),
            }
        }
        self.recorder.record_typed(
            self.scope,
            self.published,
            &cps(kind),
            keywords,
            &mut *self.warn,
        )
    }

    fn session_for_request(&mut self) -> PyStr {
        self.recorder.session_for_request(self.published)
    }

    fn events_backward(
        &mut self,
        visit: &mut dyn FnMut(Result<Row, StoreException>) -> ControlFlow<()>,
    ) {
        let mut rows = |event: PyValue| visit(Ok(as_row(event)));
        let read = match self.recorder.store.events_backward(&mut rows) {
            Some(read) => Some(read),
            None => self.keyless.and_then(|k| k.events_backward(&mut rows)),
        };
        match read {
            None => {
                let _ = visit(Err(raised(
                    NOT_PORTED,
                    "no connection to read the event log from",
                )));
            }
            Some(Some(e)) => {
                let _ = visit(Err(read_error(e)));
            }
            Some(None) => {}
        }
    }
}
