//! The commit legs' drift passes over the host (unit h_show-1, POSIX):
//! `commit_legs.DriftPasses` over the host's `DriftReads` (the POSIX
//! readers, `response_drift::posix::DriftOrigin`), keyed through the
//! process's per-hit memo (`response_drift::drift_memo`, `_DRIFT_MEMO`),
//! with each hit resolved by `verify.resolve_hit_drift` and its walk bound
//! to `origin.commits_since_anchor` over the process's walk memo
//! (`origin_reach::walk_memo`, `_WALK_MEMO`). Both tools that read a
//! commit leg (`memory_show` and `memory_search`) open their passes here.
//!
//! Every git read of a resolution runs under the budget scope of the hit
//! being resolved: `DriftPass::lookup` binds it (`git_read_budget.hit`)
//! and hands it to the resolution in `HitArgs::scope`. [`HostWalk`] builds
//! the walk's runner over that scope ([`RunnerParts`]), and
//! [`HostResolver`] asks its [`ScopedCountGit`] for the count leg's git
//! under the same scope (the pathspecs, the commits touching them, the
//! paths in history and the patch stream, which the reference reads
//! through `origin._git` under the hit's `_ACTIVE` budget and `_ROOT`). A
//! walk that meets the budget's deadline answers `WeakError::ReadDeadline`,
//! and a count read that meets it reports it through `DriftGit::deadline`;
//! the hit answers either with `(True, CALL_BUDGET)` as the reference's
//! does.
//!
//! The walk's other errors (`origin_reach::Error`: a git process that
//! could not run, a reader that raised, a reader not ported) have no
//! `WeakError` of their own. [`HostWalk`] keeps the first one and answers
//! the stand-in [`STAND_IN`] in its place, which passes up through the
//! resolution, the pass and the legs as an error (never as the deadline,
//! which a budget would catch); [`settle`] puts the kept error back in
//! its place on the way out.

use std::sync::atomic::AtomicI64;
use std::sync::Arc;

use crate::admission::DriftScope;
use crate::claim_drift::LiteralLines;
use crate::commit_anchors::PathHost;
use crate::commit_legs::{DriftPasses, LegError};
use crate::fsdata::Flavour;
use crate::git_calls::RunRaised;
use crate::git_read_budget::Scope;
use crate::git_run::GitProcess;
use crate::gitfile_rule::follow::fsencode;
use crate::gitsystem::ask::Env;
use crate::origin_dates::memo::Timestamps;
use crate::origin_git::{Context, Counts, Error as GitError, Files, Line, OriginRunner};
use crate::origin_gitfiles::root::NotADirectorySeen;
use crate::origin_history::{ReachableWalk, Unwalked, Walked};
use crate::origin_reach::{commits_since_anchor, walk_memo, Error as WalkError, Reads};
use crate::response_drift::{drift_memo, DriftReads, HitArgs, HitResolver, LookupError, Resolve};
use crate::verify::count::{CountGit, CountReads};
use crate::verify::hit::HitDrift;
use crate::verify::weak::{LiteralPathspecs, Place, WeakError};

/// What [`HostWalk`] answers in place of a walk's own error.
pub const STAND_IN: WeakError = WeakError::NaiveAware;

/// What a walk's runner is built from, but the budget scope: the scope is
/// the hit's, given at each walk (`OriginRunner`'s `Context` without
/// `scope`, and its process, files and counts).
pub struct RunnerParts<'r> {
    pub flavour: Flavour,
    pub clock: &'r dyn Fn() -> f64,
    pub env: &'r Env,
    /// `git_calls::UNANSWERED` in the process.
    pub global_unanswered: &'r AtomicI64,
    pub first_not_a_directory: &'r mut NotADirectorySeen,
    pub process: &'r mut dyn GitProcess,
    pub files: &'r mut dyn Files,
    /// The calling thread's counts, which every walk's runner shares.
    pub counts: &'r mut Counts,
}

/// `origin.commits_since_anchor(cwd, anchor, toplevel=, head=, walked=)`
/// over the host's git and readers and the process's walk memo, each walk
/// under the scope it is given, keeping the first error a walk raised
/// besides the deadline.
pub struct HostWalk<'w, 'r> {
    pub parts: RunnerParts<'r>,
    pub reads: &'w mut dyn Reads,
    /// The lines every walk's runner logged, in order.
    pub lines: Vec<Line>,
    error: Option<WalkError>,
}

impl<'w, 'r> HostWalk<'w, 'r> {
    pub fn new(parts: RunnerParts<'r>, reads: &'w mut dyn Reads) -> Self {
        HostWalk {
            parts,
            reads,
            lines: Vec::new(),
            error: None,
        }
    }

