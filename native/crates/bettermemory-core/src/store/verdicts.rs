//! What the owner ruled on two memories that seemed to contradict each other,
//! as it travels beside one of them ([`super::beside`]).
//!
//! A ruling is about two texts. It is sent only while both memories are active
//! and stand at the texts it was given for, and taken only where they do so
//! here. It goes with the memory whose id sorts last, and is sent again where
//! the other one was not there yet.
//!
//! Of two rulings on one pair the later one stands, of two given at one time
//! the one that says they contradict each other. The note of a ruling is not
//! sent: it could quote what was forgotten since.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use super::paired::{body_of, dict, is_active, summary_of, told};
use super::received::{Stop, METHOD};
use super::tables::CONFLICT_COLUMNS;
use super::tx::Transaction;
use super::write::WriteError;
use super::writers::RecordWriteError;
use crate::conflicts::{pair_id, ConflictCandidate};
use crate::datetime::DateTime;
use crate::json;
use crate::lexicon::hex;
use crate::pyvalue::PyValue;
use crate::records::is_valid_ulid;
use crate::unicode::{self, cps};

/// How a ruling is kept, from the one that gives way to the one that stands.
const RULINGS: [&str; 2] = ["dismissed", "confirmed"];

/// The most rulings that go with one memory: those with the first ids, which
/// are the same ones on every device.
const MOST: usize = 100;

/// The last year there is. A ruling from it could be followed by none.
const END: &str = "9999";

/// A ruling, as it goes with one of the two.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Verdict {
    /// The other one, and the hash of its text.
    with: String,
    body: String,
    ruling: usize,
    said: String,
    at: i128,
}

/// `_body_hash` (`conflicts.py`).
fn hash_of(body: &str) -> String {
    hex(&Sha256::digest(body.as_bytes()))[..16].to_owned()
}

impl Verdict {
    fn of(with: String, body: String, ruling: &str, said: &DateTime) -> Option<Verdict> {
        let is_hash =
            body.len() == 16 && body.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
        let ruling = RULINGS.iter().position(|one| *one == ruling)?;
        let (text, at) = (said.isoformat_utc(), said.instant_us()?);
        let is_ours = is_hash
            && is_valid_ulid(&cps(&with))
            && said.offset_us == Some(0)
            && !text.starts_with(END);
        is_ours.then_some(Verdict {
            with,
            body,
            ruling,
            said: text,
            at,
        })
    }

    fn sent(&self) -> PyValue {
        dict(vec![
            ("body", PyValue::str(&self.body)),
            ("ruling", PyValue::str(RULINGS[self.ruling])),
            ("said", PyValue::str(&self.said)),
            ("with", PyValue::str(&self.with)),
        ])
    }

    fn read(sent: &PyValue) -> Option<Verdict> {
        let text = |name: &str| string(sent.get(name));
        let said = DateTime::from_isoformat(&cps(&text("said")?)).ok()?;
        Verdict::of(text("with")?, text("body")?, &text("ruling")?, &said)
    }

    fn order(&self, other: &Verdict) -> Ordering {
        (self.at, self.ruling).cmp(&(other.at, other.ruling))
    }
}

/// The rulings that go with one memory, as they are sent.
pub(super) fn sent(all: &[Verdict]) -> PyValue {
    PyValue::List(all.iter().map(Verdict::sent).collect())
}

/// None for what [`sent`] does not spell so: each pair once, in order.
pub(super) fn read(sent: &PyValue) -> Option<Vec<Verdict>> {
    let PyValue::List(all) = sent else {
        return None;
    };
    let all: Option<Vec<Verdict>> = all.iter().map(Verdict::read).collect();
    all.filter(|all| {
        (1..=MOST).contains(&all.len()) && all.windows(2).all(|two| two[0].with < two[1].with)
    })
}

