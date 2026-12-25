//! The ladder with every rung its own (unit callermodel-1): `resolve` as
//! `Membership.resolve` runs it, where the units of the ladder each took
//! their neighbours as arguments. [`Host`] holds what is left to the
//! machine: the location's history reader, the project file, the token's
//! file, the declared folders' reads and the path flavour.
//!
//! What is bound here, each to the model's own method:
//! `self._subproject`, `self.prefetch_declared`, the spellings it kept
//! (`Membership::declared_spellings`), `self._shared_remint` over
//! `_carriers`, `membership_alias.rejoin` and `membership_alias.planned`.

use std::rc::Rc;

use super::resolve::{ResolveError, Resolver, Rungs};
use crate::capture::location::Location;
use crate::fsdata::Flavour;
use crate::membership::ladder::Unread;
use crate::membership::queries::ProjectFileId;
use crate::membership::rung::TokenNow;
use crate::membership::shared_heal::token_error;
use crate::membership::sight::SightReads;
use crate::membership::{Error, Membership, MembershipStore, Query, Result2};
use crate::membership_alias::AliasLog;
use crate::membership_folder::DeclaredBatch;
use crate::membership_records::records::Checkout;
use crate::membership_rows::checkout_from;
use crate::membership_shared::try_shared_remint;
use crate::pyvalue::{PyStr, PyValue};
use crate::session::OrderedMap;
use crate::store::caller::Resolution;
use crate::unicode::cps;
use std::collections::BTreeSet;

/// What a resolution asks of the machine.
pub struct Host<'a, E> {
    /// `loc.history`, the same reader where it can ask git, and the
    /// orders a Python caller iterated its sets in (empty in the product:
    /// code-point order).
    pub reads: SightReads<'a, E>,
    /// The root project file of a view's path
    /// (`membership::queries::ProjectFileId`).
    pub file: ProjectFileId<'a>,
    /// `_token_read(git_dir)`.
    pub token_read: TokenNow<'a, E>,
    /// The batch of `view_path` reads one `prefetch_declared` runs
    /// (`bounded_reads` on the process's board), made anew for each.
    pub declared: &'a mut dyn FnMut() -> DeclaredBatch<'static>,
    /// `membership_records._DIR_PATHS`.
    pub dir_paths: Flavour,
}

/// `_carriers(self, tokens)` over the store alone: the checkouts
/// recording any of `tokens`, their views not read.
pub fn carriers_in<S: MembershipStore>(
    store: &S,
    tokens: &[PyStr],
) -> Result2<Vec<Checkout>, S::Error> {
    let wanted: BTreeSet<&PyStr> = tokens.iter().collect();
    let values = wanted
        .into_iter()
        .map(|t| PyValue::Str(t.clone()))
        .collect();
    let rows = store
        .membership_rows(
            "checkouts",
            &Query {
                column_in: Some((cps("token"), values)),
                ..Query::default()
            },
        )
        .map_err(Error::Store)?;
    rows.iter()
        .map(|r| checkout_from(r, &[]).map_err(Error::Raised))
        .collect()
}

impl<S: AliasLog> Membership<S> {
    /// `resolve(loc, strict=..., declared=...)` with the ladder's own
    /// rungs, over `host`.
    pub fn resolve_on(
        &mut self,
        host: Host<'_, S::Error>,
        loc: &Location,
        strict: bool,
        declared: Option<&mut OrderedMap<PyStr, Option<PyStr>>>,
    ) -> Result<Resolution, ResolveError<S::Error>> {
        self.on_host(host, |m, r| m.resolve(r, loc, strict, declared))
    }

    /// `run` with the resolver whose rungs are the ladder's own over
    /// `host`.
    pub fn on_host<T>(
        &mut self,
        host: Host<'_, S::Error>,
        run: impl FnOnce(&mut Self, &mut Resolver<'_, S>) -> T,
    ) -> T {
        let Host {
            reads,
            file,
            token_read,
            declared: batch,
            dir_paths,
        } = host;
        let history = reads.history;
        let store = Rc::clone(&self.store);
        let mut rejoin =
            |m: &mut Membership<S>, k: &Checkout, at: &Location, tenant: Option<&[u32]>| {
                m.rejoin(k, at, history, tenant)
            };
        let mut subproject = |m: &mut Membership<S>, at: &Location, k: &Checkout, pid: &[u32]| {
            m.subproject(at, k, pid, file)
        };
        let mut remint = |k: &Checkout, at: &Location, found: Option<&PyStr>| {
            try_shared_remint(
                k,
                at,
                found,
                |tokens| carriers_in(&*store, tokens),
                |e| token_error(&e),
            )
        };
        let mut planned =
            |m: &mut Membership<S>, projects: &[PyStr], at: &Location, k: Option<&Checkout>| {
                m.planned(projects, at, k, history.is_some())
            };
        let mut prefetch =
            |m: &mut Membership<S>,
             at: &Location,
             beside: &mut dyn FnMut(&mut Membership<S>) -> Result<(), Unread>,
             kept: Option<&mut OrderedMap<PyStr, Option<PyStr>>>| {
                m.prefetch_declared_in(
                    dir_paths,
                    std::slice::from_ref(at),
                    Some(beside),
                    kept,
                    batch(),
                )
            };
        let mut snapshot = |m: &Membership<S>| m.declared_spellings();
        let mut r = Resolver {
            rungs: Rungs {
                reads,
                rejoin: &mut rejoin,
                file,
                subproject: &mut subproject,
            },
            remint: &mut remint,
            token_read,
            planned: &mut planned,
            prefetch: &mut prefetch,
            declared_snapshot: &mut snapshot,
            dir_paths,
        };
        run(self, &mut r)
    }
}
