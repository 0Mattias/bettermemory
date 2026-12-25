//! The episode journal's writers (`store_journal.py`: `put_episode` 44-59,
//! `delete_episode` 87-90, `write_episode` 96-122, `write_floor` 125-146)
//! and the table writers (`store_tables.py`: verifications 36-72 and
//! 111-133, conflicts 137-162, imports 165-196, quarantine 199-236), each
//! one transaction on a [`WritableStore`] returning what the reference
//! returns with what the commit wrote; `list_conflicts` (148-154) over a
//! connection; and the conflict writers' joined forms on an open
//! [`Transaction`], as the reference's `_transaction()` joins a `batch()`.
//! README, "The store's row writers".
//!
//! The table reads over a connection (unit storetail): `verifications_for`
//! (75-108), `list_imports` (184-190) and `list_quarantine` (224-230).
//! README, "The store's read tail".
//!
//! `prune_episode_sessions`, the chunked episode prune, is in
//! `store::journal` (README, "The schema steps at the writing open, the
//! quiescent barrier and the episode prune").

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension};

use super::create::Provider;
use super::forget::is_gone;
use super::home::{self, dict, not_found, record_refusal, refused, truthy, type_name, Home};
use super::open::WritableStore;
use super::provenance::BATCH;
use super::rows::{field_eq, verification_row, Field, PATH_TARGET_FIELDS};
use super::tx::{Committed, Transaction};
use super::write::WriteError;
use super::{SqlValue, StoreError};
use crate::datetime::DateTime;
use crate::erasure::with_field;
use crate::json;
use crate::log::LogRow;
use crate::models_text::snippet_for;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::lax::Arg;
use crate::records::rows::{load_json, Row};
use crate::records::{Episode, Fields, RecordError};
use crate::unicode;

/// `store_schema._CONFLICT_COLUMNS`.
pub const CONFLICT_COLUMNS: [&str; 14] = [
    "id",
    "a_id",
    "b_id",
    "summary_a",
    "summary_b",
    "similarity",
    "method",
    "detector",
    "created",
    "status",
    "verdict_ts",
    "note",
    "verdict_hash_a",
    "verdict_hash_b",
];

/// `write_episode`'s keyword arguments as the caller passes them (`None`
/// where the reference's default is None).
#[derive(Clone, Debug, PartialEq)]
pub struct EpisodeArgs {
    pub session_id: PyValue,
    pub body: PyValue,
    pub scopes: PyValue,
    pub takeaway: PyValue,
    pub swarm_id: PyValue,
    pub origin: PyValue,
}

/// `put_verification`'s arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct Verification {
    pub memory_id: PyValue,
    pub verified_at: DateTime,
    pub machine_id: PyValue,
    pub verified_head: PyValue,
    pub verified_paths: Vec<PyValue>,
    pub verified_commits: Vec<PyValue>,
    pub verified_versions: Vec<PyValue>,
    pub verified_absent_paths: Vec<PyValue>,
    pub verified_path_targets: Option<Vec<(PyValue, PyValue)>>,
    pub verified_absent_path_targets: Option<Vec<(PyValue, PyValue)>>,
}

/// `str.strip()`.
fn strip(s: &[u32]) -> PyStr {
    let start = s.iter().position(|&c| !unicode::is_space(c));
    match start {
        None => Vec::new(),
        Some(a) => {
            let b = s.iter().rposition(|&c| !unicode::is_space(c)).unwrap_or(a);
            s[a..=b].to_vec()
        }
    }
}

fn no_attribute(v: &PyValue, name: &str) -> WriteError {
    refused(
        "AttributeError",
        format!("'{}' object has no attribute '{name}'", type_name(v)),
    )
}

/// `list(value or [])`.
fn listed(v: &PyValue) -> Result<PyValue, WriteError> {
    if !truthy(v) {
        return Ok(PyValue::List(Vec::new()));
    }
    match v {
        PyValue::List(items) | PyValue::Tuple(items) => Ok(PyValue::List(items.clone())),
        PyValue::Str(s) => Ok(PyValue::List(
            s.iter().map(|&c| PyValue::Str(vec![c])).collect(),
        )),
        PyValue::Dict(items) => Ok(PyValue::List(
            items.iter().map(|(k, _)| k.clone()).collect(),
        )),
        other => Err(refused(
            "TypeError",
            format!("'{}' object is not iterable", type_name(other)),
        )),
    }
}

