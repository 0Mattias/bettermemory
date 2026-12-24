//! The machine a live call reads: the environment, the git on PATH, the
//! machine's identity and the process's boards and caches, and over them
//! `_handlers.capture_origin()` ([`Host::capture_origin`]), `git_sources`
//! ([`Host::sources`]) and `location.resolve_caller` for a request
//! ([`Host::resolve`]).
//!
//! The reference reads `os.environ` at each use; this process never sets
//! a variable after its start, so [`Environment`] is one snapshot of it.
//! The working directory is read for each request.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::drift::Memos;
use super::store::LogLines;
use crate::capture::{Capture, Kind};
use crate::checkout_token::read::Fault as TokenFault;
use crate::checkout_token::remint::remint;
use crate::checkout_token::write::Machine as TokenMachine;
use crate::cli::membership_health::health_model;
use crate::config::report::SystemFs;
use crate::declare::{declaring_model, RemintCall};
use crate::event_recorder::PyException;
use crate::fsdata::{Flavour, PyErr, StdFs};
use crate::git_calls::{RunRaised, UNANSWERED};
use crate::git_process::StdGitProcess;
use crate::git_read_budget::Scope;
use crate::git_run::{GitProcess, Spawned};
use crate::gitconfig::paths::Machine as ConfigMachine;
use crate::gitconfig::remotes::{self, Inputs};
use crate::gitconfig::stamped::StampedReads;
use crate::gitdir_pin::Store as Pins;
use crate::gitfile_rule::discovery::Rule;
use crate::gitfile_rule::follow::fsencode;
use crate::gitfile_rule::format::GitFacts;
use crate::gitfile_rule::gitdir::{Ctx, Failure as GitdirFailure};
use crate::gitfile_rule::hostpath::text::Process as PathProcess;
use crate::githead::{self, discovery::Env as HeadEnv, discovery::Host as Owner};
use crate::gitobjects::files::ObjectReader;
use crate::gitsystem::ask::{Budget, Clock as GitClock, Command, Env, Git, Ran};
use crate::gitsystem::record::{surrogateescape, Place, Sources};
use crate::gitsystem::sources::{Caller as SourcesCaller, Fault, Held};
use crate::handler_host::{self, CaptureParts, NOT_PORTED};
use crate::identity::{workspace_declaration, Published};
use crate::location::capture::{AboveCache, Declined, Remotes, CACHE_CAP, MODE_T_BITS};
use crate::location::leaves::{object_key, BirthError, HOST_PLATFORM};
use crate::location::remotes_live::{
    config_unchanged_live, facts, remotes_live, remotes_sources, Given,
};
use crate::location::steps::peel;
use crate::location_answer::{path_liveness, path_liveness_many, ViewBoard, ViewRead};
use crate::location_cache::Declined as CacheDeclined;
use crate::location_discovery::{at_dotgit, Raised as DotgitRaised};
use crate::location_host::{asked_branch_live, cache, history, CaptureHost, HostRun};
use crate::location_probe::StdHost;
use crate::location_reads::{Board, Clock};
use crate::location_resolve::{Process, Request};
use crate::location_stamps::{Platform as StampsPlatform, MOUNTINFO};
use crate::location_view::{self as view, view_state, Effects as ViewEffects, Recorded};
use crate::machine::open::{OpenError, StdMachine};
use crate::machine::MachineIdentity;
use crate::membership::caller::{never, OnMachine};
use crate::membership::hands::{hooked_on, resolve_caller_on, HostCaller, On, Parts, Stop};
use crate::membership::live::{FolderBoard, Live as LiveMachine};
use crate::membership::rung::TokenBoard;
use crate::membership::{Error as ModelRaised, LivenessSeam, Options};
use crate::membership_lines::Raised;
use crate::origin_capture::{std_getcwd, std_monotonic, std_wall, Error as CaptureError};
use crate::origin_git::{
    Context as RunnerContext, Counts, Level, Logger, OriginRunner, RepositoryFiles, RunnerParts,
};
use crate::origin_gitfiles::root::{ConfigMemo, NotADirectorySeen};
use crate::origin_model::CapturedOrigin;
use crate::origin_reach::{Reads as OriginReads, RepositoryReads};
use crate::project_file::{self, Above, Found};
use crate::pyvalue::{PyStr, PyValue};
use crate::repository_history::{Done, GitRun};
use crate::store::create::Provider;
use crate::store::membership_binding::MembershipBinding;
use crate::store::write::WriteError;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, to_string};
use crate::witness_questions::AskedView;

pub(crate) const FLAVOUR: Flavour = if cfg!(windows) {
    Flavour::Windows
} else {
    Flavour::Posix
};
const MACOS: bool = cfg!(target_os = "macos");
/// `gitsystem.XCODE_SELECT_LINK`.
const XCODE_SELECT_LINK: &[u8] = b"/var/db/xcode_select_link";
/// `os.confstr("CS_PATH")`.
const CS_PATH: &str = if MACOS {
    "/usr/bin:/bin:/usr/sbin:/sbin"
} else {
    "/bin:/usr/bin"
};

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `os.environ` as the process started with it.
pub struct Environment {
    pub vars: Env,
}

