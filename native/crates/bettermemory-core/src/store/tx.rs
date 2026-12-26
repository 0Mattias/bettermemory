//! The write transaction every record writer runs inside: `Store._transaction`
//! (its outermost entry and its nested `_joined` entry), `Store._mutate`, the
//! `returned` marks `Store._flush_returns` settles and appends at the
//! outermost commit (`store_returned.settle`), `Store.release_returned`, and
//! the head's one move after the commit (`Store._move_head`).
//!
//! The rule (README, "The write transaction"): [`WritableStore::begin`]
//! takes the write lock (`BEGIN IMMEDIATE`) and checks the writer;
//! [`Transaction::mutate`] logs and applies one mutation and names the
//! records whose marks it may change; [`Transaction::scope`] runs a body
//! under a savepoint, and on its failure restores what `_joined` restores
//! (the last appended row, the named records) and rolls back to the
//! savepoint while the transaction goes on; [`Transaction::commit`] checks
//! the transaction is still open, settles the named records (the puts
//! first, then the deletions, each set in record-id order, and before both what
//! a move says of a record that holds), commits once
//! and moves the head once, to the last row kept. A transaction dropped
//! without a commit, or whose commit fails, is rolled back with nothing
//! written.
//!
//! A later writer (`put_memory`, `tombstone`, `restore` and the rest) reads
//! the store through [`Transaction::connection`] inside the lock, appends
//! its rows with [`Transaction::mutate`], names a restored record with
//! [`Transaction::name_returned`] (`_put_restored`'s
//! `_tx_returns.setdefault(id, (id, session))`), and runs its own body in
//! a [`Transaction::scope`], so a typed error it returns rolls back what it
//! wrote and nothing else.
//!
//! A caller that holds a transaction across calls of its own (the
//! membership model's binding, `store::membership_binding`) takes a
//! [`Held`] one: [`WritableStore::begin_owned`] moves the store and its
//! provider into it, [`Held::commit`] and [`Held::roll_back`] hand them
//! back, and a nested entry opened and closed across calls is
//! [`Transaction::enter`] and [`Transaction::leave`], the two halves of
//! [`Transaction::scope`].

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::rc::Rc;

use rusqlite::{Connection, OptionalExtension};

use super::create::Provider;
use super::fold::Applier;
use super::open::{require_current_writer, WritableStore};
use super::out_of_force::{self, Kept};
use super::replacing::{self, everywhere_sql, replaced_for_all, replaces, Moved};
use super::write::{
    before, candidates, is_active, last_row, load_current, move_head, native_origin, pending_is,
    HeadMove, WriteBoundary, WriteError, WriteNotPorted, KINDS,
};
use crate::datetime::DateTime;
use crate::log::{fingerprint, next_row, Key, LogRow};
use crate::pyvalue::PyValue;

/// A row column from a native writer or a Python string. Keep the latter
/// until the signed row needs UTF-8, after the lock, timestamp and payload.
#[derive(Clone, Copy)]
enum RowText<'a> {
    Utf8(&'a str),
    Points(&'a [u32]),
    Value(&'a PyValue),
}

impl<'a> RowText<'a> {
    fn is_empty(self) -> bool {
        match self {
            Self::Utf8(s) => s.is_empty(),
            Self::Points(s) => s.is_empty(),
            Self::Value(v) => !super::home::truthy(v),
        }
    }

    fn utf8(self) -> Result<Cow<'a, str>, WriteError> {
        match self {
            Self::Utf8(s) => Ok(Cow::Borrowed(s)),
            Self::Value(PyValue::Str(s)) => Self::Points(s).utf8(),
            Self::Value(v) => Err(WriteError::Refused {
                class: "AttributeError",
                text: Some(format!(
                    "'{}' object has no attribute 'encode'",
                    super::home::type_name(v)
                )),
            }),
            Self::Points(s) => {
                crate::unicode::to_string(s)
                    .map(Cow::Owned)
                    .ok_or_else(|| WriteError::Refused {
                        class: "UnicodeEncodeError",
                        text: super::fold::encode_error(s),
                    })
            }
        }
    }
}

/// `CHUNK_HOLD_SECONDS` (`store.py:298`): how long a chunk of a long run
/// holds the write lock before it commits.
pub const CHUNK_HOLD_SECONDS: f64 = 0.1;

/// `CHUNK_YIELD_SECONDS` (`store.py:314`): the pause between two chunks,
/// the write lock free.
pub const CHUNK_YIELD_SECONDS: f64 = 0.05;

/// The records a transaction's writes named for `settle`: each with the
/// record whose change named it and the session (`Store._tx_returns`).
/// Ordered by id, as `settle` reads them (`sorted(pending.items())`).
type Pending = BTreeMap<String, Named>;

/// A record named for `settle`.
#[derive(Clone, Debug)]
struct Named {
    /// None where the memory, or what replaces it, is shown elsewhere now.
    via: Option<String>,
    session: Option<String>,
    /// When another device changed what names it ([`Transaction::arriving`]),
    /// and otherwise the `updated` that one had before it was changed here.
    at: Option<DateTime>,
    is_arriving: bool,
    /// What kept it out of force before the two were parted.
    kept: Kept,
}

impl Named {
    /// Which of two that name the record `id` stands (`store_returned.name`): one
    /// that let go of it, then that one of the two moved, and last one that
    /// replaces it now.
    fn weight(&self, conn: &Connection, id: &str) -> rusqlite::Result<u8> {
        Ok(match &self.via {
            None => 1,
            Some(via) if via != id && replaces(conn, via, id)? => 0,
            Some(_) => 2,
        })
    }
}

/// What a transaction's commit wrote.
#[derive(Debug)]
pub struct Committed {
    /// Every row the commit holds, in log order: the transaction's own,
    /// then its `returned` rows.
    pub rows: Vec<LogRow>,
    /// The head's move to the last row; None when the transaction kept no
    /// row (`_last_appended` is None and `_move_head` does nothing).
    pub head: Option<HeadMove>,
}

/// A store or a provider as a transaction holds it: borrowed from the
/// caller of [`WritableStore::begin`], or owned (`begin_owned`). `Gone`
/// stands only after the parts were handed back, which consumes the
/// transaction, so no read of it can follow.
enum Part<'s, T: ?Sized> {
    Borrowed(&'s mut T),
    Owned(Box<T>),
    Gone,
}

impl<T: ?Sized> Deref for Part<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        match self {
            Part::Borrowed(t) => t,
            Part::Owned(t) => t,
            Part::Gone => unreachable!("a transaction's part was read after it was handed back"),
        }
    }
}

