//! What stands beside a memory and travels with it, outside of what its
//! versions sign: its standing answer, which says whether it is a rule of
//! its owner's (`standing.py`), the last word on whether it holds
//! ([`super::out_of_force`]), what its owner ruled on it and another one
//! ([`super::verdicts`]), and that it was put into another project
//! ([`super::homes`]).
//!
//! An answer is about one text, by its sha256, and is given after the memory
//! was written, also long after it went to the other devices. So it makes no
//! version. It is sent only where it is about the text the memory stands at,
//! and taken only where it is about the one it stands at here once what came
//! with it is settled. What the two devices compare names it ([`stands`]).
//!
//! Of two answers about one text the one given later stands, of two given at
//! one time the one with the higher probability, and then the one whose
//! source and giver sort last. That is one order for all answers there are,
//! so devices that heard of the same ones hold the same one, in whatever
//! order they heard. This device's clock has no part in it: two devices ask
//! at two times. What keeps an answer from a clock that runs ahead from
//! standing for good is that whoever answers after hearing of it is given a
//! later time ([`super::home::after_known`]).
//!
//! The word on whether a memory holds is about no text, and goes by the same
//! order.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row};
use sha2::{Digest, Sha256};

use super::forget::is_held;
use super::given::heads;
use super::home::put_standing_row;
use super::homes::{self, Home};
use super::out_of_force::{self, Word};
use super::paired::{dict, told};
use super::received::Stop;
use super::tx::Transaction;
use super::verdicts::{self, Verdict};
use super::writers::RecordWriteError;
use crate::control_tokens::find_control_tokens;
use crate::credentials::spans::find_credential_markers;
use crate::datetime::DateTime;
use crate::json;
use crate::lexicon::hex;
use crate::pyvalue::PyValue;
use crate::standing::SOURCES;
use crate::sync::ssh::unseen;
use crate::unicode::{self, cps};

/// The field of a memory that is sent, and those that can be in it.
const BESIDE: &str = "beside";
const STANDING: &str = "standing";
const HOLDS: &str = "holds";
const HOME: &str = "home";
const VERDICTS: &str = "verdicts";

/// The most characters of who gave an answer: a client and a model, each as
/// long as `identity.MAX_DECLARED_LEN`, and what is between them.
const MOST_GIVER: usize = 513;

/// Who gave an answer whose giver has no name to be sent.
const UNNAMED: &str = "unknown";

/// The last year there is. An answer from it could be followed by none.
const END: &str = "9999";

/// How many digits of the hash of what stands beside a memory are compared.
const SHORT: usize = 16;

/// A standing answer, as this build writes one.
#[derive(Clone, Debug)]
pub(super) struct Answer {
    probability: f64,
    body_sha256: String,
    source: String,
    answered_by: String,
    answered: String,
    /// `answered`, in microseconds.
    at: i128,
}

impl Answer {
    /// None for one that this build would not have written.
    fn of(
        probability: f64,
        [body_sha256, source, answered_by, answered]: [String; 4],
    ) -> Option<Answer> {
        let is_share = (0.0..=1.0).contains(&probability) && probability.is_sign_positive();
        let is_hash =
            |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c) && c.is_ascii_lowercase();
        let time = DateTime::from_isoformat(&cps(&answered)).ok()?;
        let giver = cps(&answered_by);
        let is_name = (1..=MOST_GIVER).contains(&giver.len())
            && !answered_by.chars().any(unseen)
            && find_credential_markers(&giver).is_empty()
            && find_control_tokens(&giver).is_empty();
        let is_ours = is_share
            && body_sha256.len() == 64
            && body_sha256.chars().all(is_hash)
            && SOURCES.contains(&source.as_str())
            && is_name
            && time.offset_us == Some(0)
            && time.isoformat_utc() == answered
            && !answered.starts_with(END);
        is_ours.then_some(Answer {
            probability,
            body_sha256,
            source,
            answered_by,
            at: time.instant_us()?,
            answered,
        })
    }

    /// The fields after the first column of [`READ`]. None where the row says
    /// something else, or is about another text than `body`.
    fn stored(row: &Row<'_>, body: &str) -> rusqlite::Result<Option<Answer>> {
        let text = |i: usize| match row.get_ref(i)? {
            ValueRef::Text(text) => Ok(std::str::from_utf8(text).ok().map(str::to_owned)),
            _ => Ok::<_, rusqlite::Error>(None),
        };
        let ValueRef::Real(probability) = row.get_ref(1)? else {
            return Ok(None);
        };
        let (Some(about), Some(source), Some(by), Some(at)) =
            (text(2)?, text(3)?, text(4)?, text(5)?)
        else {
            return Ok(None);
        };
        if about != body {
            return Ok(None);
        }
        // Who gave it is a name that a client made up. One that no other
        // device takes must not cost the answer.
        let by: String = by.chars().filter(|c| !unseen(*c)).collect();
        let named = |by: String| {
            let row = [about.clone(), source.clone(), by, at.clone()];
            Answer::of(probability, row)
        };
        Ok(named(by).or_else(|| named(UNNAMED.to_owned())))
    }

    fn sent(&self) -> PyValue {
        dict(vec![
            ("answered", PyValue::str(&self.answered)),
            ("answered_by", PyValue::str(&self.answered_by)),
            ("body_sha256", PyValue::str(&self.body_sha256)),
            ("probability", PyValue::Float(self.probability)),
            ("source", PyValue::str(&self.source)),
        ])
    }

    /// The order all devices have them in: the last one stands.
    fn order(&self, other: &Answer) -> Ordering {
        self.at
            .cmp(&other.at)
            .then_with(|| self.probability.total_cmp(&other.probability))
            .then_with(|| self.source.cmp(&other.source))
            .then_with(|| self.answered_by.cmp(&other.answered_by))
    }
}

