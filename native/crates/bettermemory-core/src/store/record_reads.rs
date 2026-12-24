//! The plain record reads of `store_records.py` that the search path and
//! `in_force` call, each over a `&Connection` (the reference's
//! `self._conn`): `body_of`, `get_memory`, `has_memory`, `get_many`,
//! `light_many` and `light_by_ids` (without `seed_tokens`), `memory_ids`,
//! `count_memories`, `has_memories`, `filename_for` and `load_one`
//! (`_active_or_raise`). The rule, with the reference's lines, is the
//! README's "The plain reads of the index and the records".

use rusqlite::{Connection, Statement, ToSql};

use super::provenance::BATCH;
use super::{sql_value, SqlValue, StoreError};
use crate::float_repr;
use crate::json;
use crate::pyvalue::{repr_str, PyStr, PyValue};
use crate::records::rows::{self, Row};
use crate::records::{is_valid_ulid, Memory, RecordError};
use crate::unicode;

/// `_MEMORY_SELECT` (`store_records.py:101-104`) as the reference spells it.
macro_rules! memory_select {
    () => {
        "SELECT memories.*, (SELECT payload FROM log WHERE mac = memories.log_mac \
         AND kind = 'memory_put' LIMIT 1) AS attestation_payload FROM memories"
    };
}

/// `_MEMORY_SELECT`, for one id.
const MEMORY_ONE: &str = concat!(memory_select!(), " WHERE id = ?");

/// `_MEMORY_SELECT + " ORDER BY rowid"`: `iter_memories` and
/// `iter_memory_rows`.
const MEMORY_ALL: &str = concat!(memory_select!(), " ORDER BY rowid");

