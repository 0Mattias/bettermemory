//! The drift reads a live `memory_show` or `memory_search` makes of the
//! repositories its records name, assembled once per call over the live
//! host ([`Host::with_drift`]): the commit legs' readers
//! (`response_drift::posix::DriftOrigin`) with the whole-history dates
//! read through the process's timestamps memo, the count leg's git and
//! walk (`drift_host`), and `detect_path_drift`.
//!
//! Every git process of a call runs through one runner
//! (`drift_host::Shared`), so the pass's tallies count each of them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use super::host::{now_monotonic, path_process, user_home, Host, HostPins};
use crate::anchor_host::HostDrift;
use crate::attestation_paths::PathRefs;
use crate::commit_anchors::{HostPaths, PathHost};
use crate::drift_host::{
    CountError, HostCountGit, HostParts, HostResolver, HostWalk, Kept, PathInputs, SharedCell,
};
use crate::fsdata::{Fs, StdFs};
use crate::git_calls::RunRaised;
use crate::git_read_budget::{Raise, ReadDeadline, Scope};
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::{discovery_refusal, Rule};
use crate::gitfile_rule::follow::{fsencode, Records};
use crate::githead::discovery::Host as Owner;
use crate::githead::discovery::{gitdir_at, locate, Env as HeadEnv, Owners};
use crate::githead::signature::{entry_above, CtxRefs, Signature};
use crate::githead::RefFs;
use crate::gitsystem::record::surrogateescape;
use crate::membership::anchoring::AnchorHost;
use crate::origin_dates::memo::{commit_author_timestamps, MemoLeaves, Place, Reader, Timestamps};
use crate::origin_dates::paths::HostFiles;
use crate::origin_dates::{DateFiles, GitResult, OriginGit, RefLeaves};
use crate::origin_git::{self, Level, Logger};
use crate::origin_gitfiles::attrs::{AttributeFiles, IndexMemo};
use crate::origin_gitfiles::facts::{Held, NotPorted};
use crate::origin_gitfiles::root::ConfigMemo;
use crate::origin_gitfiles::walk::WalkFiles;
use crate::origin_history::Guard;
use crate::origin_history::{
    self, timestamps_memo, Cut, HistoryEnv, HistoryUnread, Key, TimestampsMemo, Unwalked,
    ValueError, Walked,
};
use crate::origin_reach::{self, RepositoryReads, WalkReads};
use crate::pyvalue::PyStr;
use crate::response_drift::posix::{Beside, DriftOrigin, Uncaught};
use crate::response_drift::{Chain, DriftReads, HitArgs, LookupError, Resolve};
use crate::response_history::posix::{OriginReads, UnsupportedPath};
use crate::response_history::{HistoryReads, Read};
use crate::search::hit::Drift;
use crate::unicode::{cps, to_string};
use crate::verify::hit::HitDrift;
use crate::verify::literal_lines::LiteralReader;
use crate::verify_anchoring::anchor::{AnchorPaths, ClaimAnchor};
use crate::verify_anchoring::detect::{holds_commit, DriftError};
use crate::verify_anchoring::report::PathDriftReport;
use crate::verify_anchoring::skip::SkipMemo;
use crate::verify_candidates::scan::UserHome;

/// What a read of the legs raised.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadFault {
    /// `ValueError` (a NUL in a path).
    Value,
    /// A path `os.fsencode` refuses.
    Path(PyStr),
    /// An exception `githead.signature` lets out, by its class.
    Uncaught(&'static str),
    Origin(origin_reach::Error),
    NotPorted,
}

impl From<ValueError> for ReadFault {
    fn from(_: ValueError) -> Self {
        ReadFault::Value
    }
}
impl From<UnsupportedPath> for ReadFault {
    fn from(e: UnsupportedPath) -> Self {
        ReadFault::Path(e.0)
    }
}
impl From<NotPorted> for ReadFault {
    fn from(_: NotPorted) -> Self {
        ReadFault::NotPorted
    }
}
impl From<Uncaught> for ReadFault {
    fn from(e: Uncaught) -> Self {
        ReadFault::Uncaught(e.0)
    }
}

fn pair_fault(e: origin_reach::Error) -> Raise<ReadFault> {
    match e {
        origin_reach::Error::Git(origin_git::Error::Run(RunRaised::ReadDeadline)) => {
            Raise::Deadline(ReadDeadline)
        }
        e => Raise::Other(ReadFault::Origin(e)),
    }
}

