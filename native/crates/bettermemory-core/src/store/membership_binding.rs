//! The membership model's seams bound to the native writing store (unit
//! store_membership-3): [`MembershipBinding`] answers
//! [`MembershipStore`], [`MembershipLog`] and [`ScopeReader`] over a
//! [`WritableStore`] and its [`Provider`], as the reference's `Store`
//! answers `membership.py`. README, "The membership model over the store".
//!
//! `batch` is `Store.batch` (`store.py` 1314-1322): the outermost one
//! begins a write transaction the binding holds ([`Held`]) while the
//! model's closure runs, commits when it returns Ok and rolls back when
//! it returns an error, which it answers; one opened while a transaction
//! is held joins it under a savepoint (`_joined`, [`Transaction::enter`])
//! that its error takes back while the transaction goes on. A put, delete
//! or record goes into the held transaction, or outside one into a
//! transaction of its own, as `Store`'s mutating calls do; every read goes
//! through the one connection, inside the held transaction where one is
//! open. `in_batch` is whether one is held (`bool(self._tx_depth)`).
//!
//! `writes_rolled_back` (`store_versions.py` 278-316) is [`RolledBack`]
//! over the binding: on a store open for reading only by its versions it
//! lifts `query_only`, sets the store's `version_readback` and runs the
//! block inside a batch that always rolls back (a held transaction of its
//! own, or a savepoint of the one already held), so every row the block
//! puts and every event it records is taken back; the flag and
//! `query_only` are set again on every way out, a panic included.
//!
//! A handler runs a record writer and the model's writes in one batch
//! (unit storebatch): [`MembershipBinding::batch_with`] is the batch for
//! any error a writer answers, and [`MembershipBinding::in_transaction`]
//! runs one writer's call in the held transaction (its
//! [`Transaction`] form) or, with none held, in a transaction of its own
//! (its [`WritableStore`] form). [`AliasLog`] reads the bound store for
//! the alias rule: its id, its memo identity, `committed_seq` and the
//! membership log after a sequence number.
//!
//! The model's calls take `&self`, so the binding keeps its state in a
//! `RefCell` and is a handle: a clone answers for the same store, so a
//! caller can hold a batch around the model's calls (`with
//! store.batch(): model...`). No borrow of the state is held while the
//! model's closure runs.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::rc::Rc;

use rusqlite::Connection;

use super::create::Provider;
use super::membership::{self as m, Items};
use super::open::{current_writer, WritableStore};
use super::record_event::EventTransaction;
use super::rows::{is_membership_mutation, is_mutation};
use super::tx::{Committed, Held, Parts, Transaction};
use super::write::{WriteError, WriteNotPorted};
use crate::log::LogRow;
use crate::membership::queries::ScopeReader;
use crate::membership::shared_heal::MembershipLog;
use crate::membership::{Error, MembershipStore, Query, Written};
use crate::membership_alias::AliasLog;
use crate::membership_lines::Raised;
use crate::pyvalue::{PyStr, PyValue};
use crate::request_caller::RolledBack;
use crate::unicode;

enum State {
    Idle(Parts),
    Open(Held),
    /// Only between a part's taking and its return; a panic there leaves
    /// the binding without its store.
    Gone,
}

/// The membership seams over one writing store: see the module text.
#[derive(Clone)]
pub struct MembershipBinding {
    state: Rc<RefCell<State>>,
    /// The joined batches open inside the held transaction.
    joined: Rc<Cell<usize>>,
    /// `Store.commits`: the commits through this binding that changed a
    /// record.
    commits: Rc<Cell<u64>>,
}

/// The most batches a held transaction joins one inside another. Each
/// joined batch holds the caller's frames and the binding's on the
/// stack; past this depth a joined batch raises RecursionError before it
/// takes its savepoint, as the reference raises it at its recursion
/// limit, rather than overflow a thread's stack (two MiB for a test
/// thread, about two hundred levels in a debug build). The reference
/// nests to its recursion limit, about 990 levels for a caller whose
/// recursion takes one frame a level.
pub const JOINED_LIMIT: usize = 100;

fn lost() -> ! {
    panic!("the binding's store was lost to a panic in an earlier call")
}

/// A model row as the store's methods take it: a mapping's items. The
/// model passes only dicts; anything else is TypeError, as `dict(row)`.
fn items(row: &PyValue) -> Result<&Items, WriteError> {
    match row {
        PyValue::Dict(items) => Ok(items),
        _ => Err(WriteError::Refused {
            class: "TypeError",
            text: None,
        }),
    }
}

