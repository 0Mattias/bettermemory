//! The owner's writing open of a store whose key is missing or foreign
//! (`store_open._open_connected`): a key in hand that signs a segment of
//! the log is kept (`Store._reclaim`); otherwise the store gets a new key
//! and the log is rekeyed (`store_open._open_rekeyed`), and this machine's
//! history is anchored at the `rekey` row when no anchor is there.
//!
//! The dispatch's question is asked when the open decides, with nothing
//! written ([`decide`]), and the rekey asks it again under the write lock:
//! an owner that rekeyed first is seen there and nothing is written
//! ([`Outcome::Moved`], after which the open decides again). The new key
//! goes to the pending key file and is made current only after the commit,
//! the key it replaces kept under its fingerprint first
//! (`store_keys.finish_rotation`), so a failed commit leaves the key ring
//! as it was and a kill after the commit is finished by the next open.
//! What is logged is returned as data ([`super::UpkeepWarning`]), save the
//! lines `finish_rotation` logs itself. The new key's bytes reach only its
//! file.

use std::fs;
use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::Connection;

use super::upkeep::{self, Cause, NameError, TailFailure, Warning};
use super::{binding_failure, not_ported, Boundary, NotPorted, OpenError, WritableStore};
use crate::log::ring::binding_path::{BindingError, BindingPath};
use crate::log::ring::{is_cut_short, KeyFiles, KeyUnreadable, RingError};
use crate::log::segments::{chain_segments, Segment};
use crate::log::{fingerprint, Key, KeyRing, LogRow, VerifyError, REKEY};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::admission;
use crate::store::create::Provider;
use crate::store::keys::load_key_ring;
use crate::store::provenance::ConnSource;
use crate::store::rotation::{self, signs_a_segment, SegmentStart};
use crate::store::tx::recorded_key;
use crate::store::write::WriteError;
use crate::store::{sqlite_text_error, StoreError, LOG_SELECT};
use crate::unicode;

/// What the open does with its key, decided before anything is written.
pub(super) enum Dispatch {
    /// The key meta names (`KEY_PRESENT`): the upkeep (`open/upkeep.rs`).
    Present,
    /// The key in hand signs a segment (`_reclaim`): `tail` is the last
    /// segment's key as the segment map names it (this key's with no
    /// segment), `foreign` the warning's list of foreign segments.
    Reclaim { tail: PyStr, foreign: PyStr },
    /// `_open_rekeyed`, which reads the segments again under its lock.
    Rekey,
    /// A committed rotation's key is still the pending one: it is made
    /// current ([`finish`]) and the open decides again.
    Finish,
    /// `chain_segments` raised; nothing there catches it, so it leaves the
    /// open after the binding.
    Raise(OpenError),
}

/// The dispatch (`store_open.py` 117-143), read only: the segments under
/// meta's fingerprint `expected` and the key in hand, then whether that key
/// signs one (`_signs_a_segment`: a segment under its fingerprint whose
/// first row verifies under it; the MAC decides, never the name).
pub(super) fn decide(
    conn: &Connection,
    ring: &KeyRing,
    files: &KeyFiles,
    expected: &str,
    key: Option<&Key>,
) -> Dispatch {
    let segments = match segments(conn, ring, files, expected, key) {
        Ok(segments) => segments,
        Err(error) => return Dispatch::Raise(error),
    };
    match key {
        Some(key) if signs(&segments, key) => {
            let own = unicode::cps(&fingerprint(key.bytes()));
            let mut foreign: PyStr = Vec::new();
            for segment in segments.iter().filter(|s| s.foreign) {
                if !foreign.is_empty() {
                    foreign.extend(unicode::cps(", "));
                }
                foreign.extend(unicode::cps(&format!(
                    "seq {} under key ",
                    segment.first_seq
                )));
                foreign.extend(segment.key_fingerprint.iter().take(16));
            }
            Dispatch::Reclaim {
                tail: segments.last().map_or(own, |s| s.key_fingerprint.clone()),
                foreign,
            }
        }
        _ => Dispatch::Rekey,
    }
}

