//! The count leg's git over the host (unit countgit, POSIX): the live
//! `verify::count::CountGit` and its `verify::weak::DriftGit` methods,
//! one call each into the ported function `verify.py` binds by import
//! (reference lines 118-165), under the budget scope of the hit
//! `_DriftPass.lookup` binds:
//!
//! - `repo_toplevel` and `resolve_repo_pathspecs` (`origin`), through
//!   `origin_reach` and `origin_pathspecs`;
//! - `commit_author_timestamps_touching_pathspecs`,
//!   `commit_author_sha_pairs_touching_pathspecs` and `paths_in_history`
//!   (`origin_dates`), through `origin_dates::paths` over the process's
//!   timestamps memo ([`timestamps_memo`]);
//! - `too_large` and `local_patch_window` (`origin_patch`) over the
//!   process's patch memo, and `commit_patch_stream` (`origin`);
//! - `verify_spelling.literal_pathspecs`, read off the environment the
//!   runner holds ([`HostCountGit::literal_pathspecs`]).
//!
//! Every read builds its runner from the cell [`HostWalk`] reads through
//! (one process, one `Files`, one tally, one `Reads`, one log), under the
//! scope of the hit it serves. `DriftGit` answers no error: a read that
//! meets the budget's deadline answers its fallback and reports it
//! through `DriftGit::deadline`; any other error is kept (the first, in
//! the slot the walk keeps its own in), the read answers its fallback,
//! and no further git runs. `HostResolver` then answers the stand-in in
//! place of the hit's resolution, before the pass can memoize it, and
//! `settle` puts the kept error back.
//!
//! `literal_floor` is `verify_layout`'s and `spelled`
//! `verify_spelling`'s, each over the same cell. Where the module parser
//! declines a source `ast.parse` may accept, `literal_floor` keeps a
//! [`CountError::NotPorted`] refusal, so the hit's answer is replaced
//! before it is memoized.
//!
//! [`HostWalk`]: super::HostWalk
//! [`timestamps_memo`]: crate::origin_history::timestamps_memo

use std::cell::{Cell, RefCell};

use super::{Kept, SharedCell};
use crate::claims::Claim;
use crate::commit_anchors::PathHost;
use crate::datetime::DateTime;
use crate::fsdata::{Flavour, Fs};
use crate::git_calls::RunRaised;
use crate::git_read_budget::Scope;
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::{discovery_refusal, Rule};
use crate::gitfile_rule::follow::Records;
use crate::gitfile_rule::gitdir::Failure;
use crate::githead::discovery::{Env as HeadEnv, Host, Owners};
use crate::githead::RefFs;
use crate::origin_dates::paths::{self, Asks, HostFiles};
use crate::origin_git::{self, OriginRunner};

use crate::origin_history::{timestamps_memo, Guard, HistoryEnv};
use crate::origin_patch::{self, patch_memo, Effects, HostKeys};
use crate::origin_pathspecs::{self, PathReads};
use crate::origin_reach::{self, repo_toplevel, Reads};
use crate::pyvalue::PyStr;
use crate::response_write::{fsencode_as, FsEncoding};
use crate::unicode::cps;
use crate::verify::count::CountGit;
use crate::verify::weak::{DriftGit, LiteralFloor, Own, PatchWindow, Place, Spelling};
use crate::verify_candidates::scan::UserLookup;
use crate::verify_layout::{self, LayoutError};
use crate::verify_spelling::{self, PairsReader, SpellGit};

/// How `os.fsencode` encodes under `flavour`.
fn encoding(flavour: Flavour) -> FsEncoding {
    match flavour {
        Flavour::Posix => FsEncoding::SurrogateEscape,
        Flavour::Windows => FsEncoding::SurrogatePass,
    }
}

/// An error a count read kept in place of the fallback it answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountError {
    /// What `repo_toplevel`, the runner, the pathspec and dates readers
    /// or `commit_patch_stream` let out (`origin_patch`'s own
    /// `Error::Reach` is folded here).
    Reach(origin_reach::Error),
    /// `origin_patch`'s other errors (`BlobNotAscii`, `SizeNotInt`).
    Patch(origin_patch::Error),
    /// `literal_floor`'s own errors: `discovery_refusal`'s, or the
    /// parser's MemoryError.
    Layout(LayoutError),
    /// A read this build does not answer (`literal_floor`'s parse): a
    /// refusal, never an error class of the reference.
    NotPorted(&'static str),
}

impl From<origin_reach::Error> for CountError {
    fn from(error: origin_reach::Error) -> Self {
        CountError::Reach(error)
    }
}