/// The rulings that go with each memory, or with `one`.
pub(super) fn with(
    conn: &Connection,
    one: Option<&str>,
) -> rusqlite::Result<BTreeMap<String, Vec<Verdict>>> {
    let sql = "SELECT max(c.a_id, c.b_id), min(c.a_id, c.b_id), c.status, c.verdict_ts, \
               c.verdict_hash_a, c.verdict_hash_b, a.body, b.body FROM conflicts c \
               JOIN memories a ON a.id = c.a_id JOIN memories b ON b.id = c.b_id \
               WHERE c.status != 'pending' AND c.a_id != c.b_id \
               AND (?1 IS NULL OR ?1 IN (c.a_id, c.b_id)) ORDER BY 1, 2";
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query([one])?;
    let mut out: BTreeMap<String, Vec<Verdict>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let text = |i: usize| row.get::<_, String>(i).ok();
        let all: Option<Vec<String>> = (0..8).map(text).collect();
        let Some(Ok([last, first, ruling, said, a, b, body_a, body_b])) =
            all.map(<[String; 8]>::try_from)
        else {
            continue;
        };
        if one.is_some_and(|one| one != last) || [&a, &b] != [&hash_of(&body_a), &hash_of(&body_b)]
        {
            continue;
        }
        // The hash of the other one's text, whichever of the two is listed first.
        let body = if body_of(conn, &first)?.is_some_and(|body| hash_of(&body) == a) {
            a
        } else {
            b
        };
        let said = DateTime::from_isoformat(&cps(&said)).ok();
        if let Some(one) = said.and_then(|said| Verdict::of(first, body, &ruling, &said)) {
            let all = out.entry(last).or_default();
            if all.len() < MOST {
                all.push(one);
            }
        }
    }
    Ok(out)
}

/// Take `theirs`, which came with the memory `id` at the text with the hash
/// `sha256`, each where both memories stand at the texts it is about, and it
/// comes after the ruling that is known here.
pub(super) fn settle(
    tx: &mut Transaction<'_>,
    (id, sha256): (&str, &str),
    theirs: &[Verdict],
    session: Option<&str>,
) -> Result<(), Stop> {
    if theirs.is_empty() {
        return Ok(());
    }
    let hash = |tx: &Transaction<'_>, id: &str| -> rusqlite::Result<Option<String>> {
        if !is_active(tx.connection(), id)? {
            return Ok(None);
        }
        Ok(body_of(tx.connection(), id)?.map(|body| hash_of(&body)))
    };
    let Some(here) = hash(tx, id)?.filter(|here| sha256.starts_with(here)) else {
        return Ok(());
    };
    for one in theirs {
        if *one.with >= *id || hash(tx, &one.with)?.as_ref() != Some(&one.body) {
            continue;
        }
        let Some(mut row) = listed(tx, id, &one.with)? else {
            continue;
        };
        let is_first = row.a_id == cps(id);
        let (a, b) = if is_first {
            (&here, &one.body)
        } else {
            (&one.body, &here)
        };
        // The one that is known here, whatever goes with the memory.
        let is_about = [&row.verdict_hash_a, &row.verdict_hash_b] == [&Some(cps(a)), &Some(cps(b))];
        let own = row.verdict_ts.as_ref().filter(|_| is_about);
        let own = own.and_then(|said| DateTime::from_isoformat(said).ok());
        let own = own.zip(unicode::to_string(&row.status));
        let own = own.and_then(|(said, status)| {
            Verdict::of(one.with.clone(), one.body.clone(), &status, &said)
        });
        if own.is_some_and(|own| own.order(one) != Ordering::Less) {
            continue;
        }
        row.verdict_hash_a = Some(cps(a));
        row.verdict_hash_b = Some(cps(b));
        row.status = cps(RULINGS[one.ruling]);
        // As the reference spells it.
        row.verdict_ts = Some(cps(&one.said.replace('Z', "+00:00")));
        row.note = None;
        tx.put_conflict(&row.to_dict(), session)?;
    }
    Ok(())
}

