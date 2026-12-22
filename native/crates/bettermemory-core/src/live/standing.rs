//! The standing reads a body makes over the live store: the ids that are
//! standing, the records a removal left held, and the refusal's rows.

use super::{failure, not_ported, spelled, Call};
use crate::pyvalue::{PyStr, PyValue};
use crate::review::current_tau;
use crate::standing::{self, ReadError};
use crate::store_bind::errors::{self, BindError};
use crate::store_bind::{Marks, StandingReads, StoreMarks};
use crate::tool_handlers::Failure;
use crate::unicode::cps;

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

    /// `_guard.guard(deps, door, [id], said)`: the refusal, or None with
    /// the row written when the change rests on the user's words.
    pub fn guard(
        &self,
        _door: &str,
        id: &[u32],
        _said: Option<&PyStr>,
    ) -> Result<Option<PyValue>, Failure> {
        let own = self.guarded_ids(&[spelled(id)])?;
        if own.is_empty() || !standing::asking(tau_set()) {
            return Ok(None);
        }
        Err(not_ported("changing a standing memory"))
    }

    /// `standing.held_by_removal(store, [id])`.
    pub fn held_by_removal(&self, id: &str) -> Result<Vec<String>, Failure> {
        let removed = [id.to_owned()];
        self.standing(|reads, tau| standing::held_by_removal(reads, &removed, tau))
    }
}