impl<T: ?Sized> DerefMut for Part<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        match self {
            Part::Borrowed(t) => t,
            Part::Owned(t) => t,
            Part::Gone => unreachable!("a transaction's part was read after it was handed back"),
        }
    }
}

/// The store and the provider a [`Held`] transaction owned, handed back
/// where it ends.
pub struct Parts {
    pub store: WritableStore,
    pub provider: Box<dyn Provider>,
}

/// A transaction that owns its store and provider
/// ([`WritableStore::begin_owned`]), for a caller that keeps it open
/// across calls of its own. It reads and writes as a [`Transaction`];
/// it ends only by [`Held::commit`] or [`Held::roll_back`], which hand the
/// parts back, or rolled back when dropped.
pub struct Held(Transaction<'static>);

impl Deref for Held {
    type Target = Transaction<'static>;
    fn deref(&self) -> &Transaction<'static> {
        &self.0
    }
}

impl DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Transaction<'static> {
        &mut self.0
    }
}

impl Held {
    /// [`Transaction::commit`], the parts handed back whatever it answers.
    pub fn commit(self) -> (Result<Committed, WriteError>, Parts) {
        let mut tx = self.0;
        let committed = tx.finish(|provider, path, error| provider.checkpoint_warning(path, error));
        (committed, tx.hand_back())
    }

    /// The transaction rolled back (`_roll_back`), the parts handed back.
    pub fn roll_back(self) -> Parts {
        self.0.hand_back()
    }
}

/// A nested entry of [`Transaction::enter`], open until
/// [`Transaction::leave`]: its savepoint and what its failure puts back.
#[derive(Debug)]
pub struct Entry {
    name: String,
    last: Option<LogRow>,
    returns: Pending,
    kept: usize,
    replaced: usize,
}

/// A write transaction on a [`WritableStore`] (`Store._transaction`'s
/// outermost entry). Begun by [`WritableStore::begin`]; ends by
/// [`Transaction::commit`], or rolled back when dropped.
pub struct Transaction<'s> {
    store: Part<'s, WritableStore>,
    provider: Part<'s, dyn Provider + 's>,
    hook: Option<&'s mut dyn FnMut(WriteBoundary)>,
    /// `_tx_depth`: 1 in the outermost scope.
    depth: usize,
    /// `_last_appended`.
    last: Option<LogRow>,
    /// `_tx_returns`.
    returns: Pending,
    /// When another device changed what is written now.
    arriving: Option<DateTime>,
    /// The rows written so far that a rollback has not taken back.
    rows: Vec<LogRow>,
    /// How many times [`Transaction::payloads_replaced`] was told of any.
    replaced: usize,
    /// `_tx_first_seq` as it stood when a failed `ROLLBACK TO` took the
    /// whole transaction away: the reference puts it back and keeps it.
    lost_first: Option<i64>,
    /// A write this build does not port was asked for: the reference would
    /// have written it, so the transaction may not commit.
    refused: Option<WriteNotPorted>,
    /// The transaction is this one's to end (BEGIN taken, not ended).
    open: bool,
    /// Whether the log held when that was asked first (`tracked::Said`). What
    /// this transaction writes changes nothing about it.
    holds: Rc<OnceCell<bool>>,
}

impl Transaction<'_> {
    pub(super) fn holds(&self) -> Rc<OnceCell<bool>> {
        Rc::clone(&self.holds)
    }
}

impl std::fmt::Debug for Transaction<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transaction")
            .field("depth", &self.depth)
            .field("rows", &self.rows.len())
            .field("named", &self.returns.len())
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

/// The payloads of `returned` rows, each with its session.
type Rows = Vec<(PyValue, Option<String>)>;

/// What [`settle`] leaves due, in the order it is written in.
#[derive(Default)]
struct Due {
    holds: Rows,
    puts: Rows,
    deletes: Rows,
}

/// `store_returned.settle`: the `returned` rows the named records leave
/// due as the transaction leaves the store. The wall clock is read once, only
/// when a record is named and the table exists, as `settle` reads it. What
/// another device changed is marked as of its change
/// ([`Transaction::arriving`]), and not at all where the owner said later that
/// the record holds.
fn settle(
    conn: &Connection,
    pending: &Pending,
    provider: &mut dyn Provider,
) -> Result<Due, WriteError> {
    if pending.is_empty() {
        return Ok(Due::default());
    }
    if !out_of_force::has_table(conn)? {
        return Ok(Due::default());
    }
    let stamp = provider.wall_now().map_err(WriteError::Clock)?;
    let Due {
        mut holds,
        mut puts,
        mut deletes,
    } = Due::default();
    for (id, named) in pending {
        let session = &named.session;
        let mut marked = conn
            .prepare("SELECT 1 FROM returned WHERE record_id = ?")?
            .exists([id])?;
        let active = is_active(conn, id)?;
        let is_replaced = active && replaced_for_all(conn, id)?;
        if named.via.is_none() && active {
            // One moved on another device leaves this as of then.
            let moved = named.at.filter(|_| named.is_arriving);
            let (held, marks) =
                out_of_force::after_move(conn, id, &named.kept, is_replaced, (stamp, moved))?;
            marked |= !marks.is_empty();
            holds.extend(held.map(|row| (row, session.clone())));
            puts.extend(marks.into_iter().map(|row| (row, session.clone())));
        }
        if marked && (is_replaced || !active) {
            let dropped = if active { "superseded" } else { "removed" };
            deletes.push((gone(id, dropped), session.clone()));
            continue;
        }
        if marked || !active {
            continue;
        }
        let Some(by) = &named.via else {
            continue;
        };
        if is_replaced && !out_of_force::went_past(conn, by, id)? {
            continue;
        }
        if by == id || !replaces(conn, by, id)? {
            let (via, at) = match &named.at {
                Some(then) if named.is_arriving => match out_of_force::since(conn, id, by, then)? {
                    Some(of) => of,
                    None => continue,
                },
                updated => {
                    let at = out_of_force::after(conn, id, stamp)?;
                    let is_later = |u: &&DateTime| u.instant_us() > at.instant_us();
                    let at = updated.as_ref().filter(is_later).copied().unwrap_or(at);
                    (by.clone(), at.isoformat_utc())
                }
            };
            let mark = dict(&[
                ("record_id", PyValue::str(id)),
                ("via", PyValue::str(&via)),
                ("returned", PyValue::str(&at)),
            ]);
            puts.push((dict(&[("returned", mark)]), session.clone()));
            if is_replaced {
                deletes.push((gone(id, "superseded"), session.clone()));
            }
        }
    }
    Ok(Due {
        holds,
        puts,
        deletes,
    })
}

