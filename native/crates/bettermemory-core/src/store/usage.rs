//! `store_usage`: what an old log need not say any more, taken out of it by
//! the owner's open, a bounded piece at a time (`empty_some`).
//!
//! After [`USAGE_DAYS`] no part of the product reads a row of
//! [`USAGE_KINDS`], nor a put of a memory that says nothing the put before
//! it did not say but that it was checked or repeated. Such a row's payload
//! becomes [`ERASED_PAYLOAD`]; the row stays, with its seq, stamp, session,
//! kind and MAC, and one signed `emptied` row vouches for a whole block of
//! them ([`crate::log::erased`]).

use std::collections::HashMap;
use std::time::Duration;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension};

use super::create::Provider;
use super::open::WritableStore;
use super::tx::Transaction;
use super::versions::raise_minimums;
use super::write::WriteError;
use super::writers::CORROBORATION_MARK;
use crate::datetime::DateTime;
use crate::json;
use crate::log::erased::{block_sha256, EMPTIED, ERASED_PAYLOAD};
use crate::log::LogRow;
use crate::pyvalue::PyValue;
use crate::unicode;

/// `USAGE_DAYS`: how long a usage row keeps what it says.
pub const USAGE_DAYS: i64 = 180;

/// `USAGE_KINDS`: the kinds whose old rows are emptied.
pub const USAGE_KINDS: [&str; 13] = [
    "conflict_scan",
    "list_tombstones",
    "prompt_recall",
    "recall_held",
    "review_unanswered",
    "search",
    "search_miss",
    "segment_opened",
    "session_brief",
    "show",
    "turn_audited",
    "use",
    "use_token_expired",
];

/// `EMPTY_REVISION`: the revision that reads and writes a store holding
/// `emptied` rows.
const EMPTY_REVISION: i64 = 9;

/// `EMPTIED_TO_KEY`: the last row of the log looked at, by its seq in meta.
const EMPTIED_TO_KEY: &str = "usage_emptied";

/// `BLOCK_ROWS`: rows of usage in one block of an `emptied` row.
const BLOCK_ROWS: usize = 1000;

/// `TURN_ROWS`: rows read in one transaction.
const TURN_ROWS: i64 = 20_000;

/// `_CHECK_FIELDS`: what a check or a repetition of a memory changes in its
/// record.
const CHECK_FIELDS: [&str; 11] = [
    "corroborations",
    "last_corroborated",
    "last_verified_at",
    "verified_absent_path_targets",
    "verified_absent_paths",
    "verified_blobs",
    "verified_commits",
    "verified_head",
    "verified_path_targets",
    "verified_paths",
    "verified_versions",
];

/// `_IN_CHUNK`: ids per `IN (...)` list.
const IN_CHUNK: usize = 500;

/// `_PUT_ID`: the id of the memory a put holds, null for a payload that is
/// no JSON.
const PUT_ID: &str =
    "CASE WHEN json_valid(payload) THEN json_extract(payload, '$.memory.id') END";

/// `[seq, mac]` of a put that is emptied.
type Repeat = (i64, String);

