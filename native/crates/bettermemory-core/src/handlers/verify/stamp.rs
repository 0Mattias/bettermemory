//! `_stamp` of `handlers/verify.py` (323-384), unit h_verify-2a: the
//! stamp, the record's home and the caller's HEAD as a witness, in one
//! batch of the store; and the `try` `_stamp_or_stale` (663-714) puts
//! around it ([`stamp_or_stale`]).
//!
//! The store is the [`MembershipBinding`] the handler and the caller's
//! model share, as `deps.store` is the store the reference's model writes
//! through: `with deps.store.batch():` is [`MembershipBinding::batch_with`],
//! so the stamp alone commits or everything the block wrote is taken back,
//! and a batch already held is joined under a savepoint. The caller is a
//! [`Caller`] over any [`CallerModel`]; the model's `home(record_id)`, which
//! the trait does not carry, is the closure `homeless` (whether it answers
//! None), called only where the reference calls it.
//!
//! The order of effects is the reference's: `mark_verified` (its check of
//! `verified_head`, then the record, the compare of both snapshot fields
//! and the write), then with a caller and `home_it` the model's read of
//! the record's home, `caller.home()` and the `home` row, then
//! `caller.add_head_witness("verify")`. The first error ends the block.

use super::handler::Refusal;
use super::respond::{stale, stamp_failed};
use crate::datetime::DateTime;
use crate::location_resolve::{Caller, CallerModel};
use crate::membership::MembershipStore;
use crate::membership_lines::Raised;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::store::membership_binding::MembershipBinding;
use crate::store::write::WriteError;
use crate::store::writers::{RecordWriteError, Verify};
use crate::unicode::{self, cps};
use crate::use_tokens::Row;

/// The attestations `_stamp` passes to `Store.mark_verified` as they
/// came: each the Python value the handler holds, None the reference's
/// None.
#[derive(Clone, Copy, Debug, Default)]
pub struct Attested<'a> {
    pub verified_paths: Option<&'a PyValue>,
    pub verified_commits: Option<&'a PyValue>,
    pub verified_versions: Option<&'a PyValue>,
    pub verified_absent_paths: Option<&'a PyValue>,
    pub verified_path_targets: Option<&'a PyValue>,
    pub verified_absent_path_targets: Option<&'a PyValue>,
    pub claims: Option<&'a PyValue>,
    pub verified_head: Option<&'a PyValue>,
}

/// The source `_stamp` gives the caller's HEAD witness.
pub const WITNESS_SOURCE: &str = "verify";

/// `caller.model.home(record_id) is None`, asked of the caller's model.
pub type Homeless<'a, M, E> = &'a mut dyn FnMut(&mut M, &[u32]) -> Result<bool, E>;

