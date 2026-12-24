//! The digest brought to the log's last record mutation
//! (`store_digest.py` 476-546): `digest_mark` as the owner's writing open
//! calls it (`keeps_digest`, the body this module holds since it left
//! `store::open`), and as the writing store's method,
//! [`WritableStore::digest_mark`] with `build`, [`WritableStore::digest_sync`]
//! and [`WritableStore::may_write`] (`_may_write`).
//!
//! The method catches what the reference's catches (`sqlite3.Error`,
//! `OSError`, `ValueError`, `KeyError`, `TypeError`): None, with the
//! warning `store %s: the digest could not be brought current (%s)` kept
//! as data ([`WritableStore::digest_warnings`]). An `OverflowError` (a
//! `digest_state` seq past an SQLite INTEGER, Linear ENG-327) and the
//! `IndexError` of a record column that is not there leave it, as they
//! leave the reference's and its open.
//!
//! Inside a held [`super::tx::Transaction`] only `build=False` is offered
//! (`StoreDocFreq::of_transaction`): a build runs transactions of its own,
//! one per batch, each committed as it goes, which a transaction held by
//! the caller cannot hold inside it.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::Connection;

use super::digest::{self, DigestError};
use super::digest_query;
use super::docfreq::DocFreqError;
use super::docfreq_store::{self, DigestWarning, StoreDocFreq, WarningKind};
use super::open::{require_current_writer, Boundary, DigestOutcome, OpenError, WritableStore};
use super::respell::cannot_write;
use super::versions::{self, VersionDiagnostic};
use super::write::WriteError;
use crate::pyvalue::{PyError, PyStr};
use crate::unicode;

static BUILDS: AtomicU64 = AtomicU64::new(0);

/// `Store._transaction` around `body`: `BEGIN IMMEDIATE`, the writer
/// check, the body, `COMMIT`; any failure rolled back.
fn transaction<T>(
    conn: &Connection,
    path: &Path,
    source: &mut Option<Box<VersionDiagnostic>>,
    body: impl FnOnce(&Connection) -> Result<T, DigestError>,
) -> Result<T, DigestError> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let out = require_current_writer(conn, path)
        .map_err(|e| {
            *source = e.version;
            DigestError::Writer(e.error)
        })
        .and_then(|()| body(conn))
        .and_then(|v| conn.execute_batch("COMMIT").map(|()| v).map_err(Into::into));
    if out.is_err() && !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    out
}

/// Where bringing the digest current ended.
enum Reached {
    Current,
    Ingested,
    Built,
    /// `_build` lost its token to another build.
    TakenOver,
    /// The build's last transaction found the digest not built.
    NotCurrent,
}

/// What failed, with the writer check's diagnostic where it was the
/// writer check.
struct Failed(DigestError, Option<Box<VersionDiagnostic>>);

