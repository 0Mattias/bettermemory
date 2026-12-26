//! The index's spelling settled with this build's tokenizer
//! (`store_index.py` 1030-1344): `rebuild_index`, which re-spells every
//! memory row's index text in one write transaction and records it in an
//! `index_rebuilt` row; `settle_tokenizer` as the owner's writing open runs
//! it (`reconciles_tokenizer` with ``owner`` True); `cannot_write`, why a
//! connection may not re-spell; and `_tell_drift` with its told set
//! (`_DRIFT_TOLD`, `_first_told`) and its subject (`drift_named`), the
//! warning an open that does not re-spell says once a process.
//!
//! What the reference logs is returned as data ([`KeyLog`]), never
//! printed. The fingerprint written is the reference's own
//! ([`lexicon::python_tokenizer_fingerprint`]): a store this build
//! re-spells names the tokenizer the Python build names, so the reference
//! reads it as spelled by its own tokenizer (the rollback rule).

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{LazyLock, Mutex, PoisonError};

use rusqlite::Connection;

use super::create::Provider;
use super::key_read::{KeyLog, LogLevel};
use super::open::WritableStore;
use super::write::WriteError;
use super::{stored_tokenizer, value_of, SqlValue, StoreError};
use crate::caches;
use crate::lexicon;
use crate::pyvalue::{type_name, PyStr, PyValue};
use crate::records::rows::load_json;
use crate::unicode::{self, cps};

/// meta's key for the tokenizer the stored index text is spelled by.
pub const TOKENIZER_FINGERPRINT_KEY: &str = "tokenizer_fingerprint";
/// An owner's open found the index spelled by another tokenizer.
pub const REBUILT_FOR_TOKENIZER: &str = "tokenizer";
/// `bettermemory index rebuild` was run.
pub const REBUILT_FOR_REPAIR: &str = "repair";
/// The log kind of a re-spelling's row.
pub const INDEX_REBUILT: &str = "index_rebuilt";

/// `_tell_drift`'s warning for an open that does not re-spell the index:
/// the store, the tokenizer its log names, this build's, why.
pub const TOKENIZER_DRIFT: &str = "store %s: its search index is spelled by tokenizer %s and this \
build's is %s; this open does not re-spell it (%s), so a search may miss memories until the \
owner's next writing open does (the daemon's start, any writing command, or `bettermemory index \
rebuild`)";

/// `_tell_drift`'s warning while `drift_named` names the subject: the
/// subject, the tokenizer its log names, this build's.
pub const TOKENIZER_DRIFT_NAMED: &str = "%s: its search index is spelled by tokenizer %s and this \
build's is %s; it is read as it stands, and a store restored from it is re-spelled at that \
store's first writing open by its owner";

/// `settle_tokenizer`'s warning when the re-spelling failed: the store,
/// the two fingerprints, the exception.
pub const RESPELL_FAILED: &str = "store %s: its search index is spelled by tokenizer %s and this \
build's is %s, and re-spelling it failed (%s); a search may miss memories until a later writing \
open re-spells it, or `bettermemory index rebuild` does";

/// `rebuild_index`'s info line: the store, the reason, the two
/// fingerprints, how many re-spelled of how many, the seconds.
pub const REBUILT_INFO: &str = "store %s: search index re-spelled (%s): tokenizer %s to %s, %d of \
%d memories re-spelled in %.3f s";

/// `cannot_write`'s three reasons, in its order.
pub const READ_ONLY: &str = "it was opened read-only";
pub const WITHOUT_KEY: &str = "it was opened without the store's key";
pub const QUERY_ONLY: &str = "this build may only read the store";
/// `settle_tokenizer`'s reason for an open that may write but is not the
/// owner's.
pub const NOT_THE_OWNER: &str = "not the owner's writing open";

/// The key `_clear_drift_told` is registered under with [`caches`].
pub const CLEAR_KEY: &str = "store_index._clear_drift_told";

