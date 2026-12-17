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

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use crate::admission::DriftScope;
use crate::claim_drift::LiteralLines;
use crate::commit_anchors::PathHost;
use crate::commit_legs::{DriftPasses, LegError};
use crate::git_calls::RunRaised;
use crate::git_read_budget::Scope;
use crate::gitfile_rule::follow::fsencode;
use crate::origin_dates::memo::Timestamps;
pub use crate::origin_git::RunnerParts;
use crate::origin_git::{Context, Error as GitError, Line, OriginRunner};
use crate::origin_history::{ReachableWalk, Unwalked, Walked};
use crate::origin_reach::{commits_since_anchor, walk_memo, Error as WalkError, Reads};
use crate::response_drift::{drift_memo, DriftReads, HitArgs, HitResolver, LookupError, Resolve};
use crate::verify::count::{CountGit, CountReads};
use crate::verify::hit::HitDrift;
use crate::verify::weak::{LiteralPathspecs, Place, WeakError};

pub mod count_git;
pub use count_git::{CountError, HostCountGit, HostParts, PathInputs};

/// What [`HostWalk`] and the count git answer in place of an error they
/// keep.
pub const STAND_IN: WeakError = WeakError::NaiveAware;

/// An error the host kept in place of the stand-in it answered: the
/// walk's, or a count read's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    Walk(WalkError),
    Count(CountError),
}

/// What the walk and the count git share: one set of runner parts (one
/// process, one `Files`, one tally), one `Reads`, the log every runner
/// built from them appends to, and the first error either kept.
pub struct Shared<'w, 'r> {
    pub parts: RunnerParts<'r>,
    pub reads: &'w mut dyn Reads,
    /// The lines every runner logged, in order.
    pub lines: Vec<Line>,
    kept: Option<Kept>,
}

impl Shared<'_, '_> {
    /// `body` over a runner built from the parts under `scope`, its lines
    /// appended to the log.
    pub fn run<T>(
        &mut self,
        scope: &Scope,
        body: impl FnOnce(&mut OriginRunner<'_>, &mut dyn Reads) -> T,
    ) -> T {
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
        let answer = body(&mut runner, &mut *self.reads);
        self.lines.append(&mut runner.lines);
        answer
    }

    /// Keep `error` unless one is kept already.
    pub fn keep(&mut self, error: Kept) {
        self.kept.get_or_insert(error);
    }

    /// Whether an error is kept.
    pub fn kept(&self) -> bool {
        self.kept.is_some()
    }
}

/// The cell [`HostWalk`] and the count git read through.
pub type SharedCell<'w, 'r> = Rc<RefCell<Shared<'w, 'r>>>;

/// `origin.commits_since_anchor(cwd, anchor, toplevel=, head=, walked=)`
/// over the host's git and readers and the process's walk memo, each walk
/// under the scope it is given, keeping the first error a walk raised
/// besides the deadline.
pub struct HostWalk<'w, 'r> {
    shared: SharedCell<'w, 'r>,
}

impl<'w, 'r> HostWalk<'w, 'r> {
    pub fn new(parts: RunnerParts<'r>, reads: &'w mut dyn Reads) -> Self {
        HostWalk {
            shared: Rc::new(RefCell::new(Shared {
                parts,
                reads,
                lines: Vec::new(),
                kept: None,
            })),
        }
    }

    /// The cell the walk reads through, which the count git shares.
    pub fn shared(&self) -> &SharedCell<'w, 'r> {
        &self.shared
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
        let mut shared = self.shared.borrow_mut();
        let found = shared.run(scope, |runner, reads| {
            commits_since_anchor(
                walk_memo(),
                runner,
                reads,
                unwalked,
                Some(&cwd),
                anchor,
                (at.toplevel, Some(head)),
                Some(walked),
            )
        });
        found.map_err(|e| match e {
            WalkError::Git(GitError::Run(RunRaised::ReadDeadline)) => WeakError::ReadDeadline,
            e => {
                shared.keep(Kept::Walk(e));
                STAND_IN
            }
        })
    }

    /// The first error the walk or the count git kept, taken.
    pub fn take_error(&mut self) -> Option<Kept> {
        self.shared.borrow_mut().kept.take()
    }
}

/// The count leg's git as the host builds it for one hit: every read it
/// makes runs under `scope`, the hit's budget scope (its allowance reads
/// the scope's active budget and root, and a read that meets the deadline
/// answers its fallback and reports it through `DriftGit::deadline`).
pub trait ScopedCountGit {
    fn under<'s>(&'s self, scope: &'s Scope) -> Box<dyn CountGit + 's>;
    /// Whether a read kept an error that [`settle`] puts back: the
    /// resolution's answer is then the stand-in, never memoized.
    fn kept(&self) -> bool {
        false
    }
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
        let answer = resolver.resolve(hit, walked, timestamps);
        // A count read that kept an error answered its fallback: the
        // resolution is replaced here, before the pass can memoize it.
        if self.git.kept() {
            return Err(LookupError::Drift(STAND_IN));
        }
        answer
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

/// What escapes the legs over the host: the walk's own error, a count
/// read's, or the legs'.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError<E> {
    Walk(WalkError),
    Count(CountError),
    Legs(LegError<LookupError<E>>),
}

/// The legs' error with the kept error put back in its place: the
/// stand-in the walk or the count git answered is the first error either
/// kept.
pub fn settle<E>(walk: &mut HostWalk<'_, '_>, error: LegError<LookupError<E>>) -> HostError<E> {
    match (error, walk.take_error()) {
        (LegError::Pass(LookupError::Drift(e)), Some(kept)) if e == STAND_IN => match kept {
            Kept::Walk(kept) => HostError::Walk(kept),
            Kept::Count(kept) => HostError::Count(kept),
        },
        (other, _) => HostError::Legs(other),
    }
}