impl From<origin_patch::Error> for CountError {
    fn from(error: origin_patch::Error) -> Self {
        match error {
            origin_patch::Error::Reach(error) => CountError::Reach(error),
            other => CountError::Patch(other),
        }
    }
}

impl From<LayoutError> for CountError {
    fn from(error: LayoutError) -> Self {
        match error {
            LayoutError::Patch(error) => error.into(),
            LayoutError::NotPorted => CountError::NotPorted("literal_floor"),
            other => CountError::Layout(other),
        }
    }
}

impl CountError {
    /// Whether this is the budget's deadline, which no read keeps.
    pub fn is_deadline(&self) -> bool {
        *self
            == CountError::Reach(origin_reach::Error::Git(origin_git::Error::Run(
                RunRaised::ReadDeadline,
            )))
    }
}

/// What both `origin_patch::HostKeys` and `origin_dates::paths::HostFiles`
/// are built from: the membership rule, the owner check, discovery's
/// variables, `_HISTORY_ENV` and HEAD's reads. The two readers are folded
/// here, at construction; neither module changes.
pub struct HostParts<'a, F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> {
    pub rule: &'a Rule<'a, F, A, R>,
    pub host: &'a Host<'a, O>,
    pub env: &'a HeadEnv,
    pub history: &'a HistoryEnv,
    pub refs: &'a dyn RefFs,
}

impl<'a, F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized>
    HostParts<'a, F, A, R, O>
{
    /// The patch memo's key reads.
    pub fn keys(&self) -> HostKeys<'a, F, A, R, O> {
        HostKeys {
            rule: self.rule,
            host: self.host,
            env: self.env,
            history: self.history,
            refs: self.refs,
        }
    }

    /// The dates readers' cut-check reads.
    pub fn files(&self) -> HostFiles<'a, F, A, R, O> {
        HostFiles {
            rule: self.rule,
            host: self.host,
            env: self.env,
            refs: self.refs,
        }
    }
}

/// What `Path.expanduser` and `Path.resolve` read beside a path for
/// `resolve_repo_pathspecs` (the file system is the rule's).
pub struct PathInputs<'a, 'u> {
    pub host: &'a PathHost,
    /// `$HOME`, else the running user's password entry.
    pub home: Option<&'a [u32]>,
    /// `pwd.getpwnam`.
    pub lookup: &'a mut UserLookup<'u>,
}

/// The host's count git: one per call, sharing the walk's cell. Each hit
/// asks it for a [`CountGit`] under its scope
/// ([`super::ScopedCountGit::under`]).
pub struct HostCountGit<
    'c,
    'u,
    'w,
    'r,
    F: Fs,
    A: Answers + ?Sized,
    R: Records + ?Sized,
    O: Owners + ?Sized,
> {
    shared: SharedCell<'w, 'r>,
    pub parts: HostParts<'c, F, A, R, O>,
    paths: RefCell<PathInputs<'c, 'u>>,
}

impl<'c, 'u, 'w, 'r, F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized>
    HostCountGit<'c, 'u, 'w, 'r, F, A, R, O>
{
    /// The count git over `shared` (the walk's [`super::HostWalk::shared`]).
    pub fn new(
        shared: &SharedCell<'w, 'r>,
        parts: HostParts<'c, F, A, R, O>,
        paths: PathInputs<'c, 'u>,
    ) -> Self {
        HostCountGit {
            shared: shared.clone(),
            parts,
            paths: RefCell::new(paths),
        }
    }

    /// `verify_spelling.literal_pathspecs(names)`, `GIT_LITERAL_PATHSPECS`
    /// read from the environment the runner holds: the closure
    /// `HostResolver::literal_pathspecs` receives.
    pub fn literal_pathspecs(&self, names: &[PyStr]) -> Vec<PyStr> {
        verify_spelling::literal_pathspecs(names, self.literal_env().as_deref())
    }

    fn literal_env(&self) -> Option<PyStr> {
        let shared = self.shared.borrow();
        let key = cps("GIT_LITERAL_PATHSPECS");
        let found = shared.parts.env.iter().find(|(k, _)| *k == key);
        found.map(|(_, v)| v.clone())
    }
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> super::ScopedCountGit
    for HostCountGit<'_, '_, '_, '_, F, A, R, O>
{
    fn under<'s>(&'s self, scope: &'s Scope) -> Box<dyn CountGit + 's> {
        Box::new(Under {
            git: self,
            scope,
            met: Cell::new(false),
        })
    }
    fn kept(&self) -> bool {
        self.shared.borrow().kept()
    }
}

/// The count git under one hit's scope.
struct Under<'s, G> {
    git: &'s G,
    scope: &'s Scope,
    /// Whether a read met the budget's deadline.
    met: Cell<bool>,
}

