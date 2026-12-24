//! What travels of a memory: all that its owner's other devices show of it
//! and nothing that is about this device alone.
//!
//! [`of`] is the one form of it, a JSON object. A version's commitment
//! ([`super::rows::Salt::commit`]) is over exactly this, so a memory has a
//! new version when, and only when, something in it changed. [`read`] takes
//! it apart on the device it reaches.
//!
//! What stays behind: the folders and the repository a memory was written
//! in, every check of it against this device's files, how often it was
//! corroborated here, and the session and the principal that wrote it.

use std::collections::BTreeSet;

use super::devices::field;
use super::rows::Unread;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{Memory, MemoryLink, RecordFields, Tombstone};
use crate::rule_line;

/// The label of a memory written in a session that had read outside
/// content, which its owner has not confirmed yet: the tools the session
/// called, and the hashes of the lines the owner typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outside {
    pub tools: Vec<PyStr>,
    pub owner_lines: BTreeSet<PyStr>,
}

impl Outside {
    /// The label with the lines `body` has, and no hash of one that only an
    /// earlier text had: a guess at it could be tested.
    pub fn of_body(&self, body: &[u32]) -> Outside {
        let mut label = self.clone();
        if !label.owner_lines.is_empty() {
            let has = line_hashes(body);
            label.owner_lines.retain(|line| has.contains(line));
        }
        label
    }
}

/// `outside_input.line_sha` of each sentence of `body`, as
/// `rule_check.rule_lines` cuts them, whether or not it is a rule.
pub fn line_hashes(body: &[u32]) -> BTreeSet<PyStr> {
    rule_line::sentences(body)
        .iter()
        .filter_map(|line| rule_line::line_sha(line))
        .collect()
}

/// A memory as it stands in a store: active, or removed and restorable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    Active(Memory),
    Removed(Tombstone, Vec<MemoryLink>),
}

impl Record {
    pub fn fields(&self) -> &RecordFields {
        match self {
            Record::Active(memory) => &memory.fields,
            Record::Removed(dead, _) => &dead.fields,
        }
    }

    pub fn is_removed(&self) -> bool {
        matches!(self, Record::Removed(..))
    }
}

const FIELDS: [&str; 9] = [
    "body",
    "category",
    "claims",
    "confidence",
    "created",
    "scopes",
    "source",
    "updated",
    "links",
];

fn dict(items: Vec<(PyValue, PyValue)>) -> PyValue {
    PyValue::Dict(items)
}

fn strings<'a>(of: impl IntoIterator<Item = &'a PyStr>) -> PyValue {
    PyValue::List(of.into_iter().cloned().map(PyValue::Str).collect())
}

/// What travels of `record`, under `outside` when that label stands.
pub fn of(record: &Record, outside: Option<&Outside>) -> PyValue {
    let (dumped, links, removed) = match record {
        Record::Active(memory) => (memory.dump(), &memory.links, PyValue::None),
        Record::Removed(dead, links) => {
            let dumped = dead.dump();
            let of = |name: &str| dumped.get(name).cloned().unwrap_or(PyValue::None);
            let removed = dict(vec![
                field("at", of("removed")),
                field("reason", of("removed_reason")),
            ]);
            (dumped, links, removed)
        }
    };
    let mut items: Vec<_> = FIELDS
        .iter()
        .filter(|name| **name != "links")
        .map(|name| field(name, dumped.get(name).cloned().unwrap_or(PyValue::None)))
        .collect();
    let actor = record.fields().actor.as_ref().map_or(PyValue::None, |a| {
        let of = |v: &Option<PyStr>| v.clone().map_or(PyValue::None, PyValue::Str);
        if a.client.is_none() && a.model.is_none() {
            return PyValue::None;
        }
        dict(vec![
            field("client", of(&a.client)),
            field("model", of(&a.model)),
        ])
    });
    let outside = outside.map_or(PyValue::None, |label| {
        let label = label.of_body(&record.fields().body);
        dict(vec![
            field("owner_lines", strings(&label.owner_lines)),
            field("tools", strings(&label.tools)),
        ])
    });
    let links = PyValue::List(links.iter().map(|l| l.dump(false)).collect());
    items.extend([
        field("actor", actor),
        field("links", links),
        field("outside", outside),
        field("removed", removed),
    ]);
    dict(items)
}

fn list_of(value: Option<&PyValue>) -> Option<Vec<PyStr>> {
    match value? {
        PyValue::List(items) => items
            .iter()
            .map(|item| match item {
                PyValue::Str(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

fn label(value: &PyValue) -> Option<Option<Outside>> {
    if *value == PyValue::None {
        return Some(None);
    }
    Some(Some(Outside {
        tools: list_of(value.get("tools"))?,
        owner_lines: list_of(value.get("owner_lines"))?.into_iter().collect(),
    }))
}

fn parsed(memory_id: &str, content: &PyValue) -> Option<(Record, Option<Outside>)> {
    let removed = content.get("removed")?;
    let mut items: Vec<_> = FIELDS
        .iter()
        .chain(&["actor"])
        .filter(|name| *removed == PyValue::None || **name != "links")
        .map(|name| Some(field(name, content.get(name)?.clone())))
        .collect::<Option<_>>()?;
    items.push(field("id", PyValue::str(memory_id)));
    let record = if *removed == PyValue::None {
        Record::Active(Memory::from_payload(&dict(items)).ok()?)
    } else {
        items.push(field("removed", removed.get("at")?.clone()));
        items.push(field("removed_reason", removed.get("reason")?.clone()));
        let dead = Tombstone::from_payload(&dict(items)).ok()?;
        let PyValue::List(links) = content.get("links")? else {
            return None;
        };
        let links = links
            .iter()
            .map(|link| MemoryLink::from_value(link).ok())
            .collect::<Option<_>>()?;
        Record::Removed(dead, links)
    };
    Some((record, label(content.get("outside")?)?))
}

/// The memory `content` says, which another device sent as the text of
/// `memory_id`. One that holds a field this build does not know, or a value
/// this build would write another way, is refused whole: what a store took
/// of it would not be what was signed.
pub fn read(memory_id: &str, content: &PyValue) -> Result<(Record, Option<Outside>), Unread> {
    let (record, outside) = parsed(memory_id, content).ok_or(Unread::Newer)?;
    // This build writes no time without a zone.
    let mut times = vec![&record.fields().created, &record.fields().updated];
    if let Record::Removed(dead, _) = &record {
        times.push(&dead.removed);
    }
    let zoned = times.iter().all(|time| time.instant_us().is_some());
    if zoned && same(&of(&record, outside.as_ref()), content) {
        Ok((record, outside))
    } else {
        Err(Unread::Newer)
    }
}

/// Equal as JSON, whatever order the keys are in.
fn same(a: &PyValue, b: &PyValue) -> bool {
    let text = |v| crate::json::canonical_payload(v).ok();
    text(a).is_some_and(|a| Some(a) == text(b))
}
