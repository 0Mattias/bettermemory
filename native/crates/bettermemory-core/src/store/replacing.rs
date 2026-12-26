//! Which memories another one replaces, as the marks of what is out of force
//! read it (`store_returned.py`, whose names these have).
//!
//! A memory that waits for the owner, as a session that had read outside
//! content wrote it, replaces nothing until it is confirmed. One that a memory
//! which waits for nobody replaced in turn is a step on the way to that one,
//! and counts.
//!
//! Where a memory is shown can change, and with it what it replaces: [`moved`]
//! says which ones a row is about.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension};

use super::out_of_force::{self, Kept};
use super::tx::canonical_sql;
use super::write::{is_active, WriteError, SUPERSEDES};
use crate::json;
use crate::pyvalue::PyValue;
use crate::unicode::{self, cps};

/// The state rows of the label (`outside_input.KINDS`).
pub(super) const LABEL: &str = "outside_input";
pub(super) const CONFIRMED: &str = "outside_confirmed";

/// `store_slots.OVERTAKEN`: is the link `l` from the earlier of two memories
/// that each say they replaced the other?
const OVERTAKEN: &str = "EXISTS (SELECT 1 FROM memory_links back \
                         JOIN memories one ON one.id = back.target_id \
                         JOIN memories other ON other.id = back.source_id \
                         WHERE back.source_id = l.target_id AND back.type = 'supersedes' \
                         AND back.target_id = l.source_id \
                         AND (one.updated, one.id) < (other.updated, other.id))";

/// Is the record `newer`, whose home is the row `s`, shown wherever the one of
/// the home `t` is? With no home nothing is known, and it counts as shown.
pub(super) fn everywhere_sql(newer: &str) -> String {
    let (its, older) = (canonical_sql("s"), canonical_sql("t"));
    format!(
        "(s.project IS NULL OR t.project IS NULL OR CASE s.project WHEN 'global' \
         THEN {newer}.scopes_json NOT LIKE '%\"projects:%' ELSE {its} = {older} END)"
    )
}

fn ids(conn: &Connection, sql: &str, of: &[&str]) -> rusqlite::Result<Vec<String>> {
    let mut statement = conn.prepare_cached(sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(of), |row| row.get(0))?;
    rows.collect()
}

/// `_targets`: what `source` links as replaced.
fn targets(conn: &Connection, source: &str) -> rusqlite::Result<Vec<String>> {
    let sql = "SELECT DISTINCT target_id FROM memory_links WHERE source_id = ? AND type = ? \
               ORDER BY target_id";
    ids(conn, sql, &[source, SUPERSEDES])
}

/// `record_id in _targets(conn, via)`.
pub(super) fn replaces(conn: &Connection, via: &str, id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT 1 FROM memory_links WHERE source_id = ? AND type = ? AND target_id = ?",
    )?
    .exists([via, SUPERSEDES, id])
}

/// `_over`: the active records that link `step`, the record `id` or one that
/// replaces it, as replaced, and that every session is shown which is shown
/// `id`. Of two that replaced each other not the earlier one.
fn over(conn: &Connection, step: &str, id: &str) -> rusqlite::Result<Vec<String>> {
    let sql = format!(
        "SELECT DISTINCT l.source_id FROM memory_links l JOIN memories m ON m.id = l.source_id \
         LEFT JOIN homes s ON s.record_id = l.source_id LEFT JOIN homes t ON t.record_id = ? \
         WHERE l.type = ? AND l.target_id = ? AND l.source_id != l.target_id \
         AND {} AND NOT {OVERTAKEN} ORDER BY l.source_id",
        everywhere_sql("m")
    );
    ids(conn, &sql, &[id, SUPERSEDES, step])
}

/// `_counts`: whether `by`, which links the record `id`, replaces it: it waits
/// for nobody, or is a step on the way to one that does not.
fn counts(conn: &Connection, by: &str, id: &str) -> rusqlite::Result<bool> {
    let (mut asked, mut at) = (vec![by.to_owned()], 0);
    while at < asked.len() {
        if !waits(conn, &asked[at])? {
            return Ok(true);
        }
        for above in over(conn, &asked[at], id)? {
            if above != id && !asked.contains(&above) {
                asked.push(above);
            }
        }
        at += 1;
    }
    Ok(false)
}

/// `_is_over`: whether `by` links the record `id`, itself or through others
/// that wait.
fn is_over(conn: &Connection, by: &str, id: &str) -> rusqlite::Result<bool> {
    let (mut asked, mut at) = (vec![id.to_owned()], 0);
    while at < asked.len() {
        for above in over(conn, &asked[at], id)? {
            if above == by {
                return Ok(true);
            }
            if !asked.contains(&above) && waits(conn, &above)? {
                asked.push(above);
            }
        }
        at += 1;
    }
    Ok(false)
}

