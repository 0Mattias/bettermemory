//! A location capture bound to the host (unit loc2host): the git runner
//! `location_git.RepositoryHistory._git` and `_asked_branch` reach
//! (`_git.run_git` over the process's counts and the caller's process),
//! the history a caller's location carries (`location._history_of`), and
//! the process's capture cache (`location._CACHE` and `_CACHE_LOCK`,
//! `_clear_cache`, `forget`, `capture`, `capture_token`) with the
//! signature's discovery and the working tree's record bound to the
//! ported readers.
//!
//! The runner's raise ([`RunRaised`]: the budget's deadline, the
//! spawn's own exception) leaves [`HostRun`] as `run_git` raises it, and
//! `RepositoryHistory` hands it on through its error channel. What the
//! uncached capture, discovery or the pin record raise is kept here
//! ([`CaptureError`]) and returned from [`capture_live`]; `location_cache`
//! is told only that the capture stops, before anything is put.

use std::cell::RefCell;
use std::sync::atomic::AtomicI64;
use std::sync::{LazyLock, Mutex, MutexGuard};

use crate::caches;
use crate::capture::Capture;
use crate::fsdata::{Flavour, Fs};
use crate::git_calls::{RunRaised, Tally};
use crate::git_read_budget::Scope;
use crate::git_run::{self, Call, Completed, GitProcess, Line, Out};
use crate::gitconfig::tree::Branch;
use crate::gitdir_pin::{PinFs, Store};
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::Rule;
use crate::gitfile_rule::follow::fsencode;
use crate::gitfile_rule::format::GitFacts;
use crate::gitfile_rule::gitdir::{Ctx, Failure};
use crate::githead::discovery::{across_filesystems, Env as DiscoveryEnv};
use crate::gitobjects::files::reader::Fault;
use crate::gitobjects::files::ObjectReader;
use crate::gitsystem::ask::Env;
use crate::location::leaves::record_working_tree;
use crate::location_cache::{
    self as lc, Asked, Cache, Declined, DiscoverFailed, Effects, Signature,
};
use crate::location_discovery::{self as ld, Raised};
use crate::location_git::{self, clear_above, probed_binding};
use crate::pyvalue::{PyStr, PyValue};
use crate::repository_history::{Done, GitRun, RepositoryHistory};
use crate::unicode::cps;

// ---------------------------------------------------------------------------
// The runner.

/// `_git.run_git` as `location_git` calls it: the budget's scope and
/// clock, `_unanswered`, the calling thread's counts, the process and
/// `os.environ`. The lines `run_git` and `log_nonzero_exit` log are kept
/// in order ([`HostRun::lines`]).
pub struct HostRun<'r> {
    pub scope: &'r Scope,
    pub clock: &'r dyn Fn() -> f64,
    /// `git_calls::UNANSWERED` in the process.
    pub unanswered: &'r AtomicI64,
    pub tally: &'r mut Tally,
    pub process: &'r mut dyn GitProcess,
    pub env: &'r Env,
    /// `os.path.isdir`, asked only for a call with a working directory
    /// (neither `_git` nor `_asked_branch` makes one).
    pub isdir: &'r dyn Fn(&[u32]) -> bool,
    /// Every line logged, oldest first.
    pub lines: Vec<Line>,
}

impl HostRun<'_> {
    /// `run_git(**call)`: its answer, or what it raises past its counts.
    pub fn call(&mut self, call: &Call<'_>) -> Result<Option<Completed>, RunRaised> {
        let isdir = self.isdir;
        let (got, mut lines) = git_run::run_git(
            self.scope,
            self.clock,
            self.unanswered,
            self.tally,
            self.process,
            self.env,
            call,
            || call.cwd.is_some_and(isdir),
        );
        self.lines.append(&mut lines);
        got
    }
}

fn bytes(out: Out) -> Vec<u8> {
    match out {
        Out::Bytes(b) => b,
        // Unreachable: the call below asks for bytes.
        Out::Text(t) => fsencode(&t).unwrap_or_default(),
    }
}

