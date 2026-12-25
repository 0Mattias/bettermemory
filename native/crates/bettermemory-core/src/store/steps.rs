//! The store's numbered schema steps and the runner a writing open runs
//! (`store_steps.py` 82-274 and 360-401), with the barrier
//! `store_upgrade.quiescent` (51-67) takes while a writer older than
//! revision 5 could still hold the store.
//!
//! Every step is additive: its `apply` (`store::schema`) adds what a store
//! lacks in a write transaction of its own, and the runner records the step
//! in meta after it, in a second transaction, read again under the lock.
//! `_run_with_backup`'s branch (a step that is not additive, after a backup
//! bundle) is not ported: no step reaches it, and its arm declines. The
//! README's "The schema steps at the writing open" says where the open runs
//! them and why.

use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::Connection;

use super::create::{Provider, System};
use super::open::OpenError;
use super::restore_lock::{self, HoldError};
use super::schema::{self, StepError};
use super::upgrade::{self, UpgradeError, TRANSACTION_WRITER_REVISION};
use super::versions::{legacy_text, path_text};
use super::{sql_value, sqlite_text_error, StoreVersionError};
use crate::json::{self, DumpOptions, LoadError};
use crate::printable::quoted;
use crate::pyvalue::PyValue;
use crate::unicode::cps;

/// `SCHEMA_STEPS_KEY`: meta's list of the steps the runner applied.
pub const SCHEMA_STEPS_KEY: &str = "schema_steps";
const REVISION: &str = "schema_revision";
const MIN_READER: &str = "min_reader_revision";
const MIN_WRITER: &str = "min_writer_revision";

/// Which of `store_schema`'s steps a [`Step`] applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Apply {
    MembershipTables,
    ReturnedMarks,
    ProposalsIndex,
    PathTargets,
    SessionIndex,
    /// The revision is all the step records (`_nothing_to_add`).
    Nothing,
}

/// `Step`: one numbered change; `reader` and `writer` are the minimums a
/// store needs once it has run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub number: i64,
    pub name: &'static str,
    pub additive: bool,
    pub reader: i64,
    pub writer: i64,
    pub apply: Apply,
}

const fn step(number: i64, name: &'static str, writer: i64, apply: Apply) -> Step {
    Step {
        number,
        name,
        additive: true,
        reader: 1,
        writer,
        apply,
    }
}

/// `STEPS` (`store_steps.py`), in order, numbered from 1.
pub const STEPS: [Step; 9] = [
    step(
        1,
        "the membership tables and the additive indexes",
        1,
        Apply::MembershipTables,
    ),
    step(
        2,
        "the returned marks of records back in force",
        2,
        Apply::ReturnedMarks,
    ),
    step(
        3,
        "the index of the questions by state and kind",
        2,
        Apply::ProposalsIndex,
    ),
    step(
        4,
        "the canonical targets of explicit path attestations",
        2,
        Apply::PathTargets,
    ),
    step(
        5,
        "the exact native strings of membership rows",
        5,
        Apply::MembershipTables,
    ),
    step(
        6,
        "the index of the log's rows by session",
        5,
        Apply::SessionIndex,
    ),
    // It numbers the `erased` rows a forget writes (`store::forget`): the
    // minimums stay at 1 and 5 until a store holds one.
    step(
        7,
        "the erased rows of forgotten memories",
        5,
        Apply::Nothing,
    ),
    // The tables of sync, empty until a device is paired, which raises the
    // minimums to 8.
    step(
        8,
        "the devices, versions and forgets of sync",
        5,
        Apply::MembershipTables,
    ),
    // It numbers the fields no column holds (`records::SIGNED_ONLY_FIELDS`),
    // which an earlier build passes over when it reads.
    step(
        9,
        "what a record says in its signed row alone",
        5,
        Apply::Nothing,
    ),
];

/// `_whole`: ASCII digits, at most nine of them, else 0.
pub fn whole(raw: Option<&str>) -> i64 {
    match raw {
        Some(t) if !t.is_empty() && t.len() <= 9 && t.bytes().all(|b| b.is_ascii_digit()) => {
            t.parse().unwrap_or(0)
        }
        _ => 0,
    }
}

fn get<'a>(meta: &'a [(String, String)], key: &str) -> Option<&'a str> {
    meta.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn set(meta: &mut Vec<(String, String)>, key: &str, value: &str) {
    match meta.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => value.clone_into(&mut slot.1),
        None => meta.push((key.to_owned(), value.to_owned())),
    }
}