/// Why a read answered nothing.
#[derive(Debug)]
pub enum ReadError {
    /// The reference's own exception: its class and its message
    /// (`args[0]`). [`ReadError::text`] is `str(exc)`.
    Raised { class: &'static str, message: PyStr },
    /// Reading the stored row raised (`_row_to_memory`).
    Record(RecordError),
    /// A value this build does not read as the reference does (a blob
    /// where the reference would hold `bytes`, a naive datetime).
    NotPorted(&'static str),
    /// SQLite failed.
    Sqlite(rusqlite::Error),
    /// A text column that is not UTF-8: `sqlite3` raises OperationalError
    /// "Could not decode to UTF-8 column ..." as the cursor fetches the
    /// row. Its text quotes the column's bytes and is not reproduced.
    Undecodable,
    /// SQLite still held a connection error when a bound value failed to
    /// convert. CPython raises that database error with the conversion as context.
    Bind {
        error: rusqlite::Error,
        context: Box<ReadError>,
    },
}

impl ReadError {
    pub(crate) fn raised(class: &'static str, message: &str) -> Self {
        ReadError::Raised {
            class,
            message: unicode::cps(message),
        }
    }

    /// The exception's class name; a native refusal is `native:<what>`.
    pub fn class(&self) -> String {
        match self {
            ReadError::Raised { class, .. } => (*class).to_owned(),
            ReadError::Record(e) => e.class().to_owned(),
            ReadError::NotPorted(_) => "native:not_ported".to_owned(),
            ReadError::Sqlite(_) => "native:sqlite".to_owned(),
            ReadError::Undecodable => "OperationalError".to_owned(),
            ReadError::Bind { error, .. } => super::reads::failure_of(error)
                .map_or("DatabaseError", |(class, _)| class)
                .to_owned(),
        }
    }

    /// `str(exc)`: a KeyError subclass prints its message's `repr`. None
    /// where the reference's wording is not reproduced.
    pub fn text(&self) -> Option<PyStr> {
        match self {
            ReadError::Raised { class, message } => Some(
                if matches!(
                    *class,
                    "NotFoundError" | "MemoryNotFoundError" | "TombstonedError"
                ) {
                    repr_str(message)
                } else {
                    message.clone()
                },
            ),
            ReadError::Bind { error, .. } => Some(unicode::cps(&error.to_string())),
            _ => None,
        }
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Raised { class, message } => {
                write!(f, "{class}: {}", json::utf8_text(message))
            }
            ReadError::Record(e) => write!(f, "the stored record raised {}", e.class()),
            ReadError::NotPorted(what) => write!(f, "not ported: {what}"),
            ReadError::Undecodable => write!(f, "Could not decode to UTF-8"),
            ReadError::Sqlite(e) | ReadError::Bind { error: e, .. } => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ReadError::Bind { context, .. } => Some(context.as_ref()),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for ReadError {
    fn from(e: rusqlite::Error) -> Self {
        ReadError::Sqlite(e)
    }
}

impl From<StoreError> for ReadError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::Sqlite(e) => ReadError::Sqlite(e),
            StoreError::NotUtf8 { .. } => ReadError::Undecodable,
            _ => ReadError::NotPorted("a column value"),
        }
    }
}

/// Every row of `sql` over `params`, each with its column names as
/// `sqlite3.Row` keeps them (a private copy of `writers::one_row`'s read).
pub(crate) fn rows_of(
    conn: &Connection,
    sql: &str,
    params: &[&dyn ToSql],
) -> Result<Vec<Row>, ReadError> {
    let mut statement = conn.prepare_cached(sql)?;
    Ok(prepared_rows(&mut statement, params)?)
}

pub(super) fn prepared_rows(
    statement: &mut Statement<'_>,
    params: &[&dyn ToSql],
) -> Result<Vec<Row>, StoreError> {
    let mut out = Vec::new();
    each_row::<StoreError>(statement, params, |row| {
        out.push(row);
        Ok(())
    })?;
    Ok(out)
}

/// Each row of `statement` over `params` through `each` as it is fetched,
/// as a loop over a `sqlite3` cursor sees them: a row is decoded, then
/// handled, before the next one is decoded, so what `each` raises for a
/// row comes before a later row's text that is not UTF-8.
pub(super) fn each_row<E>(
    statement: &mut Statement<'_>,
    params: &[&dyn ToSql],
    mut each: impl FnMut(Row) -> Result<(), E>,
) -> Result<(), E>
where
    E: From<StoreError> + From<rusqlite::Error>,
{
    let mut rows = statement.query(params)?;
    let mut names = None;
    while let Some(row) = rows.next()? {
        // sqlite3_step may have recompiled a cached SELECT * after a schema
        // change. Take the names from the statement that produced this row.
        let names = names.get_or_insert_with(|| {
            row.as_ref()
                .column_names()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
        let mut columns = Vec::with_capacity(names.len());
        for (i, name) in names.iter().enumerate() {
            columns.push((name.clone(), sql_value(row.get_ref(i)?)?));
        }
        each(Row { columns })?;
    }
    Ok(())
}

pub(super) fn first_row(conn: &Connection, sql: &str, key: &str) -> Result<Option<Row>, ReadError> {
    Ok(rows_of(conn, sql, &[&key])?.into_iter().next())
}

/// `str(value)` of a column value as `sqlite3` returns it.
pub(crate) fn py_text(value: &SqlValue) -> Result<String, ReadError> {
    Ok(match value {
        SqlValue::Null => "None".to_owned(),
        SqlValue::Integer(i) => i.to_string(),
        SqlValue::Real(f) => float_repr::repr(*f),
        SqlValue::Text(s) => s.clone(),
        SqlValue::Blob(_) => return Err(ReadError::NotPorted("a blob read as str()")),
    })
}

/// `row[name]` of a row whose statement names the column.
pub(crate) fn col<'r>(row: &'r Row, name: &str) -> &'r SqlValue {
    row.get(name).unwrap_or(&SqlValue::Null)
}

pub(super) fn to_memory(row: &Row) -> Result<Memory, ReadError> {
    rows::memory(row).map_err(ReadError::Record)
}

pub(super) fn not_found(memory_id: &str) -> ReadError {
    ReadError::raised("NotFoundError", memory_id)
}

/// `body_of` (305-310): the active record's body, or None.
pub fn body_of(conn: &Connection, record_id: &str) -> Result<Option<String>, ReadError> {
    match first_row(conn, "SELECT body FROM memories WHERE id = ?", record_id)? {
        None => Ok(None),
        Some(row) => py_text(&row.columns[0].1).map(Some),
    }
}

/// `get_memory` (313-317): NotFoundError for an id with no active row.
pub fn get_memory(conn: &Connection, memory_id: &str) -> Result<Memory, ReadError> {
    lookup_memory(conn, || Ok(memory_id))?.ok_or_else(|| not_found(memory_id))
}

/// `has_memory` (320-326).
pub fn has_memory(conn: &Connection, memory_id: &str) -> Result<bool, ReadError> {
    Ok(first_row(conn, "SELECT 1 FROM memories WHERE id = ?", memory_id)?.is_some())
}

/// `get_many` (329-338): the records found, in the order asked, an id
/// asked twice read twice; unknown ids skipped.
pub fn get_many(conn: &Connection, ids: &[String]) -> Result<Vec<Memory>, ReadError> {
    get_many_with(conn, ids, Ok)
}

/// `Store.load_many` for Python strings, including strings that SQLite
/// cannot bind as UTF-8. The connection looks up or prepares its statement
/// before encoding the ID, then steps it after all parameters are bound.
pub fn get_many_python_ids(conn: &Connection, ids: &[PyStr]) -> Result<Vec<Memory>, ReadError> {
    get_many_with(conn, ids, |id| encode(id))
}

/// A Python string bound as SQLite text: UnicodeEncodeError for a lone
/// surrogate, as `sqlite3` raises it at bind time.
pub(super) fn encode(id: &[u32]) -> Result<String, ReadError> {
    unicode::to_string(id).ok_or_else(|| match super::fold::encode_error(id) {
        Some(message) => ReadError::raised("UnicodeEncodeError", &message),
        None => ReadError::NotPorted("a codepoint outside Python's range"),
    })
}

/// A bind's failure, under the database error SQLite still holds on the
/// connection when there is one (CPython raises that, the bind's error as
/// its context).
pub(super) fn bound<T>(conn: &Connection, result: Result<T, ReadError>) -> Result<T, ReadError> {
    result.map_err(
        |context| match bettermemory_sys::sqlite_status::current_error(conn) {
            Some(error) => ReadError::Bind {
                error,
                context: Box::new(context),
            },
            None => context,
        },
    )
}

fn get_many_with<Id, Text: AsRef<str>>(
    conn: &Connection,
    ids: impl IntoIterator<Item = Id>,
    bind: impl Fn(Id) -> Result<Text, ReadError>,
) -> Result<Vec<Memory>, ReadError> {
    let mut out = Vec::new();
    for id in ids {
        if let Some(memory) = lookup_memory(conn, || bind(id))? {
            out.push(memory);
        }
    }
    Ok(out)
}

fn lookup_memory<Text: AsRef<str>>(
    conn: &Connection,
    bind: impl FnOnce() -> Result<Text, ReadError>,
) -> Result<Option<Memory>, ReadError> {
    let mut statement = conn.prepare_cached(MEMORY_ONE)?;
    let id = bound(conn, bind())?;
    prepared_rows(&mut statement, &[&id.as_ref()])?
        .first()
        .map(to_memory)
        .transpose()
}

pub(super) fn dedup<T: Clone + Eq + std::hash::Hash>(items: &[T]) -> Vec<T> {
    let mut seen = std::collections::HashSet::new();
    items
        .iter()
        .filter(|item| seen.insert((*item).clone()))
        .cloned()
        .collect()
}

pub(super) fn marks(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// `light_many(rowids, seed_tokens=False)` (341-369): the memories at
/// `rowids`, each once, in the order first asked, without the signed
/// row's fields; unknown row numbers skipped.
pub fn light_many(conn: &Connection, rowids: &[i64]) -> Result<Vec<Memory>, ReadError> {
    light_many_with(conn, rowids, to_memory)
}

/// [`light_many`]'s read, each row through `convert` as it is filed: the
/// search pool reads its records by the same statements, into the
/// ranker's record.
pub(super) fn light_many_with<T, E>(
    conn: &Connection,
    rowids: &[i64],
    mut convert: impl FnMut(&Row) -> Result<T, E>,
) -> Result<Vec<T>, E>
where
    E: From<StoreError> + From<rusqlite::Error>,
{
    let wanted = dedup(rowids);
    let mut found = std::collections::HashMap::new();
    for chunk in wanted.chunks(BATCH) {
        let sql = format!(
            "SELECT memories.rowid AS rid, memories.*, NULL AS attestation_payload \
             FROM memories WHERE rowid IN ({})",
            marks(chunk.len())
        );
        let params: Vec<&dyn ToSql> = chunk.iter().map(|r| r as &dyn ToSql).collect();
        let mut statement = conn.prepare_cached(&sql)?;
        each_row::<E>(&mut statement, &params, |row| {
            let value = convert(&row)?;
            // `int(row["rid"])`: the row number, an integer in every row.
            let SqlValue::Integer(rid) = col(&row, "rid") else {
                return Err(StoreError::Type {
                    table: "memories",
                    column: "rowid",
                    found: "non-integer",
                }
                .into());
            };
            found.insert(*rid, value);
            Ok(())
        })?;
    }
    Ok(wanted.iter().filter_map(|r| found.remove(r)).collect())
}

/// `light_by_ids(ids, seed_tokens=False)` (372-392): `light_many` for
/// records named by id. A row is filed under its record's id, as the
/// reference files it.
pub fn light_by_ids(conn: &Connection, ids: &[String]) -> Result<Vec<Memory>, ReadError> {
    light_by_ids_seeded(conn, ids, None)
}

/// `light_by_ids(ids, seed_tokens=True)` where `seeds` is given: each
/// record row's `str(body_fts)` filed in it under the record's id, as
/// `seed_memory_tokens` is given it (an entry already kept stands).
pub fn light_by_ids_seeded(
    conn: &Connection,
    ids: &[String],
    mut seeds: Option<&mut crate::search::Seeds>,
) -> Result<Vec<Memory>, ReadError> {
    let wanted = dedup(ids);
    let mut found: std::collections::HashMap<PyStr, Memory> = std::collections::HashMap::new();
    for chunk in wanted.chunks(BATCH) {
        let sql = format!(
            "SELECT memories.*, NULL AS attestation_payload FROM memories WHERE id IN ({})",
            marks(chunk.len())
        );
        let params: Vec<&dyn ToSql> = chunk.iter().map(|r| r as &dyn ToSql).collect();
        for row in rows_of(conn, &sql, &params)? {
            let memory = to_memory(&row)?;
            if let Some(seeds) = seeds.as_deref_mut() {
                let text = col(&row, "body_fts").py_str();
                seeds
                    .entry(crate::json::utf8_text(&memory.fields.id))
                    .or_insert(text);
            }
            found.insert(memory.fields.id.clone(), memory);
        }
    }
    Ok(wanted
        .iter()
        .filter_map(|id| found.get(&unicode::cps(id)).cloned())
        .collect())
}

/// `memory_ids` (472-476), in row order.
pub fn memory_ids(conn: &Connection) -> Result<Vec<String>, ReadError> {
    rows_of(conn, "SELECT id FROM memories ORDER BY rowid", &[])?
        .iter()
        .map(|row| py_text(col(row, "id")))
        .collect()
}

/// One row of `texts_of`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextRow {
    pub id: String,
    pub category: Option<String>,
    pub source: Option<String>,
    pub body: String,
}

/// `texts_of(ids)`: the id, category, source and body of each active
/// record of `ids`.
pub fn texts_of(conn: &Connection, ids: &[String]) -> Result<Vec<TextRow>, ReadError> {
    let mut out = Vec::new();
    for chunk in dedup(ids).chunks(BATCH) {
        let sql = format!(
            "SELECT id, category, source, body FROM memories WHERE id IN ({})",
            marks(chunk.len())
        );
        let params: Vec<&dyn ToSql> = chunk.iter().map(|r| r as &dyn ToSql).collect();
        let mut statement = conn.prepare_cached(&sql)?;
        each_row::<ReadError>(&mut statement, &params, |row| {
            let at = |i: usize| &row.columns[i].1;
            out.push(TextRow {
                id: py_text(at(0))?,
                category: text_opt(at(1))?,
                source: text_opt(at(2))?,
                body: py_text(at(3))?,
            });
            Ok(())
        })?;
    }
    Ok(out)
}

/// `ids_scoped(prefix)`: the active records with a scope that starts with
/// `prefix`, newest `updated` first. `prefix` holds nothing `json.dumps`
/// escapes.
pub fn ids_scoped(conn: &Connection, prefix: &str) -> Result<Vec<String>, ReadError> {
    let wanted = unicode::cps(prefix);
    let mut out = Vec::new();
    let mut statement = conn.prepare_cached(
        "SELECT id, scopes_json FROM memories WHERE instr(scopes_json, ?) > 0 \
         ORDER BY updated DESC, id DESC",
    )?;
    each_row::<ReadError>(&mut statement, &[&format!("\"{prefix}")], |row| {
        let scopes = rows::load_json(&row.columns[1].1, PyValue::List(Vec::new()))
            .map_err(ReadError::Record)?;
        let held = py_items(scopes)?
            .iter()
            .any(|scope| matches!(scope, PyValue::Str(s) if s.starts_with(&wanted)));
        if held {
            out.push(py_text(&row.columns[0].1)?);
        }
        Ok(())
    })?;
    Ok(out)
}

/// `count_memories` (479-480).
pub fn count_memories(conn: &Connection) -> Result<i64, ReadError> {
    Ok(conn.query_row("SELECT COUNT(*) FROM memories", [], |r| r.get(0))?)
}

/// `has_memories` (483-485): one row read.
pub fn has_memories(conn: &Connection) -> Result<bool, ReadError> {
    Ok(!rows_of(conn, "SELECT 1 FROM memories LIMIT 1", &[])?.is_empty())
}

/// `filename_for` (488-494): NotFoundError for an id with no active row.
pub fn filename_for(conn: &Connection, memory_id: &str) -> Result<Option<String>, ReadError> {
    match first_row(
        conn,
        "SELECT filename FROM memories WHERE id = ?",
        memory_id,
    )? {
        None => Err(not_found(memory_id)),
        Some(row) => match col(&row, "filename") {
            SqlValue::Null => Ok(None),
            value => py_text(value).map(Some),
        },
    }
}

/// `load_one` (1029-1031), that is `_active_or_raise` (1011-1026) over a
/// plain connection, with `writers::active_or_raise`'s texts (its
/// transaction twin): MemoryNotFoundError for an id that is not a ULID or
/// has no row, TombstonedError naming the removal's reason.
pub fn load_one(conn: &Connection, memory_id: &[u32]) -> Result<Memory, ReadError> {
    if !is_valid_ulid(memory_id) {
        let mut message = unicode::cps("invalid id: ");
        message.extend(repr_str(memory_id));
        return Err(ReadError::Raised {
            class: "MemoryNotFoundError",
            message,
        });
    }
    // A ULID is ASCII.
    let id: String = memory_id
        .iter()
        .filter_map(|&c| char::from_u32(c))
        .collect();
    if let Some(row) = first_row(conn, MEMORY_ONE, &id)? {
        return to_memory(&row);
    }
    let dead = first_row(
        conn,
        "SELECT removed_reason FROM tombstones WHERE id = ?",
        &id,
    )?;
    if let Some(row) = dead {
        let reason = py_text(col(&row, "removed_reason"))?;
        return Err(ReadError::raised(
            "TombstonedError",
            &format!("memory {id} was removed: {reason}"),
        ));
    }
    Err(ReadError::raised(
        "MemoryNotFoundError",
        &format!("no memory with id {id}"),
    ))
}

/// One row of `standing_rows` (`store_records.py:242-302`), its eight
/// keys as fields. `recorded` is the project the record's `homes` row
/// names.
#[derive(Clone, Debug, PartialEq)]
pub struct StandingRowRead {
    pub id: String,
    pub category: Option<String>,
    pub updated: String,
    pub scopes: Vec<PyValue>,
    pub recorded: Option<String>,
    pub log_mac: Option<String>,
    pub probability: Option<f64>,
    pub body_sha256: Option<String>,
}

/// `str(value)`, None for NULL.
pub(super) fn text_opt(value: &SqlValue) -> Result<Option<String>, ReadError> {
    match value {
        SqlValue::Null => Ok(None),
        other => py_text(other).map(Some),
    }
}

/// `list(value)` or `tuple(value)` of what `_load_json` gave: a list's
/// items, a dict's keys, a string's characters; TypeError for the rest.
pub(super) fn py_items(value: PyValue) -> Result<Vec<PyValue>, ReadError> {
    let mut value = value;
    match &mut value {
        PyValue::List(items) | PyValue::Tuple(items) => Ok(std::mem::take(items)),
        PyValue::Dict(items) => Ok(std::mem::take(items).into_iter().map(|(k, _)| k).collect()),
        PyValue::Str(s) => Ok(s.iter().map(|&c| PyValue::Str(vec![c])).collect()),
        other => Err(ReadError::raised(
            "TypeError",
            &format!(
                "'{}' object is not iterable",
                crate::pyvalue::type_name(other)
            ),
        )),
    }
}

/// `repr(bytes)` as CPython spells it.
fn bytes_repr(b: &[u8]) -> String {
    let quote = if b.contains(&b'\'') && !b.contains(&b'"') {
        '"'
    } else {
        '\''
    };
    let mut out = format!("b{quote}");
    for &c in b {
        match c {
            b'\\' => out.push_str("\\\\"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            _ if char::from(c) == quote => {
                out.push('\\');
                out.push(quote);
            }
            0x20..=0x7E => out.push(char::from(c)),
            _ => out.push_str(&format!("\\x{c:02x}")),
        }
    }
    out.push(quote);
    out
}

/// The whitespace `float()` and `int()` strip from a `str` or `bytes`:
/// ASCII's six (`Py_ISSPACE`) and every non-ASCII `str.isspace`
/// character (CPython maps those to a space first), so not U+001C to
/// U+001F, which `str.isspace` counts (`pyvalue::int_space`'s rule).
fn py_space(c: u32) -> bool {
    matches!(c, 0x09..=0x0D | 0x20) || (c >= 0x80 && unicode::is_space(c))
}

/// The text `float()` or `int()` parses from a text or blob column, and
/// the `repr` its error names. A blob is read as CPython reads `bytes`:
/// ASCII only (a non-ASCII byte refuses the whole value).
fn numeric_text(value: &SqlValue) -> Option<(Option<PyStr>, PyStr)> {
    match value {
        SqlValue::Text(t) => {
            let cps = unicode::cps(t);
            let repr = repr_str(&cps);
            Some((Some(cps), repr))
        }
        SqlValue::Blob(b) => {
            let repr = unicode::cps(&bytes_repr(b));
            let ascii = b.is_ascii();
            Some((
                ascii.then(|| b.iter().map(|&c| u32::from(c)).collect()),
                repr,
            ))
        }
        _ => None,
    }
}

/// `float(value)` of a column value that is not NULL.
pub(super) fn py_float(value: &SqlValue) -> Result<f64, ReadError> {
    match value {
        SqlValue::Integer(i) => return Ok(*i as f64),
        SqlValue::Real(f) => return Ok(*f),
        _ => {}
    }
    let Some((text, repr)) = numeric_text(value) else {
        return Err(ReadError::NotPorted("float() of NULL"));
    };
    let parsed = text.and_then(|t| {
        let start = t.iter().position(|&c| !py_space(c)).unwrap_or(t.len());
        let end = t
            .iter()
            .rposition(|&c| !py_space(c))
            .map_or(start, |e| e + 1);
        crate::config::py_float_from_str(&unicode::to_string(&t[start..end])?)
    });
    parsed.ok_or_else(|| {
        let mut message = unicode::cps("could not convert string to float: ");
        message.extend(repr);
        ReadError::Raised {
            class: "ValueError",
            message,
        }
    })
}

/// `int(value)` of a column value, as the decimal text of the Python int.
pub(super) fn py_int_text(value: &SqlValue) -> Result<String, ReadError> {
    let parsed = match value {
        SqlValue::Null => return Err(ReadError::raised(
            "TypeError",
            "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'",
        )),
        SqlValue::Integer(i) => return Ok(i.to_string()),
        SqlValue::Real(f) if f.is_nan() => {
            return Err(ReadError::raised(
                "ValueError",
                "cannot convert float NaN to integer",
            ))
        }
        SqlValue::Real(f) if f.is_infinite() => {
            return Err(ReadError::raised(
                "OverflowError",
                "cannot convert float infinity to integer",
            ))
        }
        SqlValue::Real(f) => crate::pyvalue::py_int(&PyValue::Float(*f)),
        other => {
            let (text, repr) = numeric_text(other).unwrap_or_default();
            match text
                .as_ref()
                .map(|t| crate::pyvalue::py_int(&PyValue::Str(t.clone())))
            {
                Some(Ok(v)) => Ok(v),
                _ => {
                    let message = match text.as_deref().and_then(literal_digits) {
                        Some(n) if n > 4300 => unicode::cps(&format!(
                            "Exceeds the limit (4300 digits) for integer string conversion: \
                             value has {n} digits; use sys.set_int_max_str_digits() to \
                             increase the limit"
                        )),
                        _ => {
                            // `%.200R`: the repr cut to 200 characters.
                            let mut message =
                                unicode::cps("invalid literal for int() with base 10: ");
                            message.extend(repr.iter().take(200));
                            message
                        }
                    };
                    return Err(ReadError::Raised {
                        class: "ValueError",
                        message,
                    });
                }
            }
        }
    };
    match &parsed {
        Ok(PyValue::Int(text)) => Ok(text.clone()),
        _ => Err(ReadError::NotPorted("int() of a column")),
    }
}

/// The number of digits of a base-10 integer literal as `int()` reads
/// one (Python whitespace around, a sign, decimal digits with single
/// underscores between them); None for text that is not one.
fn literal_digits(text: &[u32]) -> Option<usize> {
    let start = text.iter().position(|&c| !py_space(c))?;
    let end = text.iter().rposition(|&c| !py_space(c))? + 1;
    let mut body = &text[start..end];
    if let Some((&first, rest)) = body.split_first() {
        if first == u32::from(b'+') || first == u32::from(b'-') {
            body = rest;
        }
    }
    let mut digits = 0;
    let mut after_digit = false;
    for &c in body {
        if c == u32::from(b'_') && after_digit {
            after_digit = false;
        } else if unicode::is_decimal(c) {
            digits += 1;
            after_digit = true;
        } else {
            return None;
        }
    }
    after_digit.then_some(digits)
}

fn standing_row(columns: &[(String, SqlValue)]) -> Result<StandingRowRead, ReadError> {
    let at = |i: usize| &columns[i].1;
    Ok(StandingRowRead {
        id: py_text(at(0))?,
        category: text_opt(at(1))?,
        updated: py_text(at(2))?,
        scopes: py_items(
            rows::load_json(at(3), PyValue::List(Vec::new())).map_err(ReadError::Record)?,
        )?,
        recorded: text_opt(at(4))?,
        log_mac: text_opt(at(5))?,
        probability: match at(6) {
            SqlValue::Null => None,
            other => Some(py_float(other)?),
        },
        body_sha256: text_opt(at(7))?,
    })
}

/// `standing_rows(ids)` (242-302): every active record, or those of
/// `ids` (deduplicated in order, `BATCH` per statement), with the project
/// its `homes` row names and its `standing` row's answer, newest
/// `updated` first, the greater id first. A store without `homes` or
/// `standing` reads NULL for their columns. Only an answer read in more
/// than one statement is sorted again, by (updated, id) descending.
pub fn standing_rows(
    conn: &Connection,
    ids: Option<&[String]>,
) -> Result<Vec<StandingRowRead>, ReadError> {
    let present: Vec<String> = rows_of(
        conn,
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('homes', 'standing')",
        &[],
    )?
    .iter()
    .map(|row| py_text(&row.columns[0].1))
    .collect::<Result<_, _>>()?;
    let homes = present.iter().any(|n| n == "homes");
    let standing = present.iter().any(|n| n == "standing");
    let home = if homes { "h.project" } else { "NULL" };
    let answer = if standing {
        "s.probability, s.body_sha256"
    } else {
        "NULL, NULL"
    };
    let mut joins = String::new();
    if homes {
        joins.push_str(" LEFT JOIN homes h ON h.record_id = m.id");
    }
    if standing {
        joins.push_str(" LEFT JOIN standing s ON s.record_id = m.id");
    }
    let select = format!(
        "SELECT m.id, m.category, m.updated, m.scopes_json, {home}, \
         m.log_mac, {answer} FROM memories m{joins}"
    );
    let order = " ORDER BY m.updated DESC, m.id DESC";
    let batches: Vec<(String, Vec<String>)> = match ids {
        None => vec![(format!("{select}{order}"), Vec::new())],
        Some(ids) => dedup(ids)
            .chunks(BATCH)
            .map(|chunk| {
                (
                    format!("{select} WHERE m.id IN ({}){order}", marks(chunk.len())),
                    chunk.to_vec(),
                )
            })
            .collect(),
    };
    let mut out = Vec::new();
    for (sql, params) in &batches {
        let params: Vec<&dyn ToSql> = params.iter().map(|p| p as &dyn ToSql).collect();
        let mut statement = conn.prepare_cached(sql)?;
        each_row::<ReadError>(&mut statement, &params, |row| {
            out.push(standing_row(&row.columns)?);
            Ok(())
        })?;
    }
    if batches.len() > 1 {
        out.sort_by(|a, b| (&b.updated, &b.id).cmp(&(&a.updated, &a.id)));
    }
    Ok(out)
}

/// The `admit` of `records_linking_to`: the matching ids in, those the
/// caller may read out.
pub type AdmitIds<'a, E> = &'a mut dyn FnMut(&[PyStr]) -> Result<Vec<PyStr>, E>;

/// `records_linking_to(ids, admit)` (395-429): the active records whose
/// `links_json` holds one of `ids` as text (100 ids per statement), the
/// matching ids in first-sight order handed to `admit`, and the admitted
/// ones read without the signed row's fields (100 per statement), each
/// record once. What `admit` raises escapes as the read's error.
pub fn records_linking_to<E, O>(
    conn: &Connection,
    ids: &[PyStr],
    admit: Option<AdmitIds<'_, E>>,
) -> Result<Vec<Memory>, O>
where
    O: From<ReadError> + From<E>,
{
    let mut matching: Vec<PyStr> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for chunk in dedup(ids).chunks(100) {
        let named = vec!["instr(links_json, ?) > 0"; chunk.len()].join(" OR ");
        let sql = format!("SELECT id FROM memories WHERE links_json != '[]' AND ({named})");
        rows_binding(conn, &sql, chunk, |row| {
            let id = unicode::cps(&py_text(&row.columns[0].1)?);
            if seen.insert(id.clone()) {
                matching.push(id);
            }
            Ok(())
        })?;
    }
    let admitted = match admit {
        None => matching,
        Some(admit) => admit(&matching).map_err(O::from)?,
    };
    let mut found: Vec<Memory> = Vec::new();
    let mut kept = std::collections::HashSet::new();
    for chunk in admitted.chunks(100) {
        let marks = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT memories.*, NULL AS attestation_payload FROM memories WHERE id IN ({marks})"
        );
        rows_binding(conn, &sql, chunk, |row| {
            let memory = to_memory(&row)?;
            if kept.insert(memory.fields.id.clone()) {
                found.push(memory);
            }
            Ok(())
        })?;
    }
    Ok(found)
}

/// Each row of `sql` with Python strings bound in order: the statement is
/// prepared before the strings are encoded, as `sqlite3` does.
fn rows_binding(
    conn: &Connection,
    sql: &str,
    ids: &[PyStr],
    each: impl FnMut(Row) -> Result<(), ReadError>,
) -> Result<(), ReadError> {
    let mut statement = conn.prepare_cached(sql)?;
    let texts = ids
        .iter()
        .map(|id| bound(conn, encode(id)))
        .collect::<Result<Vec<_>, _>>()?;
    let params: Vec<&dyn ToSql> = texts.iter().map(|t| t as &dyn ToSql).collect();
    each_row::<ReadError>(&mut statement, &params, each)
}

/// What `standing_candidate_ids` raises.
#[derive(Debug)]
pub enum CandidateError {
    /// `digest_ambient_ids` raised (`digest_mark`'s own error).
    Digest(crate::digest_reads::ReadError),
    /// The `standing` read raised other than OperationalError.
    Read(ReadError),
}

impl CandidateError {
    /// The class raised: a SQLite failure as `sqlite3` names it by its
    /// result code (SQLITE_TOOBIG is DataError).
    pub fn class(&self) -> String {
        match self {
            CandidateError::Digest(e) => e.class().to_owned(),
            CandidateError::Read(ReadError::Sqlite(e)) => super::reads::failure_of(e)
                .map_or("native:sqlite", |(class, _)| class)
                .to_owned(),
            CandidateError::Read(e) => e.class(),
        }
    }