fn gone(id: &str, dropped: &str) -> PyValue {
    dict(&[
        ("record_id", PyValue::str(id)),
        ("dropped", PyValue::str(dropped)),
    ])
}

/// The `updated` of the active record `id`.
fn updated(conn: &Connection, id: &str) -> rusqlite::Result<Option<DateTime>> {
    let updated: Option<String> = conn
        .prepare_cached("SELECT CAST(updated AS TEXT) FROM memories WHERE id = ?")?
        .query_row([id], |row| row.get(0))
        .optional()?
        .flatten();
    let read = |at: String| DateTime::from_isoformat(&crate::unicode::cps(&at)).ok();
    Ok(updated.and_then(read))
}

/// Was the removed record `gone` shown in other projects alone than `id`?
pub(super) fn was_elsewhere(conn: &Connection, gone: &str, id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(&format!(
        "SELECT 1 FROM tombstones gone LEFT JOIN homes s ON s.record_id = gone.id \
         LEFT JOIN homes t ON t.record_id = ?2 WHERE gone.id = ?1 AND ?1 != ?2 AND NOT {}",
        everywhere_sql("gone")
    ))?
    .exists([gone, id])
}

/// `store_returned._CANONICAL_SQL`: the project a `homes` row stands for now.
/// A merged project's homes keep its id, so its merges are followed.
pub(super) fn canonical_sql(home: &str) -> String {
    format!(
        "COALESCE((WITH RECURSIVE into_(id) AS (SELECT {home}.project UNION \
         SELECT p.merged_into FROM projects p JOIN into_ ON p.id = into_.id \
         WHERE p.merged_into IS NOT NULL) \
         SELECT into_.id FROM into_ LEFT JOIN projects p ON p.id = into_.id \
         WHERE p.merged_into IS NULL LIMIT 1), {home}.project)"
    )
}

fn dict(items: &[(&str, PyValue)]) -> PyValue {
    PyValue::Dict(
        items
            .iter()
            .map(|(k, v)| (PyValue::str(k), v.clone()))
            .collect(),
    )
}

/// meta's `key_fingerprint` as `str(row[0])` spells it: any stored type,
/// NULL read as "None"; None when meta has no such row.
pub(super) fn recorded_key(conn: &Connection) -> Result<Option<String>, WriteError> {
    conn.query_row(
        "SELECT value FROM meta WHERE key = 'key_fingerprint'",
        [],
        |r| Ok(super::sql_value(r.get_ref(0)?).map(|v| v.py_str())),
    )
    .optional()?
    .map(|v| {
        v.map_err(|_| WriteError::Refused {
            class: "UnicodeDecodeError",
            text: None,
        })
    })
    .transpose()
}

fn rolled_back(store: &WritableStore) -> WriteError {
    WriteError::RolledBack(store.path().display().to_string())
}

