//! The newest day on which a memory was used, as it goes to the owner's other
//! devices. A memory that nobody uses stops coming up by itself
//! (`lifetimes.py`), and it must not do so on one device while it is used on
//! another.
//!
//! What renews a memory is what the reference reads (`Store.renewed_at`,
//! `lifetimes._last_day`): it was opened, a reply used it, it was checked, or
//! said again. Only the day travels, of all that the latest: not what used it,
//! nor how often. A check made elsewhere says nothing of the files here, so
//! the memory is no more verified for it.
//!
//! A day makes no version. The device that hears of one writes a `renewed` row
//! on its log, which a forget erases as any row under the memory's id. Two
//! devices compare the days of all memories as one hash, with the versions, and
//! name them only where that differs. Both leave out what no lifetime reaches
//! back to, and neither says a day after the earlier of the days their clocks
//! say ([`crate::store::exchange`]): so one that is ahead of the other, or of
//! the sun, cannot keep a memory for longer than a use today would.

use std::collections::BTreeMap;

use rusqlite::Connection;

use super::tx::Transaction;
use super::write::WriteError;
use crate::datetime::DateTime;
use crate::json;
use crate::pyvalue::PyValue;
use crate::records::is_valid_ulid;
use crate::unicode::{self, cps};

/// The row of the log that says that a memory was used elsewhere.
pub(super) const RENEWED: &str = "renewed";

/// The most memories whose days are told: those that were used last.
const MOST_USED: usize = 50_000;

/// The longest lifetime (`lifetimes.FACT_DAYS`). A use before that is no
/// reason for a memory to come up, so it is not told.
pub const MOST_DAYS: i128 = 90;

const DAY_US: i128 = 86_400_000_000;

/// The day each memory was used last, by its id: `YYYY-MM-DD`, in UTC.
pub type Days = BTreeMap<String, String>;

/// The day `at` is in.
pub(super) fn day_of(at: &DateTime) -> String {
    at.isoformat_utc().chars().take(10).collect()
}

/// `text` as a time, where it is a day as [`day_of`] writes it.
fn start_of(text: &str) -> Option<DateTime> {
    let is_day = text.len() == 10 && text.is_ascii();
    let start = DateTime::from_isoformat(&cps(&format!("{text}T00:00:00+00:00")));
    start.ok().filter(|at| is_day && day_of(at) == text)
}

/// The day of a time in a column or a row of the log.
fn day_in(text: &str) -> Option<String> {
    // Nearly all of them are written so.
    let is_utc = text.ends_with('Z') || text.ends_with("+00:00");
    match text.get(..10).filter(|_| is_utc) {
        Some(day) => Some(day.to_owned()),
        None => {
            let at = DateTime::from_isoformat(&cps(text)).ok()?;
            Some(day_of(&at.assume_utc()))
        }
    }
}

/// The first day that counts on the day `until`.
fn first(until: &str) -> Option<String> {
    let start = start_of(until)?;
    let first = start.minus_micros(MOST_DAYS * DAY_US).ok()?;
    Some(day_of(&first))
}

/// The day each active memory was used last, as it is said on the day `until`:
/// none after that, none that counts no more, and none that is no later than the
/// memory's last change, which every device knows.
pub fn days(conn: &Connection, until: &str) -> rusqlite::Result<Days> {
    let Some(first) = first(until) else {
        return Ok(Days::new());
    };
    let counts = |day: &String| *day >= first;
    let mut newest = Days::new();
    let mut add = |id: String, day: Option<String>| {
        if let Some(day) = day.filter(counts) {
            let last = newest.entry(id).or_default();
            if *last < day {
                *last = day;
            }
        }
    };
    // The text of a time begins with its day, at most one off where it is not
    // in UTC.
    let before = start_of(&first).and_then(|at| at.minus_micros(DAY_US).ok());
    let before = before.map_or_else(|| first.clone(), |at| day_of(&at));
    let mut statement = conn.prepare_cached(
        "SELECT ts, CASE kind WHEN 'use' THEN payload ELSE json_extract(payload, '$.id') END, \
         CASE kind WHEN 'renewed' THEN json_extract(payload, '$.day') END, kind FROM log \
         WHERE kind IN ('show', 'use', 'renewed') AND seq > 0 AND ts >= ? \
         AND json_valid(payload) AND (kind != 'use' OR (json_extract(payload, '$.outcome') \
         IN ('applied', 'corrected') AND json_type(payload, '$.auto') IS NOT 'true'))",
    )?;
    let mut rows = statement.query([&before])?;
    while let Some(row) = rows.next()? {
        let text = |i: usize| row.get::<_, String>(i).ok();
        let (Some(ts), Some(of), Some(kind)) = (text(0), text(1), text(3)) else {
            continue;
        };
        match kind.as_str() {
            "use" => {
                let day = day_in(&ts);
                for id in used_by(&of) {
                    add(id, day.clone());
                }
            }
            RENEWED => add(of, text(2).filter(|day| start_of(day).is_some())),
            _ => add(of, day_in(&ts)),
        }
    }
    let mut out = Days::new();
    let mut statement = conn
        .prepare_cached("SELECT id, updated, last_verified_at, last_corroborated FROM memories")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let text = |i: usize| row.get::<_, Option<String>>(i).ok().flatten();
        let on_it = [text(2), text(3)].into_iter().flatten();
        let on_it = on_it.filter_map(|at| day_in(&at)).filter(counts);
        let Some(day) = on_it.chain(newest.remove(&id)).max() else {
            continue;
        };
        let day = day.min(until.to_owned());
        let changed = text(1).and_then(|at| day_in(&at));
        // What is no day was not written by this store.
        if changed.is_none_or(|changed| changed < day) && start_of(&day).is_some() {
            out.insert(id, day);
        }
    }
    if out.len() > MOST_USED {
        let mut last: Vec<(String, String)> = out.into_iter().map(|(id, day)| (day, id)).collect();
        last.sort_unstable_by(|a, b| b.cmp(a));
        last.truncate(MOST_USED);
        out = last.into_iter().map(|(day, id)| (id, day)).collect();
    }
    Ok(out)
}