/// `_step_entries`: the list meta holds; any text `json.loads` refuses
/// with ValueError, or a value that is not a list, reads as none.
/// RecursionError is not caught (Linear ENG-306): it leaves the open.
pub fn step_entries(raw: Option<&str>) -> Result<Vec<PyValue>, OpenError> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let text = cps(raw);
    match json::loads_detailed(&text) {
        Ok(mut value) => Ok(match &mut value {
            PyValue::List(items) => std::mem::take(items),
            _ => Vec::new(),
        }),
        Err(LoadError::Recursion) => Err(OpenError::Recursion {
            text: json::reading_recursion_message(&text),
            logged: Vec::new(),
        }),
        Err(_) => Ok(Vec::new()),
    }
}

/// Why a step's record stopped: an `OperationalError` (the step stays
/// pending, its text logged), or what the reference lets through.
enum Failed {
    Operational(String),
    Raised(OpenError),
}

fn sqlite(e: rusqlite::Error) -> Failed {
    match upgrade::sqlite_class(&e) {
        "OperationalError" => Failed::Operational(e.to_string()),
        _ => Failed::Raised(OpenError::Sqlite(e)),
    }
}

/// `_read_versions`, each key and value read with `str()`; a text that is
/// not UTF-8 is sqlite3's OperationalError, worded as sqlite3 words it.
fn read_versions(conn: &Connection) -> Result<Vec<(String, String)>, Failed> {
    let mut statement = conn
        .prepare("SELECT key, value FROM meta WHERE key IN (?, ?, ?, ?)")
        .map_err(sqlite)?;
    let mut rows = statement
        .query([REVISION, MIN_READER, MIN_WRITER, SCHEMA_STEPS_KEY])
        .map_err(sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(sqlite)? {
        let text = |i: usize, column: &str| -> Result<String, Failed> {
            let v = row.get_ref(i).map_err(sqlite)?;
            sql_value(v).map(|v| v.py_str()).map_err(|_| {
                Failed::Operational(match v {
                    ValueRef::Text(raw) => sqlite_text_error(column, raw),
                    _ => "Could not decode to UTF-8".to_owned(),
                })
            })
        };
        let (key, value) = (text(0, "key")?, text(1, "value")?);
        set(&mut out, &key, &value);
    }
    Ok(out)
}

/// `_record`: the revision raised to the step's number, each minimum to
/// the step's, never lowered, and an entry appended to `schema_steps`
/// (`json.dumps(entries, sort_keys=True)`), upserted in that order. Meta
/// gains what was written.
fn record(
    conn: &Connection,
    meta: &mut Vec<(String, String)>,
    step: &Step,
    current: &[(String, String)],
    provider: &mut dyn Provider,
) -> Result<(), Failed> {
    let mut entries = step_entries(get(current, SCHEMA_STEPS_KEY)).map_err(Failed::Raised)?;
    let applied = provider.wall_now().map_err(|error| {
        Failed::Raised(OpenError::Io {
            step: "read the clock",
            error,
        })
    })?;
    let entry = |k: &str, v: PyValue| (PyValue::str(k), v);
    entries.push(PyValue::Dict(vec![
        entry("step", PyValue::int(step.number.into())),
        entry("name", PyValue::str(step.name)),
        entry("applied", PyValue::str(&applied.isoformat_utc())),
        entry("by", PyValue::str(&provider.engine_version())),
        entry("backup", PyValue::None),
    ]));
    let dumped =
        json::dumps(&PyValue::List(entries), DumpOptions::SORTED_ASCII_SPACED).map_err(|e| {
            Failed::Raised(OpenError::Raised {
                class: e.name(),
                message: Vec::new(),
            })
        })?;
    let raised = |key, floor: i64| whole(get(current, key)).max(floor).to_string();
    let values = [
        (REVISION, raised(REVISION, step.number)),
        (MIN_READER, raised(MIN_READER, step.reader)),
        (MIN_WRITER, raised(MIN_WRITER, step.writer)),
        (SCHEMA_STEPS_KEY, json::utf8_text(&dumped)),
    ];
    let mut upsert = conn
        .prepare(
            "INSERT INTO meta(key, value) VALUES (?, ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .map_err(sqlite)?;
    for (key, value) in &values {
        upsert.execute([key, value.as_str()]).map_err(sqlite)?;
    }
    for (key, value) in &values {
        set(meta, key, value);
    }
    Ok(())
}

/// What a step raised, as the open raises it.
pub(super) fn step_failure(e: StepError) -> OpenError {
    match e {
        StepError::Sqlite { class, message } => OpenError::Raised {
            class,
            message: cps(&message),
        },
        StepError::Mint(error) => OpenError::Io {
            step: "draw the membership store id",
            error,
        },
        StepError::NoStoreId => OpenError::Raised {
            class: "TypeError",
            message: cps("'NoneType' object is not subscriptable"),
        },
        StepError::Read(e) => e.into(),
    }
}

/// The step's `apply`, its read-only warnings pushed onto `logged`.
fn apply(
    conn: &Connection,
    shown: &str,
    meta: &mut Vec<(String, String)>,
    step: &Step,
    provider: &mut dyn Provider,
    logged: &mut Vec<String>,
) -> Result<(), OpenError> {
    let (warnings, out) = match step.apply {
        Apply::MembershipTables => {
            match schema::add_membership_tables(conn, shown, meta, provider) {
                Ok(w) => (w.into_iter().collect(), Ok(())),
                Err(e) => (Vec::new(), Err(e)),
            }
        }
        Apply::ReturnedMarks => schema::add_returned_marks(conn, shown, meta, provider),
        Apply::ProposalsIndex => schema::add_proposals_index(conn, shown, meta, provider),
        Apply::PathTargets => {
            schema::add_path_targets(conn, shown);
            (Vec::new(), Ok(()))
        }
        Apply::SessionIndex => match schema::add_session_index(conn, shown) {
            Ok(w) => (w.into_iter().collect(), Ok(())),
            Err(e) => (Vec::new(), Err(e)),
        },
        Apply::Nothing => (Vec::new(), Ok(())),
    };
    logged.extend(warnings);
    out.map_err(step_failure)
}

/// `_run_additive`: the step applied, then recorded in a transaction of
/// its own when the stored revision, read again under the lock, is below
/// it. False when an OperationalError stopped the record (logged at info):
/// the step stays pending and the runner stops.
fn run_additive(
    conn: &Connection,
    shown: &str,
    meta: &mut Vec<(String, String)>,
    step: &Step,
    provider: &mut dyn Provider,
    logged: &mut Vec<String>,
) -> Result<bool, OpenError> {
    apply(conn, shown, meta, step, provider, logged)?;
    let recorded = conn
        .execute_batch("BEGIN IMMEDIATE")
        .map_err(sqlite)
        .and_then(|()| {
            let inner = read_versions(conn).and_then(|current| {
                if whole(get(&current, REVISION)) < step.number {
                    record(conn, meta, step, &current, provider)?;
                }
                conn.execute_batch("COMMIT").map_err(sqlite)
            });
            if inner.is_err() && !conn.is_autocommit() {
                conn.execute_batch("ROLLBACK").map_err(sqlite)?;
            }
            inner
        });
    match recorded {
        Ok(()) => Ok(true),
        Err(Failed::Operational(why)) => {
            logged.push(format!(
                "store {shown}: schema step {} ({}) not recorded ({why}); the next writing \
                 open records it",
                step.number, step.name
            ));
            Ok(false)
        }
        Err(Failed::Raised(e)) => Err(e),
    }
}

/// The caller's provider as an open that holds it shared draws on it: a
/// step's stamp and the membership store id through its shared draws
/// ([`Provider::shared_wall_now`], [`Provider::shared_membership_store_id`]),
/// [`System`]'s where it declines them, and its engine version; the steps
/// ask it for nothing else.
pub(super) struct Shared<'p>(pub(super) &'p dyn Provider);

impl Shared<'_> {
    /// The system's draws, for what the caller's provider declines.
    fn system(&self) -> System {
        System {
            engine_version: self.0.engine_version(),
        }
    }
}