/// `RepositoryHistory`'s git. The call is made with `text=False` and the
/// caller decodes (`Done` holds bytes): `text` only chooses the decode,
/// `utf-8` with `replace` either way, which `log_nonzero_exit` applies to
/// bytes too, so the lines are the same.
impl GitRun for HostRun<'_> {
    fn run(
        &mut self,
        args: &[String],
        git_dir: &str,
        stdin: Option<&[u8]>,
        timeout: f64,
        env: &[(String, String)],
        _text: bool,
    ) -> Result<Option<Done>, RunRaised> {
        let args: Vec<PyStr> = args.iter().map(|a| cps(a)).collect();
        let git_dir = cps(git_dir);
        let extra: Vec<(PyStr, PyStr)> = env.iter().map(|(k, v)| (cps(k), cps(v))).collect();
        let mut call = Call::new(&args);
        call.git_dir = Some(&git_dir);
        call.stdin = stdin;
        call.timeout = timeout;
        call.text = false;
        call.env = &extra;
        Ok(self.call(&call)?.map(|done| Done {
            returncode: done.returncode,
            stdout: bytes(done.stdout),
            stderr: bytes(done.stderr),
        }))
    }

    fn log_nonzero_exit(&mut self, args: &[String], done: &Done, at: &str) {
        let args: Vec<PyStr> = args.iter().map(|a| cps(a)).collect();
        let stderr = Out::Bytes(done.stderr.clone());
        let line = git_run::log_nonzero_exit(&args, done.returncode, &stderr, Some(&cps(at)));
        self.lines.push(line);
    }
}

/// The git half of `_asked_branch(common_dir, git_dir, files)` over the
/// host's runner (the closure loc2remotes takes); a raise of `run_git`
/// passes out.
pub fn asked_branch_live(run: &mut HostRun<'_>, git_dir: &[u32]) -> Result<Branch, RunRaised> {
    location_git::asked_branch(git_dir, |call| run.call(call))
}

/// `RepositoryHistory(common_dir)` as `_history_of` makes it: the object
/// reader made on first use over `fs` (`gitobjects.ObjectReader`), git
/// run through `run`. The tally reads it through `TallyHistory`.
#[allow(clippy::type_complexity)]
pub fn history<'a, F: Fs + ?Sized>(
    fs: &'a F,
    flavour: Flavour,
    cwd: &'a [u8],
    git: GitFacts,
    common_dir: &str,
    run: HostRun<'a>,
) -> RepositoryHistory<
    ObjectReader<'a, F>,
    impl FnMut(&str) -> Result<ObjectReader<'a, F>, Fault> + 'a,
    HostRun<'a>,
> {
    let make = move |common: &str| Ok(ObjectReader::new(fs, flavour, cwd, git, common.as_bytes()));
    RepositoryHistory::new(common_dir, make, run)
}

// ---------------------------------------------------------------------------
// The process's capture cache.

/// The key `_clear_cache` is registered under with [`caches`].
pub const CLEAR_CACHE_KEY: &str = "location._clear_cache";

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| {
    caches::register(CLEAR_CACHE_KEY, clear_cache);
    Mutex::default()
});

fn lock(cache: &Mutex<Cache>) -> MutexGuard<'_, Cache> {
    cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `_CACHE` with `_CACHE_LOCK` (the mutex), registered with [`caches`]
/// on first use.
pub fn cache() -> &'static Mutex<Cache> {
    &CACHE
}

/// `_clear_cache`.
pub fn clear_cache() {
    lock(&CACHE).clear();
}

/// `forget(cwd)` over `cache`: the cwd's entries, or all of them, under
/// the lock; the project files above (`_clear_above`) after it is
/// released, where `cwd` is None.
pub fn forget_in(cache: &Mutex<Cache>, cwd: Option<&[u8]>) {
    lc::forget(&mut lock(cache), cwd, &mut || {});
    if cwd.is_none() {
        clear_above();
    }
}

/// `forget(cwd)` over the process's cache.
pub fn forget(cwd: Option<&[u8]>) {
    forget_in(cache(), cwd);
}

/// What a live capture raises: `location_cache`'s own decline, the
/// uncached capture's raise as the caller's closure gave it (its class
/// and text), or what discovery (past `signature`'s catches) or the pin
/// record raised.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureError<U> {
    Declined(Declined),
    Uncached(U),
    Failure(Failure),
}

/// The raise a live capture keeps for its caller while `location_cache`
/// is told only that the capture stops ([`Declined::NotPorted`]): a stop
/// leaves before the put, as the reference's exception does.
pub struct Kept<U>(RefCell<Option<CaptureError<U>>>);

