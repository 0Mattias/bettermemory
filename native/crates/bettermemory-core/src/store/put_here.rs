//! A memory that another device sent, written here in place of the one the
//! store has.

use rusqlite::Connection;

use super::paired::{self, forgotten_of};
use super::received::Stop;
use super::replacing::{confirming, CONFIRMED, LABEL};
use super::tracked::outside_labels;
use super::tx::Transaction;
use super::writers::{relink, Put, PutTombstone, Relink};
use crate::datetime::DateTime;
use crate::pyvalue::{PyStr, PyValue};
use crate::sync::content::{Outside, Record};
use crate::unicode;

/// Write `record` under its id in place of `old`, and its outside-input
/// label with it. A link to a forgotten memory is left out: its note could
/// quote it. So is one to itself, which no record may have. Whether the text
/// is written as it was signed: when it is not, the memory gets a version
/// that says so ([`super::tracked::unlinked_version`]).
///
/// What this puts out of force, or in force again, it does as of the owner's
/// change ([`Transaction::arriving`]).
pub(super) fn write(
    tx: &mut Transaction<'_>,
    id: &str,
    record: Record,
    outside: Option<&Outside>,
    old: Option<&Record>,
    label: &str,
    session: Option<&str>,
) -> Result<bool, Stop> {
    tx.arriving(Some(changed_at(&record)));
    let written = write_now(tx, id, record, outside, old, label, session);
    tx.arriving(None);
    written
}

/// When the owner changed the record last.
fn changed_at(record: &Record) -> DateTime {
    match record {
        Record::Active(memory) => memory.fields.updated,
        Record::Removed(dead, _) => dead.removed,
    }
}

fn write_now(
    tx: &mut Transaction<'_>,
    id: &str,
    mut record: Record,
    outside: Option<&Outside>,
    old: Option<&Record>,
    label: &str,
    session: Option<&str>,
) -> Result<bool, Stop> {
    let links = match &mut record {
        Record::Active(memory) => &mut memory.links,
        Record::Removed(_, links) => links,
    };
    let targets: Vec<String> = links
        .iter()
        .filter_map(|l| unicode::to_string(&l.target_id))
        .collect();
    let gone = forgotten_of(tx.connection(), targets.iter().map(String::as_str))?;
    let sent = links.len();
    // A copy has the id of an edit, which the text could name.
    links.retain(|l| {
        unicode::to_string(&l.target_id).is_some_and(|t| t != id && !gone.contains(&t))
    });
    let as_signed = links.len() == sent;

    let label = PyValue::str(label);
    let (corroborations, last_corroborated) = match old {
        Some(old) => corroborated(tx.connection(), id, old.is_removed())?,
        None => ("0".to_owned(), None),
    };
    if let (Record::Active(memory), Some(_)) = (&mut record, old) {
        memory.corroborations.clone_from(&corroborations);
        memory.last_corroborated = last_corroborated;
    }
    match (&record, old.map(Record::is_removed)) {
        (Record::Active(_), Some(true)) => tx.delete_tombstone(id, session)?,
        (Record::Removed(..), Some(false)) => {
            let gone = paired::dict(vec![("id", PyValue::str(id))]);
            tx.mutate("memory_delete", &gone, session)?;
        }
        _ => {}
    }
    match &record {
        Record::Active(memory) => {
            let put = Put {
                provenance: Some(&label),
                session,
                ..Put::default()
            };
            tx.put_memory(memory, put)?;
            // As a restore here does. The mark that one makes comes beside the
            // memory, with the time of the restore.
            if old.is_some_and(Record::is_removed) {
                let ring = tx.store_mut().ring();
                relink(tx, &ring, Relink::default(), id, session)?;
            }
        }
        Record::Removed(dead, links) => {
            let links = PyValue::List(links.iter().map(|l| l.dump(false)).collect());
            let args = PutTombstone {
                provenance: Some(&label),
                links: Some(&links),
                corroborations: Some(&PyValue::Int(corroborations)),
                last_corroborated,
                session,
                ..PutTombstone::default()
            };
            tx.put_tombstone(dead, args)?;
        }
    }

    let stands = outside_labels(tx.connection(), Some(id))?.remove(id);
    if stands.as_ref() == outside {
        return Ok(as_signed);
    }
    if outside.is_none() {
        // What it links is replaced from now on.
        let moved = confirming(tx.connection(), id)?;
        tx.name_moved(moved, session)?;
    }
    let strings = |of: Vec<PyStr>| PyValue::List(of.into_iter().map(PyValue::Str).collect());
    let (kind, event) = match outside {
        Some(outside) => (
            LABEL,
            vec![
                ("born", PyValue::Bool(outside.born)),
                ("door", PyValue::str("sync")),
                ("id", PyValue::str(id)),
                (
                    "owner_lines",
                    strings(outside.owner_lines.iter().cloned().collect()),
                ),
                ("tools", strings(outside.tools.clone())),
            ],
        ),
        None => (CONFIRMED, vec![("id", PyValue::str(id))]),
    };
    let logged = session.map(unicode::cps);
    tx.append_at(
        &unicode::cps(kind),
        &paired::dict(event),
        logged.as_deref(),
        None,
    )?;
    Ok(as_signed)
}

/// How often `id` was corroborated on this device, and when last.
fn corroborated(
    conn: &Connection,
    id: &str,
    removed: bool,
) -> Result<(String, Option<DateTime>), Stop> {
    let table = if removed { "tombstones" } else { "memories" };
    let sql =
        format!("SELECT CAST(corroborations AS TEXT), last_corroborated FROM {table} WHERE id = ?");
    let (count, last): (String, Option<String>) =
        conn.query_row(&sql, [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let last = last.and_then(|at| DateTime::from_isoformat(&unicode::cps(&at)).ok());
    Ok((count, last))
}
