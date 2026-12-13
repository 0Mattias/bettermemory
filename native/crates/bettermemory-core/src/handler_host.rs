//! The capture half of the handlers' host binding: `_handlers.capture_origin()`
//! (`origin.capture`, called with no arguments by every handler) and
//! `origin.capture_caller(cwd)` over the production reads
//! ([`origin_capture::Live`]), the process's origin cache and alternates
//! registry; the class and text of what a capture raises ([`raised`]); and
//! the telemetry recorder's two closures, the workspace declaration and
//! `_handlers.capture_origin().worktree_root` for the request's published
//! caller ([`declaration`], [`capture_worktree`]).
//!
//! [`CaptureParts`] holds what `Live` borrows but the published caller,
//! which each capture is given, and builds the probes' runner for each
//! capture from the runner's parts, as `drift_host` builds a walk's, under
//! the budget scope current when the capture runs; each line the runner
//! logged goes to the host's loggers as the capture returns.

use crate::config;
use crate::event_recorder::{Declaration, PyException};
use crate::fsdata::realpath::Unresolved;
use crate::fsdata::{Fs, PyErr};
use crate::git_read_budget::Scope;
use crate::gitconfig::remotes::Inputs;
use crate::gitconfig::stamped::StampedReads;
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::Rule;
use crate::gitfile_rule::follow::Records;
use crate::gitfile_rule::gitdir::Failure;
use crate::githead::discovery::{Env as HeadEnv, Host, Owners};
use crate::identity::{self, Published};
use crate::origin_cache::SignatureError;
use crate::origin_capture::{self, process_origin_cache, CaptureReads, Error, Live};
use crate::origin_git::{self, Context, Line, OriginRunner, RunnerParts};
use crate::origin_gitfiles::root::RootFault;
use crate::origin_match::process_matcher;
use crate::origin_model::CapturedOrigin;
use crate::pyvalue::PyStr;
use crate::repository_history_readers::{run_raised, NUL_TEXT, SPAWN};
use crate::unicode::cps;

/// The class a read this build does not have is raised as.
pub const NOT_PORTED: &str = "NotPorted";

/// What a capture over the host reads, but the published caller: the
/// fields of [`origin_capture::Live`] without `published` and `runner`,
/// the budget scope the probes run under, the parts each capture's
/// `OriginRunner` is built from, and where its log lines go.
pub struct CaptureParts<'a, F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> {
    pub environ: &'a mut dyn FnMut(&str) -> Option<PyStr>,
    /// `expanduser`'s home, read by `workspace_declaration`.
    pub config_fs: &'a dyn config::Fs,
    /// `os.getcwd()` ([`origin_capture::std_getcwd`]).
    pub getcwd: &'a mut dyn FnMut() -> Option<PyStr>,
    /// [`origin_capture::std_monotonic`] and [`origin_capture::std_wall`].
    pub monotonic: &'a dyn Fn() -> f64,
    pub wall: &'a dyn Fn() -> f64,
    pub rule: &'a Rule<'a, F, A, R>,
    pub host: &'a Host<'a, O>,
    pub head_env: &'a HeadEnv,
    pub stamped: &'a mut StampedReads,
    pub inputs: &'a Inputs<'a>,
    pub darwin: bool,
    /// The budget scope (`_ACTIVE`, `_OWNER`, `_ROOT`) as it stands when
    /// a capture runs, read at each capture as the reference reads the
    /// context variables: a closure kept across requests runs each
    /// capture under the budget of the request it serves.
    pub scope: &'a dyn Fn() -> Scope,
    pub runner: RunnerParts<'a>,
    /// The `bettermemory.origin` and `bettermemory.git` loggers: each
    /// line a capture's runner logged, in order, as the capture returns.
    pub emit: &'a mut dyn FnMut(Line),
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized>
    CaptureParts<'_, F, A, R, O>
{
    /// `body` over `Live` for `published`, its runner built from the
    /// parts under the current scope and its lines emitted.
    fn live<T>(
        &mut self,
        published: &Published,
        body: impl FnOnce(&mut dyn CaptureReads) -> T,
    ) -> T {
        let scope = (self.scope)();
        let parts = &mut self.runner;
        let mut runner = OriginRunner::new(
            Context {
                flavour: parts.flavour,
                scope: &scope,
                clock: parts.clock,
                env: parts.env,
                global_unanswered: parts.global_unanswered,
                first_not_a_directory: &mut *parts.first_not_a_directory,
            },
            &mut *parts.process,
            &mut *parts.files,
            &mut *parts.counts,
        );
        let answer = body(&mut Live {
            published,
            environ: &mut *self.environ,
            config_fs: self.config_fs,
            getcwd: &mut *self.getcwd,
            monotonic: self.monotonic,
            wall: self.wall,
            rule: self.rule,
            host: self.host,
            head_env: self.head_env,
            stamped: &mut *self.stamped,
            inputs: self.inputs,
            darwin: self.darwin,
            runner: &mut runner,
        });
        for line in runner.lines.drain(..) {
            (self.emit)(line);
        }
        answer
    }
}

/// `_handlers.capture_origin()` over `reads`: `origin.capture()` with no
/// `cwd` and no source, through the process's cache and registry.
pub fn capture_origin_over<Rd: CaptureReads + ?Sized>(
    reads: &mut Rd,
) -> Result<CapturedOrigin, Error> {
    origin_capture::capture(None, None, reads, process_origin_cache(), process_matcher())
}

/// `origin.capture_caller(cwd)` over `reads`, through the process's cache
/// and registry.
pub fn capture_caller_over<Rd: CaptureReads + ?Sized>(
    cwd: Option<&[u32]>,
    reads: &mut Rd,
) -> Result<CapturedOrigin, Error> {
    origin_capture::capture_caller(cwd, reads, process_origin_cache(), process_matcher())
}

