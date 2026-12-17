//! The end of `memory_verify` over a real store (`handlers/verify.py`
//! 866-885, unit h_verify-2e): `_stamp_or_stale` whole and
//! `_verify_response` with its event recorded, from what the handler's
//! body holds when it reaches them.
//!
//! [`stamp_or_stale`] is `_stamp_or_stale` (642-714): `home_it` decided
//! from the anchor, the anchoring's `caller_root` and the live root
//! ([`home_it`]), the body's lists and target maps handed to
//! `Store.mark_verified` as the values it takes ([`Attested`]), and the
//! stamp under its `try` ([`stamp::stamp_or_stale`]). [`respond`] is
//! `_verify_response` (717-773): the event recorded, then the response.
//! The store is the [`MembershipBinding`] the handler and the caller's
//! model share; the recorder is a closure, as it is one for the stale
//! event.

use super::handler::Refusal;
use super::respond::{home_it, verify_response, Stamped, Targets};
use super::stamp::{self, Attested, Catch, Homeless, Outcome};
use super::{Machine, Refused};
use crate::fsdata::Fs;
use crate::location_resolve::{Caller, CallerModel};
use crate::membership_lines::Raised;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::store::membership_binding::MembershipBinding;
use crate::store::write::WriteError;
use crate::store::writers::RecordWriteError;
use crate::symbols::SymbolDriftReport;
use crate::use_tokens::Row;

/// Where the record was read, as `_stamp_or_stale` asks it for `home_it`.
pub struct ReadAt<'a> {
    /// `anchor is not None`.
    pub anchor: bool,
    /// `anchoring.caller_root`, None for no anchoring; read only without
    /// an anchor.
    pub caller_root: Option<&'a mut dyn FnMut() -> Option<PyStr>>,
    pub live_root: Option<&'a [u32]>,
}

/// What `memory_verify` attests, as its body holds it: each None where
/// the tool's argument was not passed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Given<'a> {
    pub verified_paths: Option<&'a [PyStr]>,
    pub verified_commits: Option<&'a [PyStr]>,
    pub verified_versions: Option<&'a [PyStr]>,
    pub verified_absent_paths: Option<&'a [PyStr]>,
    pub verified_path_targets: Option<&'a Targets>,
    pub verified_absent_path_targets: Option<&'a Targets>,
    pub claims: Option<&'a [PyStr]>,
    pub verified_head: Option<&'a [u32]>,
}

fn list(values: &[PyStr]) -> PyValue {
    PyValue::List(values.iter().map(|v| PyValue::Str(v.clone())).collect())
}

fn map(targets: &Targets) -> PyValue {
    PyValue::Dict(
        targets
            .iter()
            .map(|(path, target)| {
                let target = target.clone().map_or(PyValue::None, PyValue::Str);
                (PyValue::Str(path.clone()), target)
            })
            .collect(),
    )
}

/// `_stamp_or_stale(deps, memory_id, caller, snapshot, anchoring=...,
/// anchor=..., live_root=..., ...)`: the stamped record or the stale
/// payload. `homeless` and `catch` are [`stamp::stamp_or_stale`]'s.
#[allow(clippy::too_many_arguments)]
pub fn stamp_or_stale<F, M, E>(
    m: &Machine<'_, F>,
    store: &MembershipBinding,
    memory_id: &[u32],
    caller: Option<&mut Caller<M>>,
    snapshot: &Memory,
    at: ReadAt<'_>,
    given: Given<'_>,
    homeless: Homeless<'_, M, E>,
    catch: Catch<'_, E>,
) -> Result<Outcome, E>
where
    F: Fs + ?Sized,
    M: CallerModel,
    E: From<RecordWriteError>
        + From<WriteError>
        + From<Raised>
        + From<M::Error>
        + From<Refusal>
        + From<Refused>,
{
    let home_it = home_it(m, at.anchor, at.caller_root, at.live_root)?;
    let values = [
        given.verified_paths.map(list),
        given.verified_commits.map(list),
        given.verified_versions.map(list),
        given.verified_absent_paths.map(list),
        given.verified_path_targets.map(map),
        given.verified_absent_path_targets.map(map),
        given.claims.map(list),
        given.verified_head.map(|h| PyValue::Str(h.to_vec())),
    ];
    let attested = Attested {
        verified_paths: values[0].as_ref(),
        verified_commits: values[1].as_ref(),
        verified_versions: values[2].as_ref(),
        verified_absent_paths: values[3].as_ref(),
        verified_path_targets: values[4].as_ref(),
        verified_absent_path_targets: values[5].as_ref(),
        claims: values[6].as_ref(),
        verified_head: values[7].as_ref(),
    };
    stamp::stamp_or_stale(
        store, memory_id, caller, snapshot, home_it, attested, homeless, catch,
    )
}

/// `_verify_response(deps, memory, note, symbol_drift)`: the event
/// recorded (`deps.recorder.record("verify", **event)`), then the
/// response.
pub fn respond<E>(
    stamped: &Memory,
    note: Option<&[u32]>,
    symbol_drift: &SymbolDriftReport,
    record: &mut dyn FnMut(Row) -> Result<(), E>,
) -> Result<PyValue, E> {
    let said = verify_response(Stamped::from(stamped), note, symbol_drift);
    record(said.event)?;
    Ok(said.response)
}