impl<U> Default for Kept<U> {
    fn default() -> Self {
        Kept(RefCell::new(None))
    }
}

impl<U> Kept<U> {
    /// Keeps `raised` and answers the marker that stops the capture.
    pub fn keep(&self, raised: CaptureError<U>) -> Declined {
        *self.0.borrow_mut() = Some(raised);
        Declined::NotPorted
    }

    /// The capture's answer, a stop read back as the raise kept (the
    /// decline itself where nothing was kept).
    pub fn settle(&self, got: Result<Capture, Declined>) -> Result<Capture, CaptureError<U>> {
        got.map_err(|d| self.0.take().unwrap_or(CaptureError::Declined(d)))
    }
}

/// The host's readers a live capture binds: the file system and the
/// working directory, the bounded reader of recorded trees, the git on
/// PATH, the discovery variables, and the state directory the pin records
/// live in with the token their temporary names take.
pub struct Live<'a, F: PinFs, A: Answers + ?Sized> {
    pub ctx: &'a Ctx<'a, F>,
    pub answers: &'a A,
    pub git: &'a GitFacts,
    pub env: &'a DiscoveryEnv,
    /// None where `resolve_state_dir` raises.
    pub state_dir: Option<&'a [u8]>,
    pub token: &'a mut dyn FnMut() -> [u8; 6],
}

/// `_capture_uncached` with its own raise.
pub type UncachedOr<'a, U> = dyn FnMut(&[u8], bool, f64, bool) -> Result<Capture, U> + 'a;

/// The caller's halves of the capture: the clocks, `config_unchanged`
/// (loc2remotes' `config_unchanged_live`) and `_capture_uncached`
/// (loc2steps' `capture_uncached` over `Live`).
pub struct Caller<'c, U> {
    pub clocks: &'c mut dyn FnMut() -> (f64, f64),
    pub config_unchanged: &'c mut dyn FnMut(&Capture) -> Result<bool, Declined>,
    pub uncached: &'c mut UncachedOr<'c, U>,
}

fn set(v: Option<&[u8]>) -> bool {
    v.is_some_and(|v| !v.is_empty())
}

/// `capture(cwd, ...)` over `cache`, `signature` reading discovery
/// through `location_discovery::discover` and the tree recorded through
/// `location.record_working_tree` over the state directory's records.
pub fn capture_in<F: PinFs, A: Answers + ?Sized, U>(
    cache: &Mutex<Cache>,
    live: Live<'_, F, A>,
    caller: Caller<'_, U>,
    cwd: &[u8],
    asked: Asked,
) -> Result<Capture, CaptureError<U>> {
    let ctx = live.ctx;
    let env = live.env;
    let kept = Kept::default();
    let keep = |e: CaptureError<U>| kept.keep(e);
    let store_ctx = Ctx {
        fs: ctx.fs,
        flavour: ctx.flavour,
        cwd: ctx.cwd,
    };
    let store = Store::new(store_ctx, live.state_dir.map(<[u8]>::to_vec), live.token);
    let common = env.git_common_dir.as_deref().filter(|v| !v.is_empty());
    let rule = Rule {
        ctx,
        answers: live.answers,
        records: &store,
        env: common,
        git: live.git,
    };
    let vars = ld::Env {
        git_dir: env.git_dir.as_deref(),
        work_tree: env.git_work_tree.as_deref(),
    };
    // `_DISCOVERY_ENV`: any of the three set and not empty.
    let moved = [&env.git_dir, &env.git_work_tree, &env.git_common_dir]
        .iter()
        .any(|v| set(v.as_deref()));
    let mut discover = |at: &[u8], read_head: bool| {
        let across = across_filesystems(env);
        let probed = probed_binding(ctx, env);
        ld::discover(&rule, &vars, at, across, probed, None, read_head).map_err(|r| match r {
            Raised::Dies(_) => DiscoverFailed::GitDies,
            Raised::Failure(Failure::Os(_)) => DiscoverFailed::Os,
            Raised::Failure(Failure::NotPorted) => DiscoverFailed::NotPorted,
            Raised::Failure(f) => {
                keep(CaptureError::Failure(f));
                DiscoverFailed::NotPorted
            }
        })
    };
    let mut signature = |at: &[u8]| -> Result<Option<Signature>, Declined> {
        lc::signature(ctx, at, false, moved, &mut discover)
    };
    let mut uncached = |at: &[u8], write_token: bool, budget: f64, manifest: bool| {
        (caller.uncached)(at, write_token, budget, manifest)
            .map_err(|e| keep(CaptureError::Uncached(e)))
    };
    let mut record = |git_dir: &PyStr, tree: &PyStr| -> Result<String, Declined> {
        // A path that does not encode: `os.stat` raises ValueError in
        // `recorded` and `put`, both caught, and the answer is "kept".
        let (Some(git_dir), Some(tree)) = (fsencode(git_dir), fsencode(tree)) else {
            return Ok("kept".to_owned());
        };
        match record_working_tree(ctx, live.answers, &store, &git_dir, &tree) {
            Ok(recorded) => Ok(recorded.as_str().to_owned()),
            Err(Failure::NotPorted) => Err(Declined::NotPorted),
            Err(f) => Err(keep(CaptureError::Failure(f))),
        }
    };
    let mut fx = Effects {
        signature: &mut signature,
        clocks: caller.clocks,
        config_unchanged: caller.config_unchanged,
        uncached: &mut uncached,
        record_working_tree: &mut record,
    };
    let got = lc::capture(cache, &mut fx, cwd, asked);
    kept.settle(got)
}