/// Put each ruling that was written around the store back to what the log says
/// of the pair last. Nothing signs a ruling, so whatever stands here is what
/// every other device takes.
pub(super) fn put_back(
    tx: &mut Transaction<'_>,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    const SAID: [&str; 4] = ["status", "verdict_ts", "verdict_hash_a", "verdict_hash_b"];
    let mut listed: BTreeMap<String, Vec<Option<String>>> = {
        let sql = format!("SELECT id, {} FROM conflicts", SAID.join(", "));
        let mut statement = tx.connection().prepare_cached(&sql)?;
        let rows = statement.query_map([], |row| {
            let said = (1..=SAID.len()).map(|i| row.get(i).ok());
            Ok((row.get(0)?, said.collect()))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    if listed.is_empty() {
        return Ok(());
    }
    let mut rows = told(tx, "conflict_put")?;
    rows.extend(told(tx, "conflict_delete")?);
    rows.sort_by_key(|(row, _)| row.seq);
    // What is said last of a pair, and None where nobody can tell whether this
    // store wrote it.
    let mut last: BTreeMap<String, Option<PyValue>> = BTreeMap::new();
    for (row, is_ours) in rows.iter().filter(|(_, is_ours)| *is_ours != Some(false)) {
        let Ok(payload) = json::loads(&cps(&row.payload)) else {
            continue;
        };
        let said = payload.get("conflict").unwrap_or(&payload);
        if let Some(id) = string(said.get("id")) {
            last.insert(id, is_ours.map(|_| said.clone()));
        }
    }
    let is_ruled = |said: &[Option<String>]| said[0].as_deref() != Some("pending");
    // A pair that is not listed any more waits for a scan to find it again.
    listed.retain(|id, said| is_ruled(said) || last.contains_key(id));
    for (id, listed) in listed {
        let said = match last.remove(&id) {
            Some(None) => continue,
            Some(said) => said.filter(|said| said.get("status").is_some()),
            None => None,
        };
        let should = said
            .as_ref()
            .map(|said| SAID.map(|name| string(said.get(name))));
        match (said, should) {
            (_, Some(should)) if should[..] == listed[..] => {}
            // Neither of the two is a ruling.
            (_, Some(should)) if !is_ruled(&should) && !is_ruled(&listed) => {}
            (Some(said), _) => tx.put_conflict(&said, session).map(drop)?,
            (None, _) if is_ruled(&listed) => tx.delete_conflict(&id, session).map(drop)?,
            (None, _) => {}
        }
    }
    Ok(())
}

fn string(value: Option<&PyValue>) -> Option<String> {
    match value? {
        PyValue::Str(text) => unicode::to_string(text),
        _ => None,
    }
}

/// The conflict of the two as it is listed here, or as it would be.
fn listed(
    tx: &mut Transaction<'_>,
    id: &str,
    with: &str,
) -> Result<Option<ConflictCandidate>, RecordWriteError> {
    let (first, last) = (cps(with), cps(id));
    let Ok(pair) = pair_id(&first, &last) else {
        return Ok(None);
    };
    let sql = format!(
        "SELECT {} FROM conflicts WHERE id = ?",
        CONFLICT_COLUMNS.join(", ")
    );
    let row = tx
        .connection()
        .prepare_cached(&sql)?
        .query_row([&pair], |row| {
            let cell = |(i, name): (usize, &&str)| {
                let value = super::sql_value(row.get_ref(i)?);
                let value = match value {
                    Ok(super::SqlValue::Text(text)) => PyValue::str(&text),
                    Ok(super::SqlValue::Real(real)) => PyValue::Float(real),
                    _ => PyValue::None,
                };
                Ok((PyValue::str(name), value))
            };
            let cells = CONFLICT_COLUMNS.iter().enumerate().map(cell);
            cells.collect::<rusqlite::Result<Vec<_>>>()
        })
        .optional()?;
    if let Some(row) = row {
        return Ok(ConflictCandidate::from_dict(&row).ok());
    }
    let summary = |id| summary_of(tx.connection(), id);
    let (Some(summary_a), Some(summary_b)) = (summary(with)?, summary(id)?) else {
        return Ok(None);
    };
    let now: Result<DateTime, WriteError> = tx.wall_now();
    Ok(Some(ConflictCandidate {
        id: cps(&pair),
        a_id: first,
        b_id: last,
        summary_a,
        summary_b,
        similarity: 0.0,
        method: cps(METHOD),
        detector: cps(METHOD),
        created: cps(&now?.isoformat()),
        status: cps("pending"),
        verdict_ts: None,
        note: None,
        verdict_hash_a: None,
        verdict_hash_b: None,
    }))
}