impl WritableStore {
    /// `with store._transaction() as tx:` at its outermost entry: a
    /// transaction no call owns is rolled back first (`_clear_residue`),
    /// `BEGIN IMMEDIATE` (the busy timeout is the wait), the writer check.
    /// `provider`'s clocks stamp the rows (`now`), the marks (`wall_now`)
    /// and the head (`now`).
    pub fn begin<'s>(
        &'s mut self,
        provider: &'s mut dyn Provider,
    ) -> Result<Transaction<'s>, WriteError> {
        self.begin_hooked(provider, None)
    }

    /// [`WritableStore::begin`] with `hook` shown each [`WriteBoundary`].
    #[doc(hidden)]
    pub fn begin_with<'s>(
        &'s mut self,
        provider: &'s mut dyn Provider,
        hook: &'s mut dyn FnMut(WriteBoundary),
    ) -> Result<Transaction<'s>, WriteError> {
        self.begin_hooked(provider, Some(hook))
    }

    fn begin_hooked<'s>(
        &'s mut self,
        provider: &'s mut dyn Provider,
        hook: Option<&'s mut dyn FnMut(WriteBoundary)>,
    ) -> Result<Transaction<'s>, WriteError> {
        self.lock()?;
        let mut tx = Transaction::new(Part::Borrowed(self), Part::Borrowed(provider), hook);
        tx.check_writer()?;
        Ok(tx)
    }

    /// [`WritableStore::begin`] for a transaction held across calls: the
    /// store and `provider` move into it, and come back with the error
    /// where it cannot begin (the write lock not taken, the writer
    /// refused), as from its end.
    pub fn begin_owned(
        mut self,
        provider: Box<dyn Provider>,
    ) -> Result<Held, Box<(WriteError, Parts)>> {
        if let Err(e) = self.lock() {
            let parts = Parts {
                store: self,
                provider,
            };
            return Err(Box::new((e, parts)));
        }
        let mut tx = Transaction::new(Part::Owned(Box::new(self)), Part::Owned(provider), None);
        match tx.check_writer() {
            Ok(()) => Ok(Held(tx)),
            Err(e) => Err(Box::new((e, tx.hand_back()))),
        }
    }

    /// The outermost entry's lock: a residue rolled back
    /// (`_clear_residue`), then `BEGIN IMMEDIATE`.
    fn lock(&mut self) -> Result<(), WriteError> {
        self.version_diagnostic = None;
        if !self.conn.is_autocommit() {
            self.conn.execute_batch("ROLLBACK")?;
        }
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        Ok(())
    }

    /// `Store.batch()` (`store.py` 1314-1321): one transaction around
    /// `body`, committed when it returns Ok, rolled back with nothing
    /// written when it returns an error. A batch inside an open
    /// transaction is [`Transaction::scope`] (`batch` joins it).
    pub fn batch<T, E: From<WriteError>>(
        &mut self,
        provider: &mut dyn Provider,
        hook: Option<&mut dyn FnMut(WriteBoundary)>,
        body: impl FnOnce(&mut Transaction<'_>) -> Result<T, E>,
    ) -> Result<(T, Committed), E> {
        let mut hook = hook;
        let mut relay = |b: WriteBoundary| {
            if let Some(h) = hook.as_mut() {
                h(b);
            }
        };
        let mut tx = self.begin_hooked(provider, Some(&mut relay))?;
        let value = body(&mut tx)?;
        Ok((value, tx.commit()?))
    }

    /// `Store._in_chunks(items, apply)` (`store.py` 1324-1354) with no
    /// transaction open: `apply` runs on each item in order inside write
    /// transactions of their own (chunks). A chunk begins, reads the
    /// monotonic clock, and after each item reads it again, closing when
    /// [`CHUNK_HOLD_SECONDS`] have passed or the items run out; it
    /// commits (its returned marks settled, the head moved), and while
    /// items remain the run pauses [`CHUNK_YIELD_SECONDS`] with the lock
    /// free. No items: nothing begun. An item's error rolls its chunk back
    /// and ends the run: the chunks before it stay committed, the items
    /// after it are not tried. Returns each chunk's commit in order.
    pub fn in_chunks<I, E: From<WriteError>>(
        &mut self,
        provider: &mut dyn Provider,
        mut hook: Option<&mut dyn FnMut(WriteBoundary)>,
        items: &[I],
        mut apply: impl FnMut(&mut Transaction<'_>, &I) -> Result<(), E>,
    ) -> Result<Vec<Committed>, E> {
        let mut done = 0;
        let mut chunks = Vec::new();
        while done < items.len() {
            let mut relay = |b: WriteBoundary| {
                if let Some(h) = hook.as_mut() {
                    h(b);
                }
            };
            let mut tx = self.begin_hooked(&mut *provider, Some(&mut relay))?;
            let started = tx.monotonic()?;
            while done < items.len() {
                apply(&mut tx, &items[done])?;
                done += 1;
                if tx.monotonic()? - started >= CHUNK_HOLD_SECONDS {
                    break;
                }
            }
            chunks.push(tx.commit()?);
            if done < items.len() {
                provider.pause(CHUNK_YIELD_SECONDS);
            }
        }
        Ok(chunks)
    }

    /// `Store.release_returned(record_id, session=)` in a transaction of
    /// its own: whether a mark was there (and is now deleted).
    pub fn release_returned(
        &mut self,
        record_id: &str,
        session: Option<&str>,
        provider: &mut dyn Provider,
    ) -> Result<(bool, Committed), WriteError> {
        let mut tx = self.begin(provider)?;
        let released = tx.release_returned(record_id, session)?;
        Ok((released, tx.commit()?))
    }
}

impl<'s> Transaction<'s> {
    fn new(
        store: Part<'s, WritableStore>,
        provider: Part<'s, dyn Provider + 's>,
        hook: Option<&'s mut dyn FnMut(WriteBoundary)>,
    ) -> Self {
        Transaction {
            store,
            provider,
            hook,
            depth: 1,
            last: None,
            returns: Pending::new(),
            arriving: None,
            rows: Vec::new(),
            replaced: 0,
            lost_first: None,
            refused: None,
            open: true,
            holds: Rc::default(),
        }
    }
}

impl Transaction<'static> {
    /// The end of a [`Held`] transaction: rolled back unless committed,
    /// then its owned parts taken out.
    fn hand_back(mut self) -> Parts {
        self.roll_back_if_open();
        self.open = false;
        let store = std::mem::replace(&mut self.store, Part::Gone);
        let provider = std::mem::replace(&mut self.provider, Part::Gone);
        match (store, provider) {
            (Part::Owned(store), Part::Owned(provider)) => Parts {
                store: *store,
                provider,
            },
            _ => unreachable!("only begin_owned makes a held transaction"),
        }
    }
}