impl Environment {
    pub fn of_process() -> Environment {
        let vars = std::env::vars_os()
            .map(|(k, v)| {
                (
                    surrogateescape(k.as_encoded_bytes()),
                    surrogateescape(v.as_encoded_bytes()),
                )
            })
            .collect();
        Environment { vars }
    }

    /// `os.environ.get(name)`.
    pub fn get(&self, name: &str) -> Option<PyStr> {
        let name = cps(name);
        self.vars
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.clone())
    }

    fn raw(&self, name: &str) -> Option<Vec<u8>> {
        self.get(name).and_then(|v| fsencode(&v))
    }

    fn head(&self) -> HeadEnv {
        HeadEnv {
            git_dir: self.raw("GIT_DIR"),
            git_work_tree: self.raw("GIT_WORK_TREE"),
            git_common_dir: self.raw("GIT_COMMON_DIR"),
            across_filesystem: self.raw("GIT_DISCOVERY_ACROSS_FILESYSTEM"),
            assume_different_owner: self.raw("GIT_TEST_ASSUME_DIFFERENT_OWNER"),
            ceilings: self.raw("GIT_CEILING_DIRECTORIES"),
            sudo_uid: self.raw("SUDO_UID"),
        }
    }

    fn config(&self) -> remotes::Env {
        remotes::Env {
            git_config_nosystem: self.raw("GIT_CONFIG_NOSYSTEM"),
            git_config_system: self.raw("GIT_CONFIG_SYSTEM"),
            git_config_global: self.raw("GIT_CONFIG_GLOBAL"),
            xdg_config_home: self.raw("XDG_CONFIG_HOME"),
            git_test_default_initial_branch_name: self.raw("GIT_TEST_DEFAULT_INITIAL_BRANCH_NAME"),
        }
    }
}

/// `pwd.getpwnam(user).pw_dir`.
pub(super) fn user_home(user: &[u8]) -> Option<Vec<u8>> {
    #[cfg(unix)]
    return bettermemory_sys::account_home(Some(user))
        .ok()
        .flatten()
        .map(|p| p.into_os_string().into_encoded_bytes());
    #[cfg(not(unix))]
    {
        let _ = user;
        None
    }
}

fn euid() -> u32 {
    #[cfg(unix)]
    return bettermemory_sys::geteuid();
    #[cfg(not(unix))]
    0
}

fn stamps_platform() -> StampsPlatform {
    if MACOS {
        StampsPlatform::Darwin
    } else if cfg!(target_env = "musl") {
        StampsPlatform::LinuxMusl
    } else {
        StampsPlatform::Linux
    }
}

/// The token's machine.
struct Tokens;

impl TokenMachine for Tokens {
    fn euid(&mut self) -> u32 {
        euid()
    }
    fn win32(&self) -> bool {
        cfg!(windows)
    }
    fn urandom(&mut self, count: usize) -> Vec<u8> {
        let mut out = vec![0; count];
        getrandom::fill(&mut out).expect("the system's random source");
        out
    }
    fn monotonic(&mut self) -> f64 {
        std_monotonic()
    }
    fn sleep(&mut self, seconds: f64) {
        pause(seconds);
    }
}

fn pause(seconds: f64) {
    std::thread::sleep(Duration::try_from_secs_f64(seconds).unwrap_or_default());
}

fn pin_token() -> [u8; 6] {
    let mut out = [0; 6];
    getrandom::fill(&mut out).expect("the system's random source");
    out
}

/// `os.getcwd()` as the path rules ask it.
struct HostCwd;

impl PathProcess for HostCwd {
    fn getcwd(&self) -> Result<PyStr, PyErr> {
        std_getcwd().ok_or(PyErr::FileNotFound)
    }
}

/// `subprocess.run` as `gitsystem._ask` asks git.
struct AskedGit;

impl Git for AskedGit {
    fn run(&mut self, command: &Command) -> Ran {
        let cwd = surrogateescape(&command.cwd);
        let ran = StdGitProcess.run(
            &command.argv,
            Some(&cwd),
            &command.env,
            None,
            command.timeout,
        );
        match ran {
            Spawned::Exited {
                returncode,
                mut stdout,
                ..
            } => {
                stdout.truncate(command.limit + 1);
                Ran::Exited {
                    status: i32::try_from(returncode).unwrap_or(-1),
                    stdout,
                }
            }
            Spawned::TimedOut => Ran::TimedOut,
            Spawned::NotFound(_) | Spawned::OsError(_) | Spawned::Other => Ran::NotRun,
        }
    }
}

struct Clocks;

impl GitClock for Clocks {
    fn monotonic(&mut self) -> f64 {
        std_monotonic()
    }
    fn wall(&mut self) -> f64 {
        std_wall()
    }
}

/// `body` over `_git.run_git` for one call, its warnings logged.
fn with_run<T>(host: &Host, scope: &Scope, body: impl FnOnce(&mut HostRun<'_>) -> T) -> T {
    let mut process = StdGitProcess;
    let mut tally = Default::default();
    let isdir = |path: &[u32]| {
        fsencode(path).is_some_and(|p| std::fs::metadata(os(&p)).is_ok_and(|m| m.is_dir()))
    };
    let mut run = HostRun {
        scope,
        clock: &std_monotonic,
        unanswered: &UNANSWERED,
        tally: &mut tally,
        process: &mut process,
        env: &host.env.vars,
        isdir: &isdir,
        lines: Vec::new(),
    };
    let out = body(&mut run);
    for (level, line) in run.lines {
        if level == crate::git_run::Level::Warning {
            (host.lines)("bettermemory.git", &line);
        }
    }
    out
}

fn os(path: &[u8]) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(path).into()
    }
    #[cfg(not(unix))]
    String::from_utf8_lossy(path).into_owned().into()
}

