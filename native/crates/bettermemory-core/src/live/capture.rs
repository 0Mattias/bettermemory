//! The capture batches of a live store: [`capture_batch::store`]'s traits
//! over a [`MembershipBinding`], into the held batch where one is open.

use super::{failure, Call};
use crate::capture_batch::store::{CaptureRows, CaptureStore, Fixed, Guard, StoreError};
use crate::datetime::DateTime;
use crate::event_recorder::PyException;
use crate::log::LogRow;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::event_reads::{self, EventReadError};
use crate::store::membership_binding::MembershipBinding;
use crate::store::record_event::{record_capture, EventError};
use crate::store::record_reads::ReadError;
use crate::store::tx::Transaction;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, to_string};

/// The clock of a request, for the reads that ask when a batch expires.
pub fn clock() -> Fixed {
    Fixed(super::host::now())
}

/// The store's capture rows, read and written through its binding.
pub struct Captures {
    binding: MembershipBinding,
    /// What the store raised, whole: a [`StoreError`] holds no SQLite code,
    /// by which the tool boundary tells a busy store from a full one.
    failed: Option<Failure>,
}

impl Captures {
    /// What an operation answered, or what the call fails with.
    pub fn done<T>(&mut self, answer: Result<T, StoreError>) -> Result<T, Failure> {
        answer.map_err(|e| self.failed.take().unwrap_or_else(|| capture_failure(e)))
    }

    fn fail(&mut self, class: &str, failure: Failure) -> StoreError {
        self.failed = Some(failure);
        StoreError::Store {
            class: class.to_owned(),
            message: String::new(),
        }
    }

    fn unread(&mut self, e: EventReadError) -> StoreError {
        match e {
            EventReadError::Sqlite(e) => {
                self.fail("OperationalError", failure::read(ReadError::Sqlite(e)))
            }
            e => unread(&e),
        }
    }
}

fn unread(e: &EventReadError) -> StoreError {
    StoreError::Store {
        class: e.class(),
        message: String::new(),
    }
}

fn rows(conn: &rusqlite::Connection, kinds: &[&str]) -> Result<Vec<LogRow>, EventReadError> {
    let kinds: Vec<PyStr> = kinds.iter().map(|k| cps(k)).collect();
    let read = event_reads::capture_rows(conn, &kinds, 0);
    match read.error {
        Some(e) => Err(e),
        None => Ok(read.items),
    }
}

/// The rows as a guard reads them, inside the transaction.
struct Inside<'t, 's>(&'t Transaction<'s>);

impl CaptureRows for Inside<'_, '_> {
    fn capture_rows(&mut self, kinds: &[&str]) -> Result<Vec<LogRow>, StoreError> {
        rows(self.0.connection(), kinds).map_err(|e| unread(&e))
    }
}

impl CaptureRows for Captures {
    fn capture_rows(&mut self, kinds: &[&str]) -> Result<Vec<LogRow>, StoreError> {
        let read = self.binding.with_connection(|conn| rows(conn, kinds));
        read.map_err(|e| self.unread(e))
    }
}

impl CaptureStore for Captures {
    fn record_capture(
        &mut self,
        kind: &str,
        payload: PyValue,
        session: Option<&[u32]>,
        ts: Option<&str>,
        guard: Option<&mut Guard<'_>>,
    ) -> Result<LogRow, StoreError> {
        let PyValue::Dict(items) = &payload else {
            return Err(StoreError::Assertion);
        };
        let (kind, ts) = (cps(kind), ts.map(cps));
        // What the guard raised, whole: the transaction carries only its
        // class and its text.
        let mut raised = None;
        let mut guarded = guard.map(|guard| {
            |tx: &Transaction<'_>| {
                guard(&mut Inside(tx)).map_err(|e| {
                    let as_raised = PyException {
                        class: e.name().to_owned(),
                        message: cps(e.message()),
                    };
                    raised = Some(e);
                    as_raised
                })
            }
        });
        let done = self.binding.with_events(|target| {
            let guard = guarded.as_mut().map(|g| g as _);
            record_capture(target, &kind, items, session, ts.as_deref(), guard)
        });
        done.map_err(|e| match (raised, e) {
            (Some(raised), _) => raised,
            (None, EventError::Value(text)) => {
                StoreError::Value(to_string(&text).unwrap_or_default())
            }
            (None, EventError::Write(e)) => self.fail(e.class(), failure::write(e)),
            (None, EventError::Guard(e)) => StoreError::Store {
                class: e.class,
                message: to_string(&e.message).unwrap_or_default(),
            },
            (None, EventError::Log(e)) => StoreError::Store {
                class: "Exception".to_owned(),
                message: format!("{e:?}"),
            },
        })
    }

    fn events_since(&mut self, since: &DateTime) -> Result<Vec<PyValue>, StoreError> {
        // A batch's opening is aware, so no local time is asked for.
        let read = self
            .binding
            .with_connection(|conn| event_reads::events_since(conn, since, &|_| None));
        match read.error {
            Some(e) => Err(self.unread(e)),
            None => Ok(read.items),
        }
    }

    fn as_rows(&mut self) -> &mut dyn CaptureRows {
        self
    }
}

/// What a batch operation raised, as the call's failure.
fn capture_failure(e: StoreError) -> Failure {
    let message = cps(e.message());
    match e {
        StoreError::Value(_) => Failure::Value(message),
        e => failure::raised(e.name(), &message),
    }
}

impl Call<'_> {
    /// The capture rows of the call's store.
    pub fn captures(&self) -> Captures {
        Captures {
            binding: self.deps.store.binding.clone(),
            failed: None,
        }
    }
}