/// `Episode(**fields)`, its refusal as `_refusal` records it.
fn episode(fields: &[(&str, PyValue)]) -> Result<Episode, WriteError> {
    let mut f = Fields::default();
    for (name, value) in fields {
        f.push(name, Arg::Py(value));
    }
    Episode::validate(&f).map_err(record_refusal)
}

/// `_require_row(tx, table, column, key)`.
fn require_row(
    tx: &Transaction<'_>,
    table: &str,
    column: &str,
    key: &str,
) -> Result<(), WriteError> {
    let found = tx
        .connection()
        .prepare(&format!("SELECT 1 FROM {table} WHERE {column} = ?"))?
        .exists([key])?;
    if found {
        Ok(())
    } else {
        Err(not_found(&PyValue::str(key)))
    }
}

/// `put_conflict`'s payload: `{"conflict": {c: record.get(c)}}` over
/// [`CONFLICT_COLUMNS`], a falsy `id`, `a_id` or `b_id` refused
/// (ValueError) and a record that is not a mapping refused as `.get`
/// refuses it.
fn conflict_payload(record: &PyValue) -> Result<PyValue, WriteError> {
    let PyValue::Dict(items) = record else {
        return Err(no_attribute(record, "get"));
    };
    let get = |c: &str| {
        let key = PyValue::str(c);
        items
            .iter()
            .find(|(k, _)| *k == key)
            .map_or(PyValue::None, |(_, v)| v.clone())
    };
    let conflict: Vec<(&str, PyValue)> = CONFLICT_COLUMNS.iter().map(|c| (*c, get(c))).collect();
    for (required, value) in conflict.iter().take(3) {
        if !truthy(value) {
            return Err(refused(
                "ValueError",
                format!("a conflict needs {required}"),
            ));
        }
    }
    Ok(dict(vec![("conflict", dict(conflict))]))
}

/// `Store.list_conflicts()` (`store_tables.py` 148-154): every row's
/// [`CONFLICT_COLUMNS`] cells in column order, `ORDER BY created, id`,
/// each as `sqlite3` hands it (NULL, INTEGER, REAL, TEXT, BLOB). A TEXT
/// cell that is not UTF-8 fails the fetch, as Python's OperationalError
/// "Could not decode to UTF-8" does ([`StoreError::NotUtf8`]).
pub fn list_conflicts(conn: &Connection) -> Result<Vec<Vec<SqlValue>>, StoreError> {
    listed_rows(conn, "conflicts", &CONFLICT_COLUMNS, "created, id")
}

/// `store_schema._IMPORT_COLUMNS`.
pub const IMPORT_COLUMNS: [&str; 4] = ["source", "content_hash", "imported_at", "memory_id"];

/// `store_schema._QUARANTINE_COLUMNS`.
pub const QUARANTINE_COLUMNS: [&str; 7] =
    ["name", "reason", "detail", "remote", "at", "size", "sha256"];

/// `list_imports`: each row's [`IMPORT_COLUMNS`] cells in column order,
/// `ORDER BY source`, as [`list_conflicts`] reads them.
pub fn list_imports(conn: &Connection) -> Result<Vec<Vec<SqlValue>>, StoreError> {
    listed_rows(conn, "imports", &IMPORT_COLUMNS, "source")
}

/// `list_quarantine`: each row's [`QUARANTINE_COLUMNS`] cells in column
/// order, `ORDER BY name`.
pub fn list_quarantine(conn: &Connection) -> Result<Vec<Vec<SqlValue>>, StoreError> {
    listed_rows(conn, "quarantine", &QUARANTINE_COLUMNS, "name")
}