/// `verify_anchoring`'s path rules over a working directory of their own,
/// for an anchoring that outlives the frame it was built in.
pub struct LivePaths(PathHost);

impl LivePaths {
    pub fn new(cwd: Option<PyStr>) -> LivePaths {
        LivePaths(path_host(cwd))
    }
}

/// `os.name` and `os.getcwd()`.
pub fn path_host(cwd: Option<PyStr>) -> PathHost {
    PathHost {
        nt: cfg!(windows),
        cwd: cwd.ok_or(crate::fsdata::PyErr::FileNotFound),
    }
}

impl AnchorPaths for LivePaths {
    fn expected_home(&self, path: &str, roots: &[PyStr]) -> bool {
        HostPaths::new(&self.0).expected_home(path, roots)
    }
    fn relative_under(&self, path: &str, root: Option<&str>) -> Option<String> {
        HostPaths::new(&self.0).relative_under(path, root)
    }
    fn inside(&self, path: &str, root: &str) -> bool {
        HostPaths::new(&self.0).inside(path, root)
    }
}

/// `pwd.getpwnam(name).pw_dir`.
fn looked_up(name: &[u32]) -> UserHome {
    let Some(bytes) = fsencode(name).filter(|b| !b.contains(&0)) else {
        return UserHome::Refused;
    };
    match user_home(&bytes) {
        Some(home) => UserHome::Found(surrogateescape(&home)),
        None => UserHome::Unknown,
    }
}

/// `origin`'s git for the dates read, through the call's one runner under
/// the scope of the read being made.
struct DatesGit<'s, 'w, 'r> {
    shared: &'s SharedCell<'w, 'r>,
    scope: RefCell<Scope>,
    met: Cell<bool>,
}

impl DatesGit<'_, '_, '_> {
    /// A read's start: its scope, and no deadline met yet.
    fn begin(&self, scope: &Scope) {
        *self.scope.borrow_mut() = scope.clone();
        self.met.set(false);
    }

    fn asked<T>(&self, met: T, ask: impl FnOnce(&mut origin_git::OriginRunner<'_>) -> T) -> T {
        if self.met.get() {
            return met;
        }
        let scope = self.scope.borrow().clone();
        self.shared.borrow_mut().run(&scope, |runner, _| {
            let out = ask(runner);
            self.met.set(runner.deadline());
            out
        })
    }

    fn counts(&self) -> (i64, i64) {
        let scope = self.scope.borrow().clone();
        self.shared
            .borrow_mut()
            .run(&scope, |runner, _| OriginGit::counts(runner))
    }
}

impl OriginGit for &DatesGit<'_, '_, '_> {
    fn git(
        &mut self,
        cwd: &[u8],
        args: &[PyStr],
        timeout: f64,
        verbatim: bool,
        empty_ok: bool,
    ) -> Option<PyStr> {
        self.asked(None, |r| {
            OriginGit::git(r, cwd, args, timeout, verbatim, empty_ok)
        })
    }
    fn git_result(&mut self, cwd: &[u8], args: &[PyStr], timeout: f64) -> Option<GitResult> {
        self.asked(None, |r| OriginGit::git_result(r, cwd, args, timeout))
    }
    fn counts(&self) -> (i64, i64) {
        DatesGit::counts(self)
    }
    fn note_failed(&mut self) {
        self.asked((), |r| OriginGit::note_failed(r));
    }
    fn note_timed_out(&mut self) {
        self.asked((), |r| OriginGit::note_timed_out(r));
    }
    fn toplevel_and_head_from_files(&mut self, cwd: &[u8]) -> Option<(PyStr, PyStr)> {
        let scope = self.scope.borrow().clone();
        self.shared.borrow_mut().run(&scope, |_, reads| {
            origin_reach::toplevel_and_head_from_files(reads, Some(cwd))
                .ok()
                .flatten()
        })
    }
    fn deadline(&self) -> bool {
        self.met.get()
    }
}