/// `_DRIFT_TOLD`: what this process has said, as `(path, stored, live)`,
/// `(subject, stored, live)` or `(path, stored, live, 'failed')`.
static DRIFT_TOLD: LazyLock<Mutex<BTreeSet<Vec<PyStr>>>> = LazyLock::new(|| {
    caches::register(CLEAR_KEY, clear_drift_told);
    Mutex::new(BTreeSet::new())
});

/// `_clear_drift_told`.
pub fn clear_drift_told() {
    DRIFT_TOLD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

/// `_first_told`: whether `told` is new, which the set then holds.
fn first_told(told: Vec<PyStr>) -> bool {
    DRIFT_TOLD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(told)
}

thread_local! {
    /// `_DRIFT_SUBJECT`: a context variable whose default each thread
    /// starts from (None).
    static DRIFT_SUBJECT: RefCell<Option<PyStr>> = const { RefCell::new(None) };
}

/// `drift_named(subject)` while it is held: the subject put back as it
/// was when dropped.
#[must_use]
pub struct DriftNamed {
    previous: Option<PyStr>,
}

/// `drift_named`: while the guard lives, a drift this thread tells names
/// `subject` instead of the store's file, with its own text.
pub fn drift_named(subject: &[u32]) -> DriftNamed {
    let previous = DRIFT_SUBJECT.with(|s| s.replace(Some(subject.to_vec())));
    DriftNamed { previous }
}

impl Drop for DriftNamed {
    fn drop(&mut self) {
        let previous = self.previous.take();
        DRIFT_SUBJECT.with(|s| *s.borrow_mut() = previous);
    }
}

fn lead(text: &[u32]) -> PyStr {
    text.iter().copied().take(16).collect()
}

/// `(stored or "none")[:16]`.
fn named(stored: Option<&[u32]>) -> PyStr {
    match stored {
        Some(s) if !s.is_empty() => lead(s),
        _ => cps("none"),
    }
}

fn warning(format: &'static str, args: Vec<PyStr>) -> KeyLog {
    KeyLog {
        level: LogLevel::Warning,
        format,
        args,
        cause: None,
    }
}

/// `_tell_drift(path, stored, live, why)`: the warning, the first time
/// this process tells it, else None. Under [`drift_named`] the subject
/// and its own text (`why` unused); else the store's path and `why`.
pub fn tell_drift(path: &[u32], stored: Option<&[u32]>, live: &[u32], why: &str) -> Option<KeyLog> {
    let stored_key = stored.unwrap_or_default().to_vec();
    if let Some(subject) = DRIFT_SUBJECT.with(|s| s.borrow().clone()) {
        if !first_told(vec![subject.clone(), stored_key, live.to_vec()]) {
            return None;
        }
        return Some(warning(
            TOKENIZER_DRIFT_NAMED,
            vec![subject, named(stored), lead(live)],
        ));
    }
    if !first_told(vec![path.to_vec(), stored_key, live.to_vec()]) {
        return None;
    }
    Some(warning(
        TOKENIZER_DRIFT,
        vec![path.to_vec(), named(stored), lead(live), cps(why)],
    ))
}

/// `cannot_write(store)`: why this connection may not re-spell the index
/// (or write the digest), None when it may. `read_only` and `has_key` are
/// the store's (`_read_only`, `has_key`); ``PRAGMA query_only`` is read.
pub fn cannot_write(
    conn: &Connection,
    read_only: bool,
    has_key: bool,
) -> Result<Option<&'static str>, rusqlite::Error> {
    if read_only {
        return Ok(Some(READ_ONLY));
    }
    if !has_key {
        return Ok(Some(WITHOUT_KEY));
    }
    let query_only: i64 = conn.query_row("PRAGMA query_only", [], |r| r.get(0))?;
    Ok((query_only != 0).then_some(QUERY_ONLY))
}

/// `IndexRebuild`: one re-spelling as its `index_rebuilt` row records it,
/// the row's seq, and how long it ran (seconds, by the provider's
/// monotonic clock: 0 where it could not be read).
#[derive(Clone, Debug, PartialEq)]
pub struct IndexRebuild {
    pub reason: String,
    pub old_fingerprint: Option<PyStr>,
    pub new_fingerprint: String,
    pub memories: u64,
    pub respelled: u64,
    pub seq: i64,
    pub seconds: f64,
}

