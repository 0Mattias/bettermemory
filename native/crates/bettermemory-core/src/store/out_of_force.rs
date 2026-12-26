//! What is said last of whether a memory holds, as it travels beside it
//! ([`super::beside`]): out of force because what replaced it is gone, or in
//! force again because its owner said so (`store_returned.py`).
//!
//! A mark (the table `returned`) says only the first, and one that was taken
//! off leaves nothing in the table. The log has both, so it is read there: the
//! last `returned_put` or `returned_delete` about a memory is what is said of
//! it. A `returned_delete` that says why the mark was `dropped` is about a
//! memory that is replaced again, whose links say the rest, or removed.
//!
//! Of two words the later one stands, of two said at one time the one that
//! keeps the memory out of force. A device that learns only now that a memory
//! was removed says what that leaves out of force at the time of the removal,
//! not at its own ([`Transaction::arriving`]): so whatever the owner said
//! after it, anywhere, comes later. Whoever says a word knowing an earlier one
//! says it later than that one ([`after`]).
//!
//! It is sent for every memory, also for one that is removed or replaced, for
//! which nothing asks it: whoever puts that one back, or removes what replaced
//! it, has to know what was said before. A word that comes for such a one is
//! written, and its mark dropped at once.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension};

use super::forget::is_held;
use super::paired::{dict, is_active, told};
use super::replacing::{everywhere_sql, replaced_for_all, replaces, waits};
use super::tx::{was_elsewhere, Transaction};
use super::write::WriteError;
use super::writers::RecordWriteError;
use crate::datetime::DateTime;
use crate::json;
use crate::pyvalue::PyValue;
use crate::records::is_valid_ulid;
use crate::unicode::{self, cps};

const PUT: &str = "returned_put";
const DELETE: &str = "returned_delete";

/// The last year there is. A word from it could be followed by none.
const END: &str = "9999";

/// Why a mark is taken off: another memory replaces the one it is on, that one
/// was removed, or this store said nothing of it, ever.
const REPLACED_AGAIN: &str = "superseded";
const REMOVED: &str = "removed";
const UNWRITTEN: &str = "unwritten";

/// Whether a memory holds, and since when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Word {
    said: String,
    /// `said`, in microseconds.
    at: i128,
    /// The memory whose change put it out of force. None where it holds.
    via: Option<String>,
}

impl Word {
    fn of(said: &str, via: Option<String>) -> Option<Word> {
        let time = DateTime::from_isoformat(&cps(said)).ok()?;
        let is_ours = time.offset_us == Some(0)
            && time.isoformat_utc() == said
            && !said.starts_with(END)
            && via.as_deref().is_none_or(|via| is_valid_ulid(&cps(via)));
        is_ours.then_some(Word {
            said: said.to_owned(),
            at: time.instant_us()?,
            via,
        })
    }

    /// The word that `via` put a memory out of force at `time`.
    pub(super) fn out(time: &DateTime, via: &str) -> Option<Word> {
        Word::of(&time.isoformat_utc(), Some(via.to_owned()))
    }

    pub(super) fn sent(&self) -> PyValue {
        let via = self.via.as_deref().map_or(PyValue::None, PyValue::str);
        dict(vec![("said", PyValue::str(&self.said)), ("via", via)])
    }

    /// None for what [`Word::sent`] does not spell so.
    pub(super) fn read(sent: &PyValue) -> Option<Word> {
        let via = match sent.get("via")? {
            PyValue::None => None,
            via => Some(string(Some(via))?),
        };
        Word::of(&string(sent.get("said"))?, via)
    }

    /// The order all devices have them in: the last one stands.
    fn order(&self, other: &Word) -> Ordering {
        self.at
            .cmp(&other.at)
            .then_with(|| self.via.cmp(&other.via))
    }

    /// The row of the log that says it of the memory `id`.
    fn row(&self, id: &str) -> (&'static str, PyValue) {
        let id = ("record_id", PyValue::str(id));
        let said = PyValue::str(&self.said);
        match &self.via {
            Some(via) => {
                let mark = dict(vec![id, ("via", PyValue::str(via)), ("returned", said)]);
                (PUT, dict(vec![("returned", mark)]))
            }
            None => (DELETE, dict(vec![id, ("released", said)])),
        }
    }