/// The leaves of `origin_history` over the host.
struct Leaves<'a, F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> {
    rule: &'a Rule<'a, F, A, R>,
    host: &'a Owner<'a, O>,
    env: &'a HeadEnv,
    refs: &'a dyn RefFs,
    history: &'a HistoryEnv,
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> Leaves<'_, F, A, R, O> {
    fn guard(&self, root: &[u32]) -> Option<Guard> {
        origin_history::history_guard(
            self.rule,
            self.host,
            self.env,
            self.history,
            &fsencode(root)?,
        )
    }
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> MemoLeaves<Guard>
    for Leaves<'_, F, A, R, O>
{
    fn located_key(&mut self, cwd: &[u8]) -> Option<Key> {
        origin_history::located_key(self.rule, self.env, self.refs, cwd)
    }
    fn history_guard(&mut self, root: &[u32]) -> Option<Guard> {
        self.guard(root)
    }
    fn cuts(&mut self, start: Place<'_>, walk: bool) -> Result<Option<Cut>, ValueError> {
        let start = match start {
            Place::Cwd(cwd) => cwd.to_vec(),
            Place::Root(root) => fsencode(root).ok_or(ValueError)?,
        };
        // A file system this build does not read answers as a shallow
        // file that is not read, so the read declines.
        match origin_history::cuts(self.rule, self.host, self.env, &start, walk) {
            Ok(cut) => Ok(cut),
            Err(crate::gitfile_rule::gitdir::Failure::Value) => Err(ValueError),
            Err(_) => Ok(None),
        }
    }
}

type DatesFn<'a> = dyn FnMut(&mut Scope, &[u8], Option<Key>) -> Result<Timestamps, ValueError> + 'a;

/// The adapter's reads with the whole-history dates read through the
/// process's memo, which is locked for that read alone: the count leg
/// reads the same memo between two of them.
struct Memoised<'a, R> {
    inner: R,
    dates: &'a mut DatesFn<'a>,
    begin: &'a dyn Fn(&Scope),
}

impl<R: DriftReads<Error = ReadFault>> HistoryReads for Memoised<'_, R> {
    type Error = ReadFault;
    fn files_pair(&mut self, scope: &mut Scope, cwd: &[u32]) -> Read<Option<Key>, ReadFault> {
        self.inner.files_pair(scope, cwd)
    }
    fn git_pair(&mut self, scope: &mut Scope, cwd: &[u32]) -> Read<Option<Key>, ReadFault> {
        self.inner.git_pair(scope, cwd)
    }
    fn discovery_moved(&mut self, scope: &mut Scope) -> Read<bool, ReadFault> {
        self.inner.discovery_moved(scope)
    }
    fn located_head(&mut self, scope: &mut Scope, root: &[u32]) -> Read<Option<PyStr>, ReadFault> {
        self.inner.located_head(scope, root)
    }
    fn dates(
        &mut self,
        scope: &mut Scope,
        cwd: &[u32],
        located: Option<&Key>,
    ) -> Read<Timestamps, ReadFault> {
        let path = fsencode(cwd).ok_or_else(|| Raise::Other(ReadFault::Path(cwd.to_vec())))?;
        (self.dates)(scope, &path, located.cloned()).map_err(|e| Raise::Other(e.into()))
    }
    fn note_unread(&mut self, scope: &mut Scope, why: HistoryUnread) -> Read<(), ReadFault> {
        (self.begin)(scope);
        self.inner.note_unread(scope, why)
    }
}

impl<R: DriftReads<Error = ReadFault>> DriftReads for Memoised<'_, R> {
    fn signature(
        &mut self,
        scope: &mut Scope,
        cwd: &[u32],
        owner: bool,
    ) -> Result<Signature, ReadFault> {
        self.inner.signature(scope, cwd, owner)
    }
    fn attribute_files(
        &mut self,
        scope: &mut Scope,
        cwd: &[u32],
        root: &[u32],
        held: &mut Held,
    ) -> Result<Option<AttributeFiles>, ReadFault> {
        self.inner.attribute_files(scope, cwd, root, held)
    }
    fn attribute_chain(
        &mut self,
        scope: &mut Scope,
        root: &[u32],
        governed: &[PyStr],
        held: &mut Held,
    ) -> Result<Option<Chain>, ReadFault> {
        self.inner.attribute_chain(scope, root, governed, held)
    }
    fn walk_files(
        &mut self,
        scope: &mut Scope,
        root: &[u32],
        held: &mut Held,
    ) -> Result<Option<WalkFiles>, ReadFault> {
        self.inner.walk_files(scope, root, held)
    }
    fn files_held(
        &mut self,
        scope: &mut Scope,
        cwd: &[u32],
        root: &[u32],
        repository: Option<&AttributeFiles>,
        chains: &[(Vec<PyStr>, Option<Chain>)],
        walk_files: Option<&WalkFiles>,
        held: &Held,
    ) -> Result<bool, ReadFault> {
        self.inner
            .files_held(scope, cwd, root, repository, chains, walk_files, held)
    }
    fn calls(&mut self) -> (i64, i64) {
        self.inner.calls()
    }
    fn now(&mut self) -> f64 {
        self.inner.now()
    }
    fn home(&mut self) -> Option<PyStr> {
        self.inner.home()
    }
    fn user_home(&mut self, name: &[u32]) -> UserHome {
        self.inner.user_home(name)
    }
}

