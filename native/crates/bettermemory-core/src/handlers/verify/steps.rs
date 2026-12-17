//! `memory_verify`'s steps bound to the units that port them
//! (`handlers/verify.py` 783-885, unit h_verify-2j): [`Bound`] is a
//! [`Steps`] over a real store, the disk and the repository rule, so
//! [`memory_verify`](super::handler::memory_verify) runs whole.
//!
//! Bound here: `_check_verify_args`, `_load_verify_snapshot`
//! (`record_reads::load_one`), `_verify_read_site` (the store's home row,
//! the crate's [`Anchoring`] and the root's liveness), `compile_targets`,
//! and the steps of units h_verify-2e to h_verify-2i.
//!
//! Left to the caller, as [`Seams`]: the session's turn, the request's
//! directory, the caller's resolution with the anchoring built from it
//! (`caller_anchoring`), `origin.head_sha`, the recorder, and how its
//! error type reads the two errors `_stamp_or_stale` catches. The parsed
//! module still comes through `ModuleBindings` and `ModuleNames`.

use std::cell::RefCell;

use super::bound::{
    self, refuse_evidence_free, refuse_unseen, symbol_drift, ClaimsStopped, Given, HostStopped,
};
use super::checks::{self, OriginFacts, SiteEffects};
use super::handler::{Args, Evidence, Outcome, Refusal, Site, Stamp, Steps};
use super::stamp::{self, Catch};
use super::{check_verify_args, AnchorFacts, Arg, Machine, Refused};
use crate::anchor_host::HostDrift;
use crate::attestation_paths::{record_paths, Mode, Record, Targets};
use crate::claims::oracle::ModuleBindings;
use crate::datetime::DateTime;
use crate::fsdata::Fs;
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::follow::Records;
use crate::location_resolve::{Caller, CallerModel};
use crate::membership_lines::Raised;
use crate::pysyntax::literal::LiteralError;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::request_caller::has_home;
use crate::store::membership_binding::MembershipBinding;
use crate::store::record_reads::{load_one, ReadError};
use crate::store::write::WriteError;
use crate::store::writers::RecordWriteError;
use crate::symbols::extract::{BodyError, ExtractError};
use crate::symbols::{ModuleNames, SymbolDriftReport};
use crate::unicode::cps;
use crate::use_tokens::Row;
use crate::verify_anchoring::anchor::{Anchoring, ClaimAnchor};
use crate::verify_anchoring::detect::DriftError;

/// What the bound handler takes from its caller.
pub trait Seams {
    /// The caller's model (`caller.model`).
    type Model: CallerModel;
    /// What the handler raises.
    type Error: From<Refusal>
        + From<Refused>
        + From<ReadError>
        + From<WriteError>
        + From<RecordWriteError>
        + From<Raised>
        + From<<Self::Model as CallerModel>::Error>
        + From<DriftError>
        + From<LiteralError>
        + From<ExtractError>;

    /// `deps.sessions.for_request(ctx)` and `_advance_turn(state,
    /// deps.recorder)`.
    fn advance_turn(&mut self) -> Result<(), Self::Error>;
    /// `request_cwd()`.
    fn request_cwd(&mut self) -> Option<PyStr>;
    /// `caller_anchoring(deps.store, deps.config)`.
    #[allow(clippy::type_complexity)]
    fn caller_anchoring(&mut self) -> Result<(Anchoring, Caller<Self::Model>), Self::Error>;
    /// `origin.head_sha(Path(root))`.
    fn head_sha(&mut self, root: &[u32]) -> Option<PyStr>;
    /// `deps.recorder.record("verify", **event)`.
    fn record(&mut self, event: Row) -> Result<(), Self::Error>;
    /// `caller.model.home(record_id) is None`.
    fn homeless(&mut self, model: &mut Self::Model, record_id: &[u32])
        -> Result<bool, Self::Error>;
    /// `except ConcurrentUpdateError as exc`: `exc.memory_id` and
    /// `exc.current_updated`, None for any other error.
    fn concurrent(error: &Self::Error) -> Option<(PyStr, DateTime)>;
    /// `except OSError as exc`: `str(exc)`, None for any other error.
    fn os_error(error: &Self::Error) -> Option<PyStr>;
}