/// `_git.run_git` as a model that outlives one frame holds it: the host,
/// and the request's budget as it stood when the caller was resolved
/// (its bindings share the budget itself).
pub struct OwnedRun {
    host: Arc<Host>,
    scope: Scope,
}

impl OwnedRun {
    /// The runner outside any request's budget.
    pub(super) fn unbounded(host: &Arc<Host>) -> OwnedRun {
        OwnedRun {
            host: Arc::clone(host),
            scope: Scope::default(),
        }
    }
}

impl GitRun for OwnedRun {
    fn run(
        &mut self,
        args: &[String],
        git_dir: &str,
        stdin: Option<&[u8]>,
        timeout: f64,
        env: &[(String, String)],
        text: bool,
    ) -> Result<Option<Done>, RunRaised> {
        with_run(&self.host, &self.scope, |run| {
            run.run(args, git_dir, stdin, timeout, env, text)
        })
    }

    fn log_nonzero_exit(&mut self, args: &[String], done: &Done, at: &str) {
        with_run(&self.host, &self.scope, |run| {
            run.log_nonzero_exit(args, done, at)
        });
    }
}

/// The stamps and memos `origin`'s reads keep between captures.
#[derive(Default)]
struct Reads {
    stamped: StampedReads,
    memo: ConfigMemo,
    seen: NotADirectorySeen,
}

/// The pinned gitdirs a call reads.
pub type HostPins<'a> = Pins<'a, StdFs, fn() -> [u8; 6]>;

/// The model a live request's caller holds.
pub type LiveModel = OnMachine<MembershipBinding, LiveMachine<'static, StdFs, OwnedRun>>;

/// The caller a live request resolves.
pub type LiveCaller = HostCaller<'static, MembershipBinding, StdFs, OwnedRun>;

/// Why no caller was resolved.
#[derive(Debug)]
pub enum Unresolved {
    /// `os.getcwd()` failed, which the path rules here do not take.
    NoCwd,
    Stop(Stop<WriteError>),
}

/// Why a declaration has no model to run on.
#[derive(Debug)]
pub enum Undeclared {
    /// `os.getcwd()` failed, which the path rules here do not take.
    NoCwd,
    /// What `open_machine` raised, as its text.
    Machine(PyStr),
    Model(ModelRaised<WriteError>),
}

/// The machine, and what the process keeps of it.
pub struct Host {
    pub env: Environment,
    /// `$HOME` as the environment holds it, else the account's.
    pub home: Option<PyStr>,
    /// `resolve_state_dir()`, None where it raises.
    pub state_dir: Option<PyStr>,
    lines: LogLines,
    held: Mutex<Held>,
    process: Process,
    machine: StdMachine,
    fetches: Board<&'static str, (), PyErr>,
    tokens: TokenBoard,
    folders: FolderBoard,
    views: ViewBoard<view::Declined>,
    above: AboveCache<Above>,
    reads: Mutex<Vec<Reads>>,
    drifts: Mutex<Vec<Memos>>,
}

/// `time.monotonic()`.
pub(super) fn now_monotonic() -> f64 {
    std_monotonic()
}

/// `os.getcwd` for the model's path rules.
pub(super) fn path_process() -> Rc<dyn PathProcess> {
    Rc::new(HostCwd)
}

impl Host {
    /// The host of this process, its pins and machine under `state_dir`.
    pub fn new(env: Environment, state_dir: Option<PyStr>, lines: LogLines) -> Arc<Host> {
        let clock: Clock = Arc::new(std_monotonic);
        let home = env.get("HOME").or_else(|| {
            #[cfg(unix)]
            return bettermemory_sys::account_home(None)
                .ok()
                .flatten()
                .map(|p| surrogateescape(p.as_os_str().as_encoded_bytes()));
            #[cfg(not(unix))]
            None
        });
        Arc::new(Host {
            env,
            home,
            state_dir,
            lines,
            held: Mutex::default(),
            process: Process::default(),
            machine: StdMachine::default(),
            fetches: Board::new(Arc::clone(&clock)),
            tokens: Board::new(Arc::clone(&clock)),
            folders: Board::new(Arc::clone(&clock)),
            views: Board::new(clock),
            above: AboveCache::new(CACHE_CAP),
            reads: Mutex::default(),
            drifts: Mutex::default(),
        })
    }

    /// The drift reads' memos, taken for one call.
    pub(super) fn take_memos(&self) -> Memos {
        locked(&self.drifts).pop().unwrap_or_default()
    }

    pub(super) fn put_memos(&self, memos: Memos) {
        locked(&self.drifts).push(memos);
    }

    fn state_bytes(&self) -> Option<Vec<u8>> {
        self.state_dir.as_deref().and_then(fsencode)
    }

