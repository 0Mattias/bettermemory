//! The read side of `store_events.py`, each over a `&Connection` (the
//! reference's `self._conn`), so the writing and the read-only store both
//! serve: `iter_events`, `capture_rows`, `events_of_kinds`,
//! `session_events_of_kinds`, `events_since`, `_window_floor` and
//! `iter_events_backward`, with `log.CAPTURE_KINDS` and `NAMING_BOUND`.
//! The reference's readers are generators: a read that raises partway
//! answers the rows before the raise and the raise ([`Read`]). The rule,
//! with the reference's lines, is the README's "The event reads".

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use rusqlite::{Connection, ToSql};

use super::rows::{event_from_columns, event_from_raw};
use super::upgrade;
use super::{sql_value, value_of, SqlValue, StoreError, LOG_SELECT};
use crate::datetime::DateTime;
use crate::json::{dumps, DumpOptions};
use crate::log::erased::is_erased;
use crate::log::LogRow;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::rows::Row;
use crate::records::RecordError;
use crate::unicode;

/// `log.CAPTURE_KINDS` (`log.py:169`), sorted.
pub const CAPTURE_KINDS: [&str; 5] = [
    "capture_close",
    "capture_member",
    "capture_open",
    "capture_relations",
    "capture_undo",
];

/// `store_events.NAMING_BOUND`: the most needles `events_of_kinds` narrows
/// by; a longer list reads every row of the kinds.
pub const NAMING_BOUND: usize = 200;

