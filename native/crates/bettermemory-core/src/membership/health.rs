//! `Membership.health` (`membership_queries.py` 525-595): the membership
//! section of health.

use std::ops::ControlFlow;
use std::sync::Arc;

use super::ladder::Pair;
use super::queries::{ProjectFileId, ScopeReader};
use super::shared_heal::{log_each, MembershipLog};
use super::{Membership, Result2};
use crate::events::truthy;
use crate::json;
use crate::membership_records::outcomes::{Health, UnresolvedProject};
use crate::membership_records::records::{Project, UNRESOLVED};
use crate::pyvalue::{py_str, PyStr};
use crate::store::caller::UNRESOLVED_STATES;
use crate::unicode::cps;

fn is_unresolved_state(state: &[u32]) -> bool {
    UNRESOLVED_STATES.iter().any(|s| cps(s) == state)
}

/// The checkout a suppressed turn's payload names, `none` where it names
/// none or cannot be read.
fn suppressed_at(payload: &str) -> PyStr {
    let loaded = json::loads(&cps(payload)).ok();
    loaded
        .as_ref()
        .and_then(|p| p.get("checkout"))
        .filter(|c| truthy(c))
        .and_then(|c| py_str(c).ok())
        .unwrap_or_else(|| cps("none"))
}

impl<S: MembershipLog + ScopeReader> Membership<S> {
    /// `health()`: the open questions with their lines, the provisional
    /// projects, the suppressed recall turns per checkout, the captures
    /// that were indeterminate or deferred, this machine's checkouts with
    /// no live view (retired ones left out), and the projects of writes
    /// made where nothing could be read, with their record counts.
    pub fn health(&mut self, file: ProjectFileId) -> Result2<Health, S::Error> {
        self.forget_projects();
        let mut suppressed: Vec<(PyStr, i64)> = Vec::new();
        let (mut indeterminate, mut deferred) = (0, 0);
        let kinds = [
            "recall_suppressed",
            "resolution_indeterminate",
            "resolution_deferred",
        ];
        log_each(self.store(), Some(&kinds), None, |row| {
            if row.kind == "recall_suppressed" {
                let at = suppressed_at(&row.payload);
                match suppressed.iter_mut().find(|(k, _)| *k == at) {
                    Some((_, n)) => *n += 1,
                    None => suppressed.push((at, 1)),
                }
            } else if row.kind == "resolution_deferred" {
                deferred += 1;
            } else {
                indeterminate += 1;
            }
            Ok(ControlFlow::Continue(()))
        })?;
        let machine = self.machine.clone();
        let unresolved_kind = cps(UNRESOLVED);
        let checkouts = self.checkouts(None)?;
        let here: Vec<_> = checkouts
            .iter()
            .filter(|k| k.machine == machine && k.kind != unresolved_kind && !k.retired)
            .cloned()
            .map(Arc::new)
            .collect();
        let mut without: Vec<PyStr> = self.liveness_held(|model| {
            let pairs: Vec<Pair> = here
                .iter()
                .flat_map(|k| {
                    k.views_on(&machine)
                        .into_iter()
                        .map(|v| (k.clone(), v.clone()))
                })
                .collect();
            // A view the batch did not read is read by `live_view`.
            let _ = model.prefetch_liveness(&pairs);
            here.iter()
                .filter(|k| model.live_view(k).is_none())
                .map(|k| k.id.clone())
                .collect()
        });
        without.sort();
        let projects = self.projects()?;
        let state = |p: &Project| p.provisional.clone().filter(|s| !s.is_empty());
        let gone: Vec<_> = projects
            .iter()
            .filter_map(|p| Some((p, state(p).filter(|s| is_unresolved_state(s))?)))
            .collect();
        let ids: Vec<PyStr> = gone.iter().map(|(p, _)| p.id.clone()).collect();
        let records = self.records_by_project(&ids)?;
        let unresolved = gone
            .into_iter()
            .map(|(p, state)| {
                let at = checkouts
                    .iter()
                    .find(|k| k.kind == unresolved_kind && k.project == p.id);
                let (memories, episodes) = records
                    .iter()
                    .find(|(id, _)| *id == p.id)
                    .map_or((0, 0), |(_, n)| *n);
                UnresolvedProject {
                    project: p.id.clone(),
                    name: p.name.clone(),
                    state,
                    checkout: at.map(|k| k.id.clone()),
                    path: at.and_then(|k| k.newest_view()).map(|v| v.path.clone()),
                    memories,
                    episodes,
                }
            })
            .collect();
        let open = self.pending(file)?;
        let provisional = projects
            .into_iter()
            .filter(|p| state(p).is_some_and(|s| !is_unresolved_state(&s)))
            .collect();
        Ok(Health {
            unresolved,
            ..Health::new(
                open,
                provisional,
                suppressed,
                indeterminate,
                deferred,
                without,
            )
        })
    }
}