    fn write(
        &self,
        tx: &mut Transaction<'_>,
        id: &str,
        session: Option<&str>,
    ) -> Result<(), WriteError> {
        let (kind, payload) = self.row(id);
        tx.mutate_returned(kind, &payload, session).map(|_| ())
    }
}

/// What the log says last of a memory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Last {
    /// The last word on it, if it was not removed since.
    word: Option<Word>,
    /// The last one of all. What is said after it here is later.
    ever: Option<Word>,
    /// The mark was dropped, because it was replaced again.
    is_replaced: bool,
}

/// What a row of the log says of a memory.
enum Said {
    /// None where the row says nothing that this build would.
    Word(Option<Word>),
    Dropped,
    Removed,
    Unwritten,
}

impl Last {
    fn then(&mut self, said: Said) {
        match said {
            Said::Word(word) => {
                *self = Last {
                    ever: word.clone(),
                    word,
                    is_replaced: false,
                }
            }
            Said::Dropped => self.is_replaced = true,
            Said::Removed => {
                self.word = None;
                self.is_replaced = false;
            }
            Said::Unwritten => *self = Last::default(),
        }
    }
}

/// The memory that a row is about, and what it says of it.
fn said(kind: &str, ts: &str, payload: &str) -> Option<(String, Said)> {
    let payload = json::loads(&cps(payload)).ok()?;
    if kind == PUT {
        let mark = payload.get("returned")?;
        let via = string(mark.get("via"));
        let is_named = via.is_some();
        let word = string(mark.get("returned")).and_then(|said| Word::of(&said, via));
        let word = word.filter(|_| is_named);
        return Some((string(mark.get("record_id"))?, Said::Word(word)));
    }
    let id = string(payload.get("record_id"))?;
    if let Some(why) = payload.get("dropped") {
        return Some(match string(Some(why)).as_deref() {
            Some(REPLACED_AGAIN) => (id, Said::Dropped),
            Some(UNWRITTEN) => (id, Said::Unwritten),
            _ => (id, Said::Removed),
        });
    }
    let released = match payload.get("released") {
        Some(said) => string(Some(said)),
        // The reference says when only where it is not the time of the row.
        None => {
            let ts = DateTime::from_isoformat(&cps(ts)).ok();
            ts.map(|ts| ts.isoformat_utc())
        }
    };
    let word = released.and_then(|said| Word::of(&said, None));
    Some((id, Said::Word(word)))
}

fn string(value: Option<&PyValue>) -> Option<String> {
    match value {
        Some(PyValue::Str(text)) => unicode::to_string(text),
        _ => None,
    }
}

/// What the log says last of each memory, of `one` alone where it is given.
fn last(conn: &Connection, one: Option<&str>) -> rusqlite::Result<BTreeMap<String, Last>> {
    let mut out: BTreeMap<String, Last> = BTreeMap::new();
    let sql = "SELECT kind, ts, payload FROM log WHERE kind IN (?1, ?2) AND seq > 0 \
               AND (?3 IS NULL OR instr(payload, ?3)) ORDER BY seq";
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query((PUT, DELETE, one))?;
    while let Some(row) = rows.next()? {
        let (kind, ts, payload): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        // Another memory could be put out of force through this one.
        let row = said(&kind, &ts, &payload).filter(|(id, _)| one.is_none_or(|one| one == id));
        if let Some((id, said)) = row {
            out.entry(id).or_default().then(said);
        }
    }
    Ok(out)
}

fn known(conn: &Connection, id: &str) -> rusqlite::Result<Last> {
    Ok(last(conn, Some(id))?.remove(id).unwrap_or_default())
}

/// The word that is sent beside the memory `id`.
pub(super) fn word(conn: &Connection, id: &str) -> rusqlite::Result<Option<Word>> {
    Ok(known(conn, id)?.ever)
}