/// Why a read stopped: the exception the reference raises.
#[derive(Debug)]
pub enum EventReadError {
    Sqlite(rusqlite::Error),
    Store(StoreError),
    Record(RecordError),
    /// A Python exception by class (`OverflowError` of the cut,
    /// `UnicodeEncodeError` of a bound text holding a surrogate).
    Raised(&'static str),
    /// A naive `since` whose local offset the caller could not give.
    NotPorted(&'static str),
}

impl EventReadError {
    /// The exception's class name; a native refusal is `native:<what>`.
    pub fn class(&self) -> String {
        match self {
            EventReadError::Sqlite(e) => sqlite_class(e).to_owned(),
            EventReadError::Store(StoreError::Sqlite(e)) => sqlite_class(e).to_owned(),
            EventReadError::Store(StoreError::NotUtf8 { .. }) => "OperationalError".to_owned(),
            EventReadError::Store(_) => "native:store".to_owned(),
            EventReadError::Record(e) => e.class().to_owned(),
            EventReadError::Raised(c) => (*c).to_owned(),
            EventReadError::NotPorted(_) => "native:not_ported".to_owned(),
        }
    }
}

impl From<rusqlite::Error> for EventReadError {
    fn from(e: rusqlite::Error) -> Self {
        EventReadError::Sqlite(e)
    }
}

/// What a generator yielded before it stopped, and the raise that stopped
/// it (None when it ran out).
#[derive(Debug)]
pub struct Read<T> {
    pub items: Vec<T>,
    pub error: Option<EventReadError>,
}

impl<T> Read<T> {
    fn empty() -> Self {
        Read {
            items: Vec::new(),
            error: None,
        }
    }

    fn failed(error: EventReadError) -> Self {
        Read {
            items: Vec::new(),
            error: Some(error),
        }
    }
}

/// The `sqlite3` exception class of a failure. A statement SQLite refuses
/// to prepare (too many SQL variables, a missing index) comes back from
/// rusqlite as `SqlInputError` when it names an offset; `sqlite3` classes
/// it by the result code like any other failure.
fn sqlite_class(e: &rusqlite::Error) -> &'static str {
    match e {
        rusqlite::Error::SqlInputError { error, msg, .. } => {
            upgrade::sqlite_class(&rusqlite::Error::SqliteFailure(*error, Some(msg.clone())))
        }
        other => upgrade::sqlite_class(other),
    }
}

/// A Python str bound as a parameter: `UnicodeEncodeError` when it holds a
/// surrogate.
fn bound(text: &[u32]) -> Result<String, EventReadError> {
    unicode::to_string(text).ok_or(EventReadError::Raised("UnicodeEncodeError"))
}

/// Walks `sql` with `params`, each row through `each` (None skips it).
fn walk<T>(
    conn: &Connection,
    sql: &str,
    params: &[&dyn ToSql],
    each: impl FnMut(Columns) -> Result<Option<T>, EventReadError>,
) -> Read<T> {
    let mut items = Vec::new();
    let error = walk_each(conn, sql, params, each, &mut |item| {
        items.push(item);
        ControlFlow::Continue(())
    });
    Read { items, error }
}

/// The seven columns of [`LOG_SELECT`] as `sqlite3` fetches a row.
type Columns = Vec<SqlValue>;

const LOG_COLUMNS: [&str; 7] = ["seq", "ts", "session", "kind", "payload", "prev_mac", "mac"];

/// `sqlite3`'s fetch of the current row: every selected column decoded,
/// in column order, so the first text that is not UTF-8 is the one that
/// raises.
fn fetch(row: &rusqlite::Row<'_>) -> Result<Columns, EventReadError> {
    let mut columns = Vec::with_capacity(LOG_COLUMNS.len());
    for (i, name) in LOG_COLUMNS.iter().enumerate() {
        columns.push(value_of(row.get_ref(i)?, "log", name).map_err(EventReadError::Store)?);
    }
    Ok(columns)
}

/// Walks `sql` with `params`, each row through `each` (None skips it) and
/// what it gives to `sink` as it is read, until `sink` breaks: no row
/// after that one is fetched. The raise that stopped the walk.
///
/// The order is the `sqlite3` cursor's, which reads one row ahead:
/// `execute` steps to the first row, and each `next` fetches the current
/// row (decoding its columns, [`fetch`]) and then steps to the one after.
/// A step that fails raises from that `next`, so the row fetched before it
/// is never handed over; the reference's generator body (`each` here) runs
/// only on a row whose `next` returned.
fn walk_each<T>(
    conn: &Connection,
    sql: &str,
    params: &[&dyn ToSql],
    each: impl FnMut(Columns) -> Result<Option<T>, EventReadError>,
    sink: &mut dyn FnMut(T) -> ControlFlow<()>,
) -> Option<EventReadError> {
    let mut opened = false;
    drive(conn, sql, params, each, sink, &mut opened)
}

/// [`walk_each`] of `sql`, read instead with `fallback` when `sql` raises
/// an `OperationalError` inside `execute`: `try: rows =
/// self._conn.execute(sql) except sqlite3.OperationalError: rows =
/// self._conn.execute(fallback)`. `execute` prepares, binds and steps to
/// the first row, so a failure in any of the three (a refused hint, an
/// interrupt, a busy store) is retried; nothing has been handed over by
/// then. A raise after the first step is the walk's.
fn walk_each_or<T>(
    conn: &Connection,
    sql: &str,
    fallback: &str,
    params: &[&dyn ToSql],
    mut each: impl FnMut(Columns) -> Result<Option<T>, EventReadError>,
    sink: &mut dyn FnMut(T) -> ControlFlow<()>,
) -> Option<EventReadError> {
    let mut opened = false;
    match drive(conn, sql, params, &mut each, sink, &mut opened) {
        Some(e) if !opened && e.class() == "OperationalError" => {
            let mut opened = false;
            drive(conn, fallback, params, &mut each, sink, &mut opened)
        }
        other => other,
    }
}

/// The walk of [`walk_each`]; `opened` is set once `execute`'s share of
/// it (prepare, bind, the first step) has returned.
fn drive<T>(
    conn: &Connection,
    sql: &str,
    params: &[&dyn ToSql],
    mut each: impl FnMut(Columns) -> Result<Option<T>, EventReadError>,
    sink: &mut dyn FnMut(T) -> ControlFlow<()>,
    opened: &mut bool,
) -> Option<EventReadError> {
    let run = (|| -> Result<(), EventReadError> {
        let mut stmt = conn.prepare_cached(sql)?;
        let mut rows = stmt.query(params)?;
        let first = rows.next()?;
        *opened = true;
        let Some(first) = first else {
            return Ok(());
        };
        let mut columns = fetch(first)?;
        loop {
            let after = rows.next()?;
            if let Some(item) = each(columns)? {
                if sink(item).is_break() {
                    break;
                }
            }
            let Some(row) = after else {
                break;
            };
            columns = fetch(row)?;
        }
        Ok(())
    })();
    run.err()
}

/// `LogRow(int(raw[0]), str(raw[1]), ...)` of fetched columns: seq is the
/// rowid alias, an INTEGER.
fn log_row_of(columns: Columns) -> Result<LogRow, EventReadError> {
    let mut it = columns.into_iter();
    let mut next = || it.next().unwrap_or(SqlValue::Null);
    let seq = match next() {
        SqlValue::Integer(i) => i,
        other => {
            return Err(EventReadError::Store(StoreError::Type {
                table: "log",
                column: "seq",
                found: other.type_name(),
            }))
        }
    };
    let ts = next().py_str();
    let session = match next() {
        SqlValue::Null => None,
        other => Some(other.py_str()),
    };
    Ok(LogRow {
        seq,
        ts,
        session,
        kind: next().py_str(),
        payload: next().py_str(),
        prev_mac: next().py_str(),
        mac: next().py_str(),
    })
}

/// `Store._event_from_raw` of a fetched row.
fn raw_event(columns: Columns) -> Result<Option<PyValue>, EventReadError> {
    let columns = LOG_COLUMNS
        .iter()
        .map(|name| (*name).to_owned())
        .zip(columns)
        .collect();
    event_from_raw(&Row { columns }).map_err(EventReadError::Record)
}

/// `iter_events`: `log.iter_rows` after `since_seq`, the non-telemetry
/// kinds and the payloads that are not a JSON object skipped. The payload
/// is `str()` of the column, so a number is read as its digits.
pub fn iter_events(conn: &Connection, since_seq: i64) -> Read<PyValue> {
    let sql = format!("{LOG_SELECT} WHERE seq > ? ORDER BY seq");
    walk(conn, &sql, &[&since_seq], telemetry_event)
}

/// [`iter_events`] one event at a time, as the reference's generator is
/// advanced: `visit` sees each event as it is read and none is kept, and
/// the raise that stopped the walk, if any, is returned after the events
/// before it were visited.
pub fn visit_events(
    conn: &Connection,
    since_seq: i64,
    visit: &mut dyn FnMut(PyValue),
) -> Option<EventReadError> {
    let sql = format!("{LOG_SELECT} WHERE seq > ? ORDER BY seq");
    walk_each(conn, &sql, &[&since_seq], telemetry_event, &mut |event| {
        visit(event);
        ControlFlow::Continue(())
    })
}

/// One row of [`iter_events`]: None for a kind that is not telemetry or
/// a payload that is not a JSON object.
fn telemetry_event(columns: Columns) -> Result<Option<PyValue>, EventReadError> {
    let r: LogRow = log_row_of(columns)?;
    let session = r.session.as_deref().map(unicode::cps);
    event_from_columns(
        &unicode::cps(&r.ts),
        session.as_deref(),
        &unicode::cps(&r.kind),
        &SqlValue::Text(r.payload),
    )
    .map_err(EventReadError::Record)
}

/// `iter_events_backward`: the telemetry rows newest first.
pub fn iter_events_backward(conn: &Connection) -> Read<PyValue> {
    walk(conn, &backward_sql(), &[], raw_event)
}

fn backward_sql() -> String {
    format!("{LOG_SELECT} ORDER BY seq DESC")
}

/// [`iter_events_backward`] one row at a time, as the reference's
/// generator is advanced: `visit` sees each row as it is read, and when it
/// breaks no later row is read (the reference's cursor stops at the
/// caller's `break`). The raise that stopped the walk, if the walk met one
/// before `visit` broke.
pub fn visit_events_backward(
    conn: &Connection,
    visit: &mut dyn FnMut(PyValue) -> ControlFlow<()>,
) -> Option<EventReadError> {
    walk_each(conn, &backward_sql(), &[], raw_event, visit)
}

/// `capture_rows`: the rows of `kinds` that are capture kinds, after
/// `since_seq`, in log order, less those a forget erased.
pub fn capture_rows(conn: &Connection, kinds: &[PyStr], since_seq: i64) -> Read<LogRow> {
    let names: Vec<&str> = CAPTURE_KINDS
        .iter()
        .copied()
        .filter(|k| {
            let k = unicode::cps(k);
            kinds.contains(&k)
        })
        .collect();
    if names.is_empty() {
        return Read::empty();
    }
    let sql = format!(
        "{LOG_SELECT} WHERE kind IN ({}) AND seq > ? ORDER BY seq",
        vec!["?"; names.len()].join(",")
    );
    let mut params: Vec<&dyn ToSql> = names.iter().map(|n| n as &dyn ToSql).collect();
    params.push(&since_seq);
    walk(conn, &sql, &params, |columns| {
        log_row_of(columns).map(|row| (!is_erased(&row.payload)).then_some(row))
    })
}

/// `_iso(since.astimezone(timezone.utc)).replace("+00:00", "Z")`. A naive
/// `since` is the machine's local time: `local_offset` gives its offset in
/// seconds east (the reference asks `localtime`).
pub fn window_cut(
    since: &DateTime,
    local_offset: &dyn Fn(&DateTime) -> Option<i32>,
) -> Result<String, EventReadError> {
    let aware = match since.offset_us {
        Some(_) => *since,
        None => {
            let seconds = local_offset(since).ok_or(EventReadError::NotPorted("local time"))?;
            DateTime {
                offset_us: Some(i64::from(seconds) * 1_000_000),
                ..*since
            }
        }
    };
    match aware.to_utc() {
        Some(Ok(utc)) => Ok(utc.isoformat_utc()),
        Some(Err(e)) => Err(EventReadError::Raised(e.name())),
        None => Err(EventReadError::NotPorted("naive")),
    }
}

fn prefix(cut: &str) -> String {
    cut.chars().take(19).collect()
}

/// `_window_floor`: the first seq stamped at or after `prefix` (at or
/// before `head_seq` when given), through `log_by_ts`; a store that
/// refuses the hint (OperationalError) is asked without it.
pub fn window_floor(
    conn: &Connection,
    prefix: &str,
    head_seq: Option<i64>,
) -> Result<Option<i64>, EventReadError> {
    let mut hinted = "SELECT MIN(seq) FROM log INDEXED BY log_by_ts WHERE ts >= ?".to_owned();
    let mut params: Vec<&dyn ToSql> = vec![&prefix];
    if let Some(head) = head_seq.as_ref() {
        hinted.push_str(" AND seq <= ?");
        params.push(head);
    }
    let ask = |sql: &str| -> rusqlite::Result<SqlValue> {
        conn.prepare_cached(sql)?.query_row(params.as_slice(), |r| {
            sql_value(r.get_ref(0)?).map_err(|_| rusqlite::Error::InvalidQuery)
        })
    };
    let value = match ask(&hinted) {
        Err(e) if sqlite_class(&e) == "OperationalError" => {
            ask(&hinted.replace(" INDEXED BY log_by_ts", ""))?
        }
        other => other?,
    };
    Ok(match value {
        SqlValue::Integer(i) => Some(i),
        _ => None,
    })
}

/// A window read: each fetched row through `_event_from_raw`.
fn from_floor(conn: &Connection, sql: &str, params: &[&dyn ToSql]) -> Read<PyValue> {
    walk(conn, sql, params, raw_event)
}

/// `events_since`: the telemetry rows stamped at or after `since`, in log
/// order, read from the window's floor and cut on the stamp's 19-character
/// prefix.
pub fn events_since(
    conn: &Connection,
    since: &DateTime,
    local_offset: &dyn Fn(&DateTime) -> Option<i32>,
) -> Read<PyValue> {
    let cut = match window_cut(since, local_offset) {
        Ok(c) => prefix(&c),
        Err(e) => return Read::failed(e),
    };
    let floor = match window_floor(conn, &cut, None) {
        Ok(Some(f)) => f,
        Ok(None) => return Read::empty(),
        Err(e) => return Read::failed(e),
    };
    let sql = format!("{LOG_SELECT} WHERE seq >= ? AND ts >= ? ORDER BY seq");
    from_floor(conn, &sql, &[&floor, &cut])
}

/// `events_of_kinds`: the telemetry rows of `kinds` stamped at or after
/// `since`, narrowed to the payloads holding one of `naming` as the log
/// spells a string (more than [`NAMING_BOUND`] narrows nothing; an empty
/// `naming` reads nothing).
pub fn events_of_kinds(
    conn: &Connection,
    kinds: &[PyStr],
    since: &DateTime,
    naming: Option<&[PyStr]>,
    local_offset: &dyn Fn(&DateTime) -> Option<i32>,
) -> Read<PyValue> {
    let names: BTreeSet<&PyStr> = kinds.iter().collect();
    if names.is_empty() {
        return Read::empty();
    }
    let mut needles: Vec<PyStr> = Vec::new();
    if let Some(naming) = naming {
        let mut set = BTreeSet::new();
        for n in naming {
            let quoted = match dumps(&PyValue::Str(n.clone()), DumpOptions::LOG_PAYLOAD) {
                Ok(q) => q,
                Err(_) => return Read::failed(EventReadError::Raised("TypeError")),
            };
            set.insert(quoted[1..quoted.len() - 1].to_vec());
        }
        if set.is_empty() {
            return Read::empty();
        }
        if set.len() <= NAMING_BOUND {
            needles = set.into_iter().collect();
        }
    }
    let run = || -> Result<Read<PyValue>, EventReadError> {
        let cut = prefix(&window_cut(since, local_offset)?);
        let Some(floor) = window_floor(conn, &cut, None)? else {
            return Ok(Read::empty());
        };
        let names: Vec<String> = names.iter().map(|n| bound(n)).collect::<Result<_, _>>()?;
        let needles: Vec<String> = needles.iter().map(|n| bound(n)).collect::<Result<_, _>>()?;
        let mut held = String::new();
        if !needles.is_empty() {
            held = format!(
                "AND ({}) ",
                vec!["instr(payload, ?) > 0"; needles.len()].join(" OR ")
            );
        }
        let sql = format!(
            "{LOG_SELECT} WHERE kind IN ({}) AND seq >= ? AND ts >= ? {held}ORDER BY seq",
            vec!["?"; names.len()].join(",")
        );
        let mut params: Vec<&dyn ToSql> = names.iter().map(|n| n as &dyn ToSql).collect();
        params.push(&floor);
        params.push(&cut);
        params.extend(needles.iter().map(|n| n as &dyn ToSql));
        Ok(from_floor(conn, &sql, &params))
    };
    run().unwrap_or_else(Read::failed)
}

/// Every telemetry row of `kinds` in the log, in log order, narrowed to the
/// payloads holding `naming` as the log spells a string.
///
/// [`events_of_kinds`] from the start of time reads the same rows, but looks
/// through the whole log for where that window starts, which an exchange
/// would do for each memory it carries.
pub(super) fn all_of_kinds(
    conn: &Connection,
    kinds: &[PyStr],
    naming: Option<&[u32]>,
) -> Read<PyValue> {
    let run = || -> Result<Read<PyValue>, EventReadError> {
        let mut asked: Vec<String> = kinds.iter().map(|k| bound(k)).collect::<Result<_, _>>()?;
        let mut held = "";
        if let Some(naming) = naming {
            let quoted = dumps(&PyValue::Str(naming.to_vec()), DumpOptions::LOG_PAYLOAD)
                .map_err(|_| EventReadError::Raised("TypeError"))?;
            asked.push(bound(&quoted[1..quoted.len() - 1])?);
            held = "AND instr(payload, ?) > 0 ";
        }
        let sql = format!(
            "{LOG_SELECT} WHERE kind IN ({}) {held}ORDER BY seq",
            vec!["?"; kinds.len()].join(",")
        );
        let params: Vec<&dyn ToSql> = asked.iter().map(|a| a as &dyn ToSql).collect();
        Ok(from_floor(conn, &sql, &params))
    };
    run().unwrap_or_else(Read::failed)
}

/// `session_events_of_kinds`: the telemetry rows of `kinds` recorded under
/// `session`, in log order, those stamped at or after `since` where one is
/// given, through `log_by_session`; when the hinted
/// `execute` raises an OperationalError (a store without the index, or an
/// interrupt or busy store before the first row) the rows are read without
/// the hint ([`walk_each_or`]).
pub fn session_events_of_kinds(
    conn: &Connection,
    session: &[u32],
    kinds: &[PyStr],
    since: Option<&DateTime>,
    local_offset: &dyn Fn(&DateTime) -> Option<i32>,
) -> Read<PyValue> {
    let names: BTreeSet<&PyStr> = kinds.iter().collect();
    if names.is_empty() {
        return Read::empty();
    }
    let run = || -> Result<Read<PyValue>, EventReadError> {
        let cut = match since {
            Some(since) => Some(prefix(&window_cut(since, local_offset)?)),
            None => None,
        };
        let session = bound(session)?;
        let names: Vec<String> = names.iter().map(|n| bound(n)).collect::<Result<_, _>>()?;
        let hinted = format!(
            "{} INDEXED BY log_by_session WHERE session = ? AND kind IN ({}) {}ORDER BY seq",
            LOG_SELECT,
            vec!["?"; names.len()].join(","),
            if cut.is_some() { "AND ts >= ? " } else { "" }
        );
        let mut params: Vec<&dyn ToSql> = vec![&session];
        params.extend(names.iter().map(|n| n as &dyn ToSql));
        params.extend(cut.iter().map(|c| c as &dyn ToSql));
        let plain = hinted.replace(" INDEXED BY log_by_session", "");
        let mut items = Vec::new();
        let error = walk_each_or(conn, &hinted, &plain, &params, raw_event, &mut |item| {
            items.push(item);
            ControlFlow::Continue(())
        });
        Ok(Read { items, error })
    };
    run().unwrap_or_else(Read::failed)
}
