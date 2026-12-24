//! `memory_confirm` (`handlers/verify.py`): `memory_update(id,
//! verified=True)`, the memory as it stands. The lists the stamp names are
//! read here instead of given ([`as_found`]): each path the record attests
//! or its body cites, present or absent as it is now.

use super::handler::{checked, Args, Refusal, Steps};
use super::relative_to_root;
use super::steps::{record_of, Bound, Seams};
use crate::anchor_host::{ClaimRead, HostDrift};
use crate::attestation_paths::{path_mode, record_paths, Mode, Paths};
use crate::claims::oracle::ModuleBindings;
use crate::fsdata::{Fs, PyErr};
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::follow::{fsencode, Records};
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::search::hit::Drift;
use crate::symbols::ModuleNames;
use crate::unicode::cps;
use crate::verify_anchoring::anchor::ClaimAnchor;
use crate::verify_anchoring::attest::is_absolute_attestation;
use crate::verify_anchoring::detect::DriftError;
use crate::verify_anchoring::passes::ReadAnchor;

/// `_MAX_VERIFIED_ENTRIES`.
const MAX_VERIFIED_ENTRIES: usize = 64;

/// The present and the absent, or None for a list that stays as it is.
type Found = (Option<Vec<PyStr>>, Option<Vec<PyStr>>);

fn absolute(path: &[u32]) -> bool {
    path.first() == Some(&u32::from(b'/'))
}

/// `_stands(target)`: an absolute path that is on this machine now, a
/// dangling link with it.
fn stands<F: Fs + ?Sized>(fs: &F, target: &[u32]) -> bool {
    absolute(target) && fsencode(target).is_some_and(|p| fs.lstat(&p).is_ok())
}

/// `_unread(target)`: whether this process may not ask if an absolute path
/// is there.
fn unread<F: Fs + ?Sized>(fs: &F, target: &[u32]) -> bool {
    if !absolute(target) {
        return false;
    }
    let Some(path) = fsencode(target) else {
        return true;
    };
    match fs.stat(&path) {
        Ok(_) => false,
        Err(e) => !matches!(e.class, PyErr::FileNotFound | PyErr::NotADirectory),
    }
}

/// Paths by their claim key, in the order they were found.
#[derive(Default)]
struct Side(Vec<(PyStr, PyStr)>);

impl Side {
    fn has(&self, key: &PyStr) -> bool {
        self.0.iter().any(|(k, _)| k == key)
    }
    /// The list to attest, None where it is the one attested. The cap drops
    /// the newest finds, never what the record attested.
    fn kept(self, before: &[PyStr]) -> Option<Vec<PyStr>> {
        let listed: Vec<PyStr> = self
            .0
            .into_iter()
            .take(MAX_VERIFIED_ENTRIES)
            .map(|(_, path)| path)
            .collect();
        (listed != before).then_some(listed)
    }
}

/// `read_at(path, mode)`.
fn read_at<F: Fs, A: Answers + ?Sized, R: Records + ?Sized>(
    drift: &HostDrift<'_, F, A, R>,
    anchor: Option<&ClaimRead<'_>>,
    root: Option<&[u32]>,
    path: &[u32],
    mode: Mode,
) -> Result<PyStr, DriftError> {
    let raised = DriftError::Raised;
    let at = if is_absolute_attestation(path) {
        let at = drift.interpret(path, mode).map_err(raised)?;
        match (at, anchor) {
            (Some(at), Some(anchor)) => ReadAnchor::absolute(anchor, &at).0,
            (at, _) => at,
        }
    } else {
        match root {
            Some(root) => drift.joined(root, path, mode).map_err(raised)?,
            None => None,
        }
    };
    Ok(at.unwrap_or_else(|| path.to_vec()))
}

