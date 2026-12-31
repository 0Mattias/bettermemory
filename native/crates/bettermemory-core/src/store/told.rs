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

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, Row};

use super::writers::{py_failed, RecordWriteError};
use super::{any_text, log_row_any, LOG_SELECT};
use crate::json;
use crate::lexicon::{expand_kebab, fts_phrase, strip_stopwords, tokenize};
use crate::log::erased::ERASED_PAYLOAD;
use crate::log::LogRow;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::rows::not_telemetry;
use crate::unicode::{cps, is_word, lower};

/// `_CUT_AT`: as long as a preview gets. One of this length can end inside
/// a word.
const CUT_AT: usize = 32;

/// What a row that holds such a text has in its payload (`_QUERY`,
/// `_PHRASES`, `_SCOPES`, `_SAID`, `_PREVIEW`).
const QUERY: &str = "query\":";
const PHRASES: &str = "\"claim_phrases\":";
const SCOPES: &str = "\"scopes\":";
const SAID: &str = "\"said\":";
const PREVIEW: &str = "\"preview\":\"";

/// `_HOOK_KINDS`: the rows of the hooks, whose one text that names no memory
/// is the start of the prompt. They are most of a log's bytes.
const HOOK_KINDS: [&str; 4] = [
    "prompt_recall",
    "recall_held",
    "turn_audited",
    "session_brief",
];

const GUARD: &str = "standing_guard";
const RENAME: &str = "rename_scope";

/// `_REPLACING_DOORS`.
const REPLACING_DOORS: [&str; 3] = ["memory_write", "memory_update", "restore"];

/// What the bytes of a row's payload say of its texts (`walk`).
enum Holds<'r> {
    /// Nothing that can repeat a memory.
    Nothing,
    /// The start of a prompt, and no other text.
    Preview(&'r str),
    /// It has to be parsed to say.
    Unread,
}

fn holds<'r>(kind: &str, payload: &'r str) -> Holds<'r> {
    let mut queries = payload.match_indices(QUERY);
    let first = queries.next();
    if !HOOK_KINDS.contains(&kind)
        && (kind == GUARD
            || kind == RENAME
            || payload.contains(PHRASES)
            || (payload.contains(SAID) && (first.is_some() || payload.contains(SCOPES))))
    {
        return Holds::Unread;
    }
    let Some((at, _)) = first else {
        return Holds::Nothing;
    };
    if queries.next().is_some() || !payload[at + QUERY.len()..].starts_with('{') {
        return Holds::Unread;
    }
    let mut previews = payload.match_indices(PREVIEW);
    match (previews.next(), previews.next()) {
        (None, _) if payload.contains("\"preview\"") => Holds::Unread,
        (None, _) => Holds::Nothing,
        (Some((at, _)), None) => {
            let text = payload[at + PREVIEW.len()..].split('"').next();
            match text {
                Some(text) if !text.contains('\\') => Holds::Preview(text),
                _ => Holds::Unread,
            }
        }
        _ => Holds::Unread,
    }
}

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

/// A text column of a row of the log, as [`any_text`] reads one that is not
/// UTF-8.
fn looked_through<'r>(row: &'r Row<'_>, column: usize) -> rusqlite::Result<Cow<'r, str>> {
    let raw = row.get_ref(column)?.as_bytes_or_null().ok().flatten();
    let raw = raw.unwrap_or_default();
    Ok(std::str::from_utf8(raw).map_or_else(|_| any_text(raw).into(), Cow::from))
}

fn less(fields: &PyValue, name: &str) -> PyValue {
    let PyValue::Dict(items) = fields else {
        return fields.clone();
    };
    let name = PyValue::str(name);
    PyValue::Dict(items.iter().filter(|(k, _)| *k != name).cloned().collect())
}