/// The host's resolver, a count this build does not make answered as a
/// history that was not read: the hit then says its commits are unread
/// and asks for a spot check, where the reference counts them.
struct Resolver<'x, 'a, 'w, 'r> {
    host: HostResolver<'a, 'w, 'r>,
    unported: &'x Cell<Option<&'static str>>,
    kept: &'x RefCell<Option<Kept>>,
}

impl Resolve<ReadFault> for Resolver<'_, '_, '_, '_> {
    fn resolve(
        &mut self,
        hit: HitArgs<'_>,
        walked: &mut Walked,
        timestamps: &mut dyn FnMut() -> Result<Timestamps, ReadFault>,
    ) -> Result<HitDrift, LookupError<ReadFault>> {
        let found = self.host.resolve(hit, walked, timestamps);
        match (found, self.host.walk.take_error()) {
            (_, Some(Kept::Count(CountError::NotPorted(what)))) => {
                self.unported.set(Some(what));
                Ok(Some(Err(HistoryUnread::Error)))
            }
            (found, Some(kept)) => {
                self.kept.borrow_mut().get_or_insert(kept);
                found
            }
            (found, None) => found,
        }
    }
}

/// `detect_path_drift` as the verdict asks it.
pub trait VerdictDrift {
    fn verdict_drift(
        &mut self,
        body: &PyStr,
        verified_paths: &PathRefs<'_>,
        absent_paths: &PathRefs<'_>,
        worktree_root: Option<&[u32]>,
        anchor: Option<&ClaimAnchor>,
    ) -> PathDriftReport;
    fn take_error(&mut self) -> Option<DriftError>;
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized> VerdictDrift for HostDrift<'_, F, A, R> {
    fn verdict_drift(
        &mut self,
        body: &PyStr,
        verified_paths: &PathRefs<'_>,
        absent_paths: &PathRefs<'_>,
        worktree_root: Option<&[u32]>,
        anchor: Option<&ClaimAnchor>,
    ) -> PathDriftReport {
        HostDrift::verdict_drift(
            self,
            body,
            verified_paths,
            absent_paths,
            worktree_root,
            anchor,
        )
    }
    fn take_error(&mut self) -> Option<DriftError> {
        HostDrift::take_error(self)
    }
}

/// What one call's drift reads are.
pub struct DriftHost<'c> {
    pub reads: &'c mut dyn DriftReads<Error = ReadFault>,
    pub resolver: &'c mut dyn Resolve<ReadFault>,
    pub path_host: PathHost,
    pub paths: &'c dyn AnchorPaths,
    /// The ranking's drift read.
    pub search: &'c mut dyn Drift,
    /// The verdict's.
    pub verdict: &'c mut dyn VerdictDrift,
}

/// The memos the drift reads keep between calls.
#[derive(Default)]
pub struct Memos {
    runner: ConfigMemo,
    config: ConfigMemo,
    index: IndexMemo,
    /// The walk's own, read while the other is lent out.
    walk_index: IndexMemo,
    skips: [SkipMemo; 2],
}