/// The word that is sent beside each memory that has one.
pub(super) fn words(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Word>> {
    let all = last(conn, None)?.into_iter();
    Ok(all
        .filter_map(|(id, last)| Some((id, last.ever?)))
        .collect())
}

/// Take `theirs` as a word on the memory `id`: the last one of all stands.
pub(super) fn settle(
    tx: &mut Transaction<'_>,
    id: &str,
    theirs: &Word,
    session: Option<&str>,
) -> Result<(), WriteError> {
    let is_active = is_active(tx.connection(), id)?;
    if !is_active && !is_held(tx.connection(), id)? {
        return Ok(());
    }
    let own = known(tx.connection(), id)?;
    let stands = match &own.ever {
        Some(ever) if ever.order(theirs) != Ordering::Less => ever,
        _ => theirs,
    };
    // One that came back from a removal has no mark, whatever was said before.
    if own.ever.as_ref() == Some(stands) && !(is_active && lacks_mark(tx.connection(), id, stands)?)
    {
        return Ok(());
    }
    say(tx, id, stands, session)
}

/// Is the active memory `id` without the mark that `word` says it has? One that
/// was put out by a memory that is active and replaces it has none: the removal
/// of that one was taken back.
fn lacks_mark(conn: &Connection, id: &str, word: &Word) -> rusqlite::Result<bool> {
    let Some(via) = &word.via else {
        return Ok(false);
    };
    Ok(marked(conn, id)?.is_none()
        && !(via != id && replaces(conn, via, id)?)
        && !replaced_for_all(conn, id)?)
}

/// `store_returned._logged`: what the log says of whether the memory `id`
/// holds, the last first. Nothing from before it was removed itself, if it is
/// active, nor what the restore of the one that a word is about took back.
fn logged(conn: &Connection, id: &str) -> rusqlite::Result<Vec<Word>> {
    let is_active = is_active(conn, id)?;
    let sql = "SELECT kind, ts, payload, seq FROM log WHERE kind IN (?1, ?2) AND seq > 0 \
               AND instr(payload, ?3) ORDER BY seq";
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query((PUT, DELETE, id))?;
    let mut found: Vec<(Word, i64)> = Vec::new();
    while let Some(row) = rows.next()? {
        let (kind, ts, payload): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        match said(&kind, &ts, &payload).filter(|(of, _)| of == id) {
            Some((_, Said::Word(Some(word)))) => found.push((word, row.get(3)?)),
            Some((_, Said::Removed | Said::Unwritten)) if is_active => found.clear(),
            _ => {}
        }
    }
    let mut restored: BTreeMap<String, i64> = BTreeMap::new();
    let mut out = Vec::new();
    for (word, seq) in found.into_iter().rev() {
        if let Some(via) = word.via.as_deref().filter(|via| *via != id) {
            if !restored.contains_key(via) {
                restored.insert(via.to_owned(), restored_at(conn, via)?);
            }
            if seq <= restored[via] {
                continue;
            }
        }
        out.push(word);
    }
    Ok(out)
}

/// `store_returned._restored_at`: the row of the log that last took the
/// tombstone of the memory `id` away to put it back, and 0 for one that was
/// never restored.
fn restored_at(conn: &Connection, id: &str) -> rusqlite::Result<i64> {
    let sql = "SELECT coalesce(max(gone.seq), 0) FROM log gone \
               WHERE gone.kind = 'tombstone_delete' AND instr(gone.payload, ?1) \
               AND json_valid(gone.payload) AND json_extract(gone.payload, '$.id') = ?1 \
               AND EXISTS (SELECT 1 FROM log put WHERE put.kind = 'memory_put' \
               AND put.seq > gone.seq AND instr(put.payload, ?1) AND json_valid(put.payload) \
               AND json_extract(put.payload, '$.memory.id') = ?1)";
    conn.prepare_cached(sql)?.query_row([id], |row| row.get(0))
}

/// `store_returned._standing_words`: the words that put the memory `id` out of
/// force where nothing replaces it, of the log and the removed memories, the
/// last one of each memory last. None where it holds. Nothing from before it was
/// restored itself, nor one about a memory that is active and replaces it: its
/// removal was taken back.
fn standing_words(conn: &Connection, id: &str) -> rusqlite::Result<Vec<Word>> {
    let mut words = logged(conn, id)?;
    words.extend(left_by_removed(conn, id)?);
    words.sort_by(|a, b| b.order(a));
    let mut out: Vec<Word> = Vec::new();
    for word in words {
        let Some(via) = &word.via else {
            break;
        };
        if out.iter().any(|later| later.via == word.via) {
            continue;
        }
        let is_itself = via == id;
        if is_itself || !replaces(conn, via, id)? {
            out.push(word);
        }
        if is_itself {
            break;
        }
    }
    out.reverse();
    Ok(out)
}

/// What kept a memory out of force before it, or what replaces it, moved, and
/// the removed ones that had replaced it wherever it was shown.
#[derive(Clone, Debug, Default)]
pub(super) struct Kept {
    words: Vec<Word>,
    over: BTreeSet<String>,
}

impl Kept {
    /// `_kept`: nothing keeps one out that nothing replaces, and that has no
    /// mark. It holds.
    pub(super) fn of(conn: &Connection, id: &str) -> rusqlite::Result<Kept> {
        let is_out = marked(conn, id)?.is_some() || replaced_for_all(conn, id)?;
        Ok(Kept {
            words: if is_out {
                standing_words(conn, id)?
            } else {
                Vec::new()
            },
            over: removed_over(conn, id)?,
        })
    }

    /// Without what the memory `gone` says, which is restored.
    pub(super) fn without(mut self, gone: &str) -> Kept {
        self.words.retain(|word| word.via.as_deref() != Some(gone));
        self
    }
}

/// `_removed_over`, the ids alone.
fn removed_over(conn: &Connection, id: &str) -> rusqlite::Result<BTreeSet<String>> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT gone.id {REMOVED_SQL} AND {}",
        everywhere_sql("gone")
    ))?;
    let rows = statement.query_map([id], |row| row.get(0))?;
    rows.collect()
}

