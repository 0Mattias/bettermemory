//! The store's lookups through the digest (`store_digest.py` 85, 550-575,
//! 743-911): the digest's token sets of named records
//! (`digest_tokens_of`), the active records' scope groups
//! (`digest_scope_groups`), the ambient and the unanswered ids
//! (`digest_ambient_ids`, `digest_unanswered_ids`), the light records a
//! similar hit is built from (`LightRecord`, `light_records`), the active
//! bodies of named records (`bodies_of`), and the one memo of answers per
//! store (`digest_memo`, kept as `_digest_held`) that `search_dedup`,
//! `supersession` and `scope_match` share.
//!
//! Each read runs over the caller's connection. The digest's mark is an
//! argument: a read that asks for it takes a [`MarkSource`] and asks with
//! the reference's `build` flag; the rest ask nothing. What the reference
//! raises is an error value: [`ReadError`], never a panic. Nothing here
//! writes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rusqlite::types::{Value, ValueRef};
use rusqlite::Connection;

use crate::datetime::{self, DateTime};
use crate::float_repr;
use crate::json as text_json;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::rows::load_scopes;
use crate::records::Confidence;
use crate::scope_match::detect::{ComputedScopes, ScopeMemoKey, ScopesAndRoots};
use crate::search_dedup::{Computed, MemoKey, SimilarHit, TokenSet};
use crate::store::caller::bytes_repr;
use crate::store::digest_query::{Answer, DigestMemo};
use crate::store::{damaged_value, sql_value, sqlite_text_error, upgrade, SqlValue};
use crate::supersession::{Detected, SupersessionMemoKey, SupersessionReport};
use crate::unicode;

/// `_IN_CHUNK`: ids per `IN (...)` list.
pub const IN_CHUNK: usize = 500;

/// What `digest_mark` lets out: the OverflowError and the IndexError it
/// does not catch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkError {
    Overflow,
    Index,
}

impl MarkError {
    pub fn class(self) -> &'static str {
        match self {
            MarkError::Overflow => "OverflowError",
            MarkError::Index => "IndexError",
        }
    }
}

/// The store's `digest_mark(build=...)`: the digest brought current and
/// its mark, or None for every failure the reference catches.
pub trait MarkSource {
    fn digest_mark(&mut self, build: bool) -> Result<Option<String>, MarkError>;
}

/// What a read raises, by the reference's exception class.
#[derive(Clone, Debug, PartialEq)]
pub enum ReadError {
    /// `digest_mark` raised.
    Mark(MarkError),
    /// An `sqlite3` error: its class and SQLite's message (`str(exc)`).
    Sqlite {
        class: &'static str,
        message: String,
    },
    /// Another exception, by class name.
    Raised(&'static str),
}

impl ReadError {
    pub fn class(&self) -> &'static str {
        match self {
            ReadError::Mark(e) => e.class(),
            ReadError::Sqlite { class, .. } => class,
            ReadError::Raised(class) => class,
        }
    }
}

fn sqlite(e: rusqlite::Error) -> ReadError {
    let message = match &e {
        rusqlite::Error::SqliteFailure(_, Some(m)) => m.clone(),
        rusqlite::Error::SqliteFailure(f, None) => {
            rusqlite::ffi::code_to_str(f.extended_code).to_owned()
        }
        other => other.to_string(),
    };
    ReadError::Sqlite {
        class: upgrade::sqlite_class(&e),
        message,
    }
}

/// The rows of `sql` as `sqlite3` fetches them, `width` columns each: a
/// text that is not UTF-8 in any column is its OperationalError, with
/// `sqlite3`'s message naming the column and showing the text.
fn fetch(
    conn: &Connection,
    sql: &str,
    params: &[Value],
    width: usize,
) -> Result<Vec<Vec<SqlValue>>, ReadError> {
    let mut statement = conn.prepare(sql).map_err(sqlite)?;
    let names = (0..width)
        .map(|i| statement.column_name(i).map(str::to_owned))
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite)?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(params.iter()))
        .map_err(sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(sqlite)? {
        let mut values = Vec::with_capacity(width);
        for (i, name) in names.iter().enumerate() {
            let value = row.get_ref(i).map_err(sqlite)?;
            values.push(sql_value(value).map_err(|_| ReadError::Sqlite {
                class: "OperationalError",
                message: match value {
                    ValueRef::Text(raw) => sqlite_text_error(name, raw),
                    _ => "Could not decode to UTF-8".to_owned(),
                },
            })?);
        }
        out.push(values);
    }
    Ok(out)
}