/// `chain_segments` under meta's fingerprint `expected` and the key in
/// hand, or what it raises.
fn segments(
    conn: &Connection,
    ring: &KeyRing,
    files: &KeyFiles,
    expected: &str,
    key: Option<&Key>,
) -> Result<Vec<Segment>, OpenError> {
    chain_segments(&ConnSource(conn), ring, &unicode::cps(expected), key).map_err(|e| match e {
        // `check_origin` reads the anchor first, then the log's rows.
        VerifyError::Py(_) => match files.read_origin() {
            Err(_) => upkeep::anchor_recursion(files.keys_dir(), files.store_id()),
            Ok(_) => upkeep::segments_recursion(conn),
        },
        VerifyError::Source(StoreError::Sqlite(e)) => e.into(),
        VerifyError::Source(_) => undecodable(conn, files),
    })
}

/// `_signs_a_segment` over the segment map (a name that is no text, a lone
/// surrogate in it, is no fingerprint).
fn signs(segments: &[Segment], key: &Key) -> bool {
    let names: Vec<Option<String>> = segments
        .iter()
        .map(|s| unicode::to_string(&s.key_fingerprint))
        .collect();
    let starts: Vec<SegmentStart<'_>> = segments
        .iter()
        .zip(&names)
        .filter_map(|(segment, name)| {
            Some(SegmentStart {
                key_fingerprint: name.as_deref()?,
                first_row: segment.first_row.as_ref(),
            })
        })
        .collect();
    signs_a_segment(&starts, key.bytes())
}

/// The OperationalError `sqlite3` raises fetching a row `chain_trust`
/// reads whose text is not UTF-8, worded as the module words it: the
/// anchored row, the first row, then the `rekey` rows in seq order, each
/// column in order.
fn undecodable(conn: &Connection, files: &KeyFiles) -> OpenError {
    const COLUMNS: [&str; 7] = ["seq", "ts", "session", "kind", "payload", "prev_mac", "mac"];
    let anchored = files.read_origin().ok().flatten().map(|o| o.seq);
    let reads = [
        (format!("{LOG_SELECT} WHERE seq = ?1"), anchored),
        (
            format!("{LOG_SELECT} WHERE seq > 0 ORDER BY seq LIMIT 1"),
            None,
        ),
        (
            format!("{LOG_SELECT} WHERE kind = 'rekey' AND seq > 0 ORDER BY seq"),
            None,
        ),
    ];
    for (i, (sql, seq)) in reads.iter().enumerate() {
        if i == 0 && seq.is_none() {
            continue;
        }
        let found = (|| -> rusqlite::Result<Option<String>> {
            let mut statement = conn.prepare(sql)?;
            let mut rows = match seq {
                Some(seq) => statement.query([seq])?,
                None => statement.query([])?,
            };
            while let Some(row) = rows.next()? {
                for (at, column) in COLUMNS.iter().enumerate() {
                    if let ValueRef::Text(raw) = row.get_ref(at)? {
                        if std::str::from_utf8(raw).is_err() {
                            return Ok(Some(sqlite_text_error(column, raw)));
                        }
                    }
                }
            }
            Ok(None)
        })();
        match found {
            Ok(Some(text)) => return OpenError::Decode(text),
            Ok(None) => {}
            Err(e) => return e.into(),
        }
    }
    not_ported(NotPorted::Unreadable("a log row"))
}

fn names(old: &[u32], new: &str) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::str("old_fingerprint"), PyValue::Str(old.to_vec())),
        (PyValue::str("new_fingerprint"), PyValue::str(new)),
    ])
}