/// What stands beside a memory: one of them at least, where anything does.
#[derive(Clone, Debug, Default)]
pub(super) struct Beside {
    standing: Option<Answer>,
    holds: Option<Word>,
    home: Option<Home>,
    verdicts: Vec<Verdict>,
}

impl Beside {
    /// What stands beside the memory `id` here.
    pub(super) fn of(conn: &Connection, id: &str) -> rusqlite::Result<Beside> {
        Ok(Beside {
            standing: answer(conn, id)?,
            holds: out_of_force::word(conn, id)?,
            home: homes::word(conn, id)?,
            verdicts: verdicts::with(conn, Some(id))?
                .remove(id)
                .unwrap_or_default(),
        })
    }

    fn sent(&self) -> Option<PyValue> {
        let holds = self.holds.as_ref().map(|word| (HOLDS, word.sent()));
        let home = self.home.as_ref().map(|home| (HOME, home.sent()));
        let standing = self.standing.as_ref().map(|one| (STANDING, one.sent()));
        let verdicts = (!self.verdicts.is_empty()).then(|| verdicts::sent(&self.verdicts));
        let verdicts = verdicts.map(|all| (VERDICTS, all));
        let said = holds.into_iter().chain(home).chain(standing);
        let all: Vec<_> = said.chain(verdicts).collect();
        (!all.is_empty()).then(|| dict(all))
    }
}

/// An answer, with the text of its memory, active or removed.
const READ: &str = "SELECT s.record_id, s.probability, s.body_sha256, s.source, s.answered_by, \
                    s.answered, coalesce(m.body, t.body) FROM standing s \
                    LEFT JOIN memories m ON m.id = s.record_id \
                    LEFT JOIN tombstones t ON t.id = s.record_id";

/// The answer in `row`, where it is about the text its memory stands at.
fn current(row: &Row<'_>) -> rusqlite::Result<Option<Answer>> {
    match row.get_ref(6)? {
        ValueRef::Text(body) => Answer::stored(row, &hex(&Sha256::digest(body))),
        _ => Ok(None),
    }
}

/// The answer about the text that the memory `id` stands at.
pub(super) fn answer(conn: &Connection, id: &str) -> rusqlite::Result<Option<Answer>> {
    let found = conn
        .prepare_cached(&format!("{READ} WHERE s.record_id = ?"))?
        .query_row([id], current)
        .optional()?;
    Ok(found.flatten())
}

/// How sure it was said that the memory `id` is a rule, at the text it has.
pub(super) fn probability(conn: &Connection, id: &str) -> rusqlite::Result<Option<f64>> {
    Ok(answer(conn, id)?.map(|answer| answer.probability))
}

/// What is sent beside the memory `id`: nothing, where nothing is.
pub(super) fn sent(
    conn: &Connection,
    id: &str,
) -> rusqlite::Result<Option<(&'static str, PyValue)>> {
    Ok(Beside::of(conn, id)?.sent().map(|beside| (BESIDE, beside)))
}