/// `_as_found(snapshot, anchor, live_root)`.
fn as_found<F, A, R, B, N, S>(
    on: &mut Bound<'_, '_, F, A, R, B, N, S>,
    snapshot: &Memory,
    anchor: Option<&ClaimAnchor>,
    live_root: Option<&[u32]>,
) -> Result<Found, S::Error>
where
    F: Fs,
    A: Answers + ?Sized,
    R: Records + ?Sized,
    B: ?Sized,
    N: ?Sized,
    S: Seams,
{
    let (m, drift) = (on.m, &mut *on.drift);
    let root = match anchor {
        Some(anchor) => anchor.root.as_deref().map(cps),
        None => live_root.map(<[u32]>::to_vec),
    };
    let root = root.as_deref();
    let record = record_of(snapshot);
    let (held, held_absent) = (record_paths(&record, false), record_paths(&record, true));
    let paths = drift.paths;
    let read = anchor.map(|anchor| ClaimRead { anchor, paths });
    // One read of everything the record says, as every display reads it.
    let at = live_root.filter(|_| anchor.is_none());
    let report = drift.detect(
        &snapshot.fields.body,
        &held,
        &held_absent,
        at,
        read.as_ref().map(|r| r as &dyn ReadAnchor),
    )?;
    let texts = |list: Vec<String>| list.iter().map(|p| cps(p)).collect::<Vec<PyStr>>();
    let checked = texts(report.checked);
    let mut gone = Vec::new();
    for path in texts(report.missing)
        .iter()
        .chain(&texts(report.expected_absent))
    {
        gone.push(drift.key(path)?);
    }
    let mut there = Vec::new();
    for path in &checked {
        let key = drift.key(path)?;
        if !gone.contains(&key) {
            there.push(key);
        }
    }
    // An absolute attestation the body does not cite is not in the report.
    for path in &drift.unverifiable(&held, at, anchor, anchor.is_some())? {
        gone.push(drift.key(path)?);
    }

    let relative = |path: &[u32]| relative_to_root(m, path, root);
    let (mut present, mut away) = (Side::default(), Side::default());
    for (list, was_absent) in [(&held, false), (&held_absent, true)] {
        let mode = path_mode(list);
        for path in &list.items {
            let target = read_at(drift, read.as_ref(), root, path, mode)?;
            let key = drift.key(&target)?;
            if present.has(&key) || away.has(&key) {
                continue;
            }
            let absent = if there.contains(&key) {
                false
            } else if unread(m.fs, &target) {
                was_absent
            } else if gone.contains(&key) {
                true
            } else {
                // No report asks an absolute path the body does not cite.
                was_absent && !stands(m.fs, &target)
            };
            // A name read at another place than it spells is kept as read.
            let moved = target != *path
                && (is_absolute_attestation(path)
                    || target != read_at(drift, read.as_ref(), root, path, Mode::Literal)?);
            let spelled = if moved {
                relative(&target)?
            } else {
                path.clone()
            };
            let side = if absent { &mut away } else { &mut present };
            side.0.push((key, spelled));
        }
    }
    let attested = present.0.len().max(away.0.len());
    if attested > MAX_VERIFIED_ENTRIES {
        return Err(Refusal(cps(&format!(
            "{attested} of the paths this memory attests are on one side now, and a record \
keeps {MAX_VERIFIED_ENTRIES}. Name the ones that matter with `bettermemory memory verify` and \
--path or --absent."
        )))
        .into());
    }
    for path in &checked {
        let key = drift.key(path)?;
        if !present.has(&key) && !away.has(&key) && !unread(m.fs, path) {
            let side = if gone.contains(&key) {
                &mut away
            } else {
                &mut present
            };
            let spelled = relative(path)?;
            side.0.push((key, spelled));
        }
    }
    let items = |paths: Paths| paths.items;
    Ok((present.kept(&items(held)), away.kept(&items(held_absent))))
}

/// `memory_confirm(deps, id)`: the response, or the stale payload.
pub fn memory_confirm<F, A, R, B, N, S>(
    on: &mut Bound<'_, '_, F, A, R, B, N, S>,
    id: &[u32],
) -> Result<PyValue, S::Error>
where
    F: Fs,
    A: Answers + ?Sized,
    R: Records + ?Sized,
    B: ModuleBindings + ?Sized,
    N: ModuleNames + ?Sized,
    S: Seams,
{
    let snapshot = on.load(id)?;
    let site = on.read_site(id, &snapshot)?;
    let (present, away) = as_found(
        on,
        &snapshot,
        site.anchor.as_ref(),
        site.live_root.as_deref(),
    )?;
    drop(site);
    on.advance_turn()?;
    let args = Args {
        verified_paths: present.as_deref(),
        verified_absent_paths: away.as_deref(),
        path_mode: &cps("auto"),
        ..Args::default()
    };
    checked(on, id, args, false, Some(snapshot))
}
