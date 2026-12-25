//! When this store last synced with each of its owner's devices, and why
//! the last try did not work. Native only.
//!
//! It is kept in `meta`, one row to a device, and says nothing another
//! device goes by: a store that lost it syncs as before. No row of the log
//! signs it, so whoever can write the file can change it. What goes by it
//! here is [`super::prune`], which such a person could do themselves.

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::exchange::Report;
use crate::json;
use crate::pyvalue::PyValue;
use crate::sync::device::PublicKey;
use crate::sync::devices::Devices;
use crate::unicode::{self, cps};

/// What a device's row of `meta` is called, before its key.
const NAME: &str = "sync_with:";

/// The row that holds this device's own key, for the reference's `doctor`,
/// which reads no device key.
const OWN: &str = "sync_own";

/// The most characters of a reason that are kept.
const MOST_WHY: usize = 500;

/// A time, as [`crate::datetime::DateTime::isoformat_utc`] writes it.
pub type When = String;

/// What is known of one other device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Met {
    /// Where `ssh` found it the last time.
    pub target: Option<String>,
    /// When an exchange with it last came to its end.
    pub at: Option<When>,
    /// Did both hold the same after that one?
    pub same: bool,
    /// The last row of this store's log that it had all of, 0 for none.
    pub has_to: i64,
    /// How many memories the limit kept here in that exchange, and there.
    pub held_back: i64,
    pub held_back_there: i64,
    /// When the last call failed, and why. None once one worked.
    pub failed: Option<(When, String)>,
}

fn row_of(met: &Met) -> PyValue {
    let or_none = |of: Option<&String>| of.map_or(PyValue::None, |of| PyValue::str(of));
    let row = [
        ("at", or_none(met.at.as_ref())),
        (
            "failed_at",
            or_none(met.failed.as_ref().map(|(when, _)| when)),
        ),
        ("has_to", PyValue::int(met.has_to.into())),
        ("held_back", PyValue::int(met.held_back.into())),
        ("held_back_there", PyValue::int(met.held_back_there.into())),
        ("same", PyValue::Bool(met.same)),
        ("target", or_none(met.target.as_ref())),
        ("why", or_none(met.failed.as_ref().map(|(_, why)| why))),
    ];
    let row = row.map(|(name, value)| (PyValue::str(name), value));
    PyValue::Dict(row.into())
}

/// What `row` says. A row that cannot be read says nothing.
fn met_of(row: &str) -> Met {
    let Ok(row) = json::loads(&cps(row)) else {
        return Met::default();
    };
    let text = |name: &str| match row.get(name) {
        Some(PyValue::Str(text)) => unicode::to_string(text),
        _ => None,
    };
    let number = |name: &str| match row.get(name) {
        Some(PyValue::Int(n)) => n.parse().unwrap_or(0),
        _ => 0,
    };
    Met {
        target: text("target"),
        at: text("at"),
        same: row.get("same") == Some(&PyValue::Bool(true)),
        has_to: number("has_to"),
        held_back: number("held_back"),
        held_back_there: number("held_back_there"),
        failed: text("failed_at").zip(text("why")),
    }
}

/// What is known of the device `key`.
pub fn with(conn: &Connection, key: PublicKey) -> rusqlite::Result<Met> {
    let row: Option<String> = conn
        .prepare_cached("SELECT value FROM meta WHERE key = ?")?
        .query_row([format!("{NAME}{}", key.to_hex())], |r| r.get(0))
        .optional()?;
    Ok(row.map_or_else(Met::default, |row| met_of(&row)))
}

/// Change what is known of the device `key`. Not inside a transaction.
fn change(
    conn: &Connection,
    key: PublicKey,
    change: impl FnOnce(&mut Met),
) -> rusqlite::Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let mut met = with(&tx, key)?;
    change(&mut met);
    let row = json::canonical_payload(&row_of(&met)).unwrap_or_default();
    tx.execute(
        "INSERT INTO meta(key, value) VALUES (?, ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![format!("{NAME}{}", key.to_hex()), row],
    )?;
    tx.commit()
}

/// Note `own` as this device's key, for the health check, which reads no key.
pub(super) fn is_own(conn: &Connection, own: PublicKey) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value WHERE value != excluded.value",
        [OWN, own.to_hex().as_str()],
    )
    .map(drop)
}

/// An exchange with the device `key` came to its end at `when`, as `report`
/// says. Both held the same with this store's log at the row `seen`, where
/// they did.
pub(super) fn ended(
    conn: &Connection,
    own: PublicKey,
    key: PublicKey,
    report: &Report,
    seen: i64,
    when: When,
) -> rusqlite::Result<()> {
    is_own(conn, own)?;
    let count = |of: &super::brake::Shown| i64::try_from(of.iter().count()).unwrap_or(i64::MAX);
    change(conn, key, |met| {
        met.at = Some(when);
        met.same = report.same;
        if report.same {
            met.has_to = seen;
        }
        met.held_back = count(&report.held_back);
        met.held_back_there = count(&report.held_back_there);
        met.failed = None;
    })
}

/// `ssh` found the device `key` at `target`.
pub(super) fn found(conn: &Connection, key: PublicKey, target: &str) -> rusqlite::Result<()> {
    change(conn, key, |met| met.target = Some(target.to_owned()))
}

/// A call to `target` failed at `when`. It is noted for each device that was
/// last found there, and for none where no device was: a word that names no
/// device is not kept.
pub(super) fn failed(
    conn: &Connection,
    devices: &Devices,
    target: &str,
    when: &When,
    why: &str,
) -> rusqlite::Result<()> {
    // On one line: `ssh` can say several.
    let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
    let why: String = why.chars().take(MOST_WHY).collect();
    for device in devices.listed() {
        if with(conn, device.key)?.target.as_deref() == Some(target) {
            change(conn, device.key, |met| {
                met.failed = Some((when.clone(), why.clone()));
            })?;
        }
    }
    Ok(())
}

/// Drop all of it: this device is on no list any more.
pub(super) fn drop_all(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM meta WHERE substr(key, 1, length(?1)) = ?1 OR key = ?2",
        [NAME, OWN],
    )
    .map(drop)
}

/// The last row of the log.
pub(super) fn last_row(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT coalesce(max(seq), 0) FROM log", [], |r| r.get(0))
}

/// The last row of the log that the versions say all of, in the exchange
/// `session` that gave each change its version when `tracked` was the last.
/// What another program wrote since has none, so the other device does not
/// hear of it in this exchange, though the two compare the same.
pub(super) fn said_to(conn: &Connection, tracked: i64, session: &str) -> rusqlite::Result<i64> {
    let last = last_row(conn)?;
    let unsaid: Option<i64> = conn.query_row(
        "SELECT min(seq) FROM log WHERE seq > ? AND kind IN ('memory_put', 'tombstone_put') \
         AND session IS NOT ?",
        params![tracked, session],
        |r| r.get(0),
    )?;
    Ok(unsaid.map_or(last, |unsaid| last.min(unsaid - 1)))
}
