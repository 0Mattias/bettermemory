//! The last word on which project a memory belongs to, or that it is for every
//! project, as it goes to the owner's other devices beside the memory
//! ([`super::beside`]).
//!
//! The first home of a memory is no word: each device finds it by what it
//! knows. Where the memory is put into another project later, by `memory move`,
//! by `memory_update(everywhere=...)`, or because the folder it was written in
//! went to another one, that is what its owner said, and of two such words the
//! later one stands on every device. The log says all of it: a `home_put` that
//! changes the project of a memory is a word, as of its row. What came from
//! another device is written with the time it was said there and its `tag`, and
//! is no word of this one.
//!
//! The project itself is described with the message, as that of a new memory is
//! ([`super::projects`]), since it has another id in every store. So two
//! devices compare the word by its time and its tag, which is of the row that
//! first said it, and settle two of one time by the tag.
//!
//! What is moved knowing a word from a clock that runs ahead is said a moment
//! after that word, so it stands.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use super::paired::{dict, told_of};
use super::tx::Transaction;
use super::write::WriteError;
use super::writers::RecordWriteError;
use crate::datetime::DateTime;
use crate::erasure::with_field;
use crate::json;
use crate::lexicon::hex;
use crate::membership::vocab::GLOBAL;
use crate::pyvalue::PyValue;
use crate::unicode::{self, cps};

/// The last year there is. A word from it could be followed by none.
const END: &str = "9999";

/// How many digits of a hash tell two words of one time apart.
const TAG: usize = 16;

/// When something was said, and what tells it from what was said elsewhere at
/// that time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Said {
    pub said: String,
    /// `said`, in microseconds.
    pub at: i128,
    pub tag: String,
}

impl Said {
    pub(super) fn of(said: &str, tag: &str) -> Option<Said> {
        let time = DateTime::from_isoformat(&cps(said)).ok()?;
        let is_digit = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
        let is_ours = time.offset_us == Some(0)
            && time.isoformat_utc() == said
            && !said.starts_with(END)
            && tag.len() == TAG
            && tag.bytes().all(is_digit);
        is_ours.then_some(Said {
            said: said.to_owned(),
            at: time.instant_us()?,
            tag: tag.to_owned(),
        })
    }

    /// What the row of the log with the `mac` says at `ts`, a moment after the
    /// one that was `known` then.
    pub(super) fn in_row(ts: &str, mac: &str, known: Option<&Said>) -> Option<Said> {
        let mut time = DateTime::from_isoformat(&cps(ts)).ok()?;
        if let Some(known) = known.filter(|known| time.instant_us() <= Some(known.at)) {
            time = known.time()?.minus_micros(-1).ok()?;
        }
        let tag = &hex(&Sha256::digest(mac.as_bytes()))[..TAG];
        Said::of(&time.isoformat_utc(), tag)
    }

    /// Before all that anybody says.
    fn never() -> Said {
        let said = "0001-01-01T00:00:00Z";
        Said::of(said, &"0".repeat(TAG)).expect("a time")
    }

    pub(super) fn time(&self) -> Option<DateTime> {
        DateTime::from_isoformat(&cps(&self.said)).ok()
    }

    /// The order all devices have them in: the last one stands.
    pub(super) fn order(&self, other: &Said) -> Ordering {
        (self.at, &self.tag).cmp(&(other.at, &other.tag))
    }

    pub(super) fn is_after(&self, known: Option<&Said>) -> bool {
        known.is_none_or(|known| self.order(known) == Ordering::Greater)
    }

    pub(super) fn fields(&self) -> [(&'static str, PyValue); 2] {
        [
            ("said", PyValue::str(&self.said)),
            ("tag", PyValue::str(&self.tag)),
        ]
    }

    /// The two fields in what was sent, or in a row.
    pub(super) fn read(from: &PyValue) -> Option<Said> {
        Said::of(&string(from.get("said"))?, &string(from.get("tag"))?)
    }
}

/// The last word on where a memory belongs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Home {
    pub said: Said,
    /// It is for every project.
    pub is_everywhere: bool,
}

impl Home {
    pub(super) fn sent(&self) -> PyValue {
        let mut fields = vec![("everywhere", PyValue::Bool(self.is_everywhere))];
        fields.extend(self.said.fields());
        dict(fields)
    }

    /// None for what [`Home::sent`] does not spell so.
    pub(super) fn read(sent: &PyValue) -> Option<Home> {
        let Some(PyValue::Bool(is_everywhere)) = sent.get("everywhere") else {
            return None;
        };
        Some(Home {
            said: Said::read(sent)?,
            is_everywhere: *is_everywhere,
        })
    }
}

pub(super) fn string(value: Option<&PyValue>) -> Option<String> {
    match value? {
        PyValue::Str(text) => unicode::to_string(text),
        _ => None,
    }
}

