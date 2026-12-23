//! `Membership.handoff` (`membership_queries.py` 299-360): the prior
//! session's episodes a caller's checkout is offered.

use super::queries::ScopeReader;
use super::vocab::LIVE_STATES;
use super::{Membership, Result2};
use crate::datetime::DateTime;
use crate::membership_records::outcomes::{EpisodeRef, Handoff};
use crate::membership_records::records::{Checkout, PRIMARY};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::caller::Resolution;
use crate::unicode::cps;

/// `max(items, key=created)`: the first of equals.
fn newest<T>(items: &[T], created: impl Fn(&T) -> DateTime) -> Option<&T> {
    let mut best: Option<&T> = None;
    for item in items {
        if best.is_none_or(|b| created(item).instant_us() > created(b).instant_us()) {
            best = Some(item);
        }
    }
    best
}

fn none(rule: &str) -> Handoff {
    Handoff::new(None, cps(rule))
}

impl<S: ScopeReader> Membership<S> {
    /// `handoff(caller, episodes)`: the newest session that wrote in the
    /// caller's checkout; for a primary checkout with none of its own, the
    /// newest session of a primary checkout of its project that is not
    /// live here, labelled. Nothing takes a live sibling's run-state.
    pub fn handoff(
        &mut self,
        caller: &Resolution,
        episodes: &[EpisodeRef],
    ) -> Result2<Handoff, S::Error> {
        self.forget_projects();
        let Some(checkout) = &caller.checkout else {
            return Ok(none("no_checkout"));
        };
        let ids: Vec<PyStr> = episodes.iter().map(|e| e.id.clone()).collect();
        let homes = self.homes(&ids)?;
        let home = |id: &PyStr| homes.iter().find(|(i, _)| i == id).map(|(_, h)| h);
        let here = PyValue::Str(checkout.clone());
        let own: Vec<&EpisodeRef> = episodes
            .iter()
            .filter(|e| home(&e.id).is_some_and(|h| h.checkout == here))
            .collect();
        if let Some(latest) = newest(&own, |e| e.created) {
            let mut found = Handoff::new(Some(latest.session_id.clone()), cps("own_checkout"));
            let same = own.iter().filter(|e| e.session_id == latest.session_id);
            found.episodes = same.map(|e| e.id.clone()).collect();
            found.episodes.sort();
            return Ok(found);
        }
        let me = self.checkout(checkout)?;
        if me.kind != cps(PRIMARY) || caller.project.is_none() {
            return Ok(none("none"));
        }
        let project = self.canon(&me.project)?;
        let mut seen: Vec<Checkout> = Vec::new();
        let mut pool: Vec<(&EpisodeRef, Checkout, PyStr)> = Vec::new();
        for e in episodes {
            let Some(h) = home(&e.id).filter(|h| h.home.project.is_text(&project)) else {
                continue;
            };
            let PyValue::Str(id) = &h.checkout else {
                continue;
            };
            let k = match seen.iter().find(|k| k.id == *id) {
                Some(k) => k.clone(),
                None => {
                    let k = self.checkout(id)?;
                    seen.push(k.clone());
                    k
                }
            };
            if k.kind != cps(PRIMARY) {
                continue;
            }
            let state = self.view_state(&k, None);
            if !LIVE_STATES.iter().any(|live| cps(live) == state) {
                pool.push((e, k, state));
            }
        }
        let Some((e, k, state)) = newest(&pool, |(e, _, _)| e.created) else {
            return Ok(none("none"));
        };
        let mut label = cps("prior session of checkout ");
        label.extend_from_slice(&k.id);
        label.extend(cps(" ("));
        label.extend_from_slice(state);
        label.extend(cps(", last at "));
        label.extend_from_slice(k.newest_view().map_or(&k.id, |v| &v.path));
        label.extend(cps(")"));
        let mut ids: Vec<PyStr> = pool
            .iter()
            .filter(|(x, kk, _)| x.session_id == e.session_id && kk.id == k.id)
            .map(|(x, _, _)| x.id.clone())
            .collect();
        ids.sort();
        Ok(Handoff {
            session_id: Some(e.session_id.clone()),
            rule: cps("inherited_from_non_live_checkout"),
            episodes: ids,
            label: Some(label),
        })
    }
}