/// `memory_verify`'s steps over a store, a disk and the repository rule.
/// `m` names the disk `drift` reads.
pub struct Bound<'a, 'h, F: Fs, A: Answers + ?Sized, R: Records + ?Sized, B: ?Sized, N: ?Sized, S> {
    pub m: &'a Machine<'a, F>,
    pub store: &'a MembershipBinding,
    pub drift: &'a mut HostDrift<'h, F, A, R>,
    /// `ast.parse` and the bindings `check_claim` reads of it.
    pub modules: &'a B,
    /// `ast.parse` and the names `check_symbol_citations` reads of it.
    pub names: &'a N,
    pub seams: S,
}

fn facts(anchor: &ClaimAnchor) -> AnchorFacts {
    AnchorFacts {
        root: anchor.root.as_deref().map(cps),
        convicting: anchor.convicting(),
    }
}

/// An id as `Anchoring` keys it (a stored id is ASCII).
fn id_text(id: &[u32]) -> String {
    id.iter()
        .map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn record_of(snapshot: &Memory) -> Record {
    let f = &snapshot.fields;
    Record {
        verified_paths: f.verified_paths.clone(),
        verified_absent_paths: f.verified_absent_paths.clone(),
        verified_path_targets: f.verified_path_targets.clone(),
        verified_absent_path_targets: f.verified_absent_path_targets.clone(),
    }
}

fn host_stopped<E: From<Refused> + From<DriftError>>(stopped: HostStopped) -> E {
    match stopped {
        HostStopped::Refused(r) => r.into(),
        HostStopped::Drift(e) => e.into(),
    }
}

impl<F, A, R, B, N, S> Steps for Bound<'_, '_, F, A, R, B, N, S>
where
    F: Fs,
    A: Answers + ?Sized,
    R: Records + ?Sized,
    B: ModuleBindings + ?Sized,
    N: ModuleNames + ?Sized,
    S: Seams,
{
    type Snapshot = Memory;
    type Anchoring = RefCell<Anchoring>;
    type Caller = Caller<S::Model>;
    type Anchor = ClaimAnchor;
    type Symbols = SymbolDriftReport;
    type Stamped = Box<Memory>;
    type Error = S::Error;

    fn advance_turn(&mut self) -> Result<(), S::Error> {
        self.seams.advance_turn()
    }

    /// The JSON layer checks each argument's type; here every argument
    /// passed is of its type.
    fn check_args(&mut self, args: &Args<'_>) -> Result<(), S::Error> {
        fn arg<T>(value: Option<T>) -> Arg<T> {
            value.map_or(Arg::Absent, Arg::Given)
        }
        check_verify_args(
            arg(args.note),
            [
                arg(args.verified_paths),
                arg(args.verified_commits),
                arg(args.verified_versions),
                arg(args.verified_absent_paths),
            ],
        )
        .map_err(|message| Refusal(message).into())
    }

    fn load(&mut self, id: &[u32]) -> Result<Memory, S::Error> {
        Ok(self.store.with_connection(|conn| load_one(conn, id))?)
    }

    /// The gate's readers answer plain values: the first raise is kept,
    /// nothing is read or resolved after it, and it is raised once the
    /// gate returns.
    fn read_site(
        &mut self,
        id: &[u32],
        snapshot: &Memory,
    ) -> Result<Site<RefCell<Anchoring>, Caller<S::Model>, ClaimAnchor>, S::Error> {
        let worktree_root = snapshot
            .fields
            .origin
            .as_ref()
            .and_then(|o| o.worktree_root.as_deref());
        let raised: RefCell<Option<S::Error>> = RefCell::new(None);
        let stopped = || raised.borrow().is_some();
        let keep = |e: S::Error| {
            let mut slot = raised.borrow_mut();
            if slot.is_none() {
                *slot = Some(e);
            }
        };
        let seams = RefCell::new(&mut self.seams);
        let mut caller: Option<Caller<S::Model>> = None;
        let (store, drift) = (self.store, &*self.drift);
        let record_id = id_text(id);
        let site = checks::verify_read_site(
            self.m,
            worktree_root,
            SiteEffects {
                has_home: &mut || match store.with_connection(|conn| has_home(conn, id)) {
                    Ok(homed) => homed,
                    Err(e) => {
                        keep(e.into());
                        false
                    }
                },
                request_cwd: &mut || {
                    if stopped() {
                        return None;
                    }
                    seams.borrow_mut().request_cwd()
                },
                caller_anchoring: &mut || {
                    if stopped() {
                        return None;
                    }
                    match seams.borrow_mut().caller_anchoring() {
                        Ok((anchoring, resolved)) => {
                            caller = Some(resolved);
                            Some(anchoring)
                        }
                        Err(e) => {
                            keep(e);
                            None
                        }
                    }
                },
                for_record: &mut |anchoring: &mut Option<Anchoring>, origin_root| {
                    anchoring.as_mut()?.for_record_at(&record_id, origin_root)
                },
                anchor_root: &|anchor: &ClaimAnchor| anchor.root.as_deref().map(cps),
                root_is_live: &mut |root| {
                    if stopped() {
                        return false;
                    }
                    drift.root_is_live(root).unwrap_or_else(|e| {
                        keep(DriftError::Raised(e).into());
                        false
                    })
                },
            },
        );
        if let Some(e) = raised.into_inner() {
            return Err(e);
        }
        let site = site?;
        Ok(Site {
            origin_root: site.origin_root,
            anchoring: site.anchoring.flatten().map(RefCell::new),
            caller,
            anchor: site.anchor,
            live_root: site.live_root,
        })
    }

    fn anchor_root(&self, anchor: &ClaimAnchor) -> Option<PyStr> {
        anchor.root.as_deref().map(cps)
    }

    fn compile_targets(
        &mut self,
        values: &[PyStr],
        root: Option<&[u32]>,
        mode: Mode,
        absent: bool,
    ) -> Result<(Vec<PyStr>, Targets), S::Error> {
        self.drift
            .compile_targets(values, root, mode, absent)
            .map_err(|e| DriftError::Raised(e).into())
    }

    fn refuse_unseen(
        &mut self,
        checked_paths: Option<&[PyStr]>,
        snapshot: &Memory,
        origin_root: Option<&[u32]>,
        anchor: Option<&ClaimAnchor>,
        live_root: Option<&[u32]>,
    ) -> Result<(), S::Error> {
        let stored = record_paths(&record_of(snapshot), false);
        refuse_unseen(
            self.m,
            self.drift,
            checked_paths,
            &stored,
            origin_root,
            anchor,
            live_root,
        )
        .map_err(host_stopped)
    }

    fn verify_claims(
        &mut self,
        claims: Option<&[PyStr]>,
        snapshot: &Memory,
        origin_root: Option<&[u32]>,
        anchor: Option<&ClaimAnchor>,
    ) -> Result<Option<Vec<PyStr>>, S::Error> {
        bound::verify_claims(
            self.m,
            self.modules,
            claims,
            &snapshot.fields.claims,
            origin_root,
            anchor,
        )
        .map_err(|stopped| match stopped {
            ClaimsStopped::Refused(r) => r.into(),
            ClaimsStopped::Gap(g) => g.into(),
        })
    }

    fn stores_paths(&mut self, snapshot: &Memory, absent: bool) -> Result<bool, S::Error> {
        Ok(!record_paths(&record_of(snapshot), absent).items.is_empty())
    }

    fn stores_claims(&mut self, snapshot: &Memory) -> bool {
        !snapshot.fields.claims.is_empty()
    }

    fn refuse_evidence_free(
        &mut self,
        id: &[u32],
        snapshot: &Memory,
        origin_root: Option<&[u32]>,
        evidence: Evidence,
        anchor: Option<&ClaimAnchor>,
    ) -> Result<(), S::Error> {
        refuse_evidence_free(
            self.m,
            self.drift,
            id,
            &snapshot.fields.body,
            origin_root,
            evidence,
            anchor,
        )
        .map_err(host_stopped)
    }

    fn symbols(
        &mut self,
        snapshot: &Memory,
        origin_root: Option<&[u32]>,
        anchor: Option<&ClaimAnchor>,
    ) -> Result<SymbolDriftReport, S::Error> {
        symbol_drift(
            self.m,
            self.names,
            &snapshot.fields.body,
            origin_root,
            anchor,
        )
        .map_err(|stopped| match stopped {
            BodyError::Extract(e) => e.into(),
            BodyError::Declined(_) => Refused::NotPorted.into(),
        })
    }

    fn verified_head(
        &mut self,
        snapshot: &Memory,
        anchoring: Option<&RefCell<Anchoring>>,
        anchor: Option<&ClaimAnchor>,
        origin_root: Option<&[u32]>,
    ) -> Result<Option<PyStr>, S::Error> {
        let origin = snapshot.fields.origin.as_ref().map(|o| OriginFacts {
            repo: o.repo.is_some(),
            worktree_root: o.worktree_root.as_deref(),
        });
        let mut raised: Option<DriftError> = None;
        let (drift, seams) = (&*self.drift, &mut self.seams);
        let head = checks::verified_head(
            origin,
            &snapshot.fields.id,
            anchoring.map(|a| {
                |id: &[u32]| {
                    a.borrow_mut()
                        .for_record_at(&id_text(id), None)
                        .as_ref()
                        .map(facts)
                }
            }),
            anchor.map(facts).as_ref(),
            origin_root,
            |root| {
                drift.root_is_live(root).unwrap_or_else(|e| {
                    raised = Some(DriftError::Raised(e));
                    false
                })
            },
            |root| seams.head_sha(root),
        );
        match raised {
            Some(e) => Err(e.into()),
            None => Ok(head),
        }
    }

    fn stamp_or_stale(
        &mut self,
        id: &[u32],
        snapshot: &Memory,
        stamp: Stamp<'_, RefCell<Anchoring>, Caller<S::Model>, ClaimAnchor>,
    ) -> Result<Outcome<Box<Memory>>, S::Error> {
        let mut caller = stamp.caller;
        let mut caller_root = || {
            stamp
                .anchoring
                .and_then(|a| a.borrow_mut().caller_root())
                .map(|root| cps(&root))
        };
        let seams = RefCell::new(&mut self.seams);
        let outcome = bound::stamp_or_stale(
            self.m,
            self.store,
            id,
            caller.as_mut(),
            snapshot,
            bound::ReadAt {
                anchor: stamp.anchor.is_some(),
                caller_root: stamp
                    .anchoring
                    .is_some()
                    .then_some(&mut caller_root as &mut dyn FnMut() -> Option<PyStr>),
                live_root: stamp.live_root,
            },
            Given {
                verified_paths: stamp.verified_paths.as_deref(),
                verified_commits: stamp.verified_commits,
                verified_versions: stamp.verified_versions,
                verified_absent_paths: stamp.verified_absent_paths.as_deref(),
                verified_path_targets: stamp.verified_path_targets.as_deref(),
                verified_absent_path_targets: stamp.verified_absent_path_targets.as_deref(),
                claims: stamp.claims.as_deref(),
                verified_head: stamp.verified_head.as_deref(),
            },
            &mut |model, record_id| seams.borrow_mut().homeless(model, record_id),
            Catch {
                concurrent: &S::concurrent,
                os_error: &S::os_error,
                record: &mut |event| seams.borrow_mut().record(event),
            },
        )?;
        Ok(match outcome {
            stamp::Outcome::Stamped(memory) => Outcome::Stamped(memory),
            stamp::Outcome::Stale(payload) => Outcome::Stale(payload),
        })
    }

    fn respond(
        &mut self,
        stamped: Box<Memory>,
        note: Option<&[u32]>,
        symbols: SymbolDriftReport,
    ) -> Result<PyValue, S::Error> {
        let seams = &mut self.seams;
        bound::respond(&stamped, note, &symbols, &mut |event| seams.record(event))
    }
}