/// `capture(cwd, ...)` over the process's cache.
pub fn capture_live<F: PinFs, A: Answers + ?Sized, U>(
    live: Live<'_, F, A>,
    caller: Caller<'_, U>,
    cwd: &[u8],
    asked: Asked,
) -> Result<Capture, CaptureError<U>> {
    capture_in(cache(), live, caller, cwd, asked)
}

/// `capture_token(cwd, ...)` over the process's cache.
pub fn capture_token<F: PinFs, A: Answers + ?Sized, U>(
    live: Live<'_, F, A>,
    caller: Caller<'_, U>,
    cwd: &[u8],
    write_token: bool,
    budget: f64,
    manifest: bool,
) -> Result<PyValue, CaptureError<U>> {
    let asked = Asked {
        budget,
        manifest,
        ..Asked::new(write_token)
    };
    Ok(capture_live(live, caller, cwd, asked)?.to_token())
}

// ---------------------------------------------------------------------------
// The capture cache as a caller's resolution asks it.

/// One live capture, as its caller binds it: [`capture_in`] over the
/// host's readers.
pub type CaptureAt<'a, U> = dyn FnMut(&[u8], Asked) -> Result<Capture, CaptureError<U>> + 'a;

/// Why a [`Captures`] stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stopped<U> {
    /// A working directory `os.fsencode` refuses: not ported.
    Unencodable,
    /// What the capture raised.
    Capture(CaptureError<U>),
}

/// `location_resolve::Capturer` over a live capture. The trait's
/// `capture` cannot fail, where the reference's raises: the first raise
/// is kept in `raised`, the answer is a placeholder (an indeterminate
/// capture of the cwd as given) and no capture is made after it. The
/// caller reads `raised` once the resolution returns and gives it in
/// place of the answer; the model reads the same slot and does not
/// resolve the placeholder (`membership::caller::OnMachine::halt`).
pub struct Captures<'a, U> {
    pub cache: &'a Mutex<Cache>,
    pub at: &'a mut CaptureAt<'a, U>,
    pub raised: StopSlot<U>,
}

/// Where a [`Captures`] keeps its first raise, shared with whoever must
/// not go on past it (`membership::hands::Parts::halt`).
pub type StopSlot<U> = std::rc::Rc<RefCell<Option<Stopped<U>>>>;

