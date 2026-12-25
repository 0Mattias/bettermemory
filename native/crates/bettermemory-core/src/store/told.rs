//! The log's rows that repeat a forgotten memory and don't name it
//! (`erasure_told.py`).
//!
//! [`crate::erasure::erased_payload`] clears every row that names a memory
//! by its id. Its words also stand in rows written before it had one: the
//! start of the prompt that stated it, a search that found nothing, a
//! refused write, and a guard row of an earlier build. [`Told`] finds them
//! by their words. A text is about a forgotten memory when it shares two
//! content words with it, or one that no memory left in the store uses, or
//! every content word it has.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::{params_from_iter, Connection, OptionalExtension};

use super::home::truthy;
use super::writers::{py_failed, RecordWriteError};
use super::{log_row, LOG_SELECT};
use crate::json;
use crate::lexicon::{expand_kebab, fts_phrase, strip_stopwords, tokenize};
use crate::log::LogRow;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::rows::not_telemetry;
use crate::unicode::{cps, is_word, lower};

/// `_CUT_AT`: as long as a preview gets. One of this length can end inside
/// a word.
const CUT_AT: usize = 32;

/// `_MARKS`: what a row that holds such a text has in its payload.
const MARKS: [&str; 3] = ["query\":", "\"claim_phrases\":", "\"scopes\":"];

const GUARD: &str = "standing_guard";
pub(super) const RENAME: &str = "rename_scope";

/// `_REPLACING_DOORS`.
const REPLACING_DOORS: [&str; 3] = ["memory_write", "memory_update", "restore"];

/// `content_words`.
fn content_words(text: &[u32]) -> Vec<String> {
    strip_stopwords(&expand_kebab(&tokenize(text)))
}

/// `_strings`: every text in `value`, at any depth, in no order. A damaged
/// record can be nested deeper than calls can go.
fn strings_of(value: Option<&PyValue>) -> Vec<&PyStr> {
    let mut out = Vec::new();
    let mut left: Vec<&PyValue> = value.into_iter().collect();
    while let Some(value) = left.pop() {
        match value {
            PyValue::Str(text) => out.push(text),
            PyValue::List(items) => left.extend(items),
            PyValue::Dict(items) => left.extend(items.iter().map(|(_, item)| item)),
            _ => {}
        }
    }
    out
}

fn less(fields: &PyValue, name: &str) -> PyValue {
    let PyValue::Dict(items) = fields else {
        return fields.clone();
    };
    let name = PyValue::str(name);
    PyValue::Dict(items.iter().filter(|(k, _)| *k != name).cloned().collect())
}

/// The ids whose texts are forgotten, each with the one text of it that is not.
pub(super) type Stays = BTreeMap<PyStr, Option<PyStr>>;

/// `Told`: what the forgotten memories said, and whether another text says
/// it again.
pub(super) struct Told<'c> {
    conn: &'c Connection,
    about: BTreeMap<String, BTreeSet<PyStr>>,
    used: HashMap<String, bool>,
    said: HashMap<PyStr, bool>,
    sessions: BTreeSet<Option<String>>,
    scopes: BTreeSet<PyStr>,
}

impl<'c> Told<'c> {
    /// Read from rows, each lot with the ids whose texts there are forgotten
    /// and the one text of each that is not, inside the transaction that
    /// forgets them, when no table holds the others any more.
    pub(super) fn new(
        conn: &'c Connection,
        lots: &[(&Vec<LogRow>, Stays)],
    ) -> Result<Self, RecordWriteError> {
        let mut told = Told {
            conn,
            about: BTreeMap::new(),
            used: HashMap::new(),
            said: HashMap::new(),
            sessions: BTreeSet::new(),
            scopes: BTreeSet::new(),
        };
        let named = lots
            .iter()
            .flat_map(|(rows, ids)| rows.iter().map(move |row| (row, ids)));
        for (row, ids) in named {
            let key = match row.kind.as_str() {
                "memory_put" => "memory",
                "tombstone_put" => "tombstone",
                _ => continue,
            };
            let Ok(fields) = json::loads(&cps(&row.payload)) else {
                continue;
            };
            let Some(record) = fields.get(key) else {
                continue;
            };
            let id = match record.get("id") {
                Some(PyValue::Str(id)) if ids.contains_key(id) => id,
                _ => continue,
            };
            // A check or a scope puts the text that stands again.
            if let (Some(Some(stays)), Some(PyValue::Str(body))) = (ids.get(id), record.get("body"))
            {
                if stays == body {
                    continue;
                }
            }
            if row.session.is_some() {
                told.sessions.insert(row.session.clone());
            }
            let mut texts = strings_of(record.get("body"));
            texts.extend(strings_of(record.get("claims")));
            for word in texts.into_iter().flat_map(|text| content_words(text)) {
                told.about.entry(word).or_default().insert(id.clone());
            }
            let scopes = strings_of(record.get("scopes")).into_iter().cloned();
            told.scopes.extend(scopes);
        }
        if !told.scopes.is_empty() {
            told.leave_held_scopes()?;
        }
        Ok(told)
    }