/// `_stamp(deps, caller, snapshot, home_it=..., ...)`: the record as
/// stamped. `homeless(model, id)` is `caller.model.home(id) is None`.
pub fn stamp<M, E>(
    store: &MembershipBinding,
    mut caller: Option<&mut Caller<M>>,
    snapshot: &Memory,
    home_it: bool,
    attested: Attested<'_>,
    homeless: Homeless<'_, M, E>,
) -> Result<Memory, E>
where
    M: CallerModel,
    E: From<RecordWriteError> + From<WriteError> + From<Raised> + From<M::Error>,
{
    // A snapshot is a record the store answered, so its id is text
    // SQLite holds; one that is not (a lone surrogate) is looked up as ''.
    let id = unicode::to_string(&snapshot.fields.id).unwrap_or_default();
    let expected_last = match &snapshot.fields.last_verified_at {
        Some(at) => PyValue::DateTime(*at),
        None => PyValue::None,
    };
    let expected_updated = PyValue::DateTime(snapshot.fields.updated);
    let verify = Verify {
        verified_paths: attested.verified_paths,
        verified_commits: attested.verified_commits,
        verified_versions: attested.verified_versions,
        verified_absent_paths: attested.verified_absent_paths,
        verified_path_targets: attested.verified_path_targets,
        verified_absent_path_targets: attested.verified_absent_path_targets,
        claims: attested.claims,
        verified_head: attested.verified_head,
        expected_last_verified_at: Some(&expected_last),
        expected_updated: Some(&expected_updated),
        check_expected: true,
        session: None,
    };
    store.batch_with(&mut || {
        let (memory, _) = store.in_transaction(
            |tx| tx.mark_verified(&id, verify),
            |s, p| {
                s.mark_verified(p, &id, verify)
                    .map(|done| (done.value, done.committed))
            },
        )?;
        let Some(caller) = caller.as_deref_mut() else {
            return Ok(memory);
        };
        if home_it && homeless(&mut caller.model, &snapshot.fields.id)? {
            let home = caller.home()?;
            let decided = memory
                .fields
                .last_verified_at
                .as_ref()
                .unwrap_or(&memory.fields.updated)
                .isoformat_utc();
            let row = PyValue::Dict(vec![
                (
                    PyValue::str("record_id"),
                    PyValue::Str(snapshot.fields.id.clone()),
                ),
                (PyValue::str("kind"), PyValue::str("memory")),
                (PyValue::str("project"), PyValue::Str(home.project)),
                (
                    PyValue::str("checkout"),
                    home.checkout.map_or(PyValue::None, PyValue::Str),
                ),
                (PyValue::str("rule"), PyValue::Str(home.rule)),
                (PyValue::str("decided"), PyValue::str(&decided)),
            ]);
            store.put_membership(&cps("home"), &row, None)?;
        }
        caller.add_head_witness(&cps(WITNESS_SOURCE))?;
        Ok(memory)
    })
}

/// `_stamp_or_stale`'s answer: the stamped record, or the stale payload.
#[derive(Debug)]
pub enum Outcome {
    Stamped(Box<Memory>),
    Stale(PyValue),
}

/// How [`stamp_or_stale`] reads what the stamp raised, and where it
/// records.
pub struct Catch<'a, E> {
    /// `except ConcurrentUpdateError as exc`: `exc.memory_id` and
    /// `exc.current_updated`, None for any other error.
    pub concurrent: &'a dyn Fn(&E) -> Option<(PyStr, DateTime)>,
    /// `except OSError as exc`: `str(exc)`, None for any other error.
    pub os_error: &'a dyn Fn(&E) -> Option<PyStr>,
    /// `deps.recorder.record("verify", **event)`.
    pub record: &'a mut dyn FnMut(Row) -> Result<(), E>,
}

/// `_stamp_or_stale(deps, memory_id, caller, snapshot, ...)` (642-714)
/// past its `home_it` ([`home_it`](super::respond::home_it)): the stamp;
/// a ConcurrentUpdateError recorded and answered as the stale payload
/// ([`stale`]); an OSError raised again as the ValueError
/// [`stamp_failed`] words, a [`Refusal`]; any other error as it is.
/// `memory_id` is the tool's argument, which the ValueError names.
#[allow(clippy::too_many_arguments)]
pub fn stamp_or_stale<M, E>(
    store: &MembershipBinding,
    memory_id: &[u32],
    caller: Option<&mut Caller<M>>,
    snapshot: &Memory,
    home_it: bool,
    attested: Attested<'_>,
    homeless: Homeless<'_, M, E>,
    catch: Catch<'_, E>,
) -> Result<Outcome, E>
where
    M: CallerModel,
    E: From<RecordWriteError> + From<WriteError> + From<Raised> + From<M::Error> + From<Refusal>,
{
    match stamp(store, caller, snapshot, home_it, attested, homeless) {
        Ok(memory) => Ok(Outcome::Stamped(Box::new(memory))),
        Err(e) => {
            if let Some((id, updated)) = (catch.concurrent)(&e) {
                let said = stale(&id, &updated);
                (catch.record)(said.event)?;
                return Ok(Outcome::Stale(said.response));
            }
            match (catch.os_error)(&e) {
                Some(text) => Err(Refusal(stamp_failed(memory_id, &text)).into()),
                None => Err(e),
            }
        }
    }
}