impl<U> crate::location_resolve::Capturer for Captures<'_, U> {
    /// `capture(cwd, write_token=..., budget=..., use_cache=...)`: the
    /// manifest read and the tree recorded, as its defaults have them.
    fn capture(&mut self, cwd: &[u32], write_token: bool, budget: f64, use_cache: bool) -> Capture {
        let placeholder = || Capture::new(cwd.to_vec(), crate::capture::State::Indeterminate);
        if self.raised.borrow().is_some() {
            return placeholder();
        }
        let Some(at) = fsencode(cwd) else {
            *self.raised.borrow_mut() = Some(Stopped::Unencodable);
            return placeholder();
        };
        let asked = Asked {
            budget,
            use_cache,
            ..Asked::new(write_token)
        };
        match (self.at)(&at, asked) {
            Ok(cap) => cap,
            Err(raised) => {
                *self.raised.borrow_mut() = Some(Stopped::Capture(raised));
                placeholder()
            }
        }
    }

    /// `forget(cwd)`: a cwd that does not encode keys nothing.
    fn forget(&mut self, cwd: &[u32]) {
        if let Some(at) = fsencode(cwd) {
            forget_in(self.cache, Some(&at));
        }
    }
}

/// `_capture_uncached(cwd, write_token=..., budget=..., manifest=...)`
/// over the live steps, as [`Caller::uncached`] takes it: the budget is
/// the steps' fetch's for that capture, the cwd the text `os.fsdecode`
/// gives of its bytes. `mode_bits` is the host's `MODE_T_BITS`.
pub fn uncached_live<'s, 'l, F, A, R, P>(
    steps: &'s mut crate::location::steps::Live<'l, F, A, R>,
    files: &'s mut P,
    above: &'s crate::location::capture::AboveCache<P::Above>,
    reads: &'s mut dyn crate::location::capture::ObjectReads,
    mode_bits: u32,
) -> impl FnMut(&[u8], bool, f64, bool) -> Result<Capture, crate::location::capture::Declined>
       + use<'s, 'l, F, A, R, P>
where
    F: crate::checkout_token::write::TokenFs + Clone + Send + 'static,
    A: Answers + ?Sized,
    R: crate::gitfile_rule::follow::Records + ?Sized,
    P: crate::location::capture::ProjectFiles,
{
    move |cwd, write_token, budget, manifest| {
        steps.budget = budget;
        let opts = crate::location::capture::Options {
            write_token,
            manifest,
            mode_bits,
        };
        let cwd = crate::gitsystem::record::surrogateescape(cwd);
        crate::location::capture::capture_uncached(steps, files, above, reads, &opts, &cwd)
    }
}

// ---------------------------------------------------------------------------
// `capture` over one host.