impl IndexRebuild {
    /// [`REBUILT_INFO`] with its arguments put in: the line `rebuild_index`
    /// logs at info, which this build returns as data and never prints.
    /// The seconds as `%.3f` spells them (`nan` for NaN).
    pub fn message(&self, path: &[u32]) -> String {
        let text = |t: &[u32]| unicode::to_string(t).unwrap_or_else(|| "?".to_owned());
        let seconds = if self.seconds.is_nan() {
            "nan".to_owned()
        } else {
            format!("{:.3}", self.seconds)
        };
        format!(
            "store {}: search index re-spelled ({}): tokenizer {} to {}, {} of {} memories \
             re-spelled in {} s",
            text(path),
            self.reason,
            text(&named(self.old_fingerprint.as_deref())),
            text(&lead(&cps(&self.new_fingerprint))),
            self.respelled,
            self.memories,
            seconds,
        )
    }
}

/// What a re-spelling raised; its transaction is rolled back.
#[derive(Debug)]
pub enum RespellError {
    /// The transaction: its begin, a statement, the row's append, the
    /// commit.
    Write(WriteError),
    /// The log's tokenizer, or a memory row, did not read.
    Store(StoreError),
    /// A row the reference cannot spell: the exception's class and text.
    Raised { class: &'static str, text: String },
}

impl RespellError {
    /// The exception's class, as the reference names it.
    pub fn class(&self) -> &'static str {
        match self {
            RespellError::Write(WriteError::Sqlite(e)) => super::upgrade::sqlite_class(e),
            RespellError::Write(WriteError::RolledBack(_)) => "OperationalError",
            RespellError::Write(e) => e.class(),
            RespellError::Store(StoreError::Sqlite(e)) => super::upgrade::sqlite_class(e),
            RespellError::Store(StoreError::Py(e)) => e.name(),
            RespellError::Store(_) => "OperationalError",
            RespellError::Raised { class, .. } => class,
        }
    }
}

impl std::fmt::Display for RespellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RespellError::Write(e) => write!(f, "{e}"),
            RespellError::Store(e) => write!(f, "{e}"),
            RespellError::Raised { text, .. } => f.write_str(text),
        }
    }
}

impl std::error::Error for RespellError {}

impl From<WriteError> for RespellError {
    fn from(e: WriteError) -> Self {
        RespellError::Write(e)
    }
}

impl From<rusqlite::Error> for RespellError {
    fn from(e: rusqlite::Error) -> Self {
        RespellError::Write(WriteError::Sqlite(e))
    }
}

impl From<StoreError> for RespellError {
    fn from(e: StoreError) -> Self {
        RespellError::Store(e)
    }
}

/// `" ".join(_load_json(scopes_json, []))`: a list joins its items, an
/// object its keys, a text its characters; anything else, or an item
/// that is not text, raises TypeError; text that is not JSON, the
/// parser's error.
pub fn joined_scopes(scopes_json: &SqlValue) -> Result<PyStr, RespellError> {
    let value =
        load_json(scopes_json, PyValue::List(Vec::new())).map_err(|e| RespellError::Raised {
            class: e.class(),
            text: format!("the scopes do not read as JSON ({})", e.class()),
        })?;
    let item = |i: usize, v: &PyValue| match v {
        PyValue::Str(s) => Ok(s.clone()),
        other => Err(RespellError::Raised {
            class: "TypeError",
            text: format!(
                "sequence item {i}: expected str instance, {} found",
                type_name(other)
            ),
        }),
    };
    let items: Vec<PyStr> = match &value {
        PyValue::List(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| item(i, v))
            .collect::<Result<_, _>>()?,
        PyValue::Dict(pairs) => pairs
            .iter()
            .enumerate()
            .map(|(i, (k, _))| item(i, k))
            .collect::<Result<_, _>>()?,
        PyValue::Str(text) => text.iter().map(|&c| vec![c]).collect(),
        _ => {
            return Err(RespellError::Raised {
                class: "TypeError",
                text: "can only join an iterable".to_owned(),
            })
        }
    };
    Ok(items.join(&[u32::from(b' ')][..]))
}