    /// One walk, as `resolve_hit_drift` asks for it, its git under
    /// `scope`: the located root and head are given, so the cwd is read
    /// only as present (a cwd no file name can hold is passed empty: the
    /// walk runs at the root). The budget's deadline answers
    /// `WeakError::ReadDeadline`; any other error is kept (the first) and
    /// answered as [`STAND_IN`].
    pub fn walk(
        &mut self,
        scope: &Scope,
        walked: &mut Walked,
        at: Place<'_>,
        anchor: &[u32],
        head: &[u32],
        unwalked: &mut Unwalked,
    ) -> Result<Option<Arc<ReachableWalk>>, WeakError> {
        let cwd = fsencode(at.cwd).unwrap_or_default();
        let parts = &mut self.parts;
        let mut runner = OriginRunner::new(
            Context {
                flavour: parts.flavour,
                scope,
                clock: parts.clock,
                env: parts.env,
                global_unanswered: parts.global_unanswered,
                first_not_a_directory: &mut *parts.first_not_a_directory,
            },
            &mut *parts.process,
            &mut *parts.files,
            &mut *parts.counts,
        );
        let found = commits_since_anchor(
            walk_memo(),
            &mut runner,
            &mut *self.reads,
            unwalked,
            Some(&cwd),
            anchor,
            (at.toplevel, Some(head)),
            Some(walked),
        );
        self.lines.append(&mut runner.lines);
        found.map_err(|e| match e {
            WalkError::Git(GitError::Run(RunRaised::ReadDeadline)) => WeakError::ReadDeadline,
            e => {
                self.error.get_or_insert(e);
                STAND_IN
            }
        })
    }

    /// The first error a walk raised, taken.
    pub fn take_error(&mut self) -> Option<WalkError> {
        self.error.take()
    }
}

/// The count leg's git as the host builds it for one hit: every read it
/// makes runs under `scope`, the hit's budget scope (its allowance reads
/// the scope's active budget and root, and a read that meets the deadline
/// answers its fallback and reports it through `DriftGit::deadline`).
pub trait ScopedCountGit {
    fn under<'s>(&'s self, scope: &'s Scope) -> Box<dyn CountGit + 's>;
}

/// `verify.resolve_hit_drift` as a pass calls it, its walk and its count
/// leg's git the host's under the hit's budget scope.
pub struct HostResolver<'a, 'w, 'r> {
    pub git: &'a dyn ScopedCountGit,
    pub literal_pathspecs: LiteralPathspecs<'a>,
    pub lit: &'a dyn LiteralLines,
    pub unwalked: &'a mut Unwalked,
    pub walk: HostWalk<'w, 'r>,
}

impl<E> Resolve<E> for HostResolver<'_, '_, '_> {
    fn resolve(
        &mut self,
        hit: HitArgs<'_>,
        walked: &mut Walked,
        timestamps: &mut dyn FnMut() -> Result<Timestamps, E>,
    ) -> Result<HitDrift, LookupError<E>> {
        let host = &mut self.walk;
        let scope = hit.scope;
        let mut walk = |w: &mut Walked, at: Place<'_>, a: &[u32], h: &[u32], u: &mut Unwalked| {
            host.walk(scope, w, at, a, h, u)
        };
        let git = self.git.under(scope);
        let mut resolver = HitResolver {
            // The place is the hit's: `HitResolver` sets it from `hit`.
            count: CountReads {
                git: &*git,
                at: Place {
                    cwd: hit.cwd,
                    toplevel: None,
                },
                literal_pathspecs: self.literal_pathspecs,
                lit: self.lit,
            },
            unwalked: &mut *self.unwalked,
            walk: &mut walk,
        };
        resolver.resolve(hit, walked, timestamps)
    }
}

/// The passes of one call over the host: `reads` (the POSIX
/// `DriftOrigin`), `resolver` (a [`HostResolver`]), the process's
/// per-hit memo, the admission the legs hold (`memory_show` builds its
/// passes from the admission it resolved, so the legs, the passes and the
/// objections read one object), and the process the anchors are projected
/// in.
pub fn drift_passes<'a, R, S>(
    reads: &'a mut R,
    resolver: &'a mut dyn Resolve<R::Error>,
    admission: S,
    host: PathHost,
) -> DriftPasses<'a, 'static, R, S>
where
    R: DriftReads + ?Sized,
    S: DriftScope + Clone,
{
    DriftPasses {
        reads,
        resolver,
        memo: drift_memo(),
        admission,
        host,
    }
}

/// What escapes the legs over the host: a walk's own error, or the legs'.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError<E> {
    Walk(WalkError),
    Legs(LegError<LookupError<E>>),
}

/// The legs' error with the walk's kept error put back in its place: the
/// stand-in a walk answered is the error it kept.
pub fn settle<E>(walk: &mut HostWalk<'_, '_>, error: LegError<LookupError<E>>) -> HostError<E> {
    match (error, walk.take_error()) {
        (LegError::Pass(LookupError::Drift(e)), Some(kept)) if e == STAND_IN => {
            HostError::Walk(kept)
        }
        (other, _) => HostError::Legs(other),
    }
}