/// What the rows of the log say of one memory, up to one of them.
#[derive(Clone, Debug, Default)]
struct Last {
    project: Option<String>,
    rule: Option<String>,
    word: Option<Said>,
    /// The row that says the word.
    seq: i64,
}

/// A `home_put` row: its place, time and MAC, and what is in it.
struct Row {
    seq: i64,
    ts: String,
    mac: String,
    project: String,
    rule: Option<String>,
    /// What another device said, that it was written down for.
    said: Option<Said>,
}

impl Last {
    fn then(&mut self, row: Row) {
        let was = self.project.replace(row.project);
        self.rule = row.rule;
        let is_moved = was.is_some() && was != self.project;
        let word = match row.said {
            Some(said) => Some(said),
            None if is_moved => Said::in_row(&row.ts, &row.mac, self.word.as_ref()),
            None => return,
        };
        self.word = word;
        self.seq = row.seq;
    }

    fn word(&self) -> Option<Home> {
        Some(Home {
            said: self.word.clone()?,
            is_everywhere: self.project.as_deref() == Some(GLOBAL),
        })
    }
}

/// What the log says last of each memory, of `one` alone where it is given.
fn last(conn: &Connection, one: Option<&str>) -> rusqlite::Result<BTreeMap<String, Last>> {
    let mut out: BTreeMap<String, Last> = BTreeMap::new();
    each(conn, one, |id, row| out.entry(id).or_default().then(row))?;
    Ok(out)
}

/// Each `home_put` row in order, with the memory it is of.
fn each(
    conn: &Connection,
    one: Option<&str>,
    mut take: impl FnMut(String, Row),
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(
        "SELECT json_extract(payload, '$.home.record_id'), seq, ts, mac, \
         json_extract(payload, '$.home.project'), json_extract(payload, '$.said'), \
         json_extract(payload, '$.tag'), json_extract(payload, '$.home.rule') FROM log WHERE kind = 'home_put' AND seq > 0 \
         AND (?1 IS NULL OR instr(payload, ?1)) AND json_valid(payload) ORDER BY seq",
    )?;
    let mut rows = statement.query([one])?;
    while let Some(row) = rows.next()? {
        let text = |i: usize| row.get::<_, String>(i).ok();
        let (Some(id), Some(ts), Some(mac), Some(project)) = (text(0), text(2), text(3), text(4))
        else {
            continue;
        };
        if one.is_some_and(|one| one != id) {
            continue;
        }
        let said = text(5).zip(text(6));
        let row = Row {
            seq: row.get(1)?,
            ts,
            mac,
            project,
            rule: text(7),
            said: said.and_then(|(said, tag)| Said::of(&said, &tag)),
        };
        take(id, row);
    }
    Ok(())
}

/// The memories whose home was changed: the rule of each says by whom, after
/// what stood there (`_move_record`). The log is read through for these alone.
const CHANGED: &str = "SELECT record_id FROM homes WHERE instr(rule, '|') \
     AND (project = 'global' OR project IN (SELECT id FROM projects))";

/// The word that is sent beside the memory `id`.
pub(super) fn word(conn: &Connection, id: &str) -> rusqlite::Result<Option<Home>> {
    let mut changed = conn.prepare_cached(&format!("{CHANGED} AND record_id = ?"))?;
    if !changed.exists([id])? {
        return Ok(None);
    }
    Ok(last(conn, Some(id))?.get(id).and_then(Last::word))
}