/// `rebuild_index(store, reason=reason)`: every memory row's `body_fts`
/// and `scopes_fts` set from its body and scopes as this build spells
/// them (only the rows whose text changes written), the FTS5 index
/// rebuilt from those columns, meta's `tokenizer_fingerprint` naming the
/// reference's tokenizer, and one `index_rebuilt` row, signed and chained,
/// in one write transaction stamped by `provider`'s log clock. With
/// [`REBUILT_FOR_TOKENIZER`], a store whose log already names this build's
/// tokenizer when read under the lock is left alone (None). Whatever
/// fails rolls the transaction back with nothing written.
pub fn rebuild_index(
    store: &mut WritableStore,
    provider: &mut dyn Provider,
    reason: &str,
) -> Result<Option<IndexRebuild>, RespellError> {
    let started = provider.monotonic().ok();
    let live = lexicon::python_tokenizer_fingerprint();
    // To spell the text is most of the work. It is done before the lock is
    // taken, so other writers don't wait for it.
    let mut ahead = Ahead::new();
    respelled_rows(store.connection(), &mut ahead)?;
    let mut tx = store.begin(provider)?;
    let stored = stored_tokenizer(tx.connection())?;
    if reason == REBUILT_FOR_TOKENIZER && stored.as_deref() == Some(cps(&live).as_slice()) {
        tx.commit()?;
        return Ok(None);
    }
    let (memories, changed) = respelled_rows(tx.connection(), &mut ahead)?;
    {
        let conn = tx.connection();
        let mut update =
            conn.prepare("UPDATE memories SET body_fts = ?, scopes_fts = ? WHERE rowid = ?")?;
        for (body_fts, scopes_fts, rowid) in &changed {
            update.execute(rusqlite::params![body_fts, scopes_fts, rowid])?;
        }
        conn.execute_batch("INSERT INTO memories_fts(memories_fts) VALUES ('rebuild')")?;
        conn.execute(
            "INSERT INTO meta(key, value) VALUES (?, ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [TOKENIZER_FINGERPRINT_KEY, live.as_str()],
        )?;
    }
    let count = |n: usize| PyValue::int(i128::try_from(n).unwrap_or(i128::MAX));
    let payload = PyValue::Dict(vec![
        (PyValue::str("reason"), PyValue::str(reason)),
        (
            PyValue::str("old_fingerprint"),
            stored.clone().map_or(PyValue::None, PyValue::Str),
        ),
        (PyValue::str("new_fingerprint"), PyValue::str(&live)),
        (PyValue::str("memories"), count(memories)),
        (PyValue::str("respelled"), count(changed.len())),
    ]);
    let row = tx.append_at(&cps(INDEX_REBUILT), &payload, None, None)?;
    tx.commit()?;
    let seconds = match (started, provider.monotonic().ok()) {
        (Some(a), Some(b)) => b - a,
        _ => 0.0,
    };
    Ok(Some(IndexRebuild {
        reason: reason.to_owned(),
        old_fingerprint: stored,
        new_fingerprint: live,
        memories: memories as u64,
        respelled: changed.len() as u64,
        seq: row.seq,
        seconds,
    }))
}

/// A changed row: its new `body_fts`, `scopes_fts` and its rowid.
type Changed = (String, String, i64);

/// The index text of each body with its scopes, as this build spells it.
type Ahead = HashMap<(String, String), (String, String)>;

/// The columns `respelled_rows` reads, in its select's order.
const COLUMNS: [&str; 5] = ["rowid", "body", "scopes_json", "body_fts", "scopes_fts"];

