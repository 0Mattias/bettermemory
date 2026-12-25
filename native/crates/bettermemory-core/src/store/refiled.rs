//! A memory that two devices filed apart, under other scopes or with other
//! links, once they meet ([`crate::sync::filing`]).

use std::collections::BTreeSet;

use rusqlite::Connection;

use super::arrival::{check_arrival, Own};
use super::received::{Limits, Ours, Stop, Theirs};
use super::tracked::{record_in, text_or_none};
use super::writers::just_after;
use crate::json;
use crate::pyvalue::PyValue;
use crate::sync::content::{self, Outside, Record};
use crate::sync::filing::{self, Of};
use crate::sync::history::{split_id, History, Version};
use crate::sync::merge::Whose;
use crate::sync::rows::{Rows, Salt};
use crate::unicode;

/// The memory `id`, whose `text` is to stand, as it is once it is filed as
/// both devices did it ([`filing::both`]). None where that is how it stands,
/// or where no device would take it so. With it, is a label of outside input
/// that one side has about that side's words alone: what both came from had one,
/// and no link comes in from the other side?
pub(super) fn filed_as_both(
    conn: &Connection,
    id: &str,
    ours: &Ours,
    theirs: &Theirs,
    text: Whose,
    limits: Limits,
) -> Result<Option<(Record, bool)>, Stop> {
    // As this build writes both, whatever order the keys came in.
    let came = content::of(&theirs.record, theirs.outside.as_ref());
    let (stands, other) = match text {
        Whose::Ours => (&ours.content, &came),
        Whose::Theirs => (&came, &ours.content),
    };
    let labels = [None, ours.held.outside.as_ref(), theirs.outside.as_ref()];
    let sides = [&ours.content, &came];
    let was = came_from(conn, id, (ours, &theirs.rows, sides), &labels)?;
    let was = was.or_else(|| theirs.was.clone());
    // What the two did together can be no memory: it has no scope left, or
    // too much. Then the side that was filed later is right.
    for of in [Of::Both, Of::BothScopes, Of::Later] {
        let filed = filing::both(was.as_ref(), stands, other, of);
        if filed == *stands {
            return Ok(None);
        }
        if let Ok((mut record, _)) = content::read(id, &filed) {
            // Whoever read one of the two here notices by the date that the
            // memory changed. Both devices make the same of it.
            let fields = match &mut record {
                Record::Active(memory) => &mut memory.fields,
                Record::Removed(removed, _) => &mut removed.fields,
            };
            fields.updated = just_after(&fields.updated);
            if check_arrival(&record, None, limits, Own::Text).is_ok() {
                let was = was.as_ref().and_then(|was| was.get("outside"));
                let was_outside = was.is_some_and(|was| *was != PyValue::None);
                let had = links_of(stands);
                let is_new = links_of(&filed).iter().any(|link| !had.contains(link));
                return Ok(Some((record, was_outside && !is_new)));
            }
        }
    }
    Ok(None)
}

fn links_of(content: &PyValue) -> &[PyValue] {
    match content.get("links") {
        Some(PyValue::List(links)) => links,
        _ => &[],
    }
}

/// What `ours` of the memory `id` and `theirs` both came from, where one
/// version is the last that both have and the log still says it. The two say
/// `contents` now, and one that did nothing since but take out links to
/// forgotten memories says what they came from itself. `labels` are those
/// that may have stood of it as outside input.
fn came_from(
    conn: &Connection,
    id: &str,
    (ours, theirs, contents): (&Ours, &Rows, [&PyValue; 2]),
    labels: &[Option<&Outside>],
) -> rusqlite::Result<Option<PyValue>> {
    let (rows, salts, theirs_rows) = (&ours.rows, &ours.salts, theirs);
    let (ours, theirs) = (rows.history(), theirs_rows.history());
    for (rows, other, content) in [
        (rows, theirs, contents[0]),
        (theirs_rows, ours, contents[1]),
    ] {
        if rows.is_only_unlinked_since(other) {
            return Ok(Some(content.clone()));
        }
    }
    let shared = || ours.versions().filter(|version| theirs.holds(&version.id));
    let before: BTreeSet<&String> = shared().flat_map(|version| &version.parents).collect();
    let mut last = shared().filter(|version| !before.contains(&version.id));
    let mut roots = ours.versions().filter(|version| version.parents.is_empty());
    let said = match (last.next(), last.next()) {
        (Some(last), None) => ours.said_by(&last.id),
        // A copy that is held, and what it would be if it were made now. Both
        // come from the text as it was split off.
        (None, None) if !ours.split_from().is_empty() => match (roots.next(), roots.next()) {
            (Some(root), None) => root.id.as_str(),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let Some(salt) = salts.get(said) else {
        return Ok(None);
    };
    said_at(conn, id, (rows, said, *salt), labels)
}

/// What the memory `held`, a copy, came from: what the memory `of` said at the
/// version that it was split off at, where the log still says that.
pub(super) fn split_at(
    conn: &Connection,
    held: &History,
    (id, of): (&str, &Ours),
    labels: &[Option<&Outside>],
) -> rusqlite::Result<Option<PyValue>> {
    let roots = held.versions().filter(|version| version.parents.is_empty());
    let roots: Vec<&Version> = roots.collect();
    let is_root = |version: &Version| {
        roots.iter().any(|root| {
            let (copy, from) = (held.memory_id(), &root.split_from);
            split_id(copy, &version.id, root.changes, from) == root.id
        })
    };
    let Some(version) = of
        .rows
        .history()
        .versions()
        .find(|version| is_root(version))
    else {
        return Ok(None);
    };
    match of.salts.get(&version.id) {
        Some(salt) => said_at(conn, id, (&of.rows, &version.id, *salt), labels),
        None => Ok(None),
    }
}

/// What the memory `id` said at the version `said` of `rows`, of which `salt`
/// is the salt, where the log still says it.
fn said_at(
    conn: &Connection,
    id: &str,
    (rows, said, salt): (&Rows, &str, Salt),
    labels: &[Option<&Outside>],
) -> rusqlite::Result<Option<PyValue>> {
    let mut read = conn.prepare_cached(
        "SELECT payload, kind FROM log WHERE kind IN ('memory_put', 'tombstone_put') \
         AND instr(payload, ?1) > 0 ORDER BY seq DESC",
    )?;
    let mut puts = read.query([id])?;
    while let Some(put) = puts.next()? {
        let is_removed = put.get_ref(1)?.as_str_or_null().ok().flatten() == Some("tombstone_put");
        let payload = text_or_none(put)?.and_then(|text| json::loads(&unicode::cps(&text)).ok());
        let record = payload.and_then(|payload| record_in(&payload, is_removed));
        let Some(record) = record else { continue };
        let mut contents = labels.iter().map(|label| content::of(&record, *label));
        if let Some(was) = contents.find(|was| rows.says(said, salt, was)) {
            return Ok(Some(was));
        }
    }
    Ok(None)
}