    /// `_scopes_held`: the scopes a memory or a tombstone still carries are
    /// not the forgotten ones' alone. One whose scopes can't be read holds
    /// none, or no other could be forgotten.
    fn leave_held_scopes(&mut self) -> Result<(), RecordWriteError> {
        each_held_scope(self.conn, |scope| {
            self.scopes.remove(scope);
        })?;
        Ok(())
    }

    /// `_is_used`: does a memory left in the store use `word`?
    fn is_used(&mut self, word: &str) -> rusqlite::Result<bool> {
        if let Some(used) = self.used.get(word) {
            return Ok(*used);
        }
        let found = self
            .conn
            .prepare_cached("SELECT 1 FROM memories_fts WHERE memories_fts MATCH ? LIMIT 1")?
            .query_row([format!("body_fts : {}", fts_phrase(word))], |_| Ok(()))
            .optional()?;
        self.used.insert(word.to_owned(), found.is_some());
        Ok(found.is_some())
    }

    /// `says`: is `text` about one of the forgotten memories?
    fn says(&mut self, text: &PyStr, cut: bool) -> rusqlite::Result<bool> {
        if let Some(says) = self.said.get(text) {
            return Ok(*says);
        }
        let says = self.reads(text, cut)?;
        self.said.insert(text.clone(), says);
        Ok(says)
    }

    fn reads(&mut self, text: &[u32], cut: bool) -> rusqlite::Result<bool> {
        let last = text.iter().rev().take_while(|cp| cut && is_word(**cp));
        let (rest, piece) = text.split_at(text.len() - last.count());
        let words: BTreeSet<String> = content_words(rest).into_iter().collect();
        let whole = words.len();
        let mut words: Vec<Vec<String>> = words.into_iter().map(|word| vec![word]).collect();
        let piece = lower(piece);
        if piece.len() >= 3 {
            // One word, which any word that begins so can be. They are kept as
            // stems, and the text can be cut behind one: "invoic|es".
            let begins = |word: &&String| {
                let stem = cps(word);
                stem.starts_with(&piece)
                    || (stem.len() > 3 && piece.starts_with(&stem) && piece.len() - stem.len() < 4)
            };
            words.push(self.about.keys().filter(begins).cloned().collect());
        }
        let mut shared: BTreeMap<PyStr, usize> = BTreeMap::new();
        let mut own: BTreeSet<PyStr> = BTreeSet::new();
        for spellings in words {
            let mut about: BTreeSet<PyStr> = BTreeSet::new();
            for word in &spellings {
                let Some(holders) = self.about.get(word).cloned() else {
                    continue;
                };
                if !self.is_used(word)? {
                    own.extend(holders.iter().cloned());
                }
                about.extend(holders);
            }
            for id in about {
                *shared.entry(id).or_default() += 1;
            }
        }
        Ok(shared
            .iter()
            .any(|(id, count)| *count >= 2 || *count >= whole || own.contains(id)))
    }

    /// `rows`: each row that repeats one of them, less those in `skip`,
    /// with the payload it keeps.
    pub(super) fn rows(
        &mut self,
        skip: &BTreeSet<i64>,
    ) -> Result<Vec<(LogRow, String)>, RecordWriteError> {
        let mut out = Vec::new();
        if self.about.is_empty() && self.scopes.is_empty() {
            return Ok(out);
        }
        let conn = self.conn;
        let mut statement = conn.prepare(&format!(
            "{LOG_SELECT} WHERE seq > 0 AND ({} OR kind IN (?, ?)) ORDER BY seq",
            MARKS.map(|_| "instr(payload, ?) > 0").join(" OR ")
        ))?;
        let asked = MARKS.iter().chain(&[GUARD, RENAME]);
        let mut rows = statement.query(params_from_iter(asked))?;
        while let Some(row) = rows.next()? {
            let row = log_row(row)?;
            if skip.contains(&row.seq) || not_telemetry(&row.kind) {
                continue;
            }
            if let Some(left) = self.payload(&row)? {
                out.push((row, left));
            }
        }
        Ok(out)
    }