/// Everything `capture(cwd, ...)` reads of a host, lent for one capture
/// or many: the file system with its working directory, the bounded
/// reader of recorded trees, the git on PATH, the discovery variables,
/// the state directory of the pin records, the machine's names and
/// clocks, the fetch board, the stamps' platform, the token's machine,
/// the remotes read with `config_unchanged`, and the two caches.
pub struct CaptureHost<'a, F, A>
where
    F: crate::checkout_token::write::TokenFs + PinFs + Clone + Send + 'static,
    A: Answers + ?Sized,
{
    pub ctx: &'a Ctx<'a, F>,
    pub answers: &'a A,
    pub git: &'a GitFacts,
    pub env: &'a DiscoveryEnv,
    /// None where `resolve_state_dir` raises.
    pub state_dir: Option<&'a [u8]>,
    /// The token a pin record's temporary name takes.
    pub pin_token: &'a dyn Fn() -> [u8; 6],
    pub host: &'a dyn crate::location_probe::Host,
    pub board: &'a crate::location_reads::Board<&'static str, (), crate::fsdata::PyErr>,
    /// `REPORT_BIRTH` and `sys.platform` for `object_key`.
    pub report: bool,
    pub platform: crate::location::leaves::Platform,
    /// The platform and mount table `location_stamps` reads.
    pub stamps: (crate::location_stamps::Platform, &'a [u8]),
    pub token: &'a mut dyn crate::checkout_token::write::Machine,
    /// `(time.monotonic(), time.time())`.
    pub clock: &'a dyn Fn() -> (f64, f64),
    pub remotes: &'a mut crate::location::steps::ReadRemotes<'a>,
    pub config_unchanged: &'a mut dyn FnMut(&Capture) -> Result<bool, Declined>,
    /// `sys.platform == "darwin"`.
    pub darwin: bool,
    /// The host's `MODE_T_BITS`.
    pub mode_bits: u32,
    /// The project files above, kept between captures.
    pub above: &'a crate::location::capture::AboveCache<crate::project_file::Above>,
    pub cache: &'a Mutex<Cache>,
}

/// `_files_moved(cwd)` over the host's caches. False where nothing there
/// is read or no stamp is ported (the Windows flavour), as nothing is kept.
fn files_moved<F: Fs + ?Sized>(
    ctx: &Ctx<'_, F>,
    cache: &Mutex<Cache>,
    above: &crate::location::capture::AboveCache<crate::project_file::Above>,
    cwd: &[u8],
) -> bool {
    let kept = {
        let held = lock(cache);
        [(true, true), (true, false), (false, true), (false, false)]
            .iter()
            .find_map(|&(w, m)| held.get(&(cwd.to_vec(), w, m)))
            .and_then(|e| fsencode(&e.capture.cwd))
    };
    let real =
        kept.or_else(|| crate::fsdata::realpath::realpath(ctx.fs, ctx.flavour, cwd, ctx.cwd).ok());
    let Some(mut folder) = real else {
        return false;
    };
    let mut now = crate::location::capture::FileStamps::new();
    while !now.contains_key(&folder) {
        let file = crate::gitfile_rule::hostpath::join(
            ctx.flavour,
            &folder,
            crate::location_git::PROJECT_FILE,
        );
        let Ok(stamp) = lc::stamp(ctx, &file) else {
            return false;
        };
        let parent = crate::gitfile_rule::hostpath::dirname(ctx.flavour, &folder);
        now.insert(folder, stamp);
        folder = parent;
    }
    above.files_moved(now)
}

/// `capture(cwd, write_token=..., budget=..., manifest=..., use_cache=...,
/// record_tree=...)` over `host`: [`capture_in`] with the uncached
/// capture run by the live steps ([`uncached_live`]).
pub fn capture_on<F, A>(
    host: &mut CaptureHost<'_, F, A>,
    cwd: &[u8],
    asked: Asked,
) -> Result<Capture, CaptureError<crate::location::capture::Declined>>
where
    F: crate::checkout_token::write::TokenFs + PinFs + Clone + Send + 'static,
    A: Answers + ?Sized,
{
    let ctx = host.ctx;
    if files_moved(ctx, host.cache, host.above, cwd) {
        lock(host.cache).clear();
        host.above.clear();
    }
    let env = host.env;
    let pin_token = host.pin_token;
    let own = Ctx {
        fs: ctx.fs,
        flavour: ctx.flavour,
        cwd: ctx.cwd,
    };
    let records = Store::new(own, host.state_dir.map(<[u8]>::to_vec), pin_token);
    let clock = host.clock;
    let mut steps_clock = || clock();
    let mut read = |c: &[u32], g: &[u32], b: &[u32]| (host.remotes)(c, g, b);
    let mut steps = crate::location::steps::Live {
        rule: Rule {
            ctx,
            answers: host.answers,
            records: &records,
            env: env.git_common_dir.as_deref().filter(|v| !v.is_empty()),
            git: host.git,
        },
        env: ld::Env {
            git_dir: env.git_dir.as_deref(),
            work_tree: env.git_work_tree.as_deref(),
        },
        discovery: env,
        host: host.host,
        board: host.board,
        budget: asked.budget,
        report: host.report,
        platform: host.platform,
        stamps: crate::location_stamps::Machine {
            fs: ctx.fs,
            platform: host.stamps.0,
            mountinfo: host.stamps.1,
        },
        token: &mut *host.token,
        clock: &mut steps_clock,
        remotes: &mut read,
    };
    let mut files = crate::location::steps::LiveFiles {
        fs: ctx.fs,
        flavour: ctx.flavour,
        cwd: crate::gitsystem::record::surrogateescape(ctx.cwd),
        darwin: host.darwin,
    };
    let mut objects =
        crate::location::steps::LiveObjects::new(ctx.fs, ctx.flavour, ctx.cwd, *host.git);
    let mut uncached = uncached_live(
        &mut steps,
        &mut files,
        host.above,
        &mut objects,
        host.mode_bits,
    );
    let mut clocks = || clock();
    let mut mint = || pin_token();
    capture_in(
        host.cache,
        Live {
            ctx,
            answers: host.answers,
            git: host.git,
            env,
            state_dir: host.state_dir,
            token: &mut mint,
        },
        Caller {
            clocks: &mut clocks,
            config_unchanged: &mut *host.config_unchanged,
            uncached: &mut uncached,
        },
        cwd,
        asked,
    )
}