/// `Store._reclaim`: one transaction that sets meta back to the store's
/// key, reads the last rekey name again under the lock (a rekey row another
/// opener appended meanwhile counts) and, while the tail is another key's,
/// appends the `rekey` row from it to this key (no session). meta is set
/// first, so the row is signed with this key. `sqlite3.Error` and `OSError`
/// are logged and the open goes on.
pub(super) fn reclaim(
    store: &mut WritableStore,
    provider: &mut dyn Provider,
    meta: &str,
    mut tail: PyStr,
    foreign: PyStr,
    log: &mut Vec<Warning>,
) -> Result<(), OpenError> {
    let own = fingerprint(store.key.bytes());
    let own_points = unicode::cps(&own);
    let mut appended: Option<i64> = None;
    let outcome = (|| -> Result<(), TailFailure> {
        let mut tx = store.begin(provider)?;
        tx.connection()
            .execute(
                "UPDATE meta SET value = ? WHERE key = 'key_fingerprint'",
                [&own],
            )
            .map_err(WriteError::from)?;
        match upkeep::last_rekey_name(tx.connection()) {
            Ok(Some(named)) => tail = named,
            Ok(None) => {}
            Err(NameError::Store(e)) => return Err(TailFailure::Logged(Cause::store(&e))),
            Err(NameError::Recursion(text)) => {
                return Err(TailFailure::Raised(upkeep::recursion(text)))
            }
        }
        if tail != own_points {
            let row = tx.append_at(&unicode::cps(REKEY), &names(&tail, &own), None, None)?;
            appended = Some(row.seq);
        }
        tx.commit()?;
        Ok(())
    })();
    match outcome {
        Ok(()) => log.push(Warning::Reclaimed {
            meta: meta.to_owned(),
            own,
            seq: appended,
            foreign,
        }),
        Err(TailFailure::Logged(cause)) => log.push(Warning::MetaNotSetBack {
            meta: meta.to_owned(),
            own,
            cause,
        }),
        Err(TailFailure::Raised(error)) => return Err(error),
    }
    Ok(())
}

/// The key ring of the store id `store_id` under `keys_dir`.
pub(super) fn files(keys_dir: &Path, store_id: &str) -> Result<KeyFiles, OpenError> {
    KeyFiles::new(keys_dir, &PyValue::str(store_id))
        .map_err(|_| not_ported(NotPorted::Unreadable("the key ring")))
}

/// `store_keys.finish_rotation` for the store file whose meta names the
/// key `recorded`: the pending key made current, the key it replaces kept
/// under its fingerprint first. Whether `recorded` is the current key
/// after it.
pub(super) fn finish(file: &Path, files: &KeyFiles, recorded: &str) -> Result<bool, OpenError> {
    let bound_here = || match files.read_binding_exact() {
        Ok(None) => Ok(true),
        Ok(Some(bound)) => Ok(fs::canonicalize(file)
            .is_ok_and(|resolved| bound.same_file(&BindingPath::resolved(&resolved)))),
        Err(BindingError::Os(_)) => Ok(false),
        Err(error) => Err(binding_failure(error)),
    };
    rotation::finish_with(
        files,
        recorded,
        cfg!(windows),
        &mut |seconds| std::thread::sleep(std::time::Duration::from_secs_f64(seconds)),
        bound_here,
        |_| Ok(()),
    )
    .map(|key| key.is_some())
}

fn io(step: &'static str) -> impl Fn(std::io::Error) -> OpenError {
    move |error| OpenError::Io { step, error }
}

fn key_unreadable(k: KeyUnreadable) -> OpenError {
    OpenError::KeyUnreadable {
        path: k.path,
        error: std::io::Error::other(k.reason),
    }
}

/// `_require_retirable`: refuse, before anything is written, a rekey whose
/// old key cannot be kept under its fingerprint because the retired name
/// holds another key.
fn require_retirable(files: &KeyFiles, key: &Key) -> Result<(), OpenError> {
    let target = files.retired_path(&fingerprint(key.bytes()));
    let held = match fs::read(&target) {
        Ok(bytes) => Key::new(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(OpenError::KeyUnreadable {
                path: target,
                error,
            })
        }
    };
    if held.bytes() == key.bytes() || is_cut_short(held.bytes()) {
        return Ok(());
    }
    Err(OpenError::Admission(admission::Refusal {
        why: format!(
            "its key cannot be replaced: {}, where the key in hand would be kept, holds \
             another key; move that file aside and open the store again",
            target.display()
        ),
        timed_out: false,
        holds_meta: None,
        later: None,
        reference_raises: None,
    }))
}