/// `digest_mark(build=True)`'s steps: nothing when the digest is current;
/// else, in one transaction, the record mutations after its mark applied;
/// or, where it has to be rebuilt, `_build` (its own transactions, one per
/// batch) and then the mutations after the build's start.
fn bring_current(
    conn: &Connection,
    path: &Path,
    hook: &mut dyn FnMut(Boundary),
) -> Result<Reached, Box<Failed>> {
    let mut source = None;
    match digest::current(conn) {
        Ok(true) => return Ok(Reached::Current),
        Ok(false) => {}
        Err(e) => return Err(Box::new(Failed(e, source))),
    }
    let ingested = transaction(conn, path, &mut source, |conn| {
        let state = digest::state(conn)?;
        match digest::built(conn, state.as_deref())? {
            Some(seen) => digest::ingest(conn, seen).map(|()| true),
            None => Ok(false),
        }
    });
    match ingested {
        Ok(true) => {
            hook(Boundary::DigestIngested);
            return Ok(Reached::Ingested);
        }
        Ok(false) => {}
        Err(e) => return Err(Box::new(Failed(e, source))),
    }
    // `_build`: its name is never a final byte (the last transaction
    // removes it).
    let token = format!(
        "{:08x}{:08x}",
        std::process::id(),
        BUILDS.fetch_add(1, Ordering::Relaxed)
    );
    let start = match transaction(conn, path, &mut source, |conn| {
        digest::build_begin(conn, &token)
    }) {
        Ok(start) => start,
        Err(e) => return Err(Box::new(Failed(e, source))),
    };
    hook(Boundary::BuildBegun);
    for removed in [false, true] {
        let mut after = 0;
        loop {
            let batch = transaction(conn, path, &mut source, |conn| {
                if !digest::build_owns(conn, &token)? {
                    return Ok(None);
                }
                digest::build_batch(conn, removed, after).map(Some)
            });
            match batch {
                Ok(Some((last, full))) => {
                    hook(Boundary::BuildBatch);
                    if !full {
                        break;
                    }
                    after = last;
                }
                Ok(None) => return Ok(Reached::TakenOver),
                Err(e) => return Err(Box::new(Failed(e, source))),
            }
        }
    }
    let ended = transaction(conn, path, &mut source, |conn| {
        if !digest::build_owns(conn, &token)? {
            return Ok(false);
        }
        digest::build_end(conn, start).map(|()| true)
    });
    match ended {
        Ok(true) => hook(Boundary::BuildEnded),
        Ok(false) => return Ok(Reached::TakenOver),
        Err(e) => return Err(Box::new(Failed(e, source))),
    }
    let caught = transaction(conn, path, &mut source, |conn| {
        let state = digest::state(conn)?;
        match digest::built(conn, state.as_deref())? {
            Some(seen) => digest::ingest(conn, seen).map(|()| true),
            None => Ok(false),
        }
    });
    match caught {
        Ok(true) => {
            hook(Boundary::DigestIngested);
            Ok(Reached::Built)
        }
        Ok(false) => Ok(Reached::NotCurrent),
        Err(e) => Err(Box::new(Failed(e, source))),
    }
}

/// The caught failure's text: the writer check's exact message, or the
/// error's own.
fn failure_text(e: &DigestError, version: Option<Box<VersionDiagnostic>>) -> PyStr {
    match e {
        DigestError::Writer(error) => {
            version.map_or_else(|| error.message_points(), |e| e.exact_message)
        }
        other => unicode::cps(&other.to_string()),
    }
}

/// `digest_mark()` as `keeps_digest` calls it (`build=True`). Every
/// failure is what `digest_mark` catches: the digest is left as its last
/// committed transaction left it, and the reason is kept (`exact_reason`
/// with the store's raw code points). An overflow is not among what it
/// catches: it leaves the open.
pub(crate) fn open_digest_mark(
    conn: &Connection,
    path: &Path,
    hook: &mut dyn FnMut(Boundary),
    exact_reason: &mut Option<PyStr>,
) -> Result<DigestOutcome, OpenError> {
    match bring_current(conn, path, hook).map_err(|f| *f) {
        Ok(Reached::Current) => Ok(DigestOutcome::Current),
        Ok(Reached::Ingested) => Ok(DigestOutcome::Ingested),
        Ok(Reached::Built) => Ok(DigestOutcome::Built),
        Ok(Reached::TakenOver) => Ok(DigestOutcome::Left("another build took it over".to_owned())),
        Ok(Reached::NotCurrent) => Ok(DigestOutcome::Left("the build was not current".to_owned())),
        Err(Failed(DigestError::Overflow, _)) => Err(OpenError::Overflow),
        Err(Failed(e, version)) => {
            let text = failure_text(&e, version);
            let legacy = versions::legacy_text(&text);
            *exact_reason = Some(text);
            Ok(DigestOutcome::Left(legacy))
        }
    }
}

/// What `digest_mark` lets out: the exceptions the reference does not
/// catch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DigestMarkError {
    /// `OverflowError`: a `digest_state` seq past an SQLite INTEGER.
    Overflow,
    /// `sqlite3.Row`'s `IndexError`: a record column that is not there.
    Index,
    /// Another exception of the store's side, by class.
    Raised(String),
}