/// The session as the store's writers take it. One holding a lone
/// surrogate, which the reference fails to encode when it signs the row,
/// is declined before anything is written, and only once the row is
/// checked, so an invalid row raises its own error first, as the
/// reference's does before it signs.
fn session(text: Option<&[u32]>) -> Result<Option<String>, WriteError> {
    text.map(|t| {
        unicode::to_string(t).ok_or(WriteError::NotPorted(WriteNotPorted::Value(
            "a session holding a lone surrogate",
        )))
    })
    .transpose()
}

fn kinds_of(kinds: Option<&[&str]>) -> Option<Vec<PyValue>> {
    kinds.map(|ks| ks.iter().map(|k| PyValue::str(k)).collect())
}

impl MembershipBinding {
    /// The binding of `store`, whose writes `provider` stamps.
    pub fn new(store: WritableStore, provider: Box<dyn Provider>) -> Self {
        MembershipBinding {
            state: Rc::new(RefCell::new(State::Idle(Parts { store, provider }))),
            joined: Rc::new(Cell::new(0)),
            commits: Rc::new(Cell::new(0)),
        }
    }

    /// `Store.commits`: how many commits through this binding held a row
    /// of `RECORD_MUTATION_KINDS`.
    pub fn commits(&self) -> u64 {
        self.commits.get()
    }