/// The word that is sent beside each memory that has one.
pub(super) fn words(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Home>> {
    let mut changed = conn.prepare_cached(CHANGED)?;
    let ids = changed.query_map([], |row| row.get(0))?;
    let ids: BTreeSet<String> = ids.collect::<rusqlite::Result<_>>()?;
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let all = last(conn, None)?.into_iter();
    let changed = all.filter(|(id, _)| ids.contains(id));
    Ok(changed
        .filter_map(|(id, last)| Some((id, last.word()?)))
        .collect())
}

/// The columns of the table `homes`.
const COLUMNS: [&str; 6] = [
    "record_id",
    "kind",
    "project",
    "checkout",
    "rule",
    "decided",
];

/// The home of the memory `id` as it is written, and as it is put again.
fn row_of(conn: &Connection, id: &str) -> rusqlite::Result<Option<PyValue>> {
    let sql = format!(
        "SELECT {} FROM homes WHERE record_id = ?",
        COLUMNS.join(", ")
    );
    conn.prepare_cached(&sql)?
        .query_row([id], |row| {
            let cell = |(i, name): (usize, &&'static str)| {
                let text: Option<String> = row.get(i)?;
                Ok((
                    *name,
                    text.map_or(PyValue::None, |text| PyValue::str(&text)),
                ))
            };
            let cells = COLUMNS.iter().enumerate().map(cell);
            cells.collect::<rusqlite::Result<Vec<_>>>().map(dict)
        })
        .optional()
}

/// Write `row` as a home, as it was `said` where that is given.
fn put(
    tx: &mut Transaction<'_>,
    row: PyValue,
    said: Option<&Said>,
    session: Option<&str>,
) -> Result<(), WriteError> {
    let mut payload = vec![("home", row)];
    payload.extend(said.into_iter().flat_map(Said::fields));
    tx.mutate_home_or_standing("home_put", &dict(payload), session)
        .map(drop)
}

/// Put the memory `id`, which has a home here, into `project`, as `word` from the
/// device `from` says. What that leaves out of force, or brings back, is as of
/// the time it was moved.
pub(super) fn settle(
    tx: &mut Transaction<'_>,
    id: &str,
    (project, word): (&str, &Home),
    from: &str,
    session: Option<&str>,
) -> Result<(), WriteError> {
    let Some(row) = row_of(tx.connection(), id)? else {
        return Ok(());
    };
    // As the rules of an import begin, and as those of a move end.
    let rule = format!("import:move|import from {from}:move");
    let row = with_field(&row, "project", PyValue::str(project));
    let row = with_field(&row, "rule", PyValue::str(&rule));
    tx.arriving(word.said.time());
    let done = put(tx, row, Some(&word.said), session);
    tx.arriving(None);
    done
}

/// The copy `copy` is where `memory` is, and was put there when that was.
pub(super) fn with(
    tx: &mut Transaction<'_>,
    copy: &str,
    memory: &str,
    session: Option<&str>,
) -> Result<(), WriteError> {
    if row_of(tx.connection(), copy)?.is_some() {
        return Ok(());
    }
    let Some(row) = row_of(tx.connection(), memory)? else {
        return Ok(());
    };
    let said = word(tx.connection(), memory)?.map(|word| word.said);
    let row = with_field(&row, "record_id", PyValue::str(copy));
    put(tx, row, said.as_ref(), session)
}

/// Put each memory back into the project that this store's log says last, where
/// that was changed around the store. Nothing signs a word, so what stands here
/// is what every other device takes.
pub(super) fn put_back(
    tx: &mut Transaction<'_>,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    let mut said = last(tx.connection(), None)?;
    // A row that somebody wrote into the log themselves counts for none of it.
    let moves: Vec<(String, i64)> = said
        .iter()
        .filter(|(_, last)| last.word.is_some())
        .map(|(id, last)| (id.clone(), last.seq))
        .collect();
    let rows: Vec<i64> = moves.iter().map(|(_, seq)| *seq).collect();
    let is_ours = told_of(tx, &rows)?;
    let mut forged = Vec::new();
    for ((id, _), is_ours) in moves.iter().zip(is_ours) {
        if is_ours == Some(false) {
            forged.push(id.clone());
        }
    }
    for id in &forged {
        if let Some((row, word)) = last_of_ours(tx, id)? {
            // The row that says so is not the word of its owner.
            put(tx, row, Some(&word.unwrap_or_else(Said::never)), session)?;
        }
        said.remove(id);
    }
    let homes = {
        let mut statement = tx
            .connection()
            .prepare_cached("SELECT record_id, project, rule FROM homes WHERE kind = 'memory'")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get(0)?, [row.get(1).ok(), row.get(2).ok()]))
        })?;
        rows.collect::<rusqlite::Result<Vec<(String, [Option<String>; 2])>>>()?
    };
    for (id, [project, rule]) in homes {
        let is_it = |last: &&Last| last.project != project || last.rule != rule;
        let Some(last) = said.get(&id).filter(is_it) else {
            continue;
        };
        if let Some((row, _)) = last_of_ours(tx, &id)? {
            // One whose key is gone says nothing.
            if string(row.get("project")) == last.project {
                put(tx, row, last.word.as_ref(), session)?;
            }
        }
    }
    Ok(())
}

/// The home of the memory `id` in the last row of the log that this store wrote
/// of it, and the word it had by then.
fn last_of_ours(
    tx: &mut Transaction<'_>,
    id: &str,
) -> Result<Option<(PyValue, Option<Said>)>, RecordWriteError> {
    let mut rows = Vec::new();
    each(tx.connection(), Some(id), |_, row| rows.push(row))?;
    let seqs: Vec<i64> = rows.iter().map(|row| row.seq).collect();
    let is_ours = told_of(tx, &seqs)?;
    let (mut last, mut seq) = (Last::default(), None);
    for (row, is_ours) in rows.into_iter().zip(is_ours) {
        if is_ours == Some(true) {
            seq = Some(row.seq);
            last.then(row);
        }
    }
    let payload: Option<String> = tx
        .connection()
        .prepare_cached("SELECT payload FROM log WHERE seq = ?")?
        .query_row([seq], |row| row.get(0))
        .optional()?;
    let payload = payload.and_then(|text| json::loads(&cps(&text)).ok());
    let home = payload.as_ref().and_then(|payload| payload.get("home"));
    Ok(home.map(|home| (home.clone(), last.word)))
}