impl Provider for Shared<'_> {
    fn store_id(&mut self) -> std::io::Result<String> {
        Err(std::io::Error::other("the schema steps draw no store id"))
    }
    fn key(&mut self) -> std::io::Result<crate::log::Key> {
        Err(std::io::Error::other("the schema steps draw no key"))
    }
    fn membership_store_id(&mut self) -> std::io::Result<String> {
        match self.0.shared_membership_store_id() {
            Some(drawn) => drawn,
            None => self.system().membership_store_id(),
        }
    }
    fn now(&mut self) -> std::io::Result<crate::datetime::DateTime> {
        Err(std::io::Error::other("the schema steps read no log clock"))
    }
    fn wall_now(&mut self) -> std::io::Result<crate::datetime::DateTime> {
        match self.0.shared_wall_now() {
            Some(read) => read,
            None => self.system().wall_now(),
        }
    }
    fn engine_version(&self) -> String {
        self.0.engine_version()
    }
}

/// The store's path as the log prints it (`str(path)`).
pub(super) fn shown(file: &Path) -> String {
    json::utf8_text(&path_text(file))
}

/// `run_steps(conn, path, meta, writing=)`: each step above meta's
/// `schema_revision` in order, at an owner's open; the numbers applied. A
/// reader's open applies none (and, were a step not additive, would set
/// `query_only`). The barrier ([`quiescent`]) is taken when meta's
/// minimum writer is below [`TRANSACTION_WRITER_REVISION`] and a pending
/// step's writer is above it.
pub fn run_steps(
    conn: &Connection,
    file: &Path,
    meta: &mut Vec<(String, String)>,
    writing: bool,
    provider: &mut dyn Provider,
    logged: &mut Vec<String>,
) -> Result<Vec<i64>, OpenError> {
    let revision = whole(get(meta, REVISION));
    let pending: Vec<Step> = STEPS.into_iter().filter(|s| s.number > revision).collect();
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    if !writing {
        if pending.iter().any(|s| !s.additive) {
            conn.execute_batch("PRAGMA query_only = ON")?;
        }
        return Ok(Vec::new());
    }
    let minimum = whole(get(meta, MIN_WRITER));
    let old_writers =
        minimum < TRANSACTION_WRITER_REVISION && pending.iter().any(|s| s.writer > minimum);
    let shown = shown(file);
    let mut run = || {
        let mut applied = Vec::new();
        for step in &pending {
            if !step.additive {
                // `_run_with_backup`: no step of `STEPS` reaches it.
                return Err(OpenError::Raised {
                    class: "NotPorted",
                    message: cps(&format!("schema step {} is not additive", step.number)),
                });
            }
            if !run_additive(conn, &shown, meta, step, provider, logged)? {
                break;
            }
            applied.push(step.number);
        }
        Ok(applied)
    };
    if old_writers {
        quiescent(conn, file, run)
    } else {
        run()
    }
}