/// `store_returned._last`: the last word of all on the memory `id`.
fn last_of_all(conn: &Connection, id: &str) -> rusqlite::Result<Option<Word>> {
    let logged = known(conn, id)?.ever;
    let left = left_by_removed(conn, id)?.into_iter();
    Ok(left.chain(logged).max_by(Word::order))
}

/// What is to be said of a memory that was moved, or what replaces it was: that
/// it holds, and then each mark (`store_returned._after_move`). What removed
/// memories say goes by where the two are shown now, so what they said before is
/// written down, and what they did not say is taken back. It was `moved` then,
/// where another device moved it.
pub(super) fn after_move(
    conn: &Connection,
    id: &str,
    kept: &Kept,
    is_replaced: bool,
    at: (DateTime, Option<DateTime>),
) -> rusqlite::Result<(Option<PyValue>, Vec<PyValue>)> {
    if !removed_over(conn, id)?.is_subset(&kept.over) {
        return said_anew(conn, id, &kept.words, at);
    }
    let after = standing_words(conn, id)?;
    let is_said = |via: &str| after.iter().any(|word| word.via.as_deref() == Some(via));
    let mark = marked(conn, id)?;
    let is_lacking = !is_replaced && !mark.as_deref().is_some_and(is_said);
    let lost = |word: &&Word| !word.via.as_deref().is_some_and(is_said);
    let mut again: Vec<&Word> = kept.words.iter().filter(lost).collect();
    if let Some(last) = kept.words.last() {
        if !again.contains(&last) && (!again.is_empty() || is_lacking) {
            again.push(last);
        }
    }
    let last = last_of_all(conn, id)?;
    Ok((None, marks_of(id, again, last)))
}

/// `_said_anew`: the rows that leave of all that was said of the memory `id` the
/// words `words` alone: that it holds, and then a mark for each.
fn said_anew(
    conn: &Connection,
    id: &str,
    words: &[Word],
    (now, moved): (DateTime, Option<DateTime>),
) -> rusqlite::Result<(Option<PyValue>, Vec<PyValue>)> {
    let released = match moved {
        Some(then) => Some(after(conn, id, then)?.isoformat_utc()),
        None => released(conn, id, &now)?,
    };
    let holds = |at: Option<&str>| {
        let mut row = vec![("record_id", PyValue::str(id))];
        row.extend(at.map(|at| ("released", PyValue::str(at))));
        dict(row)
    };
    if words.is_empty() {
        return Ok((Some(holds(released.as_deref())), Vec::new()));
    }
    // The marks come after it.
    let at = released.unwrap_or_else(|| now.isoformat_utc());
    let last = Word::of(&at, None);
    Ok((Some(holds(Some(&at))), marks_of(id, words, last)))
}