/// What each memory stands at, as two devices compare it: its version, and
/// after a space the short hash of what stands beside it, where something
/// does. A version alone is [`version_of`] it.
pub fn stands(conn: &Connection) -> rusqlite::Result<BTreeMap<String, String>> {
    let mut out = heads(conn)?;
    let mut all: BTreeMap<String, Beside> = BTreeMap::new();
    for (id, word) in out_of_force::words(conn)? {
        all.entry(id).or_default().holds = Some(word);
    }
    for (id, home) in homes::words(conn)? {
        all.entry(id).or_default().home = Some(home);
    }
    for (id, verdicts) in verdicts::with(conn, None)? {
        all.entry(id).or_default().verdicts = verdicts;
    }
    let mut statement = conn.prepare_cached(READ)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        if let Some(answer) = current(row)? {
            all.entry(row.get(0)?).or_default().standing = Some(answer);
        }
    }
    for (id, beside) in &all {
        if let (Some(at), Some(sent)) = (out.get_mut(id), beside.sent()) {
            let text = json::canonical_payload(&sent).unwrap_or_default();
            at.push(' ');
            at.push_str(&hex(&Sha256::digest(text.as_bytes()))[..SHORT]);
        }
    }
    Ok(out)
}

/// The version in what [`stands`] says of a memory, and whether something
/// stands beside it. None for what it does not say.
pub(super) fn version_of(stands: &str) -> Option<(&str, bool)> {
    let Some((version, short)) = stands.split_once(' ') else {
        return Some((stands, false));
    };
    let is_hash = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
    (short.len() == SHORT && short.bytes().all(is_hash)).then_some((version, true))
}

/// Why what stands beside a memory that came is not taken, and it with it.
const UNREAD: &str = "what came beside it is nothing this version knows";

/// What came beside the memory `sent`. It has to be spelled as [`sent`] does,
/// and an answer be about the text that came.
pub(super) fn read(sent: &PyValue) -> Result<Beside, &'static str> {
    let Some(beside) = sent.get(BESIDE) else {
        return Ok(Beside::default());
    };
    let read = Beside {
        standing: beside.get(STANDING).and_then(read_answer),
        holds: beside.get(HOLDS).and_then(Word::read),
        home: beside.get(HOME).and_then(Home::read),
        verdicts: beside
            .get(VERDICTS)
            .and_then(verdicts::read)
            .unwrap_or_default(),
    };
    // No field more than there are, in any.
    let text = |of: &PyValue| json::canonical_payload(of).ok();
    let spelled = read.sent().as_ref().and_then(text);
    if spelled.is_none() || spelled != text(beside) {
        return Err(UNREAD);
    }
    match &read.standing {
        Some(answer) if body_sent(sent) != answer.body_sha256 => {
            Err("what came beside it is about another text")
        }
        _ => Ok(read),
    }
}

/// The word on where the memory `sent` belongs, if one came with it.
pub(super) fn home_sent(sent: &PyValue) -> Option<Home> {
    Home::read(sent.get(BESIDE)?.get(HOME)?)
}

/// The hash of the text that came as the memory `sent`.
pub(super) fn body_sent(sent: &PyValue) -> String {
    let body = sent.get("content").and_then(|content| content.get("body"));
    let body = string(body).unwrap_or_default();
    hex(&Sha256::digest(body.as_bytes()))
}

fn read_answer(answer: &PyValue) -> Option<Answer> {
    let text = |name: &str| string(answer.get(name));
    let PyValue::Float(probability) = answer.get("probability")? else {
        return None;
    };
    Answer::of(
        *probability,
        [
            text("body_sha256")?,
            text("source")?,
            text("answered_by")?,
            text("answered")?,
        ],
    )
}

/// Take what came beside the memory `id`: `theirs`, where `ours` stood there
/// before, and `body` is the hash of the text that came. The memory, and each of the `copies` split off it, gets the last of
/// both answers that is about the text it stands at now, where that is after
/// its own.
///
/// So a memory that a conflict split keeps on both sides the answer of the
/// side whose text it is. A word on whether it holds is the memory's alone.
pub(super) fn settle(
    tx: &mut Transaction<'_>,
    (id, copies): (&str, &[String]),
    [ours, theirs]: [Beside; 2],
    body: &str,
    session: Option<&str>,
) -> Result<(), Stop> {
    if let Some(word) = &theirs.holds {
        out_of_force::settle(tx, id, word, session)?;
    }
    verdicts::settle(tx, (id, body), &theirs.verdicts, session)?;
    let known: Vec<Answer> = ours.standing.into_iter().chain(theirs.standing).collect();
    if known.is_empty() {
        return Ok(());
    }
    for id in copies.iter().map(String::as_str).chain([id]) {
        let Some(body) = super::paired::body_of(tx.connection(), id)? else {
            continue;
        };
        let body = hex(&Sha256::digest(body.as_bytes()));
        let about = known.iter().filter(|answer| answer.body_sha256 == body);
        let Some(last) = about.max_by(|a, b| a.order(b)) else {
            continue;
        };
        let own = answer(tx.connection(), id)?;
        if own.is_some_and(|own| own.order(last) != Ordering::Less) {
            continue;
        }
        let row = dict(vec![
            ("record_id", PyValue::str(id)),
            ("probability", PyValue::Float(last.probability)),
            ("body_sha256", PyValue::str(&last.body_sha256)),
            ("source", PyValue::str(&last.source)),
            ("answered_by", PyValue::str(&last.answered_by)),
            ("answered", PyValue::str(&last.answered)),
        ]);
        put_standing_row(tx, &row, session)?;
    }
    Ok(())
}