type HostUnder<'s, 'c, 'u, 'w, 'r, F, A, R, O> =
    Under<'s, HostCountGit<'c, 'u, 'w, 'r, F, A, R, O>>;

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized>
    HostUnder<'_, '_, '_, '_, '_, F, A, R, O>
{
    /// One read at `at`: none once the deadline is met or an error is
    /// kept (`fallback` answers); else `body` over a runner built under
    /// the hit's scope, with `cwd` as the flavour encodes it (an empty
    /// one where a root is given, which the readers never read, or a kept
    /// `UnicodeEncode` where none is). The deadline answers `fallback`
    /// and is reported through `deadline`; any other error is kept.
    fn read<T>(
        &self,
        at: Place<'_>,
        fallback: T,
        body: impl FnOnce(&mut OriginRunner<'_>, &mut dyn Reads, &[u8]) -> Result<T, CountError>,
    ) -> T {
        let mut shared = self.git.shared.borrow_mut();
        if self.met.get() || shared.kept() {
            return fallback;
        }
        let encoded = fsencode_as(at.cwd, encoding(shared.parts.flavour));
        let cwd = match (encoded, at.toplevel) {
            (Some(cwd), _) => cwd,
            (None, Some(_)) => Vec::new(),
            (None, None) => {
                let error = origin_reach::Error::Git(origin_git::Error::UnicodeEncode);
                shared.keep(Kept::Count(error.into()));
                return fallback;
            }
        };
        match shared.run(self.scope, |runner, reads| body(runner, reads, &cwd)) {
            Ok(answer) => answer,
            Err(error) if error.is_deadline() => {
                self.met.set(true);
                fallback
            }
            Err(error) => {
                shared.keep(Kept::Count(error));
                fallback
            }
        }
    }

    /// `body` over the dates readers' asks.
    fn dated<T>(
        &self,
        at: Place<'_>,
        fallback: T,
        body: impl FnOnce(
            &mut Asks<'_, '_, Guard, HostFiles<'_, F, A, R, O>>,
            &[u8],
        ) -> Result<T, origin_reach::Error>,
    ) -> T {
        self.read(at, fallback, |runner, reads, cwd| {
            let mut files = self.git.parts.files();
            let memo = timestamps_memo();
            let mut asks = Asks {
                runner,
                reads,
                files: &mut files,
                memo: &memo,
            };
            Ok(body(&mut asks, cwd)?)
        })
    }

    /// `body` over `origin_patch`'s effects.
    fn patched<T, E: Into<CountError>>(
        &self,
        at: Place<'_>,
        fallback: T,
        body: impl FnOnce(&mut Effects<'_, '_>, &[u8]) -> Result<T, E>,
    ) -> T {
        self.read(at, fallback, |runner, git_reads, cwd| {
            let mut keys = self.git.parts.keys();
            let mut fx = Effects {
                runner,
                git_reads,
                keys: &mut keys,
                memo: patch_memo(),
            };
            body(&mut fx, cwd).map_err(Into::into)
        })
    }
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> DriftGit
    for HostUnder<'_, '_, '_, '_, '_, F, A, R, O>
{
    fn deadline(&self) -> bool {
        self.met.get()
    }

    fn resolve_repo_pathspecs(&self, at: Place, paths: &[PyStr]) -> Option<Vec<PyStr>> {
        self.read(at, None, |runner, git_reads, cwd| {
            let mut inputs = self.git.paths.borrow_mut();
            let inputs = &mut *inputs;
            let mut reads = PathReads {
                fs: self.git.parts.rule.ctx.fs,
                host: inputs.host,
                home: inputs.home,
                lookup: &mut *inputs.lookup,
            };
            let paths = paths.iter().map(|p| Some(p.as_slice()));
            Ok(origin_pathspecs::resolve_repo_pathspecs(
                runner,
                git_reads,
                &mut reads,
                Some(cwd),
                paths,
                at.toplevel,
            )?)
        })
    }

    fn commit_author_sha_pairs_touching_pathspecs(
        &self,
        at: Place,
        pathspecs: &[PyStr],
    ) -> Option<Vec<(DateTime, PyStr)>> {
        self.dated(at, None, |asks, cwd| {
            paths::commit_author_sha_pairs_touching_pathspecs(
                asks,
                Some(cwd),
                pathspecs,
                at.toplevel,
            )
        })
    }

    fn paths_in_history(&self, at: Place, pathspecs: &[PyStr]) -> Option<bool> {
        self.dated(at, None, |asks, cwd| {
            paths::paths_in_history(asks, Some(cwd), pathspecs, at.toplevel)
        })
    }

    fn too_large(&self, at: Place, shas: &[PyStr], pathspecs: &[PyStr]) -> bool {
        self.patched(at, false, |fx, cwd| {
            origin_patch::too_large(fx, Some(cwd), shas, pathspecs, at.toplevel)
        })
    }

    fn commit_patch_stream(&self, at: Place, shas: &[PyStr], pathspecs: &[PyStr]) -> Option<PyStr> {
        self.read(at, None, |runner, git_reads, cwd| {
            Ok(origin_pathspecs::commit_patch_stream(
                runner,
                git_reads,
                Some(cwd),
                shas,
                pathspecs,
                at.toplevel,
            )?)
        })
    }

    fn local_patch_window(
        &self,
        at: Place,
        shas: &[PyStr],
        pathspecs: &[PyStr],
    ) -> Option<PatchWindow> {
        self.patched(at, None, |fx, cwd| {
            origin_patch::local_patch_window(fx, Some(cwd), shas, pathspecs, at.toplevel)
        })
    }

    fn literal_floor(
        &self,
        at: Place,
        shas: &[PyStr],
        specs: &[PyStr],
        pathspecs: &[PyStr],
        claims: &[Claim],
        spell: &dyn Spelling,
    ) -> Option<LiteralFloor> {
        self.patched(at, None, |fx, _| {
            let rule = self.git.parts.rule;
            let mut refused = |root: &[u32]| {
                let root = fsencode_as(root, encoding(rule.ctx.flavour)).ok_or(Failure::Value)?;
                Ok(discovery_refusal(rule, &root)?.is_some())
            };
            verify_layout::literal_floor(
                fx,
                &mut refused,
                at,
                shas,
                specs,
                pathspecs,
                claims,
                spell,
            )
        })
    }

    fn spelled(
        &self,
        at: Place,
        specs: &[PyStr],
        anchor: Option<&[u32]>,
        since: Option<&DateTime>,
    ) -> Box<dyn Spelling> {
        let value = self.git.literal_env();
        let literal = |names: &[PyStr]| verify_spelling::literal_pathspecs(names, value.as_deref());
        let found = self.read(at, None, |runner, reads, _| {
            let mut git = SpellGit {
                runner,
                reads,
                literal: &literal,
                pairs: &mut Pairs(&self.git.parts),
            };
            let spelled =
                verify_spelling::spelled(&mut git, at.cwd, specs, at.toplevel, anchor, since)?;
            Ok(Some(spelled))
        });
        match found {
            Some(spelled) => Box::new(spelled),
            None => Box::new(Own),
        }
    }
}

/// The author-date pairs reader over the host's files and the process's
/// memo, on the runner and reads it is given.
struct Pairs<'p, 'a, F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized>(
    &'p HostParts<'a, F, A, R, O>,
);

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> PairsReader
    for Pairs<'_, '_, F, A, R, O>
{
    fn pairs(
        &mut self,
        runner: &mut OriginRunner<'_>,
        reads: &mut dyn Reads,
        cwd: &[u32],
        pathspecs: &[PyStr],
        toplevel: Option<&[u32]>,
    ) -> Result<Option<Vec<(DateTime, PyStr)>>, origin_reach::Error> {
        let cwd = verify_spelling::encoded(reads.flavour(), cwd)?;
        let mut files = self.0.files();
        let memo = timestamps_memo();
        let mut asks = Asks {
            runner,
            reads,
            files: &mut files,
            memo: &memo,
        };
        paths::commit_author_sha_pairs_touching_pathspecs(
            &mut asks,
            Some(&cwd),
            pathspecs,
            toplevel,
        )
    }
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> CountGit
    for HostUnder<'_, '_, '_, '_, '_, F, A, R, O>
{
    fn repo_toplevel(&self, cwd: &[u32]) -> Option<PyStr> {
        let at = Place {
            cwd,
            toplevel: None,
        };
        self.read(at, None, |runner, reads, cwd| {
            Ok(repo_toplevel(runner, reads, Some(cwd))?)
        })
    }

    fn commit_author_timestamps_touching_pathspecs(
        &self,
        at: Place,
        pathspecs: &[PyStr],
    ) -> Option<Vec<DateTime>> {
        self.dated(at, None, |asks, cwd| {
            paths::commit_author_timestamps_touching_pathspecs(
                asks,
                Some(cwd),
                pathspecs,
                at.toplevel,
            )
        })
    }
}