/// `quiescent(conn, path)` around `body`: the restore lock this thread
/// holds borrowed, else taken (`acquire`, its ten seconds' wait); refused
/// when another opener or a restore holds it, or a restore that did not
/// finish left its marker; then `_prove_exclusive`; the lock released once
/// `body` is done, the marker cleared only when none was there before.
pub fn quiescent<T>(
    conn: &Connection,
    file: &Path,
    body: impl FnOnce() -> Result<T, OpenError>,
) -> Result<T, OpenError> {
    let refusal = |why: &str| {
        let mut message = quoted(&path_text(file));
        message.extend(cps(why));
        OpenError::Version(StoreVersionError {
            message: legacy_text(&message),
            key: None,
            needed: None,
        })
    };
    let os = |error| OpenError::Io {
        step: "take the restore lock",
        error,
    };
    let held =
        if restore_lock::held_here(file).map_err(os)? {
            None
        } else {
            let taken =
                restore_lock::acquire(file, restore_lock::RESTORE_WAIT).map_err(|e| match e {
                    HoldError::Os(error) => os(error),
                    HoldError::Recursion => OpenError::MarkerRecursion,
                    HoldError::Locked(l) => OpenError::RestoreLocked(l.to_string()),
                    HoldError::Type(e) => OpenError::Raised {
                        class: e.name(),
                        message: Vec::new(),
                    },
                    HoldError::Clock(e) => OpenError::Raised {
                        class: e.name(),
                        message: Vec::new(),
                    },
                })?;
            match taken {
                Some(held) => Some(held),
                None => return Err(refusal(
                    " cannot be upgraded while another opener or restore holds it; open it again",
                )),
            }
        };
    let unfinished = held.as_ref().is_some_and(|h| h.previous.is_some());
    let out = if unfinished {
        Err(refusal(
            " has an unfinished restore; finish it before upgrading",
        ))
    } else {
        upgrade::prove_exclusive_at(conn, file)
            .map_err(|e| match e.error {
                UpgradeError::Version(v) => OpenError::Version(v),
                UpgradeError::Sqlite { error, .. } => OpenError::Sqlite(error),
            })
            .and_then(|()| body())
    };
    if let Some(held) = held {
        held.release(!unfinished);
    }
    out
}