    /// `str(exc)` where the reference's wording is reproduced: a SQLite
    /// failure's is `sqlite3_errmsg`.
    pub fn text(&self) -> Option<PyStr> {
        match self {
            CandidateError::Digest(crate::digest_reads::ReadError::Sqlite { message, .. }) => {
                Some(unicode::cps(message))
            }
            CandidateError::Digest(_) => None,
            CandidateError::Read(ReadError::Sqlite(rusqlite::Error::SqliteFailure(
                _,
                Some(message),
            ))) => Some(unicode::cps(message)),
            CandidateError::Read(e) => e.text(),
        }
    }
}

/// `standing_candidate_ids(tau)` (432-453): the digest's ambient ids,
/// then the records whose `standing` row answers at or above `tau`, each
/// once. None (with the digest's warning, if any) when the digest does not
/// answer. A store without the `standing` table adds nothing (its
/// OperationalError is swallowed).
pub fn standing_candidate_ids(
    conn: &Connection,
    path: &str,
    marks: &mut dyn crate::digest_reads::MarkSource,
    tau: Option<f64>,
) -> Result<crate::store::digest_query::Answer<String>, CandidateError> {
    let answer = crate::digest_reads::digest_ambient_ids(conn, path, marks)
        .map_err(CandidateError::Digest)?;
    let Some(ambient) = answer.rows else {
        return Ok(answer);
    };
    let mut ids = dedup(&ambient);
    if let Some(tau) = tau {
        // Rows are taken as they are fetched: those before a failing row
        // stay, as the reference's loop added them before it raised.
        let mut fetched = Vec::new();
        let failed =
            match conn.prepare_cached("SELECT record_id FROM standing WHERE probability >= ?") {
                Ok(mut statement) => each_row::<StoreError>(&mut statement, &[&tau], |row| {
                    fetched.push(row.columns[0].1.clone());
                    Ok(())
                })
                .err(),
                Err(e) => Some(StoreError::Sqlite(e)),
            };
        let mut seen: std::collections::HashSet<String> = ids.iter().cloned().collect();
        for value in &fetched {
            let id = py_text(value).map_err(CandidateError::Read)?;
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
        match failed {
            None | Some(StoreError::NotUtf8 { .. }) => {}
            Some(StoreError::Sqlite(e))
                if super::reads::failure_of(&e).is_some_and(|(c, _)| c == "OperationalError") => {}
            Some(e) => return Err(CandidateError::Read(e.into())),
        }
    }
    Ok(crate::store::digest_query::Answer {
        rows: Some(ids),
        warning: answer.warning,
    })
}

/// An active record with the two columns its record does not carry
/// (`store_schema.MemoryRow`, 581-588): what the mirror writes.
#[derive(Clone, Debug, PartialEq)]
pub struct MirrorMemoryRow {
    pub memory: Memory,
    pub provenance: String,
    pub filename: Option<String>,
}

/// Each row of `MEMORY_ALL` through `each`, in rowid order; the first
/// error ends the read, as `list()` of the reference's generator does.
fn each_memory_row(
    conn: &Connection,
    each: impl FnMut(Row) -> Result<(), ReadError>,
) -> Result<(), ReadError> {
    let mut statement = conn.prepare_cached(MEMORY_ALL)?;
    each_row::<ReadError>(&mut statement, &[], each)
}

/// `load_all` (1044-1046), `list(iter_memories())` (456-458): every
/// active record in rowid order.
pub fn load_all(conn: &Connection) -> Result<Vec<Memory>, ReadError> {
    let mut out = Vec::new();
    each_memory_row(conn, |row| {
        out.push(to_memory(&row)?);
        Ok(())
    })?;
    Ok(out)
}

/// `iter_active` (1049-1050): `iter_memories`, consumed.
pub fn iter_active(conn: &Connection) -> Result<Vec<Memory>, ReadError> {
    load_all(conn)
}

/// `load_many` (1038-1041): `get_many`.
pub fn load_many(conn: &Connection, ids: &[String]) -> Result<Vec<Memory>, ReadError> {
    get_many(conn, ids)
}

/// `iter_memory_rows` (461-469), consumed: each record with `str()` of
/// its provenance and its filename (None for NULL), in rowid order.
pub fn iter_memory_rows(conn: &Connection) -> Result<Vec<MirrorMemoryRow>, ReadError> {
    let mut out = Vec::new();
    each_memory_row(conn, |row| {
        let memory = to_memory(&row)?;
        out.push(MirrorMemoryRow {
            memory,
            provenance: py_text(col(&row, "provenance"))?,
            filename: text_opt(col(&row, "filename"))?,
        });
        Ok(())
    })?;
    Ok(out)
}