    /// `gitsystem.sources(stamp=stamp)` under the budget of `scope`.
    pub fn sources(&self, scope: &Scope, cwd: &[u8], stamp: bool) -> Result<Sources, Fault> {
        let state = self.state_bytes().unwrap_or_default();
        let place = Place {
            fs: &StdFs,
            flavour: FLAVOUR,
            state_dir: &state,
            cwd,
        };
        let mut budget = match &scope.active {
            None => Budget::Inactive,
            Some(b) => Budget::Active {
                deadline: b.borrow().deadline,
            },
        };
        let cs_path = cps(CS_PATH);
        let got = SourcesCaller {
            place: &place,
            git: &mut AskedGit,
            clock: &mut Clocks,
            env: &self.env.vars,
            cs_path: Some(&cs_path),
            budget: &mut budget,
            macos: MACOS,
            link: XCODE_SELECT_LINK,
        }
        .sources(&mut locked(&self.held), stamp);
        if let (Some(active), Budget::Active { deadline }) = (&scope.active, budget) {
            active.borrow_mut().deadline = deadline;
        }
        got
    }

    /// What the git on PATH reads of a repository's format; unread where
    /// the sources raise, as a format no release settles.
    pub(super) fn facts(&self, scope: &Scope, cwd: &[u8]) -> (GitFacts, Option<Sources>) {
        match self.sources(scope, cwd, true) {
            Ok(found) => (facts(&found), Some(found)),
            Err(_) => (
                GitFacts {
                    release: None,
                    reads_compat: None,
                },
                None,
            ),
        }
    }

