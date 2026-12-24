//! The outside-input label as the rule check reads it (`outside_input.py`
//! 262-308): `Label`, `fold` and `withheld`
//! (`Store.outside_withheld`) over the store's log.

use std::collections::{BTreeSet, HashSet};

use rusqlite::Connection;

use crate::datetime::DateTime;
use crate::outside_input::{CONFIRMED_KIND, LABEL_KIND, MAX_TOOLS};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::event_reads::{events_of_kinds, EventReadError};
use crate::unicode::cps;

/// `Label`: the tools a record's newest label row names and the rule
/// lines (by `line_sha`) the user typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Label {
    pub tools: Vec<PyStr>,
    pub owner_lines: BTreeSet<PyStr>,
}

fn str_list(value: Option<&PyValue>) -> Vec<PyStr> {
    match value {
        Some(PyValue::List(items)) => items
            .iter()
            .filter_map(|v| match v {
                PyValue::Str(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `fold(rows, ids)`: the labels the rows leave standing, in the order
/// the reference's dict keeps them.
pub fn fold(rows: &[PyValue], ids: Option<&[PyStr]>) -> Vec<(PyStr, Label)> {
    let wanted: Option<HashSet<&PyStr>> = ids.map(|i| i.iter().collect());
    let mut out: Vec<(PyStr, Label)> = Vec::new();
    for row in rows {
        let Some(PyValue::Str(rid)) = row.get("id") else {
            continue;
        };
        if wanted.as_ref().is_some_and(|w| !w.contains(rid)) {
            continue;
        }
        match row.get("kind") {
            Some(PyValue::Str(k)) if *k == cps(LABEL_KIND) => {
                let mut tools = str_list(row.get("tools"));
                tools.truncate(MAX_TOOLS);
                let label = Label {
                    tools,
                    owner_lines: str_list(row.get("owner_lines")).into_iter().collect(),
                };
                match out.iter_mut().find(|(id, _)| id == rid) {
                    Some(slot) => slot.1 = label,
                    None => out.push((rid.clone(), label)),
                }
            }
            Some(PyValue::Str(k)) if *k == cps(CONFIRMED_KIND) => {
                out.retain(|(id, _)| id != rid);
            }
            _ => {}
        }
    }
    out
}

/// `withheld(store, ids)`: the records of `ids` whose label stands.
pub fn withheld(
    conn: &Connection,
    ids: &[PyStr],
    local_offset: &dyn Fn(&DateTime) -> Option<i32>,
) -> Result<Vec<(PyStr, Label)>, EventReadError> {
    let mut wanted: Vec<PyStr> = Vec::new();
    for id in ids {
        if !wanted.contains(id) {
            wanted.push(id.clone());
        }
    }
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let epoch =
        DateTime::from_isoformat(&cps("1970-01-01T00:00:00+00:00")).expect("the epoch parses");
    let kinds = [cps(LABEL_KIND), cps(CONFIRMED_KIND)];
    let read = events_of_kinds(conn, &kinds, &epoch, Some(&wanted), local_offset);
    if let Some(e) = read.error {
        return Err(e);
    }
    Ok(fold(&read.items, Some(&wanted)))
}