impl std::fmt::Display for DigestMarkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DigestMarkError::Overflow => f.write_str(digest::OVERFLOW_TEXT),
            DigestMarkError::Index => f.write_str("IndexError"),
            DigestMarkError::Raised(class) => f.write_str(class),
        }
    }
}

impl std::error::Error for DigestMarkError {}

/// The class a caught failure's warning names, read on `conn` after the
/// rollback: a record that does not load names the class its load raised
/// (JSONDecodeError, ValidationError, UnicodeDecodeError), as the method
/// without a build names it (`docfreq_store::caught_class`).
fn caught_class(conn: &Connection, e: &DigestError) -> &'static str {
    match e {
        DigestError::Sqlite(s) | DigestError::Writer(WriteError::Sqlite(s)) => {
            super::upgrade::sqlite_class(s)
        }
        e => docfreq_store::caught_class(conn, e).0,
    }
}

impl WritableStore {
    /// `Store.digest_mark(build=build)`: the digest brought to the log's
    /// last record mutation and its mark (`"{seen}:{mac}"`), or None where
    /// it could not be (another build took it over, a busy lock, a
    /// connection held to reading: the warning kept). With `build` false
    /// a digest that has to be built from the records is left as it is
    /// (None).
    pub fn digest_mark(&self, build: bool) -> Result<Option<String>, DigestMarkError> {
        if !build {
            let freq = StoreDocFreq::of_store(self);
            let out = freq.digest_mark();
            self.digest_warnings.borrow_mut().extend(freq.warnings());
            return out.map_err(|e| match e {
                DocFreqError::Py(PyError::OverflowError) => DigestMarkError::Overflow,
                DocFreqError::Source(class) if class == "IndexError" => DigestMarkError::Index,
                DocFreqError::Py(e) => DigestMarkError::Raised(e.name().to_owned()),
                DocFreqError::IndexError => DigestMarkError::Index,
                DocFreqError::Source(class) => DigestMarkError::Raised(class),
            });
        }
        let caught = |e: DigestError, version| match e {
            DigestError::Overflow => Err(DigestMarkError::Overflow),
            DigestError::Unreadable("a record column") => Err(DigestMarkError::Index),
            e => {
                let text = failure_text(&e, version);
                let path = versions::path_text(self.path());
                self.digest_warnings.borrow_mut().push(DigestWarning {
                    kind: WarningKind::NotCurrent,
                    path: unicode::to_string(&path).unwrap_or_else(|| versions::legacy_text(&path)),
                    class: caught_class(&self.conn, &e),
                    code: None,
                    text: versions::legacy_text(&text),
                });
                Ok(None)
            }
        };
        match digest_query::mark(&self.conn) {
            Ok(Some(mark)) => return Ok(Some(mark)),
            Ok(None) => {}
            Err(e) => return caught(e, None),
        }
        match bring_current(&self.conn, self.path(), &mut |_| {}).map_err(|f| *f) {
            Ok(Reached::Current | Reached::Ingested | Reached::Built) => {
                digest_query::mark(&self.conn).or_else(|e| caught(e, None))
            }
            Ok(Reached::TakenOver | Reached::NotCurrent) => Ok(None),
            Err(Failed(e, version)) => caught(e, version),
        }
    }

    /// `Store.digest_sync`: [`WritableStore::digest_mark`] (`build`), as
    /// whether the digest is current.
    pub fn digest_sync(&self) -> Result<bool, DigestMarkError> {
        self.digest_mark(true).map(|mark| mark.is_some())
    }

    /// `_may_write`: whether this connection may write the digest (not
    /// read-only, holding the key, ``PRAGMA query_only`` off): `cannot_write`
    /// answers None.
    pub fn may_write(&self) -> Result<bool, rusqlite::Error> {
        cannot_write(&self.conn, false, self.has_key()).map(|why| why.is_none())
    }

    /// The warnings the digest's method logged so far, and none kept after.
    pub fn digest_warnings(&self) -> Vec<DigestWarning> {
        std::mem::take(&mut *self.digest_warnings.borrow_mut())
    }
}
