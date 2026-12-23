//! The records of a repository whose path another one has now
//! (`membership_migrate.py`): `_Run._split_live`, which tells them from the
//! live one's, `_groups`, which tells them by the repository each names,
//! and `_apart_root`, which places them.

use std::collections::BTreeSet;

use super::leaves::{by_repository, made_at, same_name, told_apart, Decision, Here, Record};
use super::roots::{earlier_decision, keys_of, Gone};
use super::run::Run;
use super::REPLACED;
use crate::capture::paths::norm;
use crate::capture::State;
use crate::fsdata::Fs;
use crate::membership::{key_error, Error, MembershipStore, Result2};
use crate::membership_records::records::UNRESOLVED;
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

/// `_keys_of(root, recs)`: each record's own remote key.
fn each_key<F: Fs + ?Sized, E>(
    at: &Gone<'_, F, E>,
    recs: &[Record],
    root: &[u32],
) -> Result2<Vec<Option<PyStr>>, E> {
    recs.iter()
        .map(|rec| {
            Ok(keys_of(at, std::slice::from_ref(rec), root)?
                .into_iter()
                .next())
        })
        .collect()
}

impl<S: MembershipStore> Run<S> {
    /// `_split_live(root, recs, probe)` over the probe kept under
    /// `(_norm(root), True)` (KeyError where none is): `told_apart` by the
    /// records' remote keys and the recorded commits the repository holds.
    /// Every record is its own where the capture is no repository with a
    /// common directory, where each names one of its remotes or, naming
    /// none, no verified HEAD, and where its history does not hold its own
    /// HEAD.
    pub fn split_live<F: Fs + ?Sized>(
        &self,
        at: &Gone<'_, F, S::Error>,
        root: &[u32],
        recs: &[Record],
    ) -> Result2<(Vec<Record>, Vec<Record>), S::Error> {
        let Some(probe) = self.probed.get(&(norm(root), true)) else {
            return key_error(root);
        };
        let all = || Ok((recs.to_vec(), Vec::new()));
        let Some(cap) = probe.capture.as_ref().filter(|c| c.state == State::Repo) else {
            return all();
        };
        let Some(common) = cap.common_dir.as_ref().filter(|d| !d.is_empty()) else {
            return all();
        };
        let keys = each_key(at, recs, root)?;
        let own = |(rec, key): (&Record, &Option<PyStr>)| match key {
            Some(k) => cap.remote_keys.contains(k),
            None => rec.strong.is_empty(),
        };
        if recs.iter().zip(&keys).all(own) {
            return all();
        }
        let mut asked: BTreeSet<PyStr> = recs
            .iter()
            .flat_map(|rec| rec.strong.iter().chain(&rec.weak).cloned())
            .collect();
        let head = cap.head.as_ref().filter(|h| !h.is_empty());
        asked.extend(head.cloned());
        let history = at.machine.history(common);
        let held = match history {
            Some(history) if !asked.is_empty() => {
                history.holds(&asked.into_iter().collect::<Vec<_>>())?
            }
            _ => BTreeSet::new(),
        };
        if head.is_some_and(|h| !held.contains(h)) {
            return all();
        }
        let own = cap.object_key.as_ref().and_then(|key| key.2.as_ref());
        let common = cap.common_object_key.as_ref();
        let common = common.and_then(|key| key.2.as_ref());
        let here = Here {
            remotes: &cap.remote_keys,
            held: &held,
            whole: !cap.shallow,
            made: made_at(&[own, common], &cap.stamps),
            placed: made_at(&[own], &cap.stamps),
        };
        Ok(told_apart(recs, &keys, &here))
    }

    /// `_groups(root, recs)`: `by_repository` of the records told apart.
    pub fn groups<F: Fs + ?Sized>(
        &self,
        at: &Gone<'_, F, S::Error>,
        root: &[u32],
        recs: &[Record],
    ) -> Result2<Vec<Vec<Record>>, S::Error> {
        if recs.is_empty() {
            return Ok(Vec::new());
        }
        Ok(by_repository(recs, &each_key(at, recs, root)?))
    }

    /// `_apart_root(root, recs, besides, decisions)`: the newest earlier
    /// decision for the path, else the newest checkout seen there, whose
    /// project is not the live one's (`besides`) and, where the records name
    /// a remote, carries it or one of its name, itself or by that checkout;
    /// else `_placed` beneath the views the path has.
    pub fn apart_root<F: Fs + ?Sized>(
        &mut self,
        at: &Gone<'_, F, S::Error>,
        root: &[u32],
        recs: &[Record],
        besides: Option<&[u32]>,
        decisions: &[(PyStr, PyValue)],
    ) -> Result2<Decision, S::Error> {
        let keys = keys_of(at, recs, root)?;
        let remotes = self.remotes()?;
        let theirs = |run: &Self, project: &PyStr, kid: Option<&PyStr>| {
            if besides == Some(project.as_slice()) {
                return Ok(false);
            }
            if keys.is_empty() {
                return Ok(true);
            }
            let mut carried = remotes.get(project).cloned().unwrap_or_default();
            if let Some(kid) = kid {
                match run.model.checkout(kid) {
                    Ok(seen) => carried.extend(seen.remotes),
                    Err(Error::Raised(e)) if e.class == "KeyError" => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(keys
                .iter()
                .any(|own| carried.iter().any(|other| same_name(own, other))))
        };
        let state = cps(REPLACED);
        for (_, earlier) in decisions.iter().rev().filter(|(p, _)| p.as_slice() == root) {
            let Some(PyValue::Str(project)) = earlier.get("project") else {
                continue;
            };
            let project = self.canon(project)?;
            let kid = match earlier.get("checkout") {
                Some(PyValue::Str(kid)) => Some(kid),
                _ => None,
            };
            if theirs(self, &project, kid)? {
                return earlier_decision(root, &state, project, earlier);
            }
        }
        for kid in self.views_at(root)? {
            let seen = self.model.checkout(&kid)?;
            if seen.kind == cps(UNRESOLVED) {
                continue;
            }
            let project = self.canon(&seen.project)?;
            if theirs(self, &project, Some(&kid))? {
                let rule = cps("view");
                return Ok(Decision::new(
                    root.to_vec(),
                    state,
                    project,
                    Some(seen.id),
                    rule,
                ));
            }
        }
        self.placed(at, root, recs, &state, true)
    }
}