/// Can `text` have a word that begins with one of `roots`? One that is not
/// plain can: the tokenizer reads some signs as another word. A word can also
/// begin inside a run of digits and letters ("kb", of "2.4KB").
fn may_say(roots: &BTreeSet<String>, text: &str) -> bool {
    let plain = text.to_ascii_lowercase().replace('_', "-");
    if !plain.is_ascii() || plain.contains(['+', '#']) || plain.contains(".net") {
        return true;
    }
    let mut before = b' ';
    for (at, byte) in plain.bytes().enumerate() {
        let begins = !before.is_ascii_alphanumeric()
            || (before.is_ascii_digit() && byte.is_ascii_lowercase());
        before = byte;
        if begins && roots.iter().any(|root| plain[at..].starts_with(root)) {
            return true;
        }
    }
    false
}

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
    /// Read from the rows that name `ids`, inside the transaction that
    /// forgets them, when no table holds them any more, and from `bodies`,
    /// what each said last: the row that put it can be damaged.
    pub(super) fn new(
        conn: &'c Connection,
        named: &[LogRow],
        ids: &BTreeSet<PyStr>,
        bodies: &[(PyStr, PyStr)],
    ) -> Result<Self, RecordWriteError> {
        let mut told = Told {
            conn,
            about: BTreeMap::new(),
            used: HashMap::new(),
            said: HashMap::new(),
            sessions: BTreeSet::new(),
            scopes: BTreeSet::new(),
        };
        for (id, body) in bodies {
            told.learn(id, body);
        }
        for row in named {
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
                Some(PyValue::Str(id)) if ids.contains(id) => id,
                _ => continue,
            };
            if row.session.is_some() {
                told.sessions.insert(row.session.clone());
            }
            let mut texts = strings_of(record.get("body"));
            texts.extend(strings_of(record.get("claims")));
            for text in texts {
                told.learn(id, text);
            }
            let scopes = strings_of(record.get("scopes")).into_iter().cloned();
            told.scopes.extend(scopes);
        }
        if !told.scopes.is_empty() {
            told.leave_held_scopes()?;
        }
        Ok(told)
    }

    fn learn(&mut self, id: &PyStr, text: &[u32]) {
        for word in content_words(text) {
            self.about.entry(word).or_default().insert(id.clone());
        }
    }

    /// `_scopes_held`: the scopes a memory or a tombstone still carries are
    /// not the forgotten ones' alone. One whose scopes can't be read holds
    /// none, or no other could be forgotten.
    fn leave_held_scopes(&mut self) -> Result<(), RecordWriteError> {
        let mut statement = self
            .conn
            .prepare("SELECT scopes_json FROM memories UNION SELECT scopes_json FROM tombstones")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let Ok(held) = json::loads(&cps(&row.get::<_, String>(0)?)) else {
                continue;
            };
            for scope in strings_of(Some(&held)) {
                self.scopes.remove(scope);
            }
        }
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

    /// `_roots`: how a word of the forgotten memories can begin in a plain
    /// text. No stem differs from its word in the first two letters, and only
    /// a three-letter one in the third ("fly", of "flies").
    fn roots(&self) -> BTreeSet<String> {
        let root = |word: &String| match word.chars().count() {
            0..=3 => word.chars().take(2).collect(),
            _ => word.chars().take(3).collect(),
        };
        self.about.keys().map(root).collect()
    }

    /// `rows`: each row that repeats one of them, less those in `skip`,
    /// with the payload it keeps. Most rows are a prompt or a search about
    /// something else. Those are passed over by the first letters of their
    /// words, unparsed.
    pub(super) fn rows(
        &mut self,
        skip: &BTreeSet<i64>,
    ) -> Result<Vec<(LogRow, String)>, RecordWriteError> {
        let mut out = Vec::new();
        if self.about.is_empty() && self.scopes.is_empty() {
            return Ok(out);
        }
        let conn = self.conn;
        for seq in self.may_repeat(skip)? {
            let row = conn
                .prepare_cached(&format!("{LOG_SELECT} WHERE seq = ?"))?
                .query_row([seq], |row| Ok(log_row_any(row)))??;
            if let Some(left) = self.payload(&row)? {
                out.push((row, left));
            }
        }
        Ok(out)
    }

    /// The rows that have to be parsed (`walk`, `Told.rows`).
    fn may_repeat(&self, skip: &BTreeSet<i64>) -> Result<Vec<i64>, RecordWriteError> {
        let roots = self.roots();
        let spelled: Vec<String> = self
            .scopes
            .iter()
            .filter_map(|scope| json::canonical_payload(&PyValue::Str(scope.clone())).ok())
            .collect();
        let mut heard: HashMap<String, bool> = HashMap::new();
        let mut out = Vec::new();
        let mut statement = self
            .conn
            .prepare("SELECT seq, kind, payload FROM log WHERE seq > 0 ORDER BY seq")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            let (kind, payload) = (looked_through(row, 1)?, looked_through(row, 2)?);
            let (kind, payload) = (kind.as_ref(), payload.as_ref());
            if skip.contains(&seq) || not_telemetry(kind) {
                continue;
            }
            let has_scope = spelled.iter().any(|scope| payload.contains(scope))
                && (payload.contains(SCOPES) || payload.contains(QUERY));
            let asked = has_scope
                || match holds(kind, payload) {
                    Holds::Nothing => false,
                    Holds::Unread => true,
                    Holds::Preview(text) => match heard.get(text) {
                        Some(may) => *may,
                        None => {
                            let may = may_say(&roots, text);
                            heard.insert(text.to_owned(), may);
                            may
                        }
                    },
                };
            if asked {
                out.push(seq);
            }
        }
        Ok(out)
    }

    /// `payload`: what `row` keeps, or None when it repeats nothing.
    fn payload(&mut self, row: &LogRow) -> Result<Option<String>, RecordWriteError> {
        let text = cps(&row.payload);
        let Ok(fields @ PyValue::Dict(_)) = json::loads(&text) else {
            // No store writes one, and nothing says which of its words is whose.
            return Ok(self.says(&text, false)?.then(|| ERASED_PAYLOAD.to_owned()));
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