/// Put each word ([`out_of_force::put_back`]), each ruling
/// ([`verdicts::put_back`]), each home ([`homes::put_back`]) and each answer
/// that was changed
/// around the store, or taken out of it, back to what the log says of it last,
/// and take it out where the log has none. Nothing signs an
/// answer, so whatever stands here is what every other device takes: a file
/// that was written to must not say on all of them that a rule is none.
pub(super) fn put_back(
    tx: &mut Transaction<'_>,
    session: Option<&str>,
) -> Result<(), RecordWriteError> {
    homes::put_back(tx, session)?;
    out_of_force::put_back(tx, session)?;
    out_of_force::put_lacking(tx, session)?;
    verdicts::put_back(tx, session)?;
    let held = {
        let sql = "SELECT record_id, probability, body_sha256, source, answered_by, answered \
                   FROM standing";
        let mut statement = tx.connection().prepare_cached(sql)?;
        let mut rows = statement.query([])?;
        let mut held = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let cells = (0..COLUMNS.len()).map(|i| row.get_ref(i).map(cell));
            let cells: Vec<PyValue> = cells.collect::<rusqlite::Result<_>>()?;
            let row = dict(COLUMNS.into_iter().zip(cells).collect());
            held.insert(string(row.get("record_id")).unwrap_or_default(), row);
        }
        held
    };
    let mut last: BTreeMap<String, (i64, Last)> = BTreeMap::new();
    for kind in ["standing_put", "standing_delete"] {
        for (row, is_ours) in told(tx, kind)? {
            let Ok(payload) = json::loads(&cps(&row.payload)) else {
                continue;
            };
            let said = match kind {
                "standing_put" => payload.get(STANDING),
                _ => Some(&payload),
            };
            let Some(id) = said.and_then(|said| string(said.get("record_id"))) else {
                continue;
            };
            let is = match (is_ours, said) {
                (Some(false), _) => continue,
                (None, _) => Last::Untold,
                (_, Some(said)) if kind == "standing_put" => Last::Said(said.clone()),
                _ => Last::Gone,
            };
            if last.get(&id).is_none_or(|(seq, _)| *seq < row.seq) {
                last.insert(id, (row.seq, is));
            }
        }
    }
    let spelled = |row: &PyValue| {
        let of = |name: &&str| match row.get(name) {
            // The reference writes a whole number so too.
            Some(PyValue::Int(n)) if *name == "probability" => {
                n.parse().map_or(PyValue::None, PyValue::Float)
            }
            value => value.cloned().unwrap_or(PyValue::None),
        };
        json::canonical_payload(&PyValue::List(COLUMNS.iter().map(of).collect())).ok()
    };
    let ids: BTreeSet<String> = held.keys().chain(last.keys()).cloned().collect();
    for id in ids {
        let row = held.get(&id);
        match last.remove(&id).map_or(Last::Gone, |(_, is)| is) {
            Last::Untold => {}
            Last::Said(said) if row.and_then(spelled) == spelled(&said) => {}
            // One without its memory waits for nothing.
            Last::Said(_) if row.is_none() && !is_held(tx.connection(), &id)? => {}
            Last::Said(said) => {
                put_standing_row(tx, &said, session)?;
            }
            Last::Gone if row.is_none() => {}
            Last::Gone => {
                let gone = dict(vec![("record_id", PyValue::str(&id))]);
                tx.mutate_home_or_standing("standing_delete", &gone, session)?;
            }
        }
    }
    Ok(())
}

/// What the log says last of the answer about a memory.
enum Last {
    Said(PyValue),
    /// It was taken back.
    Gone,
    /// The key of that row is gone, so nobody can tell whether this store
    /// wrote it. What stands is left as it is.
    Untold,
}

/// The columns of the table `standing`.
const COLUMNS: [&str; 6] = [
    "record_id",
    "probability",
    "body_sha256",
    "source",
    "answered_by",
    "answered",
];

fn cell(value: ValueRef<'_>) -> PyValue {
    match value {
        ValueRef::Real(real) => PyValue::Float(real),
        ValueRef::Text(text) => std::str::from_utf8(text).map_or(PyValue::None, PyValue::str),
        _ => PyValue::None,
    }
}

fn string(value: Option<&PyValue>) -> Option<String> {
    match value {
        Some(PyValue::Str(text)) => unicode::to_string(text),
        _ => None,
    }
}