/// `SELECT <columns> FROM <table> ORDER BY <order>`, each cell as
/// `sqlite3` hands it; a TEXT cell that is not UTF-8 fails the fetch
/// ([`StoreError::NotUtf8`]).
fn listed_rows(
    conn: &Connection,
    table: &'static str,
    columns: &[&'static str],
    order: &str,
) -> Result<Vec<Vec<SqlValue>>, StoreError> {
    let sql = format!(
        "SELECT {} FROM {table} ORDER BY {order}",
        columns.join(", ")
    );
    let mut stmt = conn.prepare(&sql).map_err(StoreError::Sqlite)?;
    let mut rows = stmt.query([]).map_err(StoreError::Sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(StoreError::Sqlite)? {
        let mut cells = Vec::with_capacity(columns.len());
        for (i, column) in columns.iter().enumerate() {
            cells.push(super::value_of(
                row.get_ref(i).map_err(StoreError::Sqlite)?,
                table,
                column,
            )?);
        }
        out.push(cells);
    }
    Ok(out)
}

/// What `verifications_for` raised: SQLite, or a stamp's or a payload's
/// JSON (`_load_json`).
#[derive(Debug)]
pub enum VerificationsError {
    Store(StoreError),
    Record(RecordError),
}

impl From<rusqlite::Error> for VerificationsError {
    fn from(e: rusqlite::Error) -> Self {
        VerificationsError::Store(StoreError::Sqlite(e))
    }
}

/// One stamp of `verifications_for`: `_verification_row`'s items, with
/// the signed payload's path targets merged in.
pub type Stamp = Vec<(&'static str, Field)>;

fn bound(v: &SqlValue) -> rusqlite::types::Value {
    use rusqlite::types::Value;
    match v {
        SqlValue::Null => Value::Null,
        SqlValue::Integer(i) => Value::Integer(*i),
        SqlValue::Real(f) => Value::Real(*f),
        SqlValue::Text(t) => Value::Text(t.clone()),
        SqlValue::Blob(b) => Value::Blob(b.clone()),
    }
}

/// `verifications_for(memory_ids)`: the ids deduplicated in first order,
/// read in batches of [`BATCH`] (`ORDER BY memory_id, machine_id` within
/// each), each row through `_verification_row`; where the latest signed
/// `verification_put` of the row's memory and machine agrees with the
/// stamp on every key (Python's `==`), its path targets are merged in.
/// The answer keeps the dict's order: each memory id (`str()` of the
/// column) where it was first set.
pub fn verifications_for(
    conn: &Connection,
    memory_ids: &[&str],
) -> Result<Vec<(String, Vec<Stamp>)>, VerificationsError> {
    let mut seen = HashSet::new();
    let ids: Vec<&str> = memory_ids
        .iter()
        .copied()
        .filter(|i| seen.insert(*i))
        .collect();
    let mut out: Vec<(String, Vec<Stamp>)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut signed = conn.prepare(
        "SELECT payload FROM log WHERE kind = 'verification_put' \
         AND json_valid(payload) \
         AND json_extract(payload, '$.memory_id') = ? \
         AND COALESCE(json_extract(payload, '$.machine_id'), '') = COALESCE(?, '') \
         ORDER BY seq DESC LIMIT 1",
    )?;
    for batch in ids.chunks(BATCH) {
        let marks = vec!["?"; batch.len()].join(",");
        let mut stmt = conn.prepare(&format!(
            "SELECT * FROM verifications WHERE memory_id IN ({marks}) \
             ORDER BY memory_id, machine_id"
        ))?;
        let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
        let mut rows = stmt.query(rusqlite::params_from_iter(batch.iter()))?;
        while let Some(found) = rows.next()? {
            let mut columns = Vec::with_capacity(names.len());
            for (i, name) in names.iter().enumerate() {
                let value = super::value_of(found.get_ref(i)?, "verifications", "?")
                    .map_err(VerificationsError::Store)?;
                columns.push((name.clone(), value));
            }
            let row = Row { columns };
            let mut stamp = verification_row(&row).map_err(VerificationsError::Record)?;
            let key = |name: &str| row.item(name).cloned().unwrap_or(SqlValue::Null);
            let (memory_id, machine_id) = (key("memory_id"), key("machine_id"));
            let payload = signed
                .query_row([bound(&memory_id), bound(&machine_id)], |r| {
                    Ok(super::value_of(r.get_ref(0)?, "log", "payload"))
                })
                .optional()?
                .transpose()
                .map_err(VerificationsError::Store)?;
            if let Some(text) = payload {
                let payload = load_json(&text, PyValue::Dict(Vec::new()))
                    .map_err(VerificationsError::Record)?;
                let none = PyValue::None;
                if stamp
                    .iter()
                    .all(|(k, v)| field_eq(payload.get(k).unwrap_or(&none), v))
                {
                    for name in PATH_TARGET_FIELDS {
                        let Some(value) = payload.get(name) else {
                            continue;
                        };
                        match stamp.iter_mut().find(|(k, _)| *k == name) {
                            Some(slot) => slot.1 = Field::Py(value.clone()),
                            None => stamp.push((name, Field::Py(value.clone()))),
                        }
                    }
                }
            }
            let id = memory_id.py_str();
            match at.get(&id) {
                Some(&i) => out[i].1.push(stamp),
                None => {
                    at.insert(id.clone(), out.len());
                    out.push((id, vec![stamp]));
                }
            }
        }
    }
    Ok(out)
}

/// Is a mutation of `kind` about a memory that was forgotten? A scan reads the
/// memories before it writes what it found, and one that was forgotten in
/// between would have its words back for good.
fn names_a_gone(tx: &Transaction<'_>, kind: &str, payload: &PyValue) -> rusqlite::Result<bool> {
    for id in crate::erasure::record_ids(kind, payload) {
        if let Some(id) = unicode::to_string(&id) {
            if is_gone(tx.connection(), &id)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// `_as_it_stands`: the payload of a `conflict_put` with the words that stand,
/// for a memory that a text was split off which is forgotten now: whoever wrote
/// the summary may have read that one. Of one that is not in force the words
/// stay as they are listed, and None where they are not: that is no conflict.
fn as_it_stands(conn: &Connection, payload: PyValue) -> Result<Option<PyValue>, WriteError> {
    let mut lost = conn.prepare_cached(
        "SELECT 1 FROM versions WHERE memory_id = ? AND id IN (SELECT memory_id FROM forgets)",
    )?;
    let mut conflict = payload.get("conflict").cloned().unwrap_or(PyValue::None);
    for (side, summary) in [("a_id", "summary_a"), ("b_id", "summary_b")] {
        let id = match conflict.get(side) {
            Some(PyValue::Str(id)) => unicode::to_string(id),
            _ => None,
        };
        let Some(id) = id else { continue };
        if !lost.exists([&id])? {
            continue;
        }
        let body: Option<String> = conn
            .query_row("SELECT body FROM memories WHERE id = ?", [&id], |r| {
                r.get(0)
            })
            .optional()?;
        let words = match body {
            Some(body) => snippet_for(&unicode::cps(&body), crate::conflicts::SUMMARY_CHARS),
            None => {
                let listed = format!("SELECT {summary} FROM conflicts WHERE id = ?");
                let listed: Option<String> = match conflict.get("id") {
                    Some(PyValue::Str(id)) => conn
                        .query_row(&listed, [json::utf8_text(id)], |r| r.get(0))
                        .optional()?,
                    _ => None,
                };
                let Some(listed) = listed else {
                    return Ok(None);
                };
                unicode::cps(&listed)
            }
        };
        conflict = with_field(&conflict, summary, PyValue::Str(words));
    }
    Ok(Some(dict(vec![("conflict", conflict)])))
}

impl Transaction<'_> {
    /// `Store.put_conflict(record, session=)` inside this transaction
    /// (`_transaction()` joining a `batch()`): the record refused as
    /// [`WritableStore::put_conflict`] refuses it before anything, then
    /// `conflict_put` under a savepoint of its own ([`Transaction::scope`]),
    /// whose failure takes back only what it wrote. None, and nothing
    /// written, when a memory of the pair was forgotten since it was read.
    pub fn put_conflict(
        &mut self,
        record: &PyValue,
        session: Option<&str>,
    ) -> Result<Option<LogRow>, WriteError> {
        let payload = conflict_payload(record)?;
        if names_a_gone(self, "conflict_put", &payload)? {
            return Ok(None);
        }
        let Some(payload) = as_it_stands(self.connection(), payload)? else {
            return Ok(None);
        };
        self.scope(|tx| tx.mutate("conflict_put", &payload, session))
            .map(Some)
    }

    /// `Store.delete_conflict(conflict_id, session=)` inside this
    /// transaction: under a savepoint, NotFoundError for an id with no row
    /// (`_require_row`), then `conflict_delete`.
    pub fn delete_conflict(
        &mut self,
        conflict_id: &str,
        session: Option<&str>,
    ) -> Result<LogRow, WriteError> {
        let payload = dict(vec![("id", PyValue::str(conflict_id))]);
        self.scope(|tx| {
            require_row(tx, "conflicts", "id", conflict_id)?;
            tx.mutate("conflict_delete", &payload, session)
        })
    }
}

/// The episode's id as text (`episode.id` is a str the row's SQL binds).
fn episode_id(episode: &Episode) -> Result<String, WriteError> {
    unicode::to_string(&episode.id).ok_or(WriteError::Refused {
        class: "UnicodeEncodeError",
        text: None,
    })
}

/// `put_episode` (`store_journal.py` 44-59) inside `tx`: `_home_row`
/// (which may read the wall clock once), `episode_put`, then `home_put`
/// when a row was decided.
fn put_episode_in(
    tx: &mut Transaction<'_>,
    episode: &Episode,
    id: &str,
    session: Option<&str>,
    home: Option<&Home>,
) -> Result<(), WriteError> {
    let home_row = home::home_row(tx, id, "episode", home)?;
    let payload = dict(vec![("episode", episode.dump())]);
    tx.mutate("episode_put", &payload, session)?;
    if let Some(row) = home_row {
        home::put_home(tx, &row, session)?;
    }
    Ok(())
}

/// `write_episode`'s part before `put_episode` (`store_journal.py`
/// 96-121): the body's checks, the mint once, the wall clock once unless
/// `now` is given, the episode built and validated.
fn episode_before(
    provider: &mut dyn Provider,
    args: &EpisodeArgs,
    now: Option<DateTime>,
) -> Result<Episode, WriteError> {
    let empty = || refused("ValueError", "episode body must be a non-empty string");
    if !truthy(&args.body) {
        return Err(empty());
    }
    let PyValue::Str(body) = &args.body else {
        return Err(no_attribute(&args.body, "strip"));
    };
    let body = strip(body);
    if body.is_empty() {
        return Err(empty());
    }
    let id = provider.ulid().map_err(WriteError::Clock)?;
    let created = match now {
        Some(t) => t,
        None => provider.wall_now().map_err(WriteError::Clock)?,
    };
    let mut text = body;
    text.push(u32::from('\n'));
    let scopes = listed(&args.scopes)?;
    let takeaway = if truthy(&args.takeaway) {
        match &args.takeaway {
            PyValue::Str(t) => PyValue::Str(strip(t)),
            other => return Err(no_attribute(other, "strip")),
        }
    } else {
        PyValue::None
    };
    let built = episode(&[
        ("id", PyValue::str(&id)),
        ("session_id", args.session_id.clone()),
        ("created", PyValue::DateTime(created)),
        ("body", PyValue::Str(text)),
        ("scopes", scopes),
        ("takeaway", takeaway),
        ("swarm_id", args.swarm_id.clone()),
        ("origin", args.origin.clone()),
    ])?;
    Ok(built)
}

/// `write_floor`'s part before `put_episode` (`store_journal.py`
/// 125-145): the mint once, the wall clock once unless `now` is given,
/// the floor episode.
fn floor_before(
    provider: &mut dyn Provider,
    session_id: &PyValue,
    origin: &PyValue,
    now: Option<DateTime>,
) -> Result<Episode, WriteError> {
    let id = provider.ulid().map_err(WriteError::Clock)?;
    let created = match now {
        Some(t) => t,
        None => provider.wall_now().map_err(WriteError::Clock)?,
    };
    let built = episode(&[
        ("id", PyValue::str(&id)),
        ("session_id", session_id.clone()),
        ("created", PyValue::DateTime(created)),
        (
            "body",
            PyValue::str("(session-tag floor, no takeaway recorded)\n"),
        ),
        ("scopes", PyValue::List(Vec::new())),
        ("takeaway", PyValue::None),
        ("origin", origin.clone()),
        ("is_floor", PyValue::Bool(true)),
    ])?;
    Ok(built)
}

impl Transaction<'_> {
    /// `Store.put_episode(episode, session=, home=)` joining this
    /// transaction, under a savepoint of its own.
    pub fn put_episode(
        &mut self,
        episode: &Episode,
        session: Option<&str>,
        home: Option<&Home>,
    ) -> Result<Episode, WriteError> {
        let id = episode_id(episode)?;
        self.scope(|tx| put_episode_in(tx, episode, &id, session, home))?;
        Ok(episode.clone())
    }

    /// `Store.write_episode(...)` joining this transaction: the checks,
    /// the mint and the clock before `put_episode`'s savepoint.
    pub fn write_episode(
        &mut self,
        args: &EpisodeArgs,
        now: Option<DateTime>,
        home: Option<&Home>,
    ) -> Result<Episode, WriteError> {
        let built = episode_before(self.provider_mut(), args, now)?;
        let session = unicode::to_string(&built.session_id);
        self.put_episode(&built, session.as_deref(), home)
    }

    /// `Store.write_floor(session_id=, origin=, now=, home=)` joining this
    /// transaction.
    pub fn write_floor(
        &mut self,
        session_id: &PyValue,
        origin: &PyValue,
        now: Option<DateTime>,
        home: Option<&Home>,
    ) -> Result<Episode, WriteError> {
        let built = floor_before(self.provider_mut(), session_id, origin, now)?;
        let session = unicode::to_string(&built.session_id);
        self.put_episode(&built, session.as_deref(), home)
    }
}

/// One mutation in a transaction of its own.
fn one(
    store: &mut WritableStore,
    provider: &mut dyn Provider,
    kind: &str,
    payload: &PyValue,
    session: Option<&str>,
    require: Option<(&str, &str, &str)>,
) -> Result<Committed, WriteError> {
    let mut tx = store.begin(provider)?;
    if let Some((table, column, key)) = require {
        require_row(&tx, table, column, key)?;
    }
    tx.mutate(kind, payload, session)?;
    tx.commit()
}

/// The mutation in a transaction of its own, which writes nothing where the
/// memory it is about was forgotten since it was read.
fn unless_gone(
    store: &mut WritableStore,
    provider: &mut dyn Provider,
    kind: &str,
    payload: &PyValue,
    session: Option<&str>,
) -> Result<Committed, WriteError> {
    let mut tx = store.begin(provider)?;
    if !names_a_gone(&tx, kind, payload)? {
        tx.mutate(kind, payload, session)?;
    }
    tx.commit()
}

impl WritableStore {
    /// `Store.put_episode(episode, session=, home=)`: one transaction;
    /// `_home_row` (which may read the wall clock once), `episode_put` with
    /// the episode's JSON dump, then `home_put` when a row was decided.
    /// Returns the episode.
    pub fn put_episode(
        &mut self,
        episode: &Episode,
        session: Option<&str>,
        home: Option<&Home>,
        provider: &mut dyn Provider,
    ) -> Result<(Episode, Committed), WriteError> {
        let id = episode_id(episode)?;
        let mut tx = self.begin(provider)?;
        put_episode_in(&mut tx, episode, &id, session, home)?;
        Ok((episode.clone(), tx.commit()?))
    }

    /// `Store.delete_episode(episode_id, session=)`: NotFoundError for an
    /// id with no row, else `episode_delete`.
    pub fn delete_episode(
        &mut self,
        episode_id: &str,
        session: Option<&str>,
        provider: &mut dyn Provider,
    ) -> Result<Committed, WriteError> {
        let payload = dict(vec![("id", PyValue::str(episode_id))]);
        one(
            self,
            provider,
            "episode_delete",
            &payload,
            session,
            Some(("episodes", "id", episode_id)),
        )
    }

    /// `Store.write_episode(...)`: a falsy or blank body refused
    /// (`ValueError`, nothing minted or read), a truthy body that is not a
    /// `str` refused as `.strip()` refuses it; then the mint once, the wall
    /// clock once unless `now` is given, the episode built and validated,
    /// and [`WritableStore::put_episode`] with the session id as session.
    pub fn write_episode(
        &mut self,
        args: &EpisodeArgs,
        now: Option<DateTime>,
        home: Option<&Home>,
        provider: &mut dyn Provider,
    ) -> Result<(Episode, Committed), WriteError> {
        let built = episode_before(provider, args, now)?;
        let session = unicode::to_string(&built.session_id);
        self.put_episode(&built, session.as_deref(), home, provider)
    }

    /// `Store.write_floor(session_id=, origin=, now=, home=)`: the mint
    /// once, the wall clock once unless `now` is given, the floor episode,
    /// [`WritableStore::put_episode`].
    pub fn write_floor(
        &mut self,
        session_id: &PyValue,
        origin: &PyValue,
        now: Option<DateTime>,
        home: Option<&Home>,
        provider: &mut dyn Provider,
    ) -> Result<(Episode, Committed), WriteError> {
        let built = floor_before(provider, session_id, origin, now)?;
        let session = unicode::to_string(&built.session_id);
        self.put_episode(&built, session.as_deref(), home, provider)
    }

    /// `Store.put_verification(...)`: `verification_put` with the stamp
    /// (`verified_at` as `datetime.isoformat()` writes it; each target map
    /// only when given), and nothing of a memory that was forgotten.
    pub fn put_verification(
        &mut self,
        v: &Verification,
        session: Option<&str>,
        provider: &mut dyn Provider,
    ) -> Result<Committed, WriteError> {
        let mut items = vec![
            ("memory_id", v.memory_id.clone()),
            ("machine_id", v.machine_id.clone()),
            ("verified_at", PyValue::str(&v.verified_at.isoformat())),
            ("verified_head", v.verified_head.clone()),
            ("verified_paths", PyValue::List(v.verified_paths.clone())),
            (
                "verified_commits",
                PyValue::List(v.verified_commits.clone()),
            ),
            (
                "verified_versions",
                PyValue::List(v.verified_versions.clone()),
            ),
            (
                "verified_absent_paths",
                PyValue::List(v.verified_absent_paths.clone()),
            ),
        ];
        for (field, targets) in [
            ("verified_path_targets", &v.verified_path_targets),
            (
                "verified_absent_path_targets",
                &v.verified_absent_path_targets,
            ),
        ] {
            if let Some(t) = targets {
                // `dict(targets)`: a later key wins, in its first place.
                let mut out: Vec<(PyValue, PyValue)> = Vec::new();
                for (k, val) in t {
                    match out.iter_mut().find(|(ok, _)| ok == k) {
                        Some(slot) => slot.1 = val.clone(),
                        None => out.push((k.clone(), val.clone())),
                    }
                }
                items.push((field, PyValue::Dict(out)));
            }
        }
        unless_gone(self, provider, "verification_put", &dict(items), session)
    }

    /// `Store.delete_verification(memory_id, machine_id=, session=)`:
    /// NotFoundError (`(memory_id, machine_id)`) when no row matches, a
    /// None machine matching a NULL or empty one.
    pub fn delete_verification(
        &mut self,
        memory_id: &str,
        machine_id: Option<&str>,
        session: Option<&str>,
        provider: &mut dyn Provider,
    ) -> Result<Committed, WriteError> {
        let machine = machine_id.map_or(PyValue::None, PyValue::str);
        let mut tx = self.begin(provider)?;
        let found = tx
            .connection()
            .query_row(
                "SELECT 1 FROM verifications WHERE memory_id = ? \
                 AND COALESCE(machine_id, '') = COALESCE(?, '')",
                rusqlite::params![memory_id, machine_id],
                |_| Ok(()),
            )
            .optional()?;
        if found.is_none() {
            return Err(not_found(&PyValue::Tuple(vec![
                PyValue::str(memory_id),
                machine.clone(),
            ])));
        }
        let payload = dict(vec![
            ("memory_id", PyValue::str(memory_id)),
            ("machine_id", machine),
        ]);
        tx.mutate("verification_delete", &payload, session)?;
        tx.commit()
    }

    /// `Store.put_conflict(record, session=)`: the record's columns
    /// (`record.get`, None when absent); a falsy id, a_id or b_id refused
    /// before the transaction.
    pub fn put_conflict(
        &mut self,
        record: &PyValue,
        session: Option<&str>,
        provider: &mut dyn Provider,
    ) -> Result<Committed, WriteError> {
        let mut tx = self.begin(provider)?;
        tx.put_conflict(record, session)?;
        tx.commit()
    }

    /// `Store.delete_conflict(conflict_id, session=)`.
    pub fn delete_conflict(
        &mut self,
        conflict_id: &str,
        session: Option<&str>,
        provider: &mut dyn Provider,
    ) -> Result<Committed, WriteError> {
        let payload = dict(vec![("id", PyValue::str(conflict_id))]);
        one(
            self,
            provider,
            "conflict_delete",
            &payload,
            session,
            Some(("conflicts", "id", conflict_id)),
        )
    }

    /// `Store.put_import(source, content_hash=, imported_at=, memory_id=)`:
    /// nothing of a memory that was forgotten.
    pub fn put_import(
        &mut self,
        source: &PyValue,
        content_hash: &PyValue,
        imported_at: &PyValue,
        memory_id: &PyValue,
        session: Option<&str>,
        provider: &mut dyn Provider,
    ) -> Result<Committed, WriteError> {
        let payload = dict(vec![
            ("source", source.clone()),
            ("content_hash", content_hash.clone()),
            ("imported_at", imported_at.clone()),
            ("memory_id", memory_id.clone()),
        ]);
        unless_gone(self, provider, "import_put", &payload, session)
    }

    /// `Store.delete_import(source, session=)`.
    pub fn delete_import(
        &mut self,
        source: &str,
        session: Option<&str>,
        provider: &mut dyn Provider,
    ) -> Result<Committed, WriteError> {
        let payload = dict(vec![("source", PyValue::str(source))]);
        one(
            self,
            provider,
            "import_delete",
            &payload,
            session,
            Some(("imports", "source", source)),
        )
    }

    /// `Store.put_quarantine(name, reason=, at=, detail=, remote=, size=,
    /// sha256=)`: `fields` in that order, the payload in the reference's
    /// (name, reason, detail, remote, at, size, sha256).
    pub fn put_quarantine(
        &mut self,
        fields: &Quarantine,
        session: Option<&str>,
        provider: &mut dyn Provider,
    ) -> Result<Committed, WriteError> {
        let payload = dict(vec![
            ("name", fields.name.clone()),
            ("reason", fields.reason.clone()),
            ("detail", fields.detail.clone()),
            ("remote", fields.remote.clone()),
            ("at", fields.at.clone()),
            ("size", fields.size.clone()),
            ("sha256", fields.sha256.clone()),
        ]);
        one(self, provider, "quarantine_put", &payload, session, None)
    }

    /// `Store.delete_quarantine(name, session=)`.
    pub fn delete_quarantine(
        &mut self,
        name: &str,
        session: Option<&str>,
        provider: &mut dyn Provider,
    ) -> Result<Committed, WriteError> {
        let payload = dict(vec![("name", PyValue::str(name))]);
        one(
            self,
            provider,
            "quarantine_delete",
            &payload,
            session,
            Some(("quarantine", "name", name)),
        )
    }
}

/// `put_quarantine`'s arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct Quarantine {
    pub name: PyValue,
    pub reason: PyValue,
    pub at: PyValue,
    pub detail: PyValue,
    pub remote: PyValue,
    pub size: PyValue,
    pub sha256: PyValue,
}
