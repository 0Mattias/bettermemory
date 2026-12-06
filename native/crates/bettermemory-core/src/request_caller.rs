//! The caller a request reads claims for, and whether a record has a
//! home (`handlers/_shared.py` 433-474, unit h__shared-3): `request_cwd`,
//! `has_home` and `caller_anchoring`.
//!
//! Every collaborator is an argument: the origin capture
//! (`_handlers.capture_origin`), the harness session
//! (`identity.current_harness_session`), `store_versions.writes_rolled_back`
//! as the trait [`RolledBack`], `location.resolve_caller` as a closure over
//! the [`Request`] (its hands are the binding's), and `Anchoring` as a
//! closure over the [`Caller`].

use rusqlite::Connection;

use crate::location_resolve::{Caller, Policy, Request, FETCH_BUDGET};
use crate::origin_model::CapturedOrigin;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::membership::membership_rows;
use crate::store::write::WriteError;
use crate::unicode::cps;

/// `store_versions.writes_rolled_back(store)`: run `body` with whether
/// its writes are rolled back at its end (a store open for reading only
/// by its versions), and answer the body's value, or the error the
/// context itself raised (the pragma, the writer check, the rollback).
pub trait RolledBack {
    type Error;
    fn writes_rolled_back<T>(&mut self, body: impl FnOnce(bool) -> T) -> Result<T, Self::Error>;
}

/// What `caller_anchoring` raised: the store's context, or the caller's
/// resolution (passed through the rolled-back block unchanged).
#[derive(Debug, PartialEq)]
pub enum AnchoringError<S, R> {
    Store(S),
    Resolve(R),
}

/// `request_cwd()`: the cwd of the request's captured origin (None when
/// that directory no longer exists).
pub fn request_cwd(capture_origin: impl FnOnce() -> CapturedOrigin) -> Option<PyStr> {
    capture_origin().origin.cwd
}

/// `has_home(store, record_id)`: whether the record has a home row,
/// `store.membership_rows("homes", where={"record_id": record_id})`.
pub fn has_home(conn: &Connection, record_id: &[u32]) -> Result<bool, WriteError> {
    let where_ = [(cps("record_id"), PyValue::Str(record_id.to_vec()))];
    Ok(!membership_rows(conn, "homes", Some(&where_), None, &[])?.is_empty())
}

/// The `Request` `caller_anchoring` hands `resolve_caller`: the store's
/// path, `config.membership` with the checkout token's write off where
/// the block's writes are rolled back, `cwd`, the harness session, the
/// process's machine and `FETCH_BUDGET` (the defaults it does not pass).
pub fn request(
    store_path: &[u32],
    policy: Policy,
    rolled_back: bool,
    cwd: Option<PyStr>,
    session: Option<PyStr>,
) -> Request {
    Request {
        store_path: store_path.to_vec(),
        policy: Policy {
            write_token: policy.write_token && !rolled_back,
            strict: policy.strict,
        },
        cwd,
        session,
        identity: None,
        budget: FETCH_BUDGET,
    }
}

/// `caller_anchoring(store, config)`: inside `writes_rolled_back`, the
/// cwd (`request_cwd`), then the session, then `resolve_caller` over the
/// [`request`]; after the block, the anchoring built from the caller.
/// Answers (anchoring, caller).
#[allow(clippy::too_many_arguments)]
pub fn caller_anchoring<S, M, A, E>(
    store: &mut S,
    store_path: &[u32],
    policy: Policy,
    capture_origin: impl FnOnce() -> CapturedOrigin,
    session: impl FnOnce() -> Option<PyStr>,
    resolve_caller: impl FnOnce(&Request) -> Result<Caller<M>, E>,
    anchoring: impl FnOnce(&Caller<M>) -> A,
) -> Result<(A, Caller<M>), AnchoringError<S::Error, E>>
where
    S: RolledBack,
{
    let resolved = store
        .writes_rolled_back(|rolled_back| {
            let cwd = request_cwd(capture_origin);
            let req = request(store_path, policy, rolled_back, cwd, session());
            resolve_caller(&req)
        })
        .map_err(AnchoringError::Store)?;
    let caller = resolved.map_err(AnchoringError::Resolve)?;
    Ok((anchoring(&caller), caller))
}