/// `_drop_unborn_origin`: remove an origin anchor a rekey wrote before a
/// commit that never happened (a kill between the two). It names a row
/// past the log's end, under the pending key the same rekey wrote, which
/// meta does not name; every other anchor stays where it is.
fn drop_unborn_origin(
    conn: &Connection,
    files: &KeyFiles,
    expected: &str,
    log: &mut Vec<Warning>,
) -> Result<(), OpenError> {
    let origin = files
        .read_origin()
        .map_err(|_| upkeep::anchor_recursion(files.keys_dir(), files.store_id()))?;
    let Some((seq, named)) = origin.and_then(|o| Some((o.seq, o.key_fingerprint?))) else {
        return Ok(());
    };
    let Ok(held) = fs::read(rotation::pending_key_path(files)).map(Key::new) else {
        return Ok(());
    };
    if fingerprint(held.bytes()) != named || named == expected {
        return Ok(());
    }
    let last: Option<i64> = conn.query_row("SELECT MAX(seq) FROM log", [], |r| r.get(0))?;
    if last.is_some_and(|last| seq <= last) {
        return Ok(());
    }
    files
        .replace_origin(None)
        .map_err(|e| ring_failure(files, e))?;
    log.push(Warning::OriginUnborn { seq });
    Ok(())
}

/// What an anchor's removal raises: nothing there catches it.
fn ring_failure(files: &KeyFiles, error: RingError) -> OpenError {
    match error {
        RingError::Os(error) => io("remove the origin anchor")(error),
        RingError::KeyUnreadable(k) => key_unreadable(k),
        RingError::Py(_) => upkeep::anchor_recursion(files.keys_dir(), files.store_id()),
    }
}

/// What the rekey's transaction raised: nothing there catches it.
fn raised(error: WriteError) -> OpenError {
    match error {
        WriteError::Sqlite(e) => OpenError::Sqlite(e),
        WriteError::Clock(error) => OpenError::Io {
            step: "read the clock",
            error,
        },
        WriteError::Refused {
            class: "OverflowError",
            ..
        } => OpenError::Overflow,
        other => OpenError::Write(Box::new(other)),
    }
}

/// What a rekey came to.
pub(super) enum Outcome {
    Rekeyed,
    /// `_KeyMoved`: under the write lock, meta's key or the key file is not
    /// what the open decided by, or the key in hand signs a segment now.
    /// Nothing is written; the open decides again.
    Moved,
}

/// Why the rekey's transaction ended without a commit.
enum Stop {
    Moved,
    Raised(OpenError),
}

impl From<OpenError> for Stop {
    fn from(error: OpenError) -> Self {
        Stop::Raised(error)
    }
}

impl From<WriteError> for Stop {
    fn from(error: WriteError) -> Self {
        Stop::Raised(raised(error))
    }
}