/// `_replaced_for_all`: whether another active record replaces the record `id`
/// for every session that is shown it.
pub(super) fn replaced_for_all(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    for by in over(conn, id, id)? {
        if counts(conn, &by, id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `_replaced`: what `source` links and replaces wherever it is shown. Nothing
/// while it waits.
pub(super) fn replaced(conn: &Connection, source: &str) -> rusqlite::Result<Vec<String>> {
    let mut out = Vec::new();
    for id in targets(conn, source)? {
        if over(conn, &id, &id)?.iter().any(|by| by == source) && counts(conn, source, &id)? {
            out.push(id);
        }
    }
    Ok(out)
}

/// `_stepped_over`: what `source` replaces through those that it links and that
/// wait.
pub(super) fn stepped_over(conn: &Connection, source: &str) -> rusqlite::Result<Vec<String>> {
    let linked = targets(conn, source)?;
    let mut out = Vec::new();
    for id in linked_by(conn, source)? {
        if !linked.contains(&id) && is_over(conn, source, &id)? && counts(conn, source, &id)? {
            out.push(id);
        }
    }
    Ok(out)
}

/// `linked_by`: what `source` links as replaced, and what those of them that
/// wait link, by themselves or through others.
fn linked_by(conn: &Connection, source: &str) -> rusqlite::Result<Vec<String>> {
    let mut out = through(conn, targets(conn, source)?)?;
    out.retain(|id| id != source);
    Ok(out)
}

fn through(conn: &Connection, mut out: Vec<String>) -> rusqlite::Result<Vec<String>> {
    let mut at = 0;
    while at < out.len() {
        if waits(conn, &out[at])? {
            for more in targets(conn, &out[at])? {
                if !out.contains(&more) {
                    out.push(more);
                }
            }
        }
        at += 1;
    }
    Ok(out)
}

/// `_waits`: did a session that had read outside content write the memory `id`,
/// and has its owner not confirmed it (`outside_input.Label.born`)?
pub(super) fn waits(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    let mut statement = conn.prepare_cached(
        "SELECT kind, payload FROM log WHERE kind IN (?1, ?2) AND instr(payload, ?3) ORDER BY seq",
    )?;
    let mut rows = statement.query([LABEL, CONFIRMED, id])?;
    let mut stands = None;
    while let Some(row) = rows.next()? {
        let (kind, payload): (String, String) = (row.get(0)?, row.get(1)?);
        let Ok(said) = json::loads(&cps(&payload)) else {
            continue;
        };
        if said.get("id") == Some(&PyValue::str(id)) {
            stands = (kind == LABEL).then(|| is_born(&said, stands));
        }
    }
    Ok(stands == Some(true))
}

/// Does the label row `said` leave a memory as one that such a session wrote,
/// where the label that stood before it said so, or not? What a sync wrote says
/// it itself.
pub(super) fn is_born(said: &PyValue, stood: Option<bool>) -> bool {
    let door = said.get("door");
    if door == Some(&PyValue::str("sync")) {
        return said.get("born") == Some(&PyValue::Bool(true));
    }
    stood.unwrap_or(door == Some(&PyValue::str("write")))
}

fn text(value: Option<&PyValue>) -> Option<String> {
    match value {
        Some(PyValue::Str(text)) => unicode::to_string(text),
        _ => None,
    }
}

/// The records named by a row, each with what keeps it out of force.
pub(super) type Moved = Vec<(String, Kept)>;

/// `moved`: before a row is applied that changes where a memory is shown, its
/// home, its `projects:` scopes or what its project is merged into, the records
/// whose replacement may not be shown wherever they are any more, or may be now.
/// And those that one put out of force which comes back where they are not shown.
pub(super) fn moved(conn: &Connection, kind: &str, payload: &PyValue) -> Result<Moved, WriteError> {
    let found = match kind {
        "home_put" => rehomed(conn, payload)?,
        "memory_put" => return put(conn, payload),
        "project_put" => parted(conn, payload)?,
        _ => Vec::new(),
    };
    said_of(conn, found)
}

fn said_of(conn: &Connection, found: Vec<String>) -> Result<Moved, WriteError> {
    let with = |id: String| {
        let kept = Kept::of(conn, &id)?;
        Ok((id, kept))
    };
    found.into_iter().map(with).collect()
}

fn put(conn: &Connection, payload: &PyValue) -> Result<Moved, WriteError> {
    let moved = said_of(conn, rescoped(conn, payload)?)?;
    let id = text(payload.get("memory").and_then(|memory| memory.get("id")));
    match id {
        // What a restore takes back.
        Some(id) if !moved.is_empty() && !is_active(conn, &id)? => {
            let without = |(of, kept): (String, Kept)| (of, kept.without(&id));
            Ok(moved.into_iter().map(without).collect())
        }
        _ => Ok(moved),
    }
}

/// `confirming`: before the owner confirms the memory `id`, which waits, what it
/// replaces from then on.
pub(super) fn confirming(conn: &Connection, id: &str) -> Result<Moved, WriteError> {
    said_of(conn, linked_by(conn, id)?)
}

fn rehomed(conn: &Connection, payload: &PyValue) -> rusqlite::Result<Vec<String>> {
    let home = payload.get("home");
    let Some(id) = text(home.and_then(|home| home.get("record_id"))) else {
        return Ok(Vec::new());
    };
    let was: Option<Option<String>> = conn
        .prepare_cached("SELECT project FROM homes WHERE record_id = ?")?
        .query_row([&id], |row| row.get(0))
        .optional()?;
    let now = text(home.and_then(|home| home.get("project")));
    if was.is_none_or(|was| was == now) {
        return Ok(Vec::new());
    }
    if !is_active(conn, &id)? {
        let sql = "SELECT DISTINCT json_extract(l.value, '$.target_id') FROM tombstones gone, \
                   json_each(gone.links_json) l JOIN memories m \
                   ON m.id = json_extract(l.value, '$.target_id') WHERE gone.id = ? \
                   AND json_extract(l.value, '$.type') = ?";
        return ids(conn, sql, &[&id, SUPERSEDES]);
    }
    let mut out = linked_by(conn, &id)?;
    // `_superseded`, and `_removed_over(anywhere=True)`.
    let is_replaced = conn
        .prepare_cached(
            "SELECT 1 FROM memory_links l JOIN memories m ON m.id = l.source_id \
             WHERE l.target_id = ? AND l.type = ? AND l.source_id != l.target_id",
        )?
        .exists([&id, SUPERSEDES])?;
    if is_replaced || out_of_force::was_replaced(conn, &id)? {
        out.push(id);
    }
    Ok(out)
}

fn rescoped(conn: &Connection, payload: &PyValue) -> rusqlite::Result<Vec<String>> {
    let memory = payload.get("memory");
    let Some(id) = text(memory.and_then(|memory| memory.get("id"))) else {
        return Ok(Vec::new());
    };
    let linked = targets(conn, &id)?;
    let items = |name| match memory.and_then(|memory| memory.get(name)) {
        Some(PyValue::List(items)) => &items[..],
        _ => &[],
    };
    let now: BTreeSet<String> = items("links")
        .iter()
        .filter(|link| link.get("type") == Some(&PyValue::str(SUPERSEDES)))
        .filter_map(|link| text(link.get("target_id")))
        .collect();
    if linked.is_empty() && now.is_empty() {
        return Ok(Vec::new());
    }
    // What waits says nothing of what it links, and what replaces it does.
    let both: BTreeSet<String> = linked.iter().chain(&now).cloned().collect();
    let mut out = through(conn, both.iter().cloned().collect())?;
    out.retain(|id| !both.contains(id));
    if !is_active(conn, &id)? {
        for of in both {
            if out_of_force::marked(conn, &of)?.as_ref() == Some(&id) {
                out.push(of);
            }
        }
        return Ok(out);
    }
    let was_kept = conn
        .prepare_cached("SELECT 1 FROM memories WHERE id = ? AND scopes_json LIKE '%\"projects:%'")?
        .exists([&id])?;
    let is_kept = items("scopes").iter().any(|scope| {
        text(Some(scope)).is_some_and(|scope| scope.to_lowercase().starts_with("projects:"))
    });
    if was_kept != is_kept {
        out.extend(linked.into_iter().filter(|id| now.contains(id)));
    }
    Ok(out)
}

/// The records linked as replaced, or that were by one removed since, between a
/// memory of one project and one of another, of which one is moved by a change
/// of what the project of `payload` is merged into.
fn parted(conn: &Connection, payload: &PyValue) -> rusqlite::Result<Vec<String>> {
    let project = payload.get("project");
    let Some(id) = text(project.and_then(|project| project.get("id"))) else {
        return Ok(Vec::new());
    };
    let was: Option<Option<String>> = conn
        .prepare_cached("SELECT merged_into FROM projects WHERE id = ?")?
        .query_row([&id], |row| row.get(0))
        .optional()?;
    let now = text(project.and_then(|project| project.get("merged_into")));
    if was.is_none_or(|was| was == now) {
        return Ok(Vec::new());
    }
    let sql = "WITH RECURSIVE part(id) AS (SELECT ? UNION SELECT p.id FROM projects p \
               JOIN part ON p.merged_into = part.id) \
               SELECT l.target_id FROM (SELECT source_id, target_id FROM memory_links \
               WHERE type = 'supersedes' UNION SELECT gone.id, \
               json_extract(own.value, '$.target_id') FROM tombstones gone, \
               json_each(gone.links_json) own WHERE json_valid(gone.links_json) \
               AND json_extract(own.value, '$.type') = 'supersedes') l \
               JOIN memories m ON m.id = l.target_id \
               JOIN homes s ON s.record_id = l.source_id \
               JOIN homes t ON t.record_id = l.target_id WHERE s.project != 'global' \
               AND (s.project IN (SELECT id FROM part)) != (t.project IN (SELECT id FROM part)) \
               GROUP BY l.target_id";
    ids(conn, sql, &[&id])
}