/// The memories that a `use` row names.
fn used_by(payload: &str) -> Vec<String> {
    let Ok(said) = json::loads(&cps(payload)) else {
        return Vec::new();
    };
    // `fields.get("ids") or fields.get("memory_ids")`.
    let list = |name: &str| match said.get(name) {
        Some(PyValue::List(ids)) if !ids.is_empty() => Some(ids.clone()),
        _ => None,
    };
    let ids = list("ids").or_else(|| list("memory_ids"));
    let text = |id: &PyValue| match id {
        PyValue::Str(id) => unicode::to_string(id),
        _ => None,
    };
    ids.unwrap_or_default().iter().filter_map(text).collect()
}

/// `days` as they are sent.
pub(super) fn sent(days: &Days) -> PyValue {
    let of = |(id, day): (&String, &String)| (PyValue::str(id), PyValue::str(day));
    PyValue::Dict(days.iter().map(of).collect())
}

/// What [`sent`] sent, on a day on which both devices said none after `until`.
/// None for anything else.
pub(super) fn read(sent: &PyValue, until: &str) -> Option<Days> {
    let PyValue::Dict(all) = sent else {
        return None;
    };
    let first = first(until)?;
    let text = |of: &PyValue| match of {
        PyValue::Str(text) => unicode::to_string(text),
        _ => None,
    };
    let one = |(id, day): &(PyValue, PyValue)| {
        let id = text(id).filter(|id| is_valid_ulid(&cps(id)))?;
        let day = text(day).filter(|day| start_of(day).is_some())?;
        (first.as_str() <= day.as_str() && day.as_str() <= until).then_some((id, day))
    };
    let days: Days = all.iter().map(one).collect::<Option<_>>()?;
    (days.len() == all.len() && all.len() <= MOST_USED).then_some(days)
}

/// Is `text` a day as two devices tell each other what their clocks say?
pub(super) fn is_day(text: &str) -> bool {
    first(text).is_some()
}

/// Those of `theirs` that are later than what is known in `ours`.
pub(super) fn later(theirs: &Days, ours: &Days) -> Days {
    let is_later = |(id, day): &(&String, &String)| ours.get(*id).is_none_or(|own| own < *day);
    let later = theirs.iter().filter(is_later);
    later.map(|(id, day)| (id.clone(), day.clone())).collect()
}

/// Write down the days in `theirs` that are later than what is known here, of
/// memories that are active here. None is after this device's own today.
pub(super) fn take(
    tx: &mut Transaction<'_>,
    theirs: &Days,
    session: Option<&str>,
) -> Result<(), WriteError> {
    if theirs.is_empty() {
        return Ok(());
    }
    let today = day_of(&tx.wall_now()?);
    let ours = days(tx.connection(), &today)?;
    for (id, day) in later(theirs, &ours) {
        let day = day.min(today.clone());
        if ours.get(&id).is_some_and(|own| *own >= day)
            || !super::paired::is_active(tx.connection(), &id)?
        {
            continue;
        }
        let row = [("id", PyValue::str(&id)), ("day", PyValue::str(&day))];
        tx.append_control(RENEWED, &super::paired::dict(row.into()), session)?;
    }
    Ok(())
}