    /// Whether `other` is a handle on the same binding.
    pub fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.state, &other.state)
    }

    /// Counts a commit that changed a record (`_transaction`'s
    /// `_tx_records`); one of telemetry or membership rows is not counted.
    fn count(&self, committed: &Committed) {
        let changed = committed
            .rows
            .iter()
            .any(|r| is_mutation(&r.kind) && !is_membership_mutation(&r.kind));
        if changed {
            self.commits.set(self.commits.get() + 1);
        }
    }

    /// `f` over what an event is recorded through where the binding
    /// stands: the held transaction, or the store and its provider. The
    /// binding's state is borrowed while it runs: it may not call the
    /// binding.
    pub fn with_events<T>(&self, f: impl FnOnce(EventTransaction<'_, '_>) -> T) -> T {
        match &mut *self.state.borrow_mut() {
            State::Open(tx) => f(EventTransaction::Joined(tx)),
            State::Idle(parts) => f(EventTransaction::Store(
                &mut parts.store,
                &mut *parts.provider,
            )),
            State::Gone => lost(),
        }
    }

    /// `f` over the store and its provider outside any transaction, for a
    /// writer that begins its own (a run in chunks, a forget). `f` adds to
    /// its third argument each commit that changed a record, whether the
    /// run then finishes or raises. RuntimeError inside a held batch.
    pub fn with_owner<T, E: From<WriteError>>(
        &self,
        f: impl FnOnce(&mut WritableStore, &mut dyn Provider, &mut u64) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut commits = 0;
        let out = match &mut *self.state.borrow_mut() {
            State::Idle(parts) => f(&mut parts.store, &mut *parts.provider, &mut commits),
            State::Open(_) => {
                return Err(E::from(WriteError::Refused {
                    class: "RuntimeError",
                    text: Some("a write of its own inside a held batch".into()),
                }))
            }
            State::Gone => lost(),
        };
        self.commits.set(self.commits.get() + commits);
        out
    }

    /// The store and the provider back, where this is the last handle
    /// and no transaction is held; else the binding.
    pub fn into_parts(self) -> Result<Parts, Self> {
        let (joined, commits) = (self.joined, self.commits);
        match Rc::try_unwrap(self.state) {
            Ok(cell) => match cell.into_inner() {
                State::Idle(parts) => Ok(parts),
                other => Err(MembershipBinding {
                    state: Rc::new(RefCell::new(other)),
                    joined,
                    commits,
                }),
            },
            Err(state) => Err(MembershipBinding {
                state,
                joined,
                commits,
            }),
        }
    }

    /// `f` over the store's connection, inside the held transaction where
    /// one is open.
    pub fn with_connection<R>(&self, f: impl FnOnce(&Connection) -> R) -> R {
        match &*self.state.borrow() {
            State::Idle(parts) => f(parts.store.connection()),
            State::Open(tx) => f(tx.connection()),
            State::Gone => lost(),
        }
    }

    /// `f` over the store itself for a read (its digest mark, its key),
    /// the held transaction's where one is open.
    pub fn with_reader<R>(&self, f: impl FnOnce(&WritableStore) -> R) -> R {
        match &*self.state.borrow() {
            State::Idle(parts) => f(&parts.store),
            State::Open(tx) => f(tx.store()),
            State::Gone => lost(),
        }
    }

    fn write(
        &self,
        held: impl FnOnce(&mut Transaction<'static>) -> Result<LogRow, WriteError>,
        own: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> Result<LogRow, WriteError>,
    ) -> Result<Written, WriteError> {
        let row = match &mut *self.state.borrow_mut() {
            State::Open(tx) => held(tx)?,
            State::Idle(parts) => own(&mut parts.store, &mut *parts.provider)?,
            State::Gone => lost(),
        };
        Ok(Written { seq: row.seq })
    }

    fn take(&self) -> State {
        std::mem::replace(&mut *self.state.borrow_mut(), State::Gone)
    }

    fn put_back(&self, state: State) {
        *self.state.borrow_mut() = state;
    }

    /// The batch inside a held transaction: `f` under a savepoint.
    fn joined<T, E: From<WriteError> + From<Raised>>(
        &self,
        f: &mut dyn FnMut() -> Result<T, E>,
    ) -> Result<T, E> {
        let depth = self.joined.get();
        if depth >= JOINED_LIMIT {
            return Err(E::from(Raised {
                class: "RecursionError",
                message: "maximum recursion depth exceeded".into(),
            }));
        }
        let entry = match &mut *self.state.borrow_mut() {
            State::Open(tx) => tx.enter().map_err(E::from)?,
            _ => unreachable!("a joined batch inside a held transaction"),
        };
        self.joined.set(depth + 1);
        let out = catch_unwind(AssertUnwindSafe(&mut *f));
        self.joined.set(depth);
        let kept = matches!(out, Ok(Ok(_)));
        let left = match &mut *self.state.borrow_mut() {
            State::Open(tx) => tx.leave(entry, kept),
            _ => lost(),
        };
        match out {
            Ok(Ok(v)) => left.map(|()| v).map_err(E::from),
            Ok(Err(e)) => Err(e),
            Err(interrupt) => resume_unwind(interrupt),
        }
    }

    /// `with store.batch():` around `f`, for any error a writer inside it
    /// answers: the outermost begins a transaction the binding holds while
    /// `f` runs, commits when it returns Ok and rolls back when it
    /// returns an error, which it answers; one opened while a transaction
    /// is held joins it under a savepoint ([`JOINED_LIMIT`] deep at most,
    /// past which RecursionError is raised through `E::from`). The
    /// [`MembershipStore::batch`] of the binding is this with
    /// `membership::Error<WriteError>`; a handler that runs a record
    /// writer and the membership model in one batch takes it with
    /// [`RecordWriteError`](super::writers::RecordWriteError).
    pub fn batch_with<T, E: From<WriteError> + From<Raised>>(
        &self,
        f: &mut dyn FnMut() -> Result<T, E>,
    ) -> Result<T, E> {
        if self.in_batch() {
            return self.joined(f);
        }
        let State::Idle(Parts { store, provider }) = self.take() else {
            lost()
        };
        match store.begin_owned(provider) {
            Ok(tx) => self.put_back(State::Open(tx)),
            Err(refused) => {
                let (e, parts) = *refused;
                self.put_back(State::Idle(parts));
                return Err(E::from(e));
            }
        }
        let out = catch_unwind(AssertUnwindSafe(&mut *f));
        let State::Open(tx) = self.take() else { lost() };
        match out {
            Ok(Ok(v)) => {
                let (committed, parts) = tx.commit();
                self.put_back(State::Idle(parts));
                let committed = committed.map_err(E::from)?;
                self.count(&committed);
                Ok(v)
            }
            Ok(Err(e)) => {
                self.put_back(State::Idle(tx.roll_back()));
                Err(e)
            }
            Err(interrupt) => {
                self.put_back(State::Idle(tx.roll_back()));
                resume_unwind(interrupt)
            }
        }
    }

    /// One writer's call where the binding stands, shaped as the
    /// reference's mutating call is at either depth: inside a held batch,
    /// `held` runs the writer's [`Transaction`] form on the held
    /// transaction (its savepoint joins the batch) and no commit is
    /// answered; with none held, `own` runs the writer's
    /// [`WritableStore`] form, whose checks come before its `BEGIN`, and
    /// its commit is answered. The binding's state is borrowed while
    /// either runs: neither may call the binding.
    pub fn in_transaction<T, E: From<WriteError>>(
        &self,
        held: impl FnOnce(&mut Transaction<'_>) -> Result<T, E>,
        own: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> Result<(T, Committed), E>,
    ) -> Result<(T, Option<Committed>), E> {
        match &mut *self.state.borrow_mut() {
            State::Open(tx) => held(tx).map(|v| (v, None)),
            State::Idle(parts) => {
                own(&mut parts.store, &mut *parts.provider).map(|(v, c)| {
                    self.count(&c);
                    (v, Some(c))
                })
            }
            State::Gone => lost(),
        }
    }
}

impl From<WriteError> for Error<WriteError> {
    fn from(e: WriteError) -> Self {
        Error::Store(e)
    }
}

impl<E> From<Raised> for Error<E> {
    fn from(r: Raised) -> Self {
        Error::Raised(r)
    }
}

impl MembershipBinding {
    /// `f` over the store, the held transaction's where one is open.
    fn with_store<R>(&self, f: impl FnOnce(&mut WritableStore) -> R) -> R {
        match &mut *self.state.borrow_mut() {
            State::Idle(parts) => f(&mut parts.store),
            State::Open(tx) => f(tx.store_mut()),
            State::Gone => lost(),
        }
    }

    /// `with contextlib.suppress(_RolledBack), store.batch(): yield True;
    /// raise _RolledBack`: `body` inside a batch that never commits. A
    /// batch already held is joined under a savepoint that is taken back;
    /// otherwise the batch's own transaction is rolled back.
    fn rolled_back_batch<T>(&self, body: impl FnOnce(bool) -> T) -> Result<T, WriteError> {
        if self.in_batch() {
            let entry = match &mut *self.state.borrow_mut() {
                State::Open(tx) => tx.enter()?,
                _ => lost(),
            };
            self.joined.set(self.joined.get() + 1);
            let out = catch_unwind(AssertUnwindSafe(|| body(true)));
            self.joined.set(self.joined.get() - 1);
            let left = match &mut *self.state.borrow_mut() {
                State::Open(tx) => tx.leave(entry, false),
                _ => lost(),
            };
            return match out {
                Ok(v) => left.map(|()| v),
                Err(interrupt) => resume_unwind(interrupt),
            };
        }
        let State::Idle(Parts { store, provider }) = self.take() else {
            lost()
        };
        match store.begin_owned(provider) {
            Ok(tx) => self.put_back(State::Open(tx)),
            Err(refused) => {
                let (e, parts) = *refused;
                self.put_back(State::Idle(parts));
                return Err(e);
            }
        }
        let out = catch_unwind(AssertUnwindSafe(|| body(true)));
        let State::Open(tx) = self.take() else { lost() };
        self.put_back(State::Idle(tx.roll_back()));
        match out {
            Ok(v) => Ok(v),
            Err(interrupt) => resume_unwind(interrupt),
        }
    }
}

impl RolledBack for MembershipBinding {
    type Error = WriteError;

    /// `writes_rolled_back(store)`: the module text. The pragma, the
    /// writer's read and the batch's begin are the context's errors; a
    /// failed `PRAGMA query_only = ON` at the end replaces the answer, as
    /// the reference's `finally` raises over it.
    fn writes_rolled_back<T>(&mut self, body: impl FnOnce(bool) -> T) -> Result<T, WriteError> {
        if self.with_store(|s| s.version_readback) {
            return Ok(body(true));
        }
        let query_only: i64 =
            self.with_connection(|c| c.query_row("PRAGMA query_only", [], |r| r.get(0)))?;
        if query_only == 0
            && self.with_store(|s| current_writer(&s.conn, s.path()).map_err(|e| e.error))?
        {
            return Ok(body(false));
        }
        self.with_connection(|c| c.execute_batch("PRAGMA query_only = OFF"))?;
        let previous = self.with_store(|s| std::mem::replace(&mut s.version_readback, true));
        let out = catch_unwind(AssertUnwindSafe(|| self.rolled_back_batch(body)));
        self.with_store(|s| s.version_readback = previous);
        let restored = self.with_connection(|c| c.execute_batch("PRAGMA query_only = ON"));
        match out {
            Ok(answer) => {
                restored?;
                answer
            }
            Err(interrupt) => resume_unwind(interrupt),
        }
    }
}

impl MembershipStore for MembershipBinding {
    type Error = WriteError;

    fn in_batch(&self) -> bool {
        matches!(&*self.state.borrow(), State::Open(_))
    }

    fn batch<T>(
        &self,
        f: &mut dyn FnMut() -> Result<T, Error<WriteError>>,
    ) -> Result<T, Error<WriteError>> {
        self.batch_with(f)
    }

    fn put_membership(
        &self,
        kind: &[u32],
        row: &PyValue,
        session_id: Option<&[u32]>,
    ) -> Result<Written, WriteError> {
        let row = items(row)?;
        m::put_payload(kind, row)?;
        let session = session(session_id)?;
        let session = session.as_deref();
        self.write(
            |tx| tx.put_membership(kind, row, session),
            |s, p| s.put_membership(p, kind, row, session).map(|(w, _)| w),
        )
    }

    fn delete_membership(
        &self,
        kind: &[u32],
        key: &PyValue,
        session_id: Option<&[u32]>,
    ) -> Result<Written, WriteError> {
        let key = items(key)?;
        m::delete_payload(kind, key)?;
        let session = session(session_id)?;
        let session = session.as_deref();
        self.write(
            |tx| tx.delete_membership(kind, key, session),
            |s, p| s.delete_membership(p, kind, key, session).map(|(w, _)| w),
        )
    }

    fn record_membership(
        &self,
        event_kind: &[u32],
        payload: &PyValue,
        session_id: Option<&[u32]>,
    ) -> Result<Written, WriteError> {
        let payload = items(payload)?;
        m::record_payload(event_kind, payload)?;
        let session = session(session_id)?;
        let session = session.as_deref();
        self.write(
            |tx| tx.record_membership(event_kind, payload, session),
            |s, p| {
                s.record_membership(p, event_kind, payload, session)
                    .map(|(w, _)| w)
            },
        )
    }

    fn membership_rows(&self, table: &str, query: &Query) -> Result<Vec<PyValue>, WriteError> {
        self.with_connection(|c| {
            m::membership_rows(
                c,
                table,
                query.where_.as_deref(),
                query
                    .column_in
                    .as_ref()
                    .map(|(column, values)| (column.as_slice(), values.as_slice())),
                &query.order_by,
            )
        })
    }

    fn next_membership_id(&self, table: &str, prefix: &str) -> Result<PyStr, WriteError> {
        self.with_connection(|c| m::next_membership_id(c, table, prefix))
            .map(|id| unicode::cps(&id))
    }

    fn next_membership_number(&self, table: &str, column: &str) -> Result<i64, WriteError> {
        let n =
            self.with_connection(|c| m::next_membership_number(c, table, &unicode::cps(column)))?;
        i64::try_from(n)
            .map_err(|_| WriteError::NotPorted(WriteNotPorted::Value("an int past 64 bits")))
    }
}

impl MembershipLog for MembershipBinding {
    fn membership_log(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
    ) -> Result<Vec<LogRow>, WriteError> {
        let (kinds, checkout) = (kinds_of(kinds), checkout.map(|c| PyValue::Str(c.to_vec())));
        self.with_connection(|c| m::membership_log(c, kinds.as_deref(), 0, checkout.as_ref()))
    }

    fn membership_log_each(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
        each: &mut dyn FnMut(LogRow) -> ControlFlow<()>,
    ) -> Option<Result<(), WriteError>> {
        let (kinds, checkout) = (kinds_of(kinds), checkout.map(|c| PyValue::Str(c.to_vec())));
        Some(self.with_connection(|c| {
            m::membership_log_each(c, kinds.as_deref(), 0, checkout.as_ref(), each).map(|_| ())
        }))
    }
}

impl ScopeReader for MembershipBinding {
    fn declared_scopes(
        &self,
        record_ids: &[PyStr],
    ) -> Result<HashMap<PyStr, Vec<PyStr>>, WriteError> {
        self.with_connection(|c| m::declared_scopes(c, record_ids))
    }
}

impl AliasLog for MembershipBinding {
    /// `store.store_id`: the bound store's, the held transaction's where
    /// one is open.
    fn store_id(&self) -> PyStr {
        self.with_store(|s| unicode::cps(s.store_id()))
    }

    /// The bound store's memo identity, the same through `into_parts`
    /// and a new binding over the same open store.
    fn memo_id(&self) -> u64 {
        self.with_store(|s| s.memo_id())
    }

    /// `Store.committed_seq()`: inside a held batch the row before the
    /// first it appended and no rollback took back (None before any); with
    /// none held, 0 where the connection is still in a transaction (a
    /// residue), else None.
    fn committed_seq(&self) -> Option<i64> {
        match &*self.state.borrow() {
            State::Idle(parts) => parts.store.committed_seq(),
            State::Open(tx) => tx.committed_seq(),
            State::Gone => lost(),
        }
    }

    /// `Store.membership_log(kinds, since_seq=)` row by row, no checkout:
    /// the visitor's `Break` ends the read.
    fn membership_log_since(
        &self,
        kinds: &[&str],
        since_seq: i64,
        each: &mut dyn FnMut(LogRow) -> ControlFlow<()>,
    ) -> Result<(), WriteError> {
        let kinds: Vec<PyValue> = kinds.iter().map(|k| PyValue::str(k)).collect();
        self.with_connection(|c| {
            m::membership_log_each(c, Some(&kinds), since_seq, None, each).map(|_| ())
        })
    }
}
