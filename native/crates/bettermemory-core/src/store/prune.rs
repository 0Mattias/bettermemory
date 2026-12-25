//! The prune of a paired store: forget the memories removed long ago, on
//! every device. Native only.
//!
//! A forget is for every device, and wins over what another one did to the
//! memory. So a prune takes only a removal that each of them has heard of:
//! after it, the device and this one held the same at the end of an exchange
//! of the two ([`super::met`]). A device that never synced with this one
//! keeps every removal, and so does one that is only reached through a third.
//! The owner prunes where all of them sync.
//!
//! What a device did since that exchange is not known here, nor that it was
//! put back to a backup from before the removal, nor what a device has that
//! came later. So the forget says that a prune made it, and a device where the
//! memory stands leaves it, and asks its owner ([`super::brake`]).

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension};

use super::bulk::{removed_before, still_due};
use super::create::Provider;
use super::forget::{is_held, Residue};
use super::met;
use super::open::WritableStore;
use super::paired;
use super::write::WriteError;
use super::writers::{RecordWriteError, Relink};
use crate::datetime::DateTime;

/// How many memories go in one transaction, each with its copies.
const AT_ONCE: usize = 100;

/// What a prune did, or would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pruned {
    /// The memories forgotten, copies of theirs among them.
    pub ids: Vec<String>,
    /// Those that stay since some device may not have heard of the removal,
    /// and those devices.
    pub unheard: Vec<String>,
    pub waits_for: BTreeSet<String>,
    /// Those of these devices whose last sync with this one left them apart,
    /// so that another sync alone may not do.
    pub apart: BTreeSet<String>,
    /// Those that stay for a copy of theirs that is not to go.
    pub beside: Vec<String>,
    /// What is left of the forgotten in the store's files.
    pub residue: Residue,
    /// Why it stopped before it was through, with the rest above done.
    pub stopped: Option<String>,
}

impl Default for Pruned {
    fn default() -> Self {
        Pruned {
            ids: Vec::new(),
            unheard: Vec::new(),
            waits_for: BTreeSet::new(),
            apart: BTreeSet::new(),
            beside: Vec::new(),
            residue: Residue::Cleared,
            stopped: None,
        }
    }
}

/// Up to which row of the log each other device has heard of everything, and
/// whether the last exchange with it left the two apart.
fn heard(conn: &Connection, own: &str) -> Result<BTreeMap<String, (i64, bool)>, RecordWriteError> {
    let mut out = BTreeMap::new();
    let devices = paired::devices(conn)?;
    for device in devices.iter().flat_map(|devices| devices.listed()) {
        if device.key.to_hex() != own {
            let met = met::with(conn, device.key)?;
            let is_apart = met.at.is_some() && !met.same;
            out.insert(device.name.clone(), (met.has_to, is_apart));
        }
    }
    Ok(out)
}

/// The row of the log that removed `id`, and none for a memory that is not
/// removed.
fn removed_at(conn: &Connection, id: &str) -> rusqlite::Result<Option<i64>> {
    conn.prepare_cached(
        "SELECT log.seq FROM tombstones JOIN log ON log.mac = tombstones.log_mac \
         WHERE tombstones.id = ? AND log.kind = 'tombstone_put'",
    )?
    .query_row([id], |r| r.get(0))
    .optional()
}

/// What keeps a memory from the prune.
enum Kept {
    /// These devices may not have heard of the removal.
    Unheard(Vec<String>),
    Beside,
    /// It is not due any more.
    NotDue,
}

/// `id` with the copies of it, which go with it, if all of them may go.
fn with_copies(
    conn: &Connection,
    id: &str,
    cutoff: &DateTime,
    heard: &BTreeMap<String, (i64, bool)>,
) -> Result<Result<Vec<String>, Kept>, RecordWriteError> {
    let mut all = vec![id.to_owned()];
    loop {
        let more = paired::copies_of(conn, &all)?;
        if more.len() == all.len() {
            break;
        }
        all = more;
    }
    let mut unheard = BTreeSet::new();
    for one in &all {
        let is_first = one == id;
        if !is_first && !is_held(conn, one)? {
            continue;
        }
        let at = match still_due(conn, one, cutoff)? {
            true => removed_at(conn, one)?,
            false => None,
        };
        let Some(at) = at else {
            return Ok(Err(if is_first { Kept::NotDue } else { Kept::Beside }));
        };
        let of = heard.iter().filter(|(_, (has_to, _))| *has_to < at);
        unheard.extend(of.map(|(name, _)| name.clone()));
    }
    if !unheard.is_empty() {
        return Ok(Err(Kept::Unheard(unheard.into_iter().collect())));
    }
    Ok(Ok(all))
}