fn marks(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// `_emptied_to`.
fn emptied_to(conn: &Connection) -> rusqlite::Result<i64> {
    let text: Option<String> = conn
        .query_row(
            "SELECT CAST(value AS TEXT) FROM meta WHERE key = ?",
            [EMPTIED_TO_KEY],
            |r| r.get(0),
        )
        .optional()?;
    let digits = |t: &String| t.len() < 19 && t.bytes().all(|b| b.is_ascii_digit());
    Ok(text
        .filter(digits)
        .and_then(|t| t.parse().ok())
        .unwrap_or(0))
}

/// `_is_due`: whether the first row not looked at yet is old enough. Asked
/// without the write lock.
fn is_due(conn: &Connection, cutoff: &str) -> rusqlite::Result<bool> {
    let ts: Option<String> = conn
        .query_row(
            "SELECT ts FROM log WHERE seq > ? ORDER BY seq LIMIT 1",
            [emptied_to(conn)?],
            |r| r.get(0),
        )
        .optional()?;
    Ok(ts.is_some_and(|ts| ts.as_str() < cutoff))
}

/// `_empty`: the rows after the last one looked at, up to the first that is
/// not old enough. That one ends it though older ones follow, where a clock
/// was wrong.
fn empty(tx: &mut Transaction<'_>, cutoff: &str) -> Result<(), WriteError> {
    let conn = tx.connection();
    let after = emptied_to(conn)?;
    let mut last = after;
    let mut usage: Vec<Vec<LogRow>> = vec![Vec::new()];
    let mut puts = false;
    {
        let mut statement = conn.prepare(
            "SELECT seq, ts, session, kind, mac, \
             kind = 'use' AND instr(payload, '\"contradicted\"') > 0 \
             FROM log WHERE seq > ? ORDER BY seq LIMIT ?",
        )?;
        let mut rows = statement.query(params![after, TURN_ROWS])?;
        while let Some(row) = rows.next()? {
            let ts: String = row.get(1)?;
            if ts.as_str() >= cutoff {
                break;
            }
            last = row.get(0)?;
            let kind: String = row.get(3)?;
            if row.get::<_, bool>(5)? {
                usage.push(Vec::new());
            } else if USAGE_KINDS.contains(&kind.as_str()) {
                if usage.last().is_some_and(|block| block.len() == BLOCK_ROWS) {
                    usage.push(Vec::new());
                }
                let said = LogRow {
                    seq: last,
                    ts,
                    session: row.get(2)?,
                    kind,
                    payload: String::new(),
                    prev_mac: String::new(),
                    mac: row.get(4)?,
                };
                usage.last_mut().expect("a block").push(said);
            } else {
                puts |= kind == "memory_put";
            }
        }
    }
    if last == after {
        return Ok(());
    }
    let mut blocks = Vec::new();
    let clear = format!(
        "UPDATE log SET payload = ?1 WHERE seq BETWEEN ?2 AND ?3 \
         AND +kind IN ('{}') AND payload != ?1",
        USAGE_KINDS.join("', '")
    );
    for block in &usage {
        let (Some(first), Some(end)) = (block.first(), block.last()) else {
            continue;
        };
        conn.execute(&clear, params![ERASED_PAYLOAD, first.seq, end.seq])?;
        blocks.push(PyValue::List(vec![
            PyValue::int(i128::from(first.seq)),
            PyValue::int(i128::from(end.seq)),
            PyValue::str(&block_sha256(block)),
        ]));
    }
    let repeats = if puts {
        repeats(conn, after, last)?
    } else {
        Vec::new()
    };
    for (seq, _) in &repeats {
        conn.execute(
            "UPDATE log SET payload = ? WHERE seq = ?",
            params![ERASED_PAYLOAD, seq],
        )?;
    }
    if !blocks.is_empty() || !repeats.is_empty() {
        let repeats = repeats
            .iter()
            .map(|(seq, mac)| {
                PyValue::List(vec![PyValue::int(i128::from(*seq)), PyValue::str(mac)])
            })
            .collect();
        let kinds = USAGE_KINDS.iter().map(|kind| PyValue::str(kind)).collect();
        let said = PyValue::Dict(vec![
            (PyValue::str("blocks"), PyValue::List(blocks)),
            (PyValue::str("kinds"), PyValue::List(kinds)),
            (PyValue::str("repeats"), PyValue::List(repeats)),
        ]);
        tx.append_at(&unicode::cps(EMPTIED), &said, None, None)?;
        raise_minimums(tx.connection(), EMPTY_REVISION)?;
    }
    tx.connection().execute(
        "INSERT INTO meta(key, value) VALUES (?, ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![EMPTIED_TO_KEY, last.to_string()],
    )?;
    Ok(())
}

/// `_repeats`: each put up to `last` that says what the put of its memory
/// before it said, and that no record stands on, for the memories put after
/// the row `after`.
fn repeats(conn: &Connection, after: i64, last: i64) -> rusqlite::Result<Vec<Repeat>> {
    let ids: Vec<Option<String>> = conn
        .prepare(&format!(
            "SELECT DISTINCT CAST({PUT_ID} AS TEXT) FROM log \
             WHERE kind = 'memory_put' AND seq > ? AND seq <= ?"
        ))?
        .query_map([after, last], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let ids: Vec<String> = ids.into_iter().flatten().collect();
    let mut out = Vec::new();
    for some in ids.chunks(IN_CHUNK) {
        repeats_of(conn, some, last, &mut out)?;
    }
    out.sort_unstable();
    Ok(out)
}

/// `_repeats_of`.
fn repeats_of(
    conn: &Connection,
    ids: &[String],
    last: i64,
    out: &mut Vec<Repeat>,
) -> rusqlite::Result<()> {
    let mut stands = conn.prepare("SELECT 1 FROM memories WHERE id = ? AND log_mac = ?")?;
    let mut statement = conn.prepare(&format!(
        "SELECT seq, payload, mac, {PUT_ID} FROM log WHERE kind = 'memory_put' \
         AND seq <= {last} AND {PUT_ID} IN ({}) ORDER BY seq",
        marks(ids.len())
    ))?;
    let mut rows = statement.query(params_from_iter(ids))?;
    let mut said: HashMap<String, String> = HashMap::new();
    while let Some(row) = rows.next()? {
        let (seq, mac, id): (i64, String, String) = (row.get(0)?, row.get(2)?, row.get(3)?);
        // A text this build cannot read is no repeat, and neither is what
        // follows it.
        let Some(says) = without_checks(&row.get::<_, String>(1)?) else {
            said.remove(&id);
            continue;
        };
        if said.get(&id) == Some(&says) && !stands.exists([&id, &mac])? {
            out.push((seq, mac));
        }
        said.insert(id, says);
    }
    Ok(())
}

/// A put's payload as `canonical_payload` spells it, less what a check or a
/// repetition changes.
fn without_checks(payload: &str) -> Option<String> {
    let mut put = json::loads(&unicode::cps(payload)).ok()?;
    let PyValue::Dict(whole) = &mut put else {
        return None;
    };
    let named = |key: &PyValue, names: &[&str]| names.iter().any(|n| *key == PyValue::str(n));
    whole.retain(|(key, _)| !named(key, &[CORROBORATION_MARK]));
    for (key, value) in whole {
        if let (true, PyValue::Dict(memory)) = (named(key, &["memory"]), value) {
            memory.retain(|(field, _)| !named(field, &CHECK_FIELDS));
        }
    }
    json::canonical_payload(&put).ok()
}

impl WritableStore {
    /// `empty_some`: a bounded piece of the emptying, for the owner's open.
    /// It waits for no other connection and says nothing, since the next one
    /// goes on.
    pub(super) fn empty_some(&mut self, provider: &mut dyn Provider) {
        let Ok(now) = provider.wall_now() else {
            return;
        };
        if self.connection().busy_timeout(Duration::ZERO).is_ok() {
            let _ = self.try_empty(provider, now);
        }
        let wait = Duration::from_secs_f64(self.busy_timeout_seconds);
        let _ = self.connection().busy_timeout(wait);
    }

    fn try_empty(&mut self, provider: &mut dyn Provider, now: DateTime) -> Result<(), WriteError> {
        let Ok(cutoff) = now.minus_micros(i128::from(USAGE_DAYS) * 86_400_000_000) else {
            return Ok(());
        };
        let cutoff = cutoff.isoformat_utc();
        if is_due(self.connection(), &cutoff)? {
            let mut tx = self.begin(provider)?;
            empty(&mut tx, &cutoff)?;
            tx.commit()?;
        }
        Ok(())
    }
}