    fn config_machine(&self) -> ConfigMachine<'static> {
        ConfigMachine {
            flavour: FLAVOUR,
            home: self.env.raw("HOME"),
            profile: None,
            user_home: &user_home,
        }
    }

    /// What `body` reads through [`CaptureParts`], under `scope`.
    pub(super) fn with_parts<T>(
        &self,
        scope: &Scope,
        body: impl FnOnce(CaptureParts<'_, StdFs, StdFs, HostPins<'_>, StdFs>) -> T,
    ) -> T {
        let here = std_getcwd();
        let cwd = here
            .as_deref()
            .and_then(fsencode)
            .unwrap_or_else(|| b"/".to_vec());
        let (git, found) = self.facts(scope, &cwd);
        let ctx = Ctx {
            fs: &StdFs,
            flavour: FLAVOUR,
            cwd: &cwd,
        };
        let pins = Pins::new(
            Ctx {
                fs: &StdFs,
                flavour: FLAVOUR,
                cwd: &cwd,
            },
            self.state_bytes(),
            pin_token as fn() -> [u8; 6],
        );
        let head_env = self.env.head();
        let rule = Rule {
            ctx: &ctx,
            answers: &StdFs,
            records: &pins,
            env: head_env.git_common_dir.as_deref().filter(|v| !v.is_empty()),
            git: &git,
        };
        let owner = Owner {
            euid: euid(),
            owners: &StdFs,
        };
        let machine = self.config_machine();
        let inputs = Inputs {
            machine: &machine,
            env: self.env.config(),
            sources: found
                .and_then(|f| remotes_sources(FLAVOUR, &f).ok())
                .unwrap_or_default(),
            git,
            cwd: cwd.clone(),
            // An origin's reads of the configuration are stamps, taken
            // whatever the branch (`_stamped_read`): none asks for it.
            asked_branch: None,
        };
        let config_fs = SystemFs {
            home: self.home.as_deref().and_then(to_string),
            cwd: here.as_deref().and_then(to_string),
        };
        let mut kept = locked(&self.reads).pop().unwrap_or_default();
        let mut files = RepositoryFiles {
            rule: &rule,
            config_memo: &mut kept.memo,
            head_env: &head_env,
            darwin: MACOS,
        };
        let mut process = StdGitProcess;
        let mut counts = Counts::default();
        let mut environ = |name: &str| self.env.get(name);
        let mut getcwd = std_getcwd;
        let current = || scope.clone();
        let mut emit = |(logger, level, line): crate::origin_git::Line| {
            if level != Level::Debug {
                let name = match logger {
                    Logger::Git => "bettermemory.git",
                    Logger::Origin => "bettermemory.origin",
                };
                (self.lines)(name, &line);
            }
        };
        let out = body(CaptureParts {
            environ: &mut environ,
            config_fs: &config_fs,
            getcwd: &mut getcwd,
            monotonic: &std_monotonic,
            wall: &std_wall,
            rule: &rule,
            host: &owner,
            head_env: &head_env,
            stamped: &mut kept.stamped,
            inputs: &inputs,
            darwin: MACOS,
            scope: &current,
            runner: RunnerParts {
                flavour: FLAVOUR,
                clock: &std_monotonic,
                env: &self.env.vars,
                global_unanswered: &UNANSWERED,
                first_not_a_directory: &mut kept.seen,
                process: &mut process,
                files: &mut files,
                counts: &mut counts,
            },
            emit: &mut emit,
        });
        locked(&self.reads).push(kept);
        out
    }

    /// `_handlers.capture_origin()` for the request of `published`.
    pub fn capture_origin(
        &self,
        scope: &Scope,
        published: &Published,
    ) -> Result<CapturedOrigin, CaptureError> {
        self.with_parts(scope, |mut parts| {
            handler_host::capture_origin(published, &mut parts)
        })
    }

    /// `origin.follow_unsettled(found)`: whether the tree a `.git` file
    /// led to is one no record names for its folder yet.
    pub fn follow_unsettled(&self, scope: &Scope, found: &CapturedOrigin) -> Result<bool, Failure> {
        let origin = &found.origin;
        let Some(cwd) = origin
            .cwd
            .as_deref()
            .filter(|c| !c.is_empty() && origin.worktree_root.is_some())
            .and_then(fsencode)
        else {
            return Ok(false);
        };
        self.with_parts(scope, |parts| {
            parts
                .runner
                .files
                .reading(&cwd)
                .map(|r| r.is_some_and(|r| r.why.is_some() || r.provisional))
                .map_err(|e| Failure::Other(cps(&format!("{e:?}"))))
        })
    }

    /// `_handlers.capture_origin().worktree_root` for `published`.
    pub fn worktree_root(&self, published: &Published) -> Result<Option<PyStr>, PyException> {
        self.capture_origin(&Scope::default(), published)
            .map(|c| c.origin.worktree_root)
            .map_err(|e| handler_host::raised(&e))
    }

    /// `hook._origin_for(cwd)` for `published`: the hooks' and recall's
    /// `origin.capture_caller(cwd)` over the reads the tools' capture uses.
    pub fn capture_caller(
        &self,
        cwd: Option<&[u32]>,
        published: &Published,
    ) -> Result<CapturedOrigin, PyException> {
        self.with_parts(&Scope::default(), |mut parts| {
            crate::hook_host::origin_for(cwd, published, &mut parts)
        })
    }

    /// `identity.workspace_declaration()` over `published`.
    pub fn workspace_declaration(
        &self,
        published: &Published,
    ) -> Result<Option<(PyStr, PyStr)>, PyException> {
        let fs = SystemFs {
            home: self.home.as_deref().and_then(to_string),
            cwd: std_getcwd().as_deref().and_then(to_string),
        };
        workspace_declaration(
            published,
            &mut |name| self.env.get(name),
            &mut std_getcwd,
            &fs,
            if cfg!(windows) {
                crate::config::Flavour::Windows
            } else {
                crate::config::Flavour::Posix
            },
        )
        .map_err(|r| handler_host::raised(&CaptureError::Declaration(r)))
    }

    /// `body` over what the remotes' reads are given.
    fn given<T>(&self, cwd: &[u8], body: impl FnOnce(&Given<'_>) -> T) -> T {
        let machine = self.config_machine();
        body(&Given {
            machine: &machine,
            env: self.env.config(),
            cwd: cwd.to_vec(),
        })
    }

    /// `resolve_caller(store, config, cwd, session=...)` for `req` over
    /// `store`, git run under `scope`.
    pub fn resolve(
        self: &Arc<Self>,
        scope: &Scope,
        store: MembershipBinding,
        req: &Request,
    ) -> Result<LiveCaller, Unresolved> {
        self.resolve_as(scope, store, req, false)
    }

    /// `_hooked(store, config, cwd, session)` for `req` over `store`: a
    /// hook's caller, resolved with no stand and kept as its session's.
    pub fn hooked(
        self: &Arc<Self>,
        scope: &Scope,
        store: MembershipBinding,
        req: &Request,
    ) -> Result<LiveCaller, Unresolved> {
        self.resolve_as(scope, store, req, true)
    }

    /// What the process keeps of its machine, its locks and its stands.
    pub fn process(&self) -> &Process {
        &self.process
    }

    fn resolve_as(
        self: &Arc<Self>,
        scope: &Scope,
        store: MembershipBinding,
        req: &Request,
        hook: bool,
    ) -> Result<LiveCaller, Unresolved> {
        let cwd = std_getcwd()
            .as_deref()
            .and_then(fsencode)
            .ok_or(Unresolved::NoCwd)?;
        let (git, _) = self.facts(scope, &cwd);
        self.capturing(scope, &cwd, git, |capture| {
            let parts = self.parts(scope, store, git, &cwd);
            let pins = Pins::new(
                Ctx {
                    fs: &StdFs,
                    flavour: FLAVOUR,
                    cwd: &cwd,
                },
                self.state_bytes(),
                pin_token as fn() -> [u8; 6],
            );
            let open = || self.identity();
            let on = On {
                capture,
                parts,
                token_machine: Box::new(Tokens),
                pins: &pins,
                error_text: &open_error_text,
            };
            if hook {
                hooked_on(&self.process, req, on, open)
            } else {
                resolve_caller_on(
                    &self.process,
                    req,
                    on.capture,
                    on.parts,
                    open,
                    on.token_machine,
                    on.pins,
                    on.error_text,
                )
            }
        })
        .map_err(Unresolved::Stop)
    }

    /// `body` over what `location.capture` reads of this machine, git run
    /// under `scope`.
    pub(super) fn capturing<T>(
        &self,
        scope: &Scope,
        cwd: &[u8],
        git: GitFacts,
        body: impl FnOnce(&mut CaptureHost<'_, StdFs, StdFs>) -> T,
    ) -> T {
        let head_env = self.env.head();
        let state = self.state_bytes();
        let ctx = Ctx {
            fs: &StdFs,
            flavour: FLAVOUR,
            cwd,
        };
        let mut read = |common: &[u32], git_dir: &[u32], base: &[u32]| {
            self.given(cwd, |given| {
                remotes_live(
                    &StdFs,
                    &githead::StdFs,
                    given,
                    common,
                    git_dir,
                    base,
                    || self.sources(scope, cwd, true),
                    |git_dir| with_run(self, scope, |run| asked_branch_live(run, git_dir)),
                )
            })
            .map(|(found, _): (Remotes, _)| found)
        };
        let mut unchanged = |cap: &Capture| {
            let named: Option<Vec<Vec<u8>>> =
                cap.config_sources.iter().map(|s| fsencode(s)).collect();
            let named = named.ok_or(CacheDeclined::NotPorted)?;
            self.given(cwd, |given| {
                config_unchanged_live(&StdFs, given, &named, &cap.config_files, || {
                    self.sources(scope, cwd, false)
                })
            })
            .map_err(|_: Declined| CacheDeclined::NotPorted)
        };
        let mut token = Tokens;
        let clocks = || (std_monotonic(), std_wall());
        body(&mut CaptureHost {
            ctx: &ctx,
            answers: &StdFs,
            git: &git,
            env: &head_env,
            state_dir: state.as_deref(),
            pin_token: &pin_token,
            host: &StdHost,
            board: &self.fetches,
            report: true,
            platform: HOST_PLATFORM,
            stamps: (stamps_platform(), MOUNTINFO),
            token: &mut token,
            clock: &clocks,
            remotes: &mut read,
            config_unchanged: &mut unchanged,
            darwin: MACOS,
            mode_bits: MODE_T_BITS,
            above: &self.above,
            cache: cache(),
        })
    }

    /// What a model of this machine over `store` is made of: the machine
    /// it reads, the liveness of its views, its clock.
    pub(super) fn parts(
        self: &Arc<Self>,
        scope: &Scope,
        store: MembershipBinding,
        git: GitFacts,
        cwd: &[u8],
    ) -> Parts<MembershipBinding, LiveMachine<'static, StdFs, OwnedRun>> {
        let machine = LiveMachine {
            fs: StdFs,
            flavour: FLAVOUR,
            cwd: cwd.to_vec(),
            git,
            run: RefCell::new(OwnedRun {
                host: Arc::clone(self),
                scope: scope.clone(),
            }),
            process: &HostCwd,
            darwin: MACOS,
            tokens: self.tokens.clone(),
            folders: self.folders.clone(),
            pause: Arc::new(pause),
            declined: Cell::new(false),
        };
        Parts {
            store,
            machine,
            liveness: self.liveness(git, cwd.to_vec()),
            now: Box::new(now),
            halt: never(),
        }
    }

    /// `Membership(store, process_machine().id)`: a model that is only
    /// read, its machine not recorded.
    pub fn reading_model(
        self: &Arc<Self>,
        store: MembershipBinding,
    ) -> Result<LiveModel, Undeclared> {
        let cwd = std_getcwd()
            .as_deref()
            .and_then(fsencode)
            .ok_or(Undeclared::NoCwd)?;
        let scope = Scope::default();
        let (git, _) = self.facts(&scope, &cwd);
        let parts = self.parts(&scope, store, git, &cwd);
        let options = Options {
            liveness: parts.liveness,
            token_writer: None,
            now: parts.now,
            session: None,
        };
        let process = &self.process.machine;
        let model = health_model(parts.store, process, || self.identity(), options)
            .map_err(|e| Undeclared::Machine(open_error_text(&e)))?;
        Ok(LiveModel {
            model: Rc::new(RefCell::new(model)),
            machine: parts.machine,
            halt: parts.halt,
        })
    }

    /// `declaring_model(store, config, session=session)`: the model a
    /// declaration runs on, and the machine its questions are read on.
    pub fn declaring(
        self: &Arc<Self>,
        store: MembershipBinding,
        write_token: bool,
        session: Option<PyStr>,
    ) -> Result<LiveModel, Undeclared> {
        let cwd = std_getcwd()
            .as_deref()
            .and_then(fsencode)
            .ok_or(Undeclared::NoCwd)?;
        let identity = self
            .process_identity()
            .map_err(|e| Undeclared::Machine(open_error_text(&e)))?;
        let scope = Scope::default();
        let (git, _) = self.facts(&scope, &cwd);
        let parts = self.parts(&scope, store, git, &cwd);
        let rewrite = move |asked: &RemintCall| {
            let ctx = Ctx {
                fs: &StdFs,
                flavour: FLAVOUR,
                cwd: &cwd,
            };
            let not_ported = || Raised {
                class: NOT_PORTED,
                message: String::new(),
            };
            let git_dir = to_string(&asked.git_dir).ok_or_else(not_ported)?;
            let wrote = remint(
                &ctx,
                &mut Tokens,
                &git_dir,
                asked.policy,
                asked.bare,
                asked.replacing.as_ref(),
                asked.only_siblings,
            );
            match wrote {
                Ok(wrote) => Ok((wrote.token.map(|t| cps(&t)), cps(wrote.status.name()))),
                Err(TokenFault::Raised(e)) => Err(Raised {
                    class: e.class.name(),
                    message: String::new(),
                }),
                Err(TokenFault::NotPorted) => Err(not_ported()),
            }
        };
        let model = declaring_model(
            parts.store,
            &identity,
            write_token,
            session,
            parts.liveness,
            parts.now,
            rewrite,
            |model, identity| model.record_machine(identity),
        )
        .map_err(Undeclared::Model)?;
        Ok(LiveModel {
            model: Rc::new(RefCell::new(model)),
            machine: parts.machine,
            halt: parts.halt,
        })
    }

    /// `location.process_machine()`: this machine's identity as the process
    /// first opened it. Opening it again would read back the record the
    /// first open wrote, as if it had stood before.
    pub fn process_identity(&self) -> Result<MachineIdentity, OpenError> {
        self.process.machine.process_machine(|| self.identity())
    }

    /// `machine.open_machine()`: the identity from the record in the state
    /// directory (written when there is none).
    fn identity(&self) -> Result<MachineIdentity, OpenError> {
        match self.state_bytes() {
            Some(dir) => self.machine.open(&os(&dir), &now(), || {
                let mut raw = [0; crate::machine::ID_RANDOM_BYTES];
                getrandom::fill(&mut raw).expect("the system's random source");
                raw
            }),
            None => Err(OpenError::from(std::io::Error::other(
                "Could not determine home directory.",
            ))),
        }
    }

    /// `origin.head_sha(Path(root))`; None too where the git could not be
    /// run, as the reference's `_git` answers.
    pub fn head_sha(&self, scope: &Scope, root: &[u32]) -> Option<PyStr> {
        self.asked(scope, root, |runner, _, root| {
            crate::origin_reach::head_sha(runner, Some(root))
        })
    }

    /// `origin.commit_reachable(Path(root), sha)`; None too where the git
    /// could not be run.
    pub fn commit_reachable(&self, scope: &Scope, root: &[u32], sha: &[u32]) -> Option<bool> {
        self.asked(scope, root, |runner, reads, root| {
            crate::origin_reach::commit_reachable(runner, reads, Some(root), sha)
        })
    }

    /// One question of `origin` at `root`, its lines logged.
    fn asked<T, E>(
        &self,
        scope: &Scope,
        root: &[u32],
        ask: impl FnOnce(&mut OriginRunner<'_>, &mut dyn OriginReads, &[u8]) -> Result<Option<T>, E>,
    ) -> Option<T> {
        let root = fsencode(root)?;
        self.with_parts(scope, |parts| {
            let CaptureParts {
                runner,
                emit,
                rule,
                host,
                head_env,
                stamped,
                inputs,
                darwin,
                monotonic,
                ..
            } = parts;
            let mut clock = || monotonic();
            let mut reads = RepositoryReads {
                rule,
                host,
                env: head_env,
                config_memo: &mut ConfigMemo::default(),
                machine_reads: stamped,
                inputs,
                clock: &mut clock,
                darwin,
            };
            let mut runner = OriginRunner::new(
                RunnerContext {
                    flavour: runner.flavour,
                    scope,
                    clock: runner.clock,
                    env: runner.env,
                    global_unanswered: runner.global_unanswered,
                    first_not_a_directory: runner.first_not_a_directory,
                },
                runner.process,
                runner.files,
                runner.counts,
            );
            let answer = ask(&mut runner, &mut reads, &root);
            runner.lines.drain(..).for_each(emit);
            answer.ok().flatten()
        })
    }

    /// `location.path_liveness` and `path_liveness_many`, reading each
    /// view with this machine's `view_state`.
    fn liveness(self: &Arc<Self>, git: GitFacts, cwd: Vec<u8>) -> LivenessSeam {
        let host = Arc::clone(self);
        let read: ViewRead<view::Declined> = Arc::new(move |path: &[u32], asked: &AskedView| {
            host.view_state(git, &cwd, path, asked)
        });
        let (board, many_board) = (self.views.clone(), self.views.clone());
        let many_read = Arc::clone(&read);
        LivenessSeam::Default {
            // What a view's read raises rises out of the reference's
            // resolution; here the view reads as not answering.
            one: Box::new(move |checkout, view| {
                path_liveness(&board, &read, checkout, view).unwrap_or_else(|_| cps("unreachable"))
            }),
            many: Box::new(move |pairs| {
                let pairs: Vec<_> = pairs
                    .iter()
                    .map(|(k, v)| ((*k).clone(), (*v).clone()))
                    .collect();
                path_liveness_many(&many_board, &many_read, &pairs)
            }),
        }
    }

    /// `location.view_state(path, **asked)`, git run outside any budget
    /// (the read is on a thread of its own).
    fn view_state(
        &self,
        git: GitFacts,
        cwd: &[u8],
        path: &[u32],
        asked: &AskedView,
    ) -> Result<PyStr, view::Declined> {
        let at = fsencode(path).ok_or(view::Declined::NotText)?;
        let kind = Kind::ALL
            .iter()
            .find(|k| cps(k.as_str()) == asked.kind)
            .copied()
            .ok_or(view::Declined::NotPorted)?;
        let spelled = |t: &Option<PyStr>| match t {
            None => Ok(None),
            Some(t) => to_string(t).map(Some).ok_or(view::Declined::NotText),
        };
        let (token, last_head) = (spelled(&asked.token)?, spelled(&asked.last_head)?);
        let stamps: Vec<Vec<PyValue>> = asked
            .stamps
            .iter()
            .map(|s| {
                let mut row = vec![PyValue::Str(s.name.clone())];
                row.extend(s.numbers.iter().cloned().map(PyValue::Int));
                row
            })
            .collect();
        let head_env = self.env.head();
        let common_env = head_env.git_common_dir.as_deref().filter(|v| !v.is_empty());
        let ctx = || Ctx {
            fs: &StdFs,
            flavour: FLAVOUR,
            cwd,
        };
        let pins = Pins::new(ctx(), self.state_bytes(), pin_token as fn() -> [u8; 6]);
        let own = ctx();
        let rule = Rule {
            ctx: &own,
            answers: &StdFs,
            records: &pins,
            env: common_env,
            git: &git,
        };
        let failed = |f: GitdirFailure| match f {
            GitdirFailure::Os(e) => view::Declined::Raised(e.class.name().to_owned()),
            GitdirFailure::Value => view::Declined::Raised("ValueError".to_owned()),
            GitdirFailure::Raised(class) => view::Declined::Raised(class.to_owned()),
            GitdirFailure::Unsettled => view::Declined::Raised("_Unsettled".to_owned()),
            GitdirFailure::NotPorted => view::Declined::NotPorted,
        };
        let scope = Scope::default();
        let common_of = RefCell::new(None::<Vec<u8>>);
        view_state(
            &view::Machine {
                ctx: ctx(),
                refs: &githead::StdFs,
                host: &StdHost,
                platform: stamps_platform(),
                mountinfo: MOUNTINFO,
                common_env,
            },
            ViewEffects {
                object_key: &mut |path| {
                    object_key(&StdFs, path, None, true, HOST_PLATFORM).map_err(|e| match e {
                        BirthError::Overflow => view::Declined::Raised("OverflowError".to_owned()),
                        BirthError::Value => view::Declined::Raised("ValueError".to_owned()),
                        BirthError::NotPorted => view::Declined::NotPorted,
                    })
                },
                at_dotgit: &mut |directory, dotgit, st| match at_dotgit(
                    &rule, directory, dotgit, st, None, true,
                ) {
                    Ok(found) => {
                        *common_of.borrow_mut() = found.as_ref().map(|g| g.common_dir.clone());
                        Ok(found.map(|g| g.git_dir))
                    }
                    Err(DotgitRaised::Dies(_)) => Ok(None),
                    Err(DotgitRaised::Failure(f)) => Err(failed(f)),
                },
                parse_project: &mut |path| {
                    let host = project_file::Host {
                        fs: &StdFs,
                        flavour: FLAVOUR,
                        process: &HostCwd,
                        darwin: MACOS,
                    };
                    match project_file::parse(&host, &surrogateescape(path)) {
                        Ok(found) => Ok(matches!(found, Found::File(_))),
                        Err(project_file::Fault::Raised(class)) => {
                            Err(view::Declined::Raised(class.to_owned()))
                        }
                        Err(project_file::Fault::NotPorted) => Err(view::Declined::NotPorted),
                    }
                },
                holds: &mut |common, commits| {
                    let common =
                        std::str::from_utf8(common).map_err(|_| view::Declined::NotText)?;
                    let commits: Vec<String> = commits.iter().map(|c| (*c).to_owned()).collect();
                    with_run(self, &scope, |run| {
                        let run = HostRun {
                            lines: Vec::new(),
                            ..lend(run)
                        };
                        history(&StdFs, FLAVOUR, cwd, git, common, run)
                            .holds(&commits)
                            .map(|held| !held.is_empty())
                            .map_err(|e| view::Declined::Raised(format!("{e:?}")))
                    })
                },
                peel: &mut |id| {
                    let common = common_of
                        .borrow()
                        .clone()
                        .unwrap_or_else(|| [&at[..], b"/.git"].concat());
                    let mut reader = ObjectReader::new(&StdFs, FLAVOUR, cwd, git, &common);
                    peel(&mut reader, id).ok().flatten()
                },
                pause: &mut |seconds| pause(seconds),
            },
            &at,
            kind,
            Recorded {
                key: asked.key.as_ref(),
                token: token.as_deref(),
                last_head: last_head.as_deref(),
                stamps: &stamps,
                common_key: asked.common_key.as_ref(),
                superseded: asked.superseded,
            },
        )
        .map(cps)
    }
}

/// `run` lent for as long as the borrow lasts.
fn lend<'s>(run: &'s mut HostRun<'_>) -> HostRun<'s> {
    HostRun {
        scope: run.scope,
        clock: run.clock,
        unanswered: run.unanswered,
        tally: &mut *run.tally,
        process: &mut *run.process,
        env: run.env,
        isdir: run.isdir,
        lines: Vec::new(),
    }
}

/// `models.utcnow()`.
pub fn now() -> crate::datetime::DateTime {
    crate::store::create::System {
        engine_version: String::new(),
    }
    .now()
    .expect("the system's clock")
}

/// `error.strerror or str(error)` of what `open_machine` raised.
pub(crate) fn open_error_text(error: &OpenError) -> PyStr {
    let text = match error {
        OpenError::Raised(e) => e.name().to_owned(),
        other => format!("{other:?}"),
    };
    cps(&text)
}