    /// `payload`: what `row` keeps, or None when it repeats nothing.
    fn payload(&mut self, row: &LogRow) -> Result<Option<String>, RecordWriteError> {
        let Ok(fields @ PyValue::Dict(_)) = json::loads(&cps(&row.payload)) else {
            return Ok(None);
        };
        let PyValue::Dict(items) = &fields else {
            return Ok(None);
        };
        let (mut kept, mut went) = (Vec::with_capacity(items.len()), false);
        for (key, value) in items {
            let name = match key {
                PyValue::Str(name) => crate::unicode::to_string(name).unwrap_or_default(),
                _ => String::new(),
            };
            if self.goes(&name, value, row, &fields)? {
                went = true;
                continue;
            }
            let less = match name.as_str() {
                "probe_query" | "query" => match value.get("preview") {
                    Some(PyValue::Str(preview))
                        if self.says(preview, preview.len() >= CUT_AT)? =>
                    {
                        Some(less(value, "preview"))
                    }
                    _ => None,
                },
                "review_answers" => match self.any(value.get("said"))? {
                    true => Some(less(value, "said")),
                    false => None,
                },
                "scopes" => self.less_scopes(value),
                _ => None,
            };
            went |= less.is_some();
            kept.push((key.clone(), less.unwrap_or_else(|| value.clone())));
        }
        went.then(|| json::canonical_payload(&PyValue::Dict(kept)).map_err(py_failed))
            .transpose()
    }

    fn less_scopes(&self, value: &PyValue) -> Option<PyValue> {
        let PyValue::List(items) = value else {
            return None;
        };
        let forgotten = |item: &PyValue| matches!(item, PyValue::Str(s) if self.scopes.contains(s));
        if !items.iter().any(forgotten) {
            return None;
        }
        let kept = items.iter().filter(|item| !forgotten(item)).cloned();
        Some(PyValue::List(kept.collect()))
    }

    fn any(&mut self, value: Option<&PyValue>) -> rusqlite::Result<bool> {
        for text in strings_of(value) {
            if self.says(text, false)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `_goes`: does the field `name` of `row` go whole?
    fn goes(
        &mut self,
        name: &str,
        value: &PyValue,
        row: &LogRow,
        fields: &PyValue,
    ) -> rusqlite::Result<bool> {
        let is_scope = matches!(value, PyValue::Str(s) if self.scopes.contains(s));
        match name {
            "claim_phrases" | "probe_query" | "query" => {
                Ok(!matches!(value, PyValue::Dict(_)) && self.any(Some(value))?)
            }
            "key" => Ok(is_scope),
            "old" | "new" if row.kind == RENAME => Ok(is_scope),
            "said" if row.kind == GUARD => {
                let replacing = match fields.get("door") {
                    Some(door) => REPLACING_DOORS.iter().any(|d| *door == PyValue::str(d)),
                    None => false,
                };
                let here =
                    replacing && fields.get("by").is_none() && self.sessions.contains(&row.session);
                Ok(here && self.any(Some(value))?)
            }
            _ => Ok(false),
        }
    }
}

/// Each scope that a memory or a tombstone carries. One whose scopes can't be
/// read holds none.
fn each_held_scope(conn: &Connection, mut told: impl FnMut(&PyStr)) -> rusqlite::Result<()> {
    let mut statement =
        conn.prepare("SELECT scopes_json FROM memories UNION SELECT scopes_json FROM tombstones")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        if let Ok(held) = json::loads(&cps(&row.get::<_, String>(0)?)) {
            strings_of(Some(&held)).into_iter().for_each(&mut told);
        }
    }
    Ok(())
}

/// `without_gone_names`: the event of a rename less both names, or None where
/// it keeps them. They go where it renamed a scope and no memory or tombstone
/// carries the new one any more: what it renamed was forgotten before the
/// event was written.
pub(super) fn without_gone_names(
    conn: &Connection,
    payload: &PyValue,
) -> rusqlite::Result<Option<PyValue>> {
    let did = ["active_count", "tombstoned_count"].map(|name| payload.get(name));
    let (PyValue::Dict(items), true) = (payload, did.into_iter().flatten().any(truthy)) else {
        return Ok(None);
    };
    let new = match payload.get("new") {
        Some(PyValue::Str(new)) => Some(new),
        _ => None,
    };
    let mut is_held = false;
    each_held_scope(conn, |scope| is_held |= Some(scope) == new)?;
    if is_held {
        return Ok(None);
    }
    let names = ["old", "new"].map(PyValue::str);
    let mut items = items.clone();
    items.retain(|(name, _)| !names.contains(name));
    Ok(Some(PyValue::Dict(items)))
}