/// `_marks_of`: the marks that `words` speak of, each later than the one before,
/// and than the word `last`.
fn marks_of<'a>(
    id: &str,
    words: impl IntoIterator<Item = &'a Word>,
    mut last: Option<Word>,
) -> Vec<PyValue> {
    let mut out = Vec::new();
    for word in words {
        let mut word = word.clone();
        if let Some(last) = last.filter(|last| last.order(&word) == Ordering::Greater) {
            let after = just_after(&last).and_then(|said| Word::of(&said, word.via.clone()));
            word = after.unwrap_or(word);
        }
        out.push(word.row(id).1);
        last = Some(word);
    }
    out
}

/// `_went_past`: was the memory `via` removed, and had it replaced the memory
/// `id` by a step that waits? Its tombstone does not name that one, so it has to
/// be said.
pub(super) fn went_past(conn: &Connection, via: &str, id: &str) -> rusqlite::Result<bool> {
    let sql = "SELECT removed_reason, EXISTS (SELECT 1 FROM json_each(\
               CASE WHEN json_valid(links_json) THEN links_json ELSE '[]' END) l \
               WHERE json_extract(l.value, '$.type') = 'supersedes' \
               AND json_extract(l.value, '$.target_id') = ?2) FROM tombstones WHERE id = ?1";
    let gone: Option<(String, bool)> = conn
        .prepare_cached(sql)?
        .query_row([via, id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let Some((reason, is_linked)) = gone else {
        return Ok(false);
    };
    let is_undone = UNDONE.iter().any(|undone| reason.starts_with(undone));
    Ok(!is_linked && !is_undone && via != id && !waits(conn, via)?)
}

fn just_after(word: &Word) -> Option<String> {
    let said = DateTime::from_isoformat(&cps(&word.said)).ok()?;
    Some(said.minus_micros(-1).ok()?.isoformat_utc())
}

/// Put each mark that the log speaks of and no row has, once a whole message is
/// taken, and before one is made. A word is taken with its memory, and its mark
/// dropped where another one replaces that: the project of either, or the
/// removal of the other, can come after it. What the commit will say itself is
/// left to it.
pub(super) fn put_lacking(
    tx: &mut Transaction<'_>,
    session: Option<&str>,
) -> Result<(), WriteError> {
    for (id, word) in words(tx.connection())? {
        let is_told = match tx.named(&id) {
            Some((via, _)) => via == id || !replaces(tx.connection(), via, &id)?,
            None => false,
        };
        if !is_told && is_active(tx.connection(), &id)? && lacks_mark(tx.connection(), &id, &word)?
        {
            word.write(tx, &id, session)?;
        }
    }
    Ok(())
}

/// What put the memory `id` out of force, by its mark. A store without the table
/// has none.
pub(super) fn marked(conn: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    let read = conn
        .prepare_cached("SELECT via FROM returned WHERE record_id = ?")
        .and_then(|mut found| found.query_row([id], |row| row.get(0)).optional());
    match read {
        Err(_) if !has_table(conn)? => Ok(None),
        read => read,
    }
}

/// `store_returned._has_table`.
pub(super) fn has_table(conn: &Connection) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'returned'")?
        .exists([])
}

/// How the reason begins of a removal that an undo made (`ROLLED_BACK` and
/// `CAPTURE_UNDONE`): the memory should not have been written.
const UNDONE: [&str; 2] = ["rollback --by-actor: ", "capture undo: batch "];

/// The removed memories `gone` that link the memory `?1` as replaced. Not one
/// that it replaced in turn, later.
const REMOVED_SQL: &str = "FROM tombstones gone LEFT JOIN homes s ON s.record_id = gone.id \
     LEFT JOIN homes t ON t.record_id = ?1 WHERE gone.id != ?1 \
     AND instr(gone.links_json, ?1) AND json_valid(gone.links_json) \
     AND EXISTS (SELECT 1 FROM json_each(gone.links_json) l \
     WHERE json_extract(l.value, '$.type') = 'supersedes' \
     AND json_extract(l.value, '$.target_id') = ?1) \
     AND NOT EXISTS (SELECT 1 FROM memories own, json_each(own.links_json) l \
     WHERE own.id = ?1 AND (gone.updated, gone.id) < (own.updated, own.id) \
     AND json_extract(l.value, '$.type') = 'supersedes' \
     AND json_extract(l.value, '$.target_id') = gone.id)";

/// Did a memory that is removed replace the memory `id`, wherever that was
/// shown?
pub(super) fn was_replaced(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(&format!("SELECT 1 {REMOVED_SQL}"))?
        .exists([id])
}

/// The words that the memories removed here leave on the memory `id`, which
/// they replaced wherever that is shown. None is said of one that was removed
/// after what replaced it, nor by one that was undone or waited for the owner.
fn left_by_removed(conn: &Connection, id: &str) -> rusqlite::Result<Vec<Word>> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT gone.id, gone.removed, gone.removed_reason {REMOVED_SQL} AND {}",
        everywhere_sql("gone")
    ))?;
    let read = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
    let found: Vec<(String, String, String)> = statement
        .query_map([id], read)?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (via, removed, reason) in found {
        if UNDONE.iter().any(|undone| reason.starts_with(undone)) || waits(conn, &via)? {
            continue;
        }
        let removed = DateTime::from_isoformat(&cps(&removed)).ok();
        out.extend(removed.and_then(|removed| Word::out(&removed, &via)));
    }
    Ok(out)
}