/// [`fetch`] of memory or tombstone rows: a text that is not UTF-8 comes as
/// its bytes (`store_rows.NotText`), for the reader to leave that record out.
fn fetch_records(
    conn: &Connection,
    sql: &str,
    params: &[Value],
    width: usize,
) -> Result<Vec<Vec<SqlValue>>, ReadError> {
    let mut statement = conn.prepare(sql).map_err(sqlite)?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(params.iter()))
        .map_err(sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(sqlite)? {
        let values = (0..width)
            .map(|i| damaged_value(row.get_ref(i).map_err(sqlite)?).map_err(|_| NOT_TEXT))
            .collect::<Result<_, _>>()?;
        out.push(values);
    }
    Ok(out)
}

/// What `str` of a `store_rows.NotText` raises.
const NOT_TEXT: ReadError = ReadError::Raised("OperationalError");

fn is_text(value: &SqlValue) -> bool {
    !matches!(value, SqlValue::NotText(_))
}

/// `str(value)` of a fetched column; a blob is `repr(bytes)`.
fn text(value: &SqlValue) -> String {
    match value {
        SqlValue::Text(t) => t.clone(),
        SqlValue::Integer(v) => v.to_string(),
        SqlValue::Real(v) => float_repr::repr(*v),
        SqlValue::Null => "None".into(),
        SqlValue::Blob(b) | SqlValue::NotText(b) => bytes_repr(b),
    }
}