/// Which of `ids` go now, added to `out` with those that stay.
fn sorted(
    conn: &Connection,
    own: &str,
    ids: &[String],
    cutoff: &DateTime,
    out: &mut Pruned,
) -> Result<Vec<String>, RecordWriteError> {
    let heard = heard(conn, own)?;
    let mut go: Vec<String> = Vec::new();
    for id in ids {
        if go.contains(id) || out.ids.contains(id) {
            continue;
        }
        match with_copies(conn, id, cutoff, &heard)? {
            Ok(all) => {
                for one in all {
                    if !go.contains(&one) {
                        go.push(one);
                    }
                }
            }
            Err(Kept::Unheard(devices)) => {
                out.unheard.push(id.clone());
                let apart = devices.iter().filter(|name| heard[*name].1);
                out.apart.extend(apart.cloned());
                out.waits_for.extend(devices);
            }
            Err(Kept::Beside) => out.beside.push(id.clone()),
            Err(Kept::NotDue) => {}
        }
    }
    Ok(go)
}

impl WritableStore {
    /// Forget on every device the memories removed longer than
    /// `older_than_us` ago, or only say which (`is_only_asked`). They go in
    /// transactions of their own, each looked at again in the one that takes
    /// it, so what a stop leaves is for the next prune. An error before
    /// anything was forgotten is one of the call; a later one is told with
    /// what was done.
    pub fn prune_everywhere(
        &mut self,
        provider: &mut dyn Provider,
        older_than_us: i128,
        is_only_asked: bool,
        session: Option<&str>,
    ) -> Result<Pruned, RecordWriteError> {
        let now = provider.wall_now().map_err(WriteError::Clock)?;
        let cutoff = now.minus_micros(older_than_us).map_err(|e| {
            RecordWriteError::Write(WriteError::Refused {
                class: e.name(),
                text: Some("no memory is that old".to_owned()),
            })
        })?;
        // Without its key it is not told from the others on the list.
        let own = match paired::devices(self.connection())? {
            Some(_) => paired::device_key_of(self)?.public().to_hex(),
            None => String::new(),
        };
        let mut out = Pruned::default();
        let ids = removed_before(self.connection(), &cutoff)?;
        for some in ids.chunks(AT_ONCE) {
            if is_only_asked {
                let go = sorted(self.connection(), &own, some, &cutoff, &mut out)?;
                out.ids.extend(go);
                continue;
            }
            if let Err(e) = self.prune_some(provider, &own, some, &cutoff, session, &mut out) {
                if out.ids.is_empty() {
                    return Err(e);
                }
                out.stopped = Some(e.to_string());
                break;
            }
        }
        // Also what an earlier forget was kept from clearing.
        out.residue = match self.has_residue() {
            Ok(false) => Residue::Cleared,
            Ok(true) if is_only_asked => Residue::Pending,
            Ok(true) => self.clear_residue(),
            Err(e) => Residue::Failed(e.to_string()),
        };
        Ok(out)
    }

    /// One transaction of a prune: those of `some` that go.
    fn prune_some(
        &mut self,
        provider: &mut dyn Provider,
        own: &str,
        some: &[String],
        cutoff: &DateTime,
        session: Option<&str>,
        out: &mut Pruned,
    ) -> Result<(), RecordWriteError> {
        let mut tx = self.begin(provider)?;
        let mut next = out.clone();
        let go = sorted(tx.connection(), own, some, cutoff, &mut next)?;
        if !go.is_empty() {
            let done = tx.forget_as_old(&go, Relink::default(), session)?;
            next.ids.extend(done.ids);
            tx.commit()?;
        }
        *out = next;
        Ok(())
    }
}