/// The memory rows read (`SELECT rowid, body, scopes_json, body_fts,
/// scopes_fts FROM memories`), and those whose index text changes, with
/// the new texts. A text is spelled once, and kept in `ahead`.
fn respelled_rows(
    conn: &Connection,
    ahead: &mut Ahead,
) -> Result<(usize, Vec<Changed>), RespellError> {
    let mut select =
        conn.prepare("SELECT rowid, body, scopes_json, body_fts, scopes_fts FROM memories")?;
    let mut rows = select.query([])?;
    let mut memories = 0;
    let mut changed = Vec::new();
    while let Some(row) = rows.next()? {
        // The whole row is converted as sqlite3 fetches it; a text that
        // does not decode names its column.
        let cells = COLUMNS
            .iter()
            .enumerate()
            .map(|(i, column)| value_of(row.get_ref(i)?, "memories", column))
            .collect::<Result<Vec<_>, _>>()?;
        memories += 1;
        let rowid = match cells[0] {
            SqlValue::Integer(i) => i,
            _ => return Err(StoreError::Py(crate::pyvalue::PyError::TypeError).into()),
        };
        // `str(row["body"])`: a blob as `repr(bytes)`, a number as Python
        // spells it.
        let of = (cells[1].py_str(), cells[2].py_str());
        let (body_fts, scopes_fts) = match ahead.get(&of) {
            Some(spelled) => spelled.clone(),
            None => {
                let body_fts = lexicon::fts_index_text(&cps(&of.0));
                let scopes_fts = lexicon::fts_index_text(&joined_scopes(&cells[2])?);
                ahead.insert(of, (body_fts.clone(), scopes_fts.clone()));
                (body_fts, scopes_fts)
            }
        };
        let same = |cell: &SqlValue, text: &str| matches!(cell, SqlValue::Text(t) if t == text);
        if !same(&cells[3], &body_fts) || !same(&cells[4], &scopes_fts) {
            changed.push((body_fts, scopes_fts, rowid));
        }
    }
    Ok((memories, changed))
}

/// What `settle_tokenizer` did at the owner's writing open.
#[derive(Debug, Default)]
pub enum Respell {
    /// The index is spelled by this build's tokenizer, or another opener
    /// re-spelled it while this one waited.
    #[default]
    Settled,
    /// Re-spelled.
    Rebuilt(IndexRebuild),
    /// This connection may not re-spell (`cannot_write`): why, and the
    /// warning the first time this process tells it.
    NotRespelled {
        why: &'static str,
        told: Option<KeyLog>,
    },
    /// The re-spelling failed and was rolled back; the open went on. The
    /// warning, the first time this process tells it.
    Failed {
        error: RespellError,
        told: Option<KeyLog>,
    },
}

/// `settle_tokenizer(store, owner=True)` on the owner's writing
/// connection: re-spelled when the log names another tokenizer than this
/// build's. `cannot_write` answers None there (a later minimum writer is
/// refused before, and the key is present or rekeyed). A failure of the
/// re-spelling never fails the open: it is said once a process per
/// `(path, stored, live, 'failed')`. What the tokenizer's read raises is
/// returned.
pub(crate) fn settle_tokenizer(
    store: &mut WritableStore,
    provider: &mut dyn Provider,
    shown: &[u32],
) -> Result<Respell, StoreError> {
    let stored = stored_tokenizer(store.connection())?;
    let live = cps(&lexicon::python_tokenizer_fingerprint());
    if stored.as_deref() == Some(live.as_slice()) {
        return Ok(Respell::Settled);
    }
    if let Some(why) = cannot_write(store.connection(), false, true)? {
        let told = tell_drift(shown, stored.as_deref(), &live, why);
        return Ok(Respell::NotRespelled { why, told });
    }
    match rebuild_index(store, provider, REBUILT_FOR_TOKENIZER) {
        Ok(Some(rebuilt)) => Ok(Respell::Rebuilt(rebuilt)),
        Ok(None) => Ok(Respell::Settled),
        Err(error) => {
            let stored_key = stored.clone().unwrap_or_default();
            let told = first_told(vec![
                shown.to_vec(),
                stored_key,
                live.clone(),
                cps("failed"),
            ])
            .then(|| {
                warning(
                    RESPELL_FAILED,
                    vec![
                        shown.to_vec(),
                        named(stored.as_deref()),
                        lead(&live),
                        cps(&error.to_string()),
                    ],
                )
            });
            Ok(Respell::Failed { error, told })
        }
    }
}

/// The store's path as `str(path)` spells it.
pub(crate) fn shown(path: &Path) -> PyStr {
    crate::fsutil::fsdecode(path.as_os_str())
}