impl Transaction<'_> {
    /// After `BEGIN IMMEDIATE`: the boundary shown, the writer checked,
    /// unless a rolled-back block runs (`if not self._version_readback`,
    /// `store.py` 1224).
    fn check_writer(&mut self) -> Result<(), WriteError> {
        self.passed(WriteBoundary::Begun);
        if self.store.version_readback {
            return Ok(());
        }
        require_current_writer(&self.store.conn, self.store.path()).map_err(|e| {
            self.store.version_diagnostic = e.version;
            e.error
        })
    }

    /// `_roll_back` where the transaction is still this one's to end.
    fn roll_back_if_open(&mut self) {
        if self.open && !self.store.conn.is_autocommit() {
            let _ = self.store.conn.execute_batch("ROLLBACK");
        }
    }

    fn passed(&mut self, b: WriteBoundary) {
        if let Some(hook) = self.hook.as_mut() {
            hook(b);
        }
    }

    /// The wall clock, read once (`datetime.now` as a writer reads it,
    /// `tombstone`'s removal time among them).
    pub fn wall_now(&mut self) -> Result<DateTime, WriteError> {
        self.provider.wall_now().map_err(WriteError::Clock)
    }

    /// The log's clock, which gives each row its time.
    pub(super) fn log_now(&mut self) -> Result<DateTime, WriteError> {
        self.provider.log_now()
    }

    /// `time.monotonic()` as `_in_chunks` reads it.
    pub fn monotonic(&mut self) -> Result<f64, WriteError> {
        self.provider.monotonic().map_err(WriteError::Clock)
    }

    /// `_in_chunks` inside an open transaction (`store.py` 1340-1343):
    /// every item into this one, no clock read, no pause.
    pub fn in_chunks<I, E: From<WriteError>>(
        &mut self,
        items: &[I],
        mut apply: impl FnMut(&mut Self, &I) -> Result<(), E>,
    ) -> Result<(), E> {
        for item in items {
            apply(self, item)?;
        }
        Ok(())
    }

    /// The connection, to read the store inside the write lock.
    pub fn connection(&self) -> &Connection {
        &self.store.conn
    }

    /// The store the transaction writes.
    pub(super) fn store_mut(&mut self) -> &mut WritableStore {
        &mut self.store
    }

    /// The provider the transaction stamps with, for a writer's reads
    /// before its nested entry (a mint, a wall-clock read).
    pub(super) fn provider_mut(&mut self) -> &mut dyn Provider {
        &mut *self.provider
    }

    /// The rows written so far that no rollback has taken back.
    pub fn rows(&self) -> &[LogRow] {
        &self.rows
    }

    /// A forget replaced the payloads of these log rows (seq, payload): the
    /// ones this transaction wrote itself are kept as the log holds them.
    pub(super) fn payloads_replaced(&mut self, replaced: &[(i64, String)]) {
        self.replaced += usize::from(!replaced.is_empty());
        for (seq, payload) in replaced {
            for row in self.rows.iter_mut().chain(&mut self.last) {
                if row.seq == *seq {
                    payload.clone_into(&mut row.payload);
                }
            }
        }
    }

    /// The log is as it was when so many payloads were `replaced`, so the
    /// rows this transaction wrote before then have what the log says again.
    /// Could it be read?
    fn payloads_put_back(&mut self, replaced: usize) -> bool {
        if self.replaced == replaced {
            return true;
        }
        self.replaced = replaced;
        let Ok(mut said) = self
            .store
            .conn
            .prepare_cached("SELECT payload FROM log WHERE seq = ?")
        else {
            return false;
        };
        for row in self.rows.iter_mut().chain(&mut self.last) {
            match said.query_row([row.seq], |r| r.get(0)) {
                Ok(payload) => row.payload = payload,
                Err(_) => return false,
            }
        }
        true
    }

    /// `_require_open`: SQLite may have ended the transaction (a full disk,
    /// an I/O error).
    fn require_open(&self) -> Result<(), WriteError> {
        if self.store.conn.is_autocommit() {
            return Err(rolled_back(&self.store));
        }
        Ok(())
    }

    /// `_append`: the signing key (`_signing_key`, meta read again under
    /// the lock), the last row, the log clock, the row inserted.
    fn append(
        &mut self,
        kind: &str,
        payload: &PyValue,
        session: Option<&str>,
    ) -> Result<LogRow, WriteError> {
        self.append_fields(
            RowText::Utf8(kind),
            payload,
            session.map(RowText::Utf8),
            None,
            None,
        )
    }

    pub(super) fn engine_version(&self) -> String {
        self.provider.engine_version()
    }

    /// `_append(tx, kind, payload, session=, ts=)`: [`Transaction::append`]
    /// under `ts` when it is a non-empty text (`ts or _utcnow_iso()`), the
    /// log clock's reading otherwise.
    pub(crate) fn append_at(
        &mut self,
        kind: &[u32],
        payload: &PyValue,
        session: Option<&[u32]>,
        ts: Option<&[u32]>,
    ) -> Result<LogRow, WriteError> {
        self.append_fields(
            RowText::Points(kind),
            payload,
            session.map(RowText::Points),
            ts.map(RowText::Points),
            None,
        )
    }

    pub(super) fn append_event(
        &mut self,
        kind: &[u32],
        payload: &PyValue,
        session: &PyValue,
        actor_keys: &crate::pyvalue::key_objects::KeyObjects,
    ) -> Result<LogRow, WriteError> {
        self.append_fields(
            RowText::Points(kind),
            payload,
            (!matches!(session, PyValue::None)).then_some(RowText::Value(session)),
            None,
            Some(actor_keys),
        )
    }

    fn append_fields(
        &mut self,
        kind: RowText<'_>,
        payload: &PyValue,
        session: Option<RowText<'_>>,
        ts: Option<RowText<'_>>,
        actor_keys: Option<&crate::pyvalue::key_objects::KeyObjects>,
    ) -> Result<LogRow, WriteError> {
        let conn = &self.store.conn;
        let recorded = recorded_key(conn)?;
        if let Some(recorded) = recorded.filter(|r| *r != fingerprint(self.store.key.bytes())) {
            // The ring's current key when meta names it (a rekey in this
            // ring); a pending key that is meta's, which `finish_rotation`
            // would rename over the current one, is not ported; else still
            // the open's key (meta is not taken at its word).
            let current: Option<Key> = load_current(self.store.keys_dir(), self.store.store_id());
            match current {
                Some(key) if fingerprint(key.bytes()) == recorded => {
                    // `_append` keeps the key it signs with.
                    self.store.key = key;
                }
                _ if pending_is(self.store.keys_dir(), self.store.store_id(), &recorded) => {
                    return Err(self.refuse(WriteNotPorted::Rekeyed));
                }
                _ => {}
            }
        }
        let conn = &self.store.conn;
        let previous = last_row(conn)?;
        let stamp;
        let ts = match ts.filter(|t| !t.is_empty()) {
            Some(t) => t,
            None => {
                stamp = self.provider.log_now()?.isoformat_utc();
                RowText::Utf8(&stamp)
            }
        };
        // compute_mac encodes ts, session and kind in that order. If a
        // column fails, canonical_payload is still the first operation
        // after the timestamp and can raise an earlier error of its own.
        let payload_error = |e: crate::pyvalue::PyError| WriteError::Refused {
            class: e.name(),
            text: crate::json::payload_error_text(
                payload,
                actor_keys.and_then(|keys| payload.get("actor").map(|actor| (actor, keys))),
            ),
        };
        let columns = || {
            Ok((
                ts.utf8()?,
                session.map(RowText::utf8).transpose()?,
                kind.utf8()?,
            ))
        };
        let (ts, session, kind) = match columns() {
            Ok(columns) => columns,
            Err(e) => {
                crate::json::canonical_payload(payload).map_err(payload_error)?;
                return Err(e);
            }
        };
        let row = next_row(
            previous.as_ref(),
            self.store.key.bytes(),
            &kind,
            payload,
            session.as_deref(),
            &ts,
        )
        .map_err(payload_error)?;
        conn.prepare(
            "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )?
        .execute(rusqlite::params![
            row.seq,
            row.ts,
            row.session,
            row.kind,
            row.payload,
            row.prev_mac,
            row.mac
        ])?;
        self.last = Some(row.clone());
        self.rows.push(row.clone());
        self.passed(WriteBoundary::Appended);
        Ok(row)
    }

    /// The row appended and applied (`_append`, `_apply_mutation`), for any
    /// kind the applier knows.
    fn write_row(
        &mut self,
        kind: &str,
        payload: &PyValue,
        session: Option<&str>,
    ) -> Result<LogRow, WriteError> {
        let row = self.append(kind, payload, session)?;
        // The caller's payload, as `_mutate` applies its mapping; the row
        // holds its canonical text, which `refold` replays.
        Applier::live(&self.store.conn)
            .apply_live(kind, payload, &row.mac)
            .map_err(|(class, text)| WriteError::Refused { class, text })?;
        self.passed(WriteBoundary::Applied);
        Ok(row)
    }

    pub(super) fn refuse(&mut self, why: WriteNotPorted) -> WriteError {
        if self.refused.is_none() {
            self.refused = Some(why.clone());
        }
        WriteError::NotPorted(why)
    }

    /// `Store._mutate(tx, kind, payload, session=)`: `before`, the row, the
    /// apply, the records it names (`candidates`, each kept with the first
    /// write that named it). A mutation that fails takes back what it
    /// wrote (under a savepoint of its own) and returns the error, which a
    /// writer passes out of its scope. A kind or origin this build does not
    /// write is refused with nothing written, and the transaction can then
    /// only be rolled back.
    pub fn mutate(
        &mut self,
        kind: &str,
        payload: &PyValue,
        session: Option<&str>,
    ) -> Result<LogRow, WriteError> {
        if !KINDS.contains(&kind) {
            return Err(self.refuse(WriteNotPorted::Kind(kind.to_owned())));
        }
        if !matches!(payload, PyValue::Dict(_)) {
            return Err(WriteError::NotAnObject);
        }
        if native_origin(kind, payload) {
            return Err(self.refuse(WriteNotPorted::NativeOrigin));
        }
        self.step(|tx| {
            let state = before(&tx.store.conn, kind, payload)?;
            let moved = replacing::moved(&tx.store.conn, kind, payload)?;
            let updated = match &state {
                Some(state) => updated(&tx.store.conn, &state.record_id)?,
                None => None,
            };
            let row = tx.write_row(kind, payload, session)?;
            if let Some(state) = state {
                for id in candidates(&tx.store.conn, kind, &state)? {
                    tx.name_at(&id, &state.record_id, session, updated)?;
                }
            }
            tx.name_moved(moved, session)?;
            Ok(row)
        })
    }

    /// `_mutate` for the `home` and `standing` rows, whose puts only
    /// [`super::home`]'s functions append and whose deletes only a forget
    /// does ([`super::forget`]; a direct [`Transaction::mutate`] refuses
    /// them as not ported): the row appended and applied under a savepoint
    /// of its own. No kind of these names a record for `settle`.
    pub(crate) fn mutate_home_or_standing(
        &mut self,
        kind: &'static str,
        payload: &PyValue,
        session: Option<&str>,
    ) -> Result<LogRow, WriteError> {
        debug_assert!(matches!(
            kind,
            "home_put" | "home_delete" | "standing_put" | "standing_delete"
        ));
        self.move_with(kind, payload, session)
    }

    /// The row of a kind that can change where a memory is shown, and the records
    /// that it names for that (`store_returned.moved`).
    fn move_with(
        &mut self,
        kind: &str,
        payload: &PyValue,
        session: Option<&str>,
    ) -> Result<LogRow, WriteError> {
        self.step(|tx| {
            let moved = replacing::moved(&tx.store.conn, kind, payload)?;
            let row = tx.write_row(kind, payload, session)?;
            tx.name_moved(moved, session)?;
            Ok(row)
        })
    }

    /// `_mutate(tx, "returned_put", payload, session=)` as
    /// `store_returned.backfill` calls it, and either kind of row for a word
    /// that came or is said again ([`super::out_of_force`]; a direct
    /// [`Transaction::mutate`] refuses the kinds): the row appended and
    /// applied under a savepoint of its own, as `settle`'s rows are. The
    /// kinds name no record for `settle`.
    pub(crate) fn mutate_returned(
        &mut self,
        kind: &'static str,
        payload: &PyValue,
        session: Option<&str>,
    ) -> Result<LogRow, WriteError> {
        debug_assert!(matches!(kind, "returned_put" | "returned_delete"));
        self.step(|tx| tx.write_row(kind, payload, session))
    }

    /// `_mutate` for a membership table's own kind
    /// (`MEMBERSHIP_MUTATION_KINDS`, `native_member_put` and
    /// `native_member_delete` among them), the rows only
    /// [`super::membership`] appends: `prepare_mutation`'s
    /// `require_native_writer` for the two native kinds, then the row
    /// appended and applied under a savepoint of its own. No kind of these
    /// names a record for `settle`.
    pub(crate) fn mutate_membership(
        &mut self,
        kind: &str,
        payload: &PyValue,
        session: Option<&str>,
    ) -> Result<LogRow, WriteError> {
        debug_assert!(super::rows::is_membership_mutation(kind));
        if kind.starts_with("native_member_") {
            super::membership::require_native_writer(&self.store.conn)?;
        }
        self.move_with(kind, payload, session)
    }

    /// `_append` alone, for a control row of design 8.10
    /// (`MEMBERSHIP_EVENT_KINDS`): the row appended under a savepoint of
    /// its own, no table changed.
    pub(crate) fn append_control(
        &mut self,
        kind: &str,
        payload: &PyValue,
        session: Option<&str>,
    ) -> Result<LogRow, WriteError> {
        debug_assert!(super::rows::MEMBERSHIP_EVENT_KINDS.contains(&kind));
        self.step(|tx| tx.append(kind, payload, session))
    }

    /// `Store.committed_seq()` inside the transaction: the row before the
    /// first this transaction appended and no rollback took back
    /// (`_tx_first_seq - 1`), or None when it has appended none.
    pub fn committed_seq(&self) -> Option<i64> {
        self.rows
            .first()
            .map(|row| row.seq)
            .or(self.lost_first)
            .map(|seq| seq - 1)
    }

    /// `Store.in_batch`: a transaction is open (`bool(self._tx_depth)`).
    pub fn in_batch(&self) -> bool {
        true
    }

    /// `body` under a savepoint of this build's own: on failure the rows,
    /// the last row and the named records are put back as they were.
    fn step<T>(
        &mut self,
        body: impl FnOnce(&mut Self) -> Result<T, WriteError>,
    ) -> Result<T, WriteError> {
        self.savepoint("native_step", body)
    }

    fn savepoint<T, E: From<WriteError>>(
        &mut self,
        name: &str,
        body: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        let entry = self.entered(name.to_owned())?;
        let out = catch_unwind(AssertUnwindSafe(|| {
            let v = body(self)?;
            self.release(&entry)?;
            Ok(v)
        }));
        self.closed(entry, matches!(out, Ok(Ok(_))));
        out.unwrap_or_else(|interrupt| resume_unwind(interrupt))
    }

    /// A savepoint's opening: `_require_open`, what a failure puts back,
    /// `SAVEPOINT`, the depth one more.
    fn entered(&mut self, name: String) -> Result<Entry, WriteError> {
        self.require_open()?;
        let entry = Entry {
            name,
            last: self.last.clone(),
            returns: self.returns.clone(),
            kept: self.rows.len(),
            replaced: self.replaced,
        };
        self.store
            .conn
            .execute_batch(&format!("SAVEPOINT {}", entry.name))?;
        self.depth += 1;
        Ok(entry)
    }

    fn release(&mut self, entry: &Entry) -> Result<(), WriteError> {
        let name = &entry.name;
        Ok(self.store.conn.execute_batch(&format!("RELEASE {name}"))?)
    }

    /// A savepoint's close: the depth one less, and where its body or its
    /// release failed (`kept` false) the last row, the named records and
    /// the rows put back and the transaction rolled back to it.
    fn closed(&mut self, entry: Entry, kept: bool) {
        self.depth -= 1;
        if !kept {
            let name = entry.name;
            self.last = entry.last;
            self.returns = entry.returns;
            self.rows.truncate(entry.kept);
            if !self.store.conn.is_autocommit() {
                let back = self
                    .store
                    .conn
                    .execute_batch(&format!("ROLLBACK TO {name}; RELEASE {name}"));
                if back.is_err() || !self.payloads_put_back(entry.replaced) {
                    // The owner's transaction is rolled back with it; the
                    // owner's commit then finds it ended (`_require_open`).
                    let _ = self.store.conn.execute_batch("ROLLBACK");
                    self.lost_first = self.lost_first.or(self.rows.first().map(|row| row.seq));
                    self.rows.clear();
                    self.last = None;
                }
            }
        }
    }

    /// A nested entry of `_transaction` (`_joined`): `body` under the
    /// savepoint `nested_<depth>`. On success what it wrote commits with the
    /// transaction; on failure the last row and the named records are put
    /// back as they stood at its entry, it is rolled back to the savepoint,
    /// and the error is returned while the transaction goes on.
    pub fn scope<T, E: From<WriteError>>(
        &mut self,
        body: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        let name = format!("nested_{}", self.depth);
        self.savepoint(&name, body)
    }

    /// The opening half of [`Transaction::scope`], for a body that runs
    /// between two calls: the savepoint `nested_<depth>` taken, the entry
    /// open until [`Transaction::leave`].
    pub fn enter(&mut self) -> Result<Entry, WriteError> {
        let name = format!("nested_{}", self.depth);
        self.entered(name)
    }

    /// The closing half of [`Transaction::scope`]: where the body
    /// succeeded (`kept`), the savepoint released, its error answered and
    /// the entry taken back as on a failure where the release fails; where
    /// it failed, the entry taken back and the transaction goes on.
    pub fn leave(&mut self, entry: Entry, kept: bool) -> Result<(), WriteError> {
        let released = if kept { self.release(&entry) } else { Ok(()) };
        self.closed(entry, kept && released.is_ok());
        released
    }

    /// Name `record_id` for the commit's `settle`, with the record whose
    /// change named it and the session, unless a write in this transaction
    /// named it first and let go of it ([`Named::weight`]).
    pub fn name_returned(
        &mut self,
        record_id: &str,
        via: &str,
        session: Option<&str>,
    ) -> Result<(), WriteError> {
        self.name_at(record_id, via, session, None)
    }

    /// `Store._name_moved`: name `moved` for the commit's `settle`. What replaces
    /// them may do so no more, or from now on.
    pub(super) fn name_moved(
        &mut self,
        moved: Moved,
        session: Option<&str>,
    ) -> Result<(), WriteError> {
        for (id, kept) in moved {
            let named = Named {
                via: None,
                session: session.map(str::to_owned),
                at: self.arriving,
                is_arriving: self.arriving.is_some(),
                kept,
            };
            self.name(&id, named)?;
        }
        Ok(())
    }

    /// `store_returned.name`.
    fn name(&mut self, id: &str, named: Named) -> Result<(), WriteError> {
        let conn = &self.store.conn;
        let stands = match self.returns.get(id) {
            Some(first) => named.weight(conn, id)? > first.weight(conn, id)?,
            None => true,
        };
        if stands {
            self.returns.insert(id.to_owned(), named);
        }
        Ok(())
    }

    /// [`Transaction::name_returned`], where the one named by `via` was
    /// `updated` when it was changed. What another device changed counts from
    /// then, where that is earlier: between the two its owner could have
    /// settled what the change leaves, and that stands.
    pub(super) fn name_at(
        &mut self,
        record_id: &str,
        via: &str,
        session: Option<&str>,
        updated: Option<DateTime>,
    ) -> Result<(), WriteError> {
        let both = [self.arriving, updated].into_iter().flatten();
        let at = match self.arriving {
            Some(_) => both.min_by_key(DateTime::instant_us),
            None => updated,
        };
        let named = Named {
            via: Some(via.to_owned()),
            session: session.map(str::to_owned),
            at,
            is_arriving: self.arriving.is_some(),
            kept: Kept::default(),
        };
        self.name(record_id, named)
    }

    /// What the commit will say put the record `id` out of force, if it was
    /// named: the record whose change did, and when.
    pub(super) fn named(&self, id: &str) -> Option<(&str, Option<&DateTime>)> {
        let named = self.returns.get(id)?;
        let at = named.at.as_ref().filter(|_| named.is_arriving);
        Some((named.via.as_deref()?, at))
    }

    /// What is written from here on was changed on another device, `at` that
    /// time; None for what this one changes.
    pub(super) fn arriving(&mut self, at: Option<DateTime>) {
        self.arriving = at;
    }

    /// `Store.release_returned(record_id, session=)` inside this
    /// transaction (a nested entry): whether `record_id` had a mark, which
    /// a `returned_delete {"record_id"}` row then deletes. A store whose
    /// file lacks the table has no mark.
    pub fn release_returned(
        &mut self,
        record_id: &str,
        session: Option<&str>,
    ) -> Result<bool, WriteError> {
        self.scope(|tx| {
            // `store_returned.returned_rows(store, [record_id])`.
            let read = tx
                .store
                .conn
                .prepare("SELECT record_id, via, returned FROM returned WHERE record_id IN (?)")
                .and_then(|mut s| s.exists([record_id]));
            let marked = match read {
                Ok(marked) => marked,
                Err(e) if e.to_string().contains("no such table") => false,
                Err(e) => return Err(WriteError::Sqlite(e)),
            };
            // `store_returned.said_out`, asked where there is no mark.
            if !marked && !out_of_force::is_said_out(tx.connection(), record_id)? {
                return Ok(false);
            }
            let mut items = vec![("record_id", PyValue::str(record_id))];
            let now = tx.wall_now()?;
            if let Some(at) = out_of_force::released(tx.connection(), record_id, &now)? {
                items.push(("released", PyValue::str(&at)));
            }
            tx.step(|tx| tx.write_row("returned_delete", &dict(&items), session))?;
            Ok(marked)
        })
    }

    /// The outermost entry's end: `_require_open`, `_flush_returns`
    /// (`settle`; the `returned_put` rows, then the `returned_delete`
    /// rows), `COMMIT`, then the head moved once to the last row. Any
    /// failure before the commit returns rolls everything back.
    pub fn commit(self) -> Result<Committed, WriteError> {
        self.commit_with_checkpoint(|provider, path, error| {
            provider.checkpoint_warning(path, error)
        })
    }

    pub(super) fn commit_with_checkpoint(
        mut self,
        warn: impl FnOnce(
            &mut dyn Provider,
            &std::path::Path,
            &super::exception::StoreException,
        ) -> Result<(), super::exception::StoreException>,
    ) -> Result<Committed, WriteError> {
        self.finish(warn)
    }

    /// The commit itself; a transaction it leaves open is rolled back as
    /// it is dropped or handed back.
    fn finish(
        &mut self,
        warn: impl FnOnce(
            &mut dyn Provider,
            &std::path::Path,
            &super::exception::StoreException,
        ) -> Result<(), super::exception::StoreException>,
    ) -> Result<Committed, WriteError> {
        if let Some(why) = self.refused.clone() {
            return Err(WriteError::NotPorted(why));
        }
        self.require_open()?;
        let pending = std::mem::take(&mut self.returns);
        let due = settle(&self.store.conn, &pending, &mut *self.provider)?;
        for (payload, session) in &due.holds {
            self.write_row("returned_delete", payload, session.as_deref())?;
        }
        for (payload, session) in &due.puts {
            self.write_row("returned_put", payload, session.as_deref())?;
        }
        for (payload, session) in &due.deletes {
            self.write_row("returned_delete", payload, session.as_deref())?;
        }
        self.store.conn.execute_batch("COMMIT")?;
        self.open = false;
        self.passed(WriteBoundary::Committed);
        let head = match self.last.take() {
            None => None,
            Some(row) => {
                let path = self
                    .store
                    .keys_dir()
                    .join(format!("{}.head", self.store.store_id()));
                // The in-memory log tip tracks the durable SQLite row even if
                // either the subsequent checkpoint or its warning raises.
                self.store.head = Some((row.seq, row.mac.clone()));
                let hook = &mut self.hook;
                let moved = move_head(&path, &row, &mut *self.provider, &mut |b| {
                    if let Some(h) = hook.as_mut() {
                        h(b);
                    }
                })?;
                self.passed(WriteBoundary::HeadMoved);
                if let HeadMove::Failed(error) = &moved {
                    warn(&mut *self.provider, self.store.path(), error)
                        .map_err(WriteError::Callback)?;
                }
                Some(moved)
            }
        };
        Ok(Committed {
            rows: std::mem::take(&mut self.rows),
            head,
        })
    }
}

impl Drop for Transaction<'_> {
    /// `_roll_back`: a transaction not committed is rolled back while the
    /// connection is still in it; a rollback that fails leaves a residue
    /// the next `begin` rolls back first.
    fn drop(&mut self) {
        self.roll_back_if_open();
    }
}