/// Write `word` as the last one on the memory `id`, with a mark only where it
/// is active and nothing replaces it.
fn say(
    tx: &mut Transaction<'_>,
    id: &str,
    word: &Word,
    session: Option<&str>,
) -> Result<(), WriteError> {
    word.write(tx, id, session)?;
    if !is_active(tx.connection(), id)? {
        drop_mark(tx, id, REMOVED, session)
    } else if word.via.is_some() && replaced_for_all(tx.connection(), id)? {
        drop_mark(tx, id, REPLACED_AGAIN, session)
    } else {
        Ok(())
    }
}

/// The memory `id` was removed here, and is active now: restored on another
/// device, or edited there before that one heard of the removal.
///
/// What put it out of force before the removal still does, and so does what
/// replaced it and was removed after it. Otherwise, where it is a rule, nobody
/// has read it here against the rules of the time in which it was gone, and it
/// is held until somebody does, like one that is restored here.
pub(super) fn came_back(
    tx: &mut Transaction<'_>,
    id: &str,
    is_rule: bool,
    updated: DateTime,
    session: Option<&str>,
) -> Result<(), WriteError> {
    let conn = tx.connection();
    if marked(conn, id)?.is_some() || replaced_for_all(conn, id)? {
        return Ok(());
    }
    match last_of_all(conn, id)? {
        Some(word) if word.via.as_ref().is_some_and(|via| via != id) => say(tx, id, &word, session),
        _ if is_rule => {
            tx.arriving(Some(updated));
            tx.name_returned(id, id, session)?;
            tx.arriving(None);
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Take the mark off the memory `id`, which is no word on it.
fn drop_mark(
    tx: &mut Transaction<'_>,
    id: &str,
    why: &str,
    session: Option<&str>,
) -> Result<(), WriteError> {
    let gone = vec![
        ("record_id", PyValue::str(id)),
        ("dropped", PyValue::str(why)),
    ];
    tx.mutate_returned(DELETE, &dict(gone), session).map(|_| ())
}

/// Is the memory `id` out of force, once this transaction is written:
/// replaced by one that stands, or by one that is gone?
///
/// Of two that replaced each other the later one holds, and one that is
/// replaced by a memory of another project holds in its own.
pub(super) fn is_out(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<bool> {
    let conn = tx.connection();
    if replaced_for_all(conn, id)? {
        return Ok(true);
    }
    let via = match tx.named(id) {
        Some((via, Some(then))) => since(conn, id, via, then)?.map(|(via, _)| via),
        Some((via, None)) => Some(via.to_owned()),
        None => marked(conn, id)?,
    };
    Ok(match via {
        Some(via) => via != id && !is_active(conn, &via)?,
        None => false,
    })
}

/// When a word that is said of the memory `id` at `now` is said: a moment
/// after the last one, where that is from a clock that runs ahead.
pub(super) fn after(conn: &Connection, id: &str, now: DateTime) -> rusqlite::Result<DateTime> {
    let ahead = last_of_all(conn, id)?.filter(|word| now.instant_us() <= Some(word.at));
    let after = ahead
        .and_then(|word| DateTime::from_isoformat(&cps(&word.said)).ok())
        .and_then(|said| said.minus_micros(-1).ok());
    Ok(after.unwrap_or(now))
}

/// What puts the memory `id` out of force, where another device took off at
/// `then` what replaced it: that one, `via`, or what was said later, which may
/// have come before. None where the owner said later that the memory holds.
///
/// Where `via` was not shown wherever the memory is, only who removed it knows
/// what that leaves, and the word of it comes with the memory.
pub(super) fn since(
    conn: &Connection,
    id: &str,
    via: &str,
    then: &DateTime,
) -> rusqlite::Result<Option<(String, String)>> {
    let known = known(conn, id)?.ever;
    let is_later = |word: &Word| then.instant_us() <= Some(word.at);
    Ok(match known {
        Some(word) if is_later(&word) || was_elsewhere(conn, via, id)? => {
            word.via.map(|via| (via, word.said))
        }
        None if was_elsewhere(conn, via, id)? => None,
        _ => Some((via.to_owned(), then.isoformat_utc())),
    })
}

/// Say again what the log says, where a row was written to it, or to the
/// table, around the store. Nothing signs a word, so what stands here is what
/// every other device takes.
pub(super) fn put_back(
    tx: &mut Transaction<'_>,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let marks = {
        let sql = "SELECT record_id, via, returned FROM returned";
        let mut statement = tx.connection().prepare_cached(sql)?;
        let text = |row: &rusqlite::Row<'_>, i| row.get::<_, String>(i).ok();
        let rows = statement.query_map([], |row| {
            Ok((
                text(row, 0).unwrap_or_default(),
                (text(row, 1), text(row, 2)),
            ))
        })?;
        rows.collect::<rusqlite::Result<BTreeMap<_, _>>>()?
    };
    // What this store wrote last, and None where nobody can tell.
    let mut rows = told(tx, PUT)?;
    rows.extend(told(tx, DELETE)?);
    rows.sort_by_key(|(row, _)| row.seq);
    let mut ours: BTreeMap<String, Option<Last>> = BTreeMap::new();
    for (row, is_ours) in rows {
        let said = said(&row.kind, &row.ts, &row.payload);
        let Some((id, said)) = said.filter(|_| is_ours != Some(false)) else {
            continue;
        };
        let last = ours.entry(id).or_insert_with(|| Some(Last::default()));
        match (is_ours, said) {
            (None, _) => *last = None,
            // Whatever was said before it.
            (_, said @ (Said::Word(_) | Said::Unwritten)) => {
                last.insert(Last::default()).then(said);
            }
            (_, said) => {
                if let Some(last) = last {
                    last.then(said);
                }
            }
        }
    }
    let read = last(tx.connection(), None)?;
    let ids: BTreeSet<&String> = marks.keys().chain(read.keys()).collect();
    for id in ids {
        let Some(said) = ours.remove(id).unwrap_or_else(|| Some(Last::default())) else {
            continue;
        };
        let marked = marks
            .get(id)
            .map(|(via, at)| (via.as_deref(), at.as_deref()));
        let should = match &said.word {
            Some(Word {
                via: Some(via),
                said: at,
                ..
            }) if !said.is_replaced => Some((Some(&**via), Some(&**at))),
            _ => None,
        };
        if read.get(id).unwrap_or(&Last::default()) == &said && marked == should {
            continue;
        }
        match &said.ever {
            Some(word) => word.write(tx, id, session)?,
            None => drop_mark(tx, id, UNWRITTEN, session)?,
        }
        if said.ever.is_some() && said.word.is_none() {
            drop_mark(tx, id, REMOVED, session)?;
        } else if said.is_replaced {
            drop_mark(tx, id, REPLACED_AGAIN, session)?;
        }
    }
    Ok(())
}

/// Is the last word on the memory `id` that it is out of force?
pub(super) fn is_said_out(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(last_of_all(conn, id)?.is_some_and(|word| word.via.is_some()))
}

/// The time to say at `now` that the memory `id` holds, where that is not
/// `now`: the last word is from a clock that runs ahead, and this one is said
/// knowing it.
pub(super) fn released(
    conn: &Connection,
    id: &str,
    now: &DateTime,
) -> rusqlite::Result<Option<String>> {
    let after = after(conn, id, *now)?;
    let is_later = after.instant_us() != now.instant_us();
    Ok(is_later.then(|| after.isoformat_utc()))
}