impl Host {
    /// `body` over the drift reads of one call, and the error a walk or a
    /// count kept where the legs answered its stand-in.
    pub fn with_drift<T>(
        &self,
        scope: &Scope,
        body: impl FnOnce(DriftHost<'_>) -> T,
    ) -> (T, Option<Kept>) {
        let mut memos = self.take_memos();
        let out = self.with_parts(scope, |parts| {
            let crate::handler_host::CaptureParts {
                rule,
                host,
                head_env,
                stamped,
                inputs,
                darwin,
                runner,
                emit,
                ..
            } = parts;
            let here = crate::origin_capture::std_getcwd();
            let path_host = path_host(here.clone());
            let paths = LivePaths(path_host.clone());
            let history: HistoryEnv = [
                "GIT_NO_REPLACE_OBJECTS",
                "GIT_REPLACE_REF_BASE",
                "GIT_GRAFT_FILE",
                "GIT_SHALLOW_FILE",
            ]
            .map(|name| self.env.get(name));
            let refs = CtxRefs(rule.ctx);
            let mut monotonic = now_monotonic;
            let mut reads = RepositoryReads {
                rule,
                host,
                env: head_env,
                config_memo: &mut memos.runner,
                machine_reads: stamped,
                inputs,
                clock: &mut monotonic,
                darwin,
            };
            let mut reads = WalkReads {
                reads: &mut reads,
                index_memo: &mut memos.walk_index,
                index_file_set: self.env.get("GIT_INDEX_FILE").is_some(),
            };
            let walk = HostWalk::new(runner, &mut reads);
            let shared = Rc::clone(walk.shared());
            let mut lookup = looked_up;
            let count = HostCountGit::new(
                &shared,
                HostParts {
                    rule,
                    host,
                    env: head_env,
                    history: &history,
                    refs: &refs,
                },
                PathInputs {
                    host: &path_host,
                    home: self.home.as_deref(),
                    lookup: &mut lookup,
                },
            );
            let literal = |names: &[PyStr]| count.literal_pathspecs(names);
            let lit = LiteralReader::default();
            let mut unwalked = Unwalked::new();
            let (unported, kept) = (Cell::new(None), RefCell::new(None));
            let mut resolver = Resolver {
                host: HostResolver {
                    git: &count,
                    literal_pathspecs: &literal,
                    lit: &lit,
                    unwalked: &mut unwalked,
                    walk,
                },
                unported: &unported,
                kept: &kept,
            };

            let git = DatesGit {
                shared: &shared,
                scope: RefCell::new(scope.clone()),
                met: Cell::new(false),
            };
            let mut files_pair = |scope: &mut Scope, cwd: &[u32]| {
                let Some(cwd) = fsencode(cwd) else {
                    return Ok(None);
                };
                shared
                    .borrow_mut()
                    .run(scope, |_, reads| {
                        origin_reach::toplevel_and_head_from_files(reads, Some(&cwd))
                    })
                    .map_err(pair_fault)
            };
            let mut git_pair = |scope: &mut Scope, cwd: &[u32]| {
                let Some(cwd) = fsencode(cwd) else {
                    return Ok(None);
                };
                shared
                    .borrow_mut()
                    .run(scope, |runner, reads| {
                        origin_reach::repo_toplevel_and_head(runner, reads, Some(&cwd))
                    })
                    .map_err(pair_fault)
            };
            let env = || head_env.clone();
            let mut dates_files = RefLeaves {
                fs: &refs,
                gitdir_at: Box::new(|cwd| gitdir_at(rule, host, head_env, cwd).map(|f| f.gd)),
                locate: Box::new(|cwd| locate(rule, head_env, cwd, true, false).map(|f| f.gd)),
                discovery_refusal: Box::new(|cwd| {
                    discovery_refusal(rule, cwd).is_ok_and(|why| why.is_some())
                }),
                entry_above: Box::new(|cwd| entry_above(rule.ctx, head_env, cwd).unwrap_or(true)),
            };
            let mut dates = |scope: &mut Scope, cwd: &[u8], located: Option<Key>| {
                git.begin(scope);
                let mut memo = timestamps_memo();
                commit_author_timestamps(
                    scope,
                    &mut Reader {
                        git: &mut &git,
                        files: &mut dates_files as &mut dyn DateFiles,
                        leaves: &mut Leaves {
                            rule,
                            host,
                            env: head_env,
                            refs: &refs,
                            history: &history,
                        },
                        hold: &mut HostFiles {
                            rule,
                            host,
                            env: head_env,
                            refs: &refs,
                        },
                        memo: &mut memo,
                        clock: &now_monotonic,
                    },
                    Some(cwd),
                    located,
                )
            };
            let begin = |scope: &Scope| git.begin(scope);
            let beside = || Beside {
                index_file_set: self.env.get("GIT_INDEX_FILE").is_some(),
                xdg_config_home: self.env.get("XDG_CONFIG_HOME").and_then(|v| fsencode(&v)),
                home: self.env.get("HOME").and_then(|v| fsencode(&v)),
            };
            let calls = || git.counts();
            let mut users = looked_up;
            let (mut unused, mut noted) = (TimestampsMemo::<Guard>::new(), &git);
            let mut unread_files = NoFiles;
            let mut leaves = Leaves {
                rule,
                host,
                env: head_env,
                refs: &refs,
                history: &history,
            };
            let mut hold = HostFiles {
                rule,
                host,
                env: head_env,
                refs: &refs,
            };
            let mut origin = Memoised {
                inner: DriftOrigin {
                    origin: OriginReads::<_, _, _, _, _, ReadFault> {
                        files_pair: &mut files_pair,
                        git_pair: &mut git_pair,
                        env: &env,
                        rule,
                        reader: Reader {
                            git: &mut noted,
                            files: &mut unread_files,
                            leaves: &mut leaves,
                            hold: &mut hold,
                            memo: &mut unused,
                            clock: &now_monotonic,
                        },
                    },
                    host,
                    config: &mut memos.config,
                    index: &mut memos.index,
                    beside: &beside,
                    calls: &calls,
                    clock: &now_monotonic,
                    home: self.home.clone(),
                    users: &mut users,
                },
                dates: &mut dates,
                begin: &begin,
            };
            let named = looked_up;
            let [ranked, verdict] = &mut memos.skips;
            let drift = |memo| {
                HostDrift::new(
                    rule,
                    head_env,
                    self.home.as_deref(),
                    &named,
                    rule.ctx.cwd,
                    memo,
                    &paths,
                )
            };
            let (mut ranked, mut verdict) = (drift(ranked), drift(verdict));
            let out = body(DriftHost {
                reads: &mut origin,
                resolver: &mut resolver,
                path_host: path_host.clone(),
                paths: &paths,
                search: &mut ranked,
                verdict: &mut verdict,
            });
            for (logger, level, line) in std::mem::take(&mut shared.borrow_mut().lines) {
                emit((logger, level, line));
            }
            if let Some(what) = unported.get() {
                let line = format!("commit drift left unread: {what} is not in this native build");
                emit((Logger::Origin, Level::Warning, cps(&line)));
            }
            let kept = kept.borrow_mut().take();
            (out, kept)
        });
        self.put_memos(memos);
        out
    }

    /// `body` over `verify_anchoring`'s path reads alone.
    pub fn with_drift_reads<T>(
        &self,
        scope: &Scope,
        paths: &LivePaths,
        body: impl FnOnce(&mut HostDrift<'_, StdFs, StdFs, HostPins<'_>>) -> T,
    ) -> T {
        self.with_parts(scope, |parts| {
            let mut memo = SkipMemo::new();
            body(&mut HostDrift::new(
                parts.rule,
                parts.head_env,
                self.home.as_deref(),
                &looked_up,
                parts.rule.ctx.cwd,
                &mut memo,
                paths,
            ))
        })
    }

    /// What a request's anchoring reads on this machine.
    pub fn anchor_host(self: &Arc<Self>) -> AnchorHost {
        let here = crate::origin_capture::std_getcwd();
        let (host, home) = (Arc::clone(self), self.home.clone());
        AnchorHost {
            process: path_process(),
            holds_commit: Rc::new(move |root, sha| {
                let Some(root) = fsencode(&cps(root)) else {
                    return false;
                };
                host.with_parts(&Scope::default(), |parts| {
                    holds_commit(parts.rule, parts.head_env, &root, sha).unwrap_or(false)
                })
            }),
            paths: Rc::new(LivePaths::new(here)),
            expanduser: Rc::new(move |path| {
                crate::anchor_host::expanduser(&cps(path), home.as_deref(), &looked_up)
                    .ok()
                    .and_then(|p| to_string(&p))
                    .unwrap_or_else(|| path.to_owned())
            }),
        }
    }
}

/// Files no read of the adapter asks: its dates are read elsewhere.
struct NoFiles;

impl DateFiles for NoFiles {
    fn gitdir_at(&mut self, _: &[u8]) -> Option<crate::githead::GitDir> {
        None
    }
    fn locate(&mut self, _: &[u8]) -> Option<crate::githead::GitDir> {
        None
    }
    fn head_unborn(&mut self, _: &crate::githead::GitDir) -> Option<bool> {
        None
    }
    fn packed_names(&mut self, _: &crate::githead::GitDir, _: &[u32]) -> bool {
        false
    }
    fn discovery_refusal(&mut self, _: &[u8]) -> bool {
        false
    }
    fn entry_above(&mut self, _: &[u8]) -> bool {
        false
    }
}
