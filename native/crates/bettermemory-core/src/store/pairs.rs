//! A memory and the copies that conflicts split off it: whether they hold, and
//! whether they are listed for the owner to rule on.
//!
//! Both are settled at the end of a message, once all that is in it is taken:
//! what replaces a memory, or says that it holds, can come after the memory.

use rusqlite::Connection;

use super::beside;
use super::out_of_force::{self, Word};
use super::paired;
use super::received::{refused, Stop, METHOD};
use super::tx::Transaction;
use super::writers::RecordWriteError;
use crate::conflicts::{pair_id, ConflictCandidate};
use crate::datetime::DateTime;
use crate::erasure::with_field;
use crate::pyvalue::PyValue;
use crate::standing::is_standing;
use crate::unicode;

/// What the memories of a message leave to settle.
#[derive(Default)]
pub(super) struct Left {
    /// The memories that can be one of a pair now and could not before. A pair
    /// that was settled is not listed again for a later edit.
    pub to_list: Vec<String>,
    /// Each copy that was made, with the memory it was split off before it, and
    /// what puts it out of force.
    pub made: Vec<(String, String, Option<Word>)>,
    /// Those that were removed here, and are active now.
    pub came_back: Vec<String>,
}

impl Left {
    pub(super) fn add(&mut self, more: Left) {
        self.to_list.extend(more.to_list);
        self.made.extend(more.made);
        self.came_back.extend(more.came_back);
    }
}

/// Settle what a message `left`. `copies_of` says which copies were split off a
/// memory.
///
/// What replaced a memory names it by its id, and a copy has another. So a copy
/// that was made of one that is out of force is put out of force too: both say
/// what no longer holds.
pub(super) fn settle<'a>(
    tx: &mut Transaction<'_>,
    left: &Left,
    copies_of: impl Fn(&str) -> &'a [String],
    session: Option<&str>,
) -> Result<(), Stop> {
    for id in &left.came_back {
        if let Some((is_rule, updated)) = is_rule(tx.connection(), id)? {
            out_of_force::came_back(tx, id, is_rule, updated, session)?;
        }
    }
    out_of_force::put_lacking(tx, session)?;
    for (memory, copy, word) in &left.made {
        if let Some(word) = word {
            if out_of_force::is_out(tx, memory)? {
                out_of_force::settle(tx, copy, word, session)?;
            }
        }
    }
    let made = left.made.iter().map(|(_, copy, _)| copy);
    for id in left.to_list.iter().chain(made) {
        list_all(tx, id, copies_of(id), session)?;
    }
    Ok(())
}

/// Whether the memory `id` is a rule, and when it was changed last. None where
/// it is not active.
fn is_rule(conn: &Connection, id: &str) -> Result<Option<(bool, DateTime)>, Stop> {
    let mut statement =
        conn.prepare_cached("SELECT category, updated FROM memories WHERE id = ?")?;
    let mut rows = statement.query([id])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let (category, updated): (Option<String>, String) = (row.get(0)?, row.get(1)?);
    let category = category.map(|text| unicode::cps(&text));
    let is_rule = is_standing(category.as_deref(), beside::probability(conn, id)?);
    let updated = DateTime::from_isoformat(&unicode::cps(&updated)).ok();
    Ok(updated.map(|updated| (is_rule, updated)))
}

/// List `copy` and the memory it was split off as a conflict, once, while
/// both hold. Which of two texts was right is no question of one that was
/// replaced.
fn list_pair(
    tx: &mut Transaction<'_>,
    memory: &str,
    copy: &str,
    session: Option<&str>,
) -> Result<(), Stop> {
    let (a, b) = (unicode::cps(memory), unicode::cps(copy));
    let pair = pair_id(&a, &b).map_err(|e| refused(e.name()))?;
    let listed = tx
        .connection()
        .prepare_cached("SELECT 1 FROM conflicts WHERE id = ?")?
        .exists([&pair])?;
    let is_out = |id| out_of_force::is_out(tx, id);
    if listed || is_out(memory)? || is_out(copy)? {
        return Ok(());
    }
    let summary = |id: &str| paired::summary_of(tx.connection(), id);
    let (Some(summary_a), Some(summary_b)) = (summary(memory)?, summary(copy)?) else {
        return Ok(());
    };
    let conflict = ConflictCandidate {
        id: unicode::cps(&pair),
        summary_a,
        summary_b,
        a_id: a,
        b_id: b,
        similarity: 0.0,
        method: unicode::cps(METHOD),
        detector: unicode::cps(METHOD),
        created: unicode::cps(&tx.wall_now()?.isoformat()),
        status: unicode::cps("pending"),
        verdict_ts: None,
        note: None,
        verdict_hash_a: None,
        verdict_hash_b: None,
    };
    tx.put_conflict(&conflict.to_dict(), session)?;
    Ok(())
}

/// List the memory `id` with the one it was split off, if it was and both
/// are in force.
pub(super) fn list_with_source(
    tx: &mut Transaction<'_>,
    id: &str,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let done = home_too(tx, id, &[], session).and_then(|()| list_all(tx, id, &[], session));
    match done {
        Err(Stop::Failed(e)) => Err(e),
        // A pair that cannot be listed is no reason to stop.
        _ => Ok(()),
    }
}

/// `copy` is in the project its memory is in.
pub(super) fn home_with(
    tx: &mut Transaction<'_>,
    copy: &str,
    memory: &str,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let home = |tx: &Transaction<'_>, id: &str| {
        let of = [(unicode::cps("record_id"), PyValue::str(id))];
        super::membership::membership_rows(tx.connection(), "homes", Some(&of), None, &[])
    };
    if !home(tx, copy)?.is_empty() {
        return Ok(());
    }
    for row in home(tx, memory)? {
        let row = with_field(&row, "record_id", PyValue::str(copy));
        paired::put(tx, "home", &row, session)?;
    }
    Ok(())
}

/// The memory that `id` was split off, and those of `copies` that were split
/// off it, each as (memory, copy). Either may have come first.
fn pairs_of(conn: &Connection, id: &str, copies: &[String]) -> Result<Vec<[String; 2]>, Stop> {
    let mut out = Vec::new();
    if let Some(memory) = paired::split_from(conn, id)?.last() {
        out.push([memory.clone(), id.to_owned()]);
    }
    for copy in copies.iter().filter(|copy| *copy != id) {
        if paired::split_from(conn, copy)?
            .last()
            .is_some_and(|of| of == id)
        {
            out.push([id.to_owned(), copy.clone()]);
        }
    }
    Ok(out)
}

/// Every copy of the memory `id`, and `id` where it is one, is in the project
/// of its memory.
pub(super) fn home_too(
    tx: &mut Transaction<'_>,
    id: &str,
    copies: &[String],
    session: Option<&str>,
) -> Result<(), Stop> {
    for [memory, copy] in pairs_of(tx.connection(), id, copies)? {
        home_with(tx, &copy, &memory, session)?;
    }
    Ok(())
}

/// List `id` with the memory it was split off and with the `copies` split off
/// it.
fn list_all(
    tx: &mut Transaction<'_>,
    id: &str,
    copies: &[String],
    session: Option<&str>,
) -> Result<(), Stop> {
    for [memory, copy] in pairs_of(tx.connection(), id, copies)? {
        list_pair(tx, &memory, &copy, session)?;
    }
    Ok(())
}