/// `_handlers.capture_origin()` for the request whose caller is
/// `published`, over the host.
pub fn capture_origin<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized>(
    published: &Published,
    parts: &mut CaptureParts<'_, F, A, R, O>,
) -> Result<CapturedOrigin, Error> {
    parts.live(published, |live| capture_origin_over(live))
}

/// `origin.capture_caller(cwd)` for the request whose caller is
/// `published`, over the host.
pub fn capture_caller<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized>(
    cwd: Option<&[u32]>,
    published: &Published,
    parts: &mut CaptureParts<'_, F, A, R, O>,
) -> Result<CapturedOrigin, Error> {
    parts.live(published, |live| capture_caller_over(cwd, live))
}

fn exception(class: &str, message: &[u32]) -> PyException {
    PyException {
        class: class.to_owned(),
        message: message.to_vec(),
    }
}

/// The class and `str()` of what a capture raises, as the reference
/// raises it. The text is the reference's where the error settles it; an
/// OSError's (`[Errno N] strerror: path`, the C library's words) and a
/// RecursionError's are left empty: they reach a tool only by class
/// (`tool_handlers::Failure::Other`). A read this build does not have is
/// [`NOT_PORTED`] with what it is.
pub fn raised(error: &Error) -> PyException {
    match error {
        Error::Declaration(r) => exception(r.class, &cps(&r.message)),
        Error::Git(e) => git_raised(e),
        // `githead.signature` let out an exception of this class.
        Error::Signature(SignatureError::Discovery(class)) => exception(class, &[]),
        Error::Signature(SignatureError::Configuration(why)) => exception(
            NOT_PORTED,
            &cps(&format!("a configuration read of the signature: {why:?}")),
        ),
        Error::Signature(SignatureError::Filesystem) => {
            exception(NOT_PORTED, &cps("a file system read of the signature"))
        }
        Error::NotPorted(why) => exception(NOT_PORTED, &cps(why)),
    }
}

/// [`raised`] of a probe's error.
fn git_raised(error: &origin_git::Error) -> PyException {
    use origin_git::Error as G;
    let not_ported = |what: &str| exception(NOT_PORTED, &cps(what));
    match error {
        // `git_read_budget.ReadDeadline()`, the bare `assert`, and the
        // spawn's ValueError of a NUL in an argument, worded as the
        // host's spawn words it.
        G::Run(r) => {
            let (class, text) = run_raised(*r, SPAWN);
            exception(class, &cps(text))
        }
        // `gitfile_rule._Unsettled()`, raised with no arguments.
        G::Files(Failure::Unsettled) => exception("_Unsettled", &[]),
        G::Files(Failure::Os(os)) => exception(os.class.name(), &[]),
        // `os.lstat` of a path holding a NUL (`realpath`'s walk, the
        // head's `lstat`).
        G::Files(Failure::Value) => exception("ValueError", &cps(NUL_TEXT)),
        G::Files(Failure::NotPorted) => not_ported("a repository file read"),
        G::Files(Failure::Raised(class)) => exception(class, &[]),
        // `Path.resolve()` of the root: `os.lstat` of a NUL.
        G::RefusedRoot(RootFault::Value) | G::Resolve(Unresolved::Raised(PyErr::Value)) => {
            exception("ValueError", &cps(NUL_TEXT))
        }
        G::RefusedRoot(RootFault::NotPorted) => not_ported("a refused repository's root"),
        G::Resolve(Unresolved::Raised(class)) => exception(class.name(), &[]),
        G::Resolve(Unresolved::NotPorted) => not_ported("realpath of git's toplevel"),
        G::Decode(r) => exception(r.name(), &[]),
        G::UnicodeEncode => exception("UnicodeEncodeError", &[]),
    }
}

/// `capture` as the recorder reads it: the captured origin's
/// `worktree_root`, a raise as [`raised`] names it.
pub fn worktree_of<'a>(
    mut capture: impl FnMut(&Published) -> Result<CapturedOrigin, Error> + 'a,
) -> impl FnMut(&Published) -> Result<Option<PyStr>, PyException> + 'a {
    move |published: &Published| {
        capture(published)
            .map(|found| found.origin.worktree_root)
            .map_err(|e| raised(&e))
    }
}

/// The recorder's capture closure over the host:
/// `_handlers.capture_origin().worktree_root` for the published caller
/// the recorder is given.
pub fn capture_worktree<'a, F, A, R, O>(
    mut parts: CaptureParts<'a, F, A, R, O>,
) -> impl FnMut(&Published) -> Result<Option<PyStr>, PyException> + 'a
where
    F: Fs + 'a,
    A: Answers + ?Sized + 'a,
    R: Records + ?Sized + 'a,
    O: Owners + ?Sized + 'a,
{
    worktree_of(move |published: &Published| capture_origin(published, &mut parts))
}

/// The recorder's declaration: `identity.workspace_declaration()` over
/// the published caller it is given, the environment, `os.getcwd` and
/// the host's `expanduser`, a raise as [`raised`] names it.
pub fn declaration(
    mut environ: impl FnMut(&str) -> Option<PyStr> + 'static,
    mut getcwd: impl FnMut() -> Option<PyStr> + 'static,
    fs: impl config::Fs + 'static,
    flavour: config::Flavour,
) -> Declaration {
    Box::new(move |published: &Published| {
        identity::workspace_declaration(published, &mut environ, &mut getcwd, &fs, flavour)
            .map_err(|r| raised(&Error::Declaration(r)))
    })
}