/// `str.split()`: runs of `str.isspace` separate the words.
fn split(text: &str) -> TokenSet {
    text.split(|c: char| unicode::is_space(c as u32))
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `", ".join("?" for _ in chunk)`.
fn marks(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// `list(dict.fromkeys(ids))`.
fn unique<T: Eq + std::hash::Hash + ?Sized, U: std::borrow::Borrow<T>>(ids: &[U]) -> Vec<&U> {
    let mut seen = HashSet::new();
    ids.iter()
        .filter(|id| seen.insert((*id).borrow()))
        .collect()
}

/// `store_rows._dt` of a column: a text through `fromisoformat` (ValueError,
/// OverflowError), a blob TypeError (`bytes.replace` with `str`
/// arguments), any other value AttributeError (no `replace`).
fn dt(value: &SqlValue) -> Result<DateTime, ReadError> {
    match value {
        SqlValue::Text(t) => {
            datetime::parse_record_dt(&unicode::cps(t)).map_err(|e| ReadError::Raised(e.name()))
        }
        SqlValue::Blob(_) | SqlValue::NotText(_) => Err(ReadError::Raised("TypeError")),
        _ => Err(ReadError::Raised("AttributeError")),
    }
}

/// `digest_tokens_of(ids, removed=removed)`: the digest's token set of
/// each record among `ids`, by `str(id)`; a record it does not hold is
/// absent.
pub fn digest_tokens_of(
    conn: &Connection,
    ids: &[String],
    removed: bool,
) -> Result<HashMap<String, Arc<TokenSet>>, ReadError> {
    let wanted = unique::<String, String>(ids);
    let mut out = HashMap::new();
    for chunk in wanted.chunks(IN_CHUNK) {
        let sql = format!(
            "SELECT id, tokens FROM digest_records WHERE removed = ? AND id IN ({})",
            marks(chunk.len())
        );
        let mut params = vec![Value::Integer(i64::from(removed))];
        params.extend(chunk.iter().map(|id| Value::Text((*id).clone())));
        for row in fetch(conn, &sql, &params, 2)? {
            out.insert(text(&row[0]), Arc::new(split(&text(&row[1]))));
        }
    }
    Ok(out)
}

/// One row of `digest_scope_groups` as the reference builds it:
/// `_load_scopes(scopes) or []`, `str(cwd)` and `int(count)`. Which items
/// a caller takes as scopes is the caller's.
pub type RawScopeGroup = (Vec<PyValue>, PyStr, i64);

fn warned<T>(path: &str, e: ReadError) -> Result<Answer<T>, ReadError> {
    match e {
        ReadError::Sqlite { message, .. } => Ok(Answer {
            rows: None,
            warning: Some(format!(
                "store {path}: the digest could not be read ({message})"
            )),
        }),
        other => Err(other),
    }
}

fn no_answer<T>() -> Answer<T> {
    Answer {
        rows: None,
        warning: None,
    }
}

/// `digest_scope_groups()` over the store at `path`: None without a mark
/// (`build=True`); an SQLite error answers None with the warning the
/// reference logs; a scope column that does not read raises past it.
pub fn digest_scope_groups<M: MarkSource + ?Sized>(
    conn: &Connection,
    path: &str,
    marks: &mut M,
) -> Result<Answer<RawScopeGroup>, ReadError> {
    if marks.digest_mark(true).map_err(ReadError::Mark)?.is_none() {
        return Ok(no_answer());
    }
    let rows = match fetch(
        conn,
        "SELECT scopes, cwd, COUNT(*), MIN(rid) FROM digest_records \
         WHERE removed = 0 GROUP BY scopes, cwd ORDER BY MIN(rid)",
        &[],
        4,
    ) {
        Ok(rows) => rows,
        Err(e) => return warned(path, e),
    };
    let mut groups = Vec::with_capacity(rows.len());
    for row in rows {
        let scopes = load_scopes(&row[0]).unwrap_or_default();
        let count = match row[2] {
            SqlValue::Integer(n) => n,
            _ => return Err(ReadError::Raised("TypeError")),
        };
        // `_cwd_from`: a directory whose name is not UTF-8 is JSON there.
        let cwd = text(&row[1]);
        let cwd = match cwd
            .starts_with('"')
            .then(|| text_json::loads(&unicode::cps(&cwd)))
        {
            Some(Ok(PyValue::Str(ref native))) => native.clone(),
            Some(_) => return Err(ReadError::Raised("ValueError")),
            None => unicode::cps(&cwd),
        };
        groups.push((scopes, cwd, count));
    }
    Ok(Answer {
        rows: Some(groups),
        warning: None,
    })
}

/// `digest_ambient_ids()`: the active records whose category is
/// `ambient`, in SQLite's order; None without a mark (`build=False`), and
/// with the warning for an SQLite error.
pub fn digest_ambient_ids<M: MarkSource + ?Sized>(
    conn: &Connection,
    path: &str,
    marks: &mut M,
) -> Result<Answer<String>, ReadError> {
    if marks.digest_mark(false).map_err(ReadError::Mark)?.is_none() {
        return Ok(no_answer());
    }
    match fetch(
        conn,
        "SELECT id FROM digest_records WHERE removed = 0 AND category = ?",
        &[Value::Text("ambient".into())],
        1,
    ) {
        Ok(rows) => Ok(Answer {
            rows: Some(rows.iter().map(|r| text(&r[0])).collect()),
            warning: None,
        }),
        Err(e) => warned(path, e),
    }
}

/// `digest_unanswered_ids()`: the active records with no standing answer
/// for the body they hold; None without a mark (`build=False`) and, with
/// no warning, for any SQLite error (a store with no `standing` table).
pub fn digest_unanswered_ids<M: MarkSource + ?Sized>(
    conn: &Connection,
    marks: &mut M,
) -> Result<Option<Vec<String>>, ReadError> {
    if marks.digest_mark(false).map_err(ReadError::Mark)?.is_none() {
        return Ok(None);
    }
    match fetch(
        conn,
        "SELECT d.id FROM digest_records d \
         LEFT JOIN standing s ON s.record_id = d.id \
         WHERE d.removed = 0 \
         AND (s.record_id IS NULL OR s.body_sha256 != d.sha)",
        &[],
        1,
    ) {
        Ok(rows) => Ok(Some(rows.iter().map(|r| text(&r[0])).collect())),
        Err(_) => Ok(None),
    }
}

/// `LightRecord`: the fields a similar hit is built from, as read. The
/// scopes are the column's JSON list, and the reason the raw column (NULL for an active record).
#[derive(Clone, Debug, PartialEq)]
pub struct LightRecord {
    pub id: PyStr,
    pub scopes: PyValue,
    pub confidence: PyStr,
    pub body: PyStr,
    pub created: DateTime,
    pub updated: DateTime,
    pub removed: Option<DateTime>,
    pub removed_reason: SqlValue,
}

/// `light_records(ids, removed=removed)`: the records among `ids` from
/// `memories` in row order, or from `tombstones` most recently removed
/// first (`(str(removed), rowid)` descending). One that cannot be read is
/// left out. An id that does not encode as UTF-8 raises UnicodeEncodeError
/// as it binds.
pub fn light_records(
    conn: &Connection,
    ids: &[PyStr],
    removed: bool,
) -> Result<Vec<LightRecord>, ReadError> {
    let wanted = unique::<[u32], PyStr>(ids);
    let (table, extra, width) = if removed {
        ("tombstones", ", removed, removed_reason", 9)
    } else {
        ("memories", "", 7)
    };
    let mut found = Vec::new();
    for chunk in wanted.chunks(IN_CHUNK) {
        let sql = format!(
            "SELECT rowid, id, scopes_json, confidence, body, created, updated{extra} \
             FROM {table} WHERE id IN ({})",
            marks(chunk.len())
        );
        // sqlite3 prepares the statement before it binds the values.
        conn.prepare(&sql).map_err(sqlite)?;
        let params = chunk
            .iter()
            .map(|id| unicode::to_string(id).map(Value::Text))
            .collect::<Option<Vec<_>>>()
            .ok_or(ReadError::Raised("UnicodeEncodeError"))?;
        found.extend(fetch_records(conn, &sql, &params, width)?);
    }
    let rowid = |row: &Vec<SqlValue>| match row[0] {
        SqlValue::Integer(n) => n,
        _ => 0,
    };
    if removed {
        found.sort_by_cached_key(|row| std::cmp::Reverse((text(&row[7]), rowid(row))));
    } else {
        found.sort_by_key(rowid);
    }
    let mut out = Vec::with_capacity(found.len());
    for row in &mut found {
        match light_record(row, removed) {
            // `UNREADABLE`: a damaged record keeps no text from being saved.
            Err(ReadError::Raised(class)) if class != "AttributeError" => {}
            read => out.push(read?),
        }
    }
    Ok(out)
}

/// `_light_record`: one row of [`light_records`]' statement.
fn light_record(row: &mut [SqlValue], removed: bool) -> Result<LightRecord, ReadError> {
    if !row[..7].iter().all(is_text) {
        return Err(NOT_TEXT);
    }
    let confidence = text(&row[3]);
    if !Confidence::MEMBERS
        .iter()
        .any(|(value, _)| *value == confidence)
    {
        return Err(ReadError::Raised("ValueError"));
    }
    Ok(LightRecord {
        id: unicode::cps(&text(&row[1])),
        scopes: load_scopes(&row[2])
            .map(PyValue::List)
            .ok_or(ReadError::Raised("ValueError"))?,
        confidence: unicode::cps(&confidence),
        body: unicode::cps(&text(&row[4])),
        created: dt(&row[5])?,
        updated: dt(&row[6])?,
        removed: removed.then(|| dt(&row[7])).transpose()?,
        removed_reason: if removed {
            std::mem::replace(&mut row[8], SqlValue::Null).readable()
        } else {
            SqlValue::Null
        },
    })
}

/// `bodies_of(ids)`: the bodies of the active records among `ids`, by
/// `str(id)`.
pub fn bodies_of(conn: &Connection, ids: &[String]) -> Result<HashMap<String, PyStr>, ReadError> {
    let wanted = unique::<String, String>(ids);
    let mut out = HashMap::new();
    for chunk in wanted.chunks(IN_CHUNK) {
        let sql = format!(
            "SELECT id, body FROM memories WHERE id IN ({})",
            marks(chunk.len())
        );
        let params: Vec<Value> = chunk.iter().map(|id| Value::Text((*id).clone())).collect();
        for row in fetch_records(conn, &sql, &params, 2)? {
            if is_text(&row[1]) {
                out.insert(text(&row[0]), unicode::cps(&text(&row[1])));
            }
        }
    }
    Ok(out)
}

/// A key of the store's memo: the three callers' keys, which never equal
/// one another.
#[derive(Clone, Debug, PartialEq)]
pub enum DigestMemoKey {
    /// `("similar", removed, new_body)`.
    Similar(MemoKey),
    /// `("supersession", new_body, frozenset(exclude_ids))`.
    Supersession(SupersessionMemoKey),
    /// `("project scopes and roots",)`.
    Scopes(ScopeMemoKey),
}

/// An answer the memo holds, of the kind its key names.
#[derive(Clone, Debug, PartialEq)]
pub enum DigestAnswer {
    Similar(Vec<SimilarHit>),
    Supersession(SupersessionReport),
    Scopes(ScopesAndRoots),
}

/// `digest_memo`'s one `_digest_held` per store: at most sixteen answers
/// shared by every caller, dropped when the mark moves.
#[derive(Clone, Debug, Default)]
pub struct StoreDigestMemo {
    held: DigestMemo<DigestMemoKey, DigestAnswer>,
}

impl StoreDigestMemo {
    pub fn new() -> Self {
        Self::default()
    }

    /// The answer held for `key` under `mark`, moved to the end. A new
    /// mark drops what is held first; no mark holds nothing and touches
    /// nothing.
    pub fn lookup(&mut self, mark: Option<&str>, key: &DigestMemoKey) -> Option<DigestAnswer> {
        self.held.get_or(mark, key.clone(), || None)
    }

    /// Keeps `answer` for `key` under `mark` (nothing without a mark);
    /// past sixteen the least recently used goes.
    pub fn keep(&mut self, mark: Option<&str>, key: DigestMemoKey, answer: DigestAnswer) {
        self.held.get_or(mark, key, || Some(answer));
    }

    /// The held keys, least recently used first.
    pub fn keys(&self) -> impl Iterator<Item = &DigestMemoKey> {
        self.held.keys()
    }
}

/// `digest_mark()` as `digest_memo` asks it (`build=True`).
pub fn memo_mark<M: MarkSource + ?Sized>(marks: &mut M) -> Result<Option<String>, MarkError> {
    marks.digest_mark(true)
}

/// `digest_memo(key, compute)` with the store's memo reached through
/// `memo`: the held answer, or `compute(store)`'s, kept when it is
/// `Ok(Some(..))`.
fn through<S, A: Clone, E>(
    store: &mut S,
    memo: impl Fn(&mut S) -> &mut StoreDigestMemo,
    mark: Option<&str>,
    key: DigestMemoKey,
    wrap: fn(A) -> DigestAnswer,
    unwrap: fn(DigestAnswer) -> Option<A>,
    compute: &mut dyn FnMut(&mut S) -> Result<Option<A>, E>,
) -> Result<Option<A>, E> {
    if let Some(held) = memo(store).lookup(mark, &key).and_then(unwrap) {
        return Ok(Some(held));
    }
    let answer = compute(store)?;
    if let Some(a) = &answer {
        memo(store).keep(mark, key, wrap(a.clone()));
    }
    Ok(answer)
}

/// `store.digest_memo(("similar", removed, new_body), compute)`.
pub fn similar_memo<S>(
    store: &mut S,
    memo: impl Fn(&mut S) -> &mut StoreDigestMemo,
    mark: Option<&str>,
    key: &MemoKey,
    compute: &mut dyn FnMut(&mut S) -> Computed,
) -> Computed {
    let unwrap = |a| match a {
        DigestAnswer::Similar(h) => Some(h),
        _ => None,
    };
    let key = DigestMemoKey::Similar(key.clone());
    through(
        store,
        memo,
        mark,
        key,
        DigestAnswer::Similar,
        unwrap,
        compute,
    )
}

/// `store.digest_memo(("supersession", new_body, skip), compute)`.
pub fn supersession_memo<S>(
    store: &mut S,
    memo: impl Fn(&mut S) -> &mut StoreDigestMemo,
    mark: Option<&str>,
    key: &SupersessionMemoKey,
    compute: &mut dyn FnMut(&mut S) -> Detected,
) -> Detected {
    let unwrap = |a| match a {
        DigestAnswer::Supersession(r) => Some(r),
        _ => None,
    };
    let key = DigestMemoKey::Supersession(key.clone());
    through(
        store,
        memo,
        mark,
        key,
        DigestAnswer::Supersession,
        unwrap,
        compute,
    )
}

/// `store.digest_memo(("project scopes and roots",), compute)`.
pub fn scopes_memo<S>(
    store: &mut S,
    memo: impl Fn(&mut S) -> &mut StoreDigestMemo,
    mark: Option<&str>,
    key: &ScopeMemoKey,
    compute: &mut dyn FnMut(&mut S) -> ComputedScopes,
) -> ComputedScopes {
    let unwrap = |a| match a {
        DigestAnswer::Scopes(s) => Some(s),
        _ => None,
    };
    let key = DigestMemoKey::Scopes(*key);
    through(
        store,
        memo,
        mark,
        key,
        DigestAnswer::Scopes,
        unwrap,
        compute,
    )
}