/// `_open_rekeyed`: one transaction that reads meta's key, the key file
/// and the segments again under the write lock, writes a new key to the
/// pending key file, names it in meta, appends the `rekey` row from the
/// last segment's key (meta's with no segment) signed with it, and anchors
/// this machine's history there when no anchor is. After the commit the
/// pending key is made current ([`finish`]), then `_take_over_origin`.
/// What the transaction raises leaves the open with meta and the key files
/// as they were, a pending key meta does not name aside; an anchor it
/// wrote is taken back.
pub(super) fn rekeyed(
    store: &mut WritableStore,
    provider: &mut dyn Provider,
    in_hand: Option<&Key>,
    expected: &str,
    hook: &mut dyn FnMut(Boundary),
    log: &mut Vec<Warning>,
) -> Result<Outcome, OpenError> {
    let files = files(store.keys_dir(), store.store_id())?;
    let pending = rotation::pending_key_path(&files);
    let mut anchored = false;
    let committed = (|| -> Result<(LogRow, PyStr, String), Stop> {
        let mut tx = store.begin(provider)?;
        let recorded = recorded_key(tx.connection())?;
        let current = files.load_current().map_err(key_unreadable)?;
        if recorded.as_deref() != Some(expected)
            || current.as_ref().map(Key::bytes) != in_hand.map(Key::bytes)
        {
            return Err(Stop::Moved);
        }
        let ring = load_key_ring(files.keys_dir(), files.store_id())
            .map_err(|_| not_ported(NotPorted::Unreadable("the key ring")))?;
        let chain = segments(tx.connection(), &ring, &files, expected, in_hand)?;
        if in_hand.is_some_and(|key| signs(&chain, key)) {
            return Err(Stop::Moved);
        }
        let previous = chain
            .last()
            .map_or_else(|| unicode::cps(expected), |s| s.key_fingerprint.clone());
        if let Some(key) = in_hand {
            require_retirable(&files, key)?;
        }
        drop_unborn_origin(tx.connection(), &files, expected, log)?;
        // `create_key_at`: the directory, then the draw, then the write.
        files.ensure_dir().map_err(io("create the key"))?;
        let key = tx.provider_mut().key().map_err(io("draw a key"))?;
        files
            .create_key_at(&pending, &key)
            .map_err(io("create the key"))?;
        hook(Boundary::KeyCreated);
        let new = fingerprint(key.bytes());
        let held = tx.store_mut();
        held.key = key;
        held.key_fingerprint = new.clone();
        tx.connection()
            .execute(
                "UPDATE meta SET value = ? WHERE key = 'key_fingerprint'",
                [&new],
            )
            .map_err(WriteError::from)?;
        let row = tx.append_at(&unicode::cps(REKEY), &names(&previous, &new), None, None)?;
        let anchor = files
            .read_origin()
            .map_err(|_| upkeep::anchor_recursion(files.keys_dir(), files.store_id()))?;
        if anchor.is_none() {
            match files.write_origin(row.seq, &row.mac, Some(&new)) {
                Ok(written) => anchored = written,
                // `_take_over_origin` tries again after the commit.
                Err(e) => log.push(Warning::OriginNotWritten(upkeep::ring_cause(
                    tx.store_mut(),
                    e,
                )?)),
            }
        }
        hook(Boundary::RowAnchored);
        tx.commit()?;
        Ok((row, previous, new))
    })();
    let (row, previous, new) = match committed {
        Ok(committed) => committed,
        Err(Stop::Moved) => return Ok(Outcome::Moved),
        Err(Stop::Raised(error)) => {
            if anchored {
                files
                    .replace_origin(None)
                    .map_err(|e| ring_failure(&files, e))?;
            }
            return Err(error);
        }
    };
    hook(Boundary::Rekeyed);
    if !finish(store.path(), &files, &new)? {
        log.push(Warning::KeyNotCurrent {
            new: new.clone(),
            pending: crate::fsutil::fsdecode(pending.as_os_str()),
        });
    }
    hook(Boundary::KeyCurrent);
    log.push(Warning::Rekeyed { previous, new });
    take_over_origin(store, &row, log)?;
    hook(Boundary::OriginTaken);
    Ok(Outcome::Rekeyed)
}

/// `Store._take_over_origin`: with no anchor, one on `row` naming the new
/// key (`_record_origin`); an anchor that is there stays where it is, and
/// `_settle_origin` names its key when it names none.
fn take_over_origin(
    store: &WritableStore,
    row: &LogRow,
    log: &mut Vec<Warning>,
) -> Result<(), OpenError> {
    let files = upkeep::files(store)?;
    match files.read_origin() {
        Err(_) => Err(upkeep::anchor_recursion(store.keys_dir(), store.store_id())),
        Ok(None) => upkeep::record_origin(store, &files, row, &store.key, log),
        Ok(Some(_)) => upkeep::settle_origin(store, log),
    }
}
