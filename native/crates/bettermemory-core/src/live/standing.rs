//! The standing reads a body makes over the live store: the ids that are
//! standing, the records a removal left held, and the refusal's rows.

use std::collections::HashSet;

use super::guard::Guard;
use super::{failure, spelled, Call};
use crate::pyvalue::{PyStr, PyValue};
use crate::review::current_tau;
use crate::standing::{self, ReadError};
use crate::standing_guard::GuardDeps;
use crate::store_bind::errors::{self, BindError};
use crate::store_bind::{Marks, StandingReads, StoreMarks};
use crate::tool_handlers::Failure;
use crate::unicode::cps;

/// `_HELD_HINT` of `handlers/standing_review.py`.
const HELD_HINT: &str = "Each memory under `held` is standing and came back into force through \
this call. It is held out of force, not delivered and on no roster, until it is read against \
every other standing memory in force: give its standing answer, which shows it the roster, with ";

/// A bound read's error as the tool boundary meets it.
pub fn bound(e: &BindError) -> Failure {
    match e {
        BindError::Raised { class, text } => {
            failure::raised(class, text.as_deref().unwrap_or_default())
        }
        BindError::NotPorted(what) => Failure::Other(cps(what)),
    }
}

/// `review.current_tau() is not None`.
pub fn tau_set() -> bool {
    current_tau().is_some()
}

impl Call<'_> {
    /// `read` over the store's standing reads, with the first error one of
    /// them met.
    pub fn standing<T>(
        &self,
        read: impl FnOnce(&mut StandingReads<'_>, bool) -> Result<T, ReadError>,
    ) -> Result<T, Failure> {
        let store = &self.deps.store;
        let path = spelled(&store.path);
        let (out, warnings) = store.binding.with_reader(|open| {
            let marks = Marks::Store(StoreMarks::new(open));
            let mut reads = StandingReads::new(open.connection(), &path, tau_set(), marks);
            let out = read(&mut reads, tau_set());
            let out = match reads.failed() {
                Some(e) => Err(bound(e)),
                None => out.map_err(|e| bound(&errors::standing(e))),
            };
            (out, reads.warnings().to_vec())
        });
        for line in warnings {
            self.log_line("bettermemory.store", &cps(&line));
        }
        out
    }

    /// `standing.guarded_ids(store, ids)`.
    pub fn guarded_ids(&self, ids: &[String]) -> Result<Vec<String>, Failure> {
        self.standing(|reads, _| standing::guarded_ids(reads, ids))
    }

    /// `standing.held_by_removal(store, [id])`.
    pub fn held_by_removal(&self, id: &str) -> Result<Vec<String>, Failure> {
        let removed = [id.to_owned()];
        self.standing(|reads, tau| standing::held_by_removal(reads, &removed, tau))
    }

    /// `_standing_review.with_held(reply, held_reply(deps, ids))`: the
    /// reply, with the standing memories of `ids` this call brought back
    /// into force, held until each is read, and the update that reads it.
    pub fn with_held(&self, reply: PyValue, ids: &[String]) -> Result<PyValue, Failure> {
        let held = match ids {
            [] => HashSet::new(),
            ids => self.standing(|reads, tau| standing::held_ids(reads, Some(ids), tau))?,
        };
        let mut ordered: Vec<PyStr> = Vec::new();
        for id in ids.iter().filter(|i| held.contains(*i)).map(|i| cps(i)) {
            if !ordered.contains(&id) {
                ordered.push(id);
            }
        }
        if ordered.is_empty() {
            return Ok(reply);
        }
        let mut guard = Guard::new(*self);
        let caller = guard.resolved()?;
        let rows = guard.refusal_rows(&ordered, &caller);
        guard.settle()?;
        let calls: Vec<String> = ordered
            .iter()
            .map(|i| format!("memory_update(id=\"{}\", standing=<0 to 1>)", spelled(i)))
            .collect();
        let hint = cps(&format!("{HELD_HINT}{}.", calls.join(", ")));
        let PyValue::Dict(items) = &reply else {
            return Ok(reply);
        };
        let mut out = items.clone();
        out.push((PyValue::str("held"), rows));
        let key = PyValue::str("hint");
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some((_, PyValue::Str(own))) if !own.is_empty() => {
                own.push(u32::from(b' '));
                own.extend(hint);
            }
            Some((_, own)) => *own = PyValue::Str(hint),
            None => out.push((key, PyValue::Str(hint))),
        }
        Ok(PyValue::Dict(out))
    }
}
