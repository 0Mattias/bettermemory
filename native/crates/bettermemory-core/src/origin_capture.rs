//! `origin.capture`, `_resolved` and `capture_caller` (`origin.py`
//! 120-304, unit origin-1): the caller's origin every write records and
//! every caller-scoped read filters by, answered from the process's
//! origin cache (`_ORIGIN_CACHE`) or from the three git probes.
//!
//! Everything the capture reads comes in through [`CaptureReads`]: the
//! declared workspace, the process's directory, `os.path.realpath`, the
//! two clocks, the directory's signature, the probes and the thread's
//! could-not-run count. [`Live`] binds them to
//! `identity::workspace_declaration`, `origin_cache::capture_signature`
//! and an `origin_git::OriginRunner`. The remote's alternates go to a
//! [`Registry`], the process's [`OriginMatcher`] in production. The cache
//! is a `Mutex<OriginCache>` held only for the lookup and the remember,
//! never across a read; the process's is [`process_origin_cache`].

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use crate::caches;
use crate::config;
use crate::fsdata::{Flavour, Fs, Kind, PyErr};
use crate::gitconfig::remotes::Inputs;
use crate::gitconfig::stamped::StampedReads;
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::Rule;
use crate::gitfile_rule::follow::Records;
use crate::githead::discovery::{Env as HeadEnv, Host, Owners};
use crate::gitsystem::record::surrogateescape;
use crate::identity::{self, Published, SOURCE_HEADER, SOURCE_PROCESS_CWD};
use crate::origin_cache::{
    capture_signature, CaptureSignature, Config, OriginCache, OriginEntry, SignatureError,
};
use crate::origin_git::{self, OriginRunner, Remote, Root};
use crate::origin_match::OriginMatcher;
use crate::origin_model::CapturedOrigin;
use crate::pyvalue::PyStr;
use crate::records::Origin;
use crate::response_write::{fsencode_as, FsEncoding};
use crate::unicode::cps;
use crate::verify_anchoring::attest::pure_text;

/// What a capture raises: the reference's raise where it has one, else
/// a read the port does not have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// `identity.workspace_declaration` raised (a RuntimeError where
    /// `expanduser` finds no home) or declined (class `NotPorted`: a
    /// declared path holding a lone surrogate, which the reference
    /// captures).
    Declaration(config::Raised),
    /// A probe raised (`_probe_worktree_root`,
    /// `_git_remote_url_and_alternates`, `_git_branch`).
    Git(origin_git::Error),
    /// `_capture_signature` raised or declined.
    Signature(SignatureError),
    /// A read the port does not have: the Windows flavour's `realpath`,
    /// or a path `pure_text` cannot spell.
    NotPorted(&'static str),
}

/// Every read `capture` makes, in the reference's order. Paths are the
/// text of a `Path` (`str(path)`).
pub trait CaptureReads {
    /// `identity.workspace_declaration()`: `(str(path), source)`.
    fn declaration(&mut self) -> Result<Option<(PyStr, PyStr)>, Error>;
    /// `identity.workspace_unknown()`, asked only where nothing is
    /// declared.
    fn workspace_unknown(&self) -> bool {
        false
    }
    /// `os.getcwd()`, which `Path.cwd()` reads; None where it raised an
    /// OSError (a deleted directory).
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error>;
    /// `os.path.realpath(path)`; None where it raised an OSError or a
    /// ValueError (an unencodable path).
    fn realpath(&mut self, path: &[u32]) -> Result<Option<PyStr>, Error>;
    /// The host's `Path` flavour.
    fn flavour(&self) -> Flavour;
    /// `time.monotonic()`.
    fn monotonic(&mut self) -> f64;
    /// `time.time()`.
    fn wall(&mut self) -> f64;
    /// `_capture_signature(Path(start), reuse=reuse)`.
    fn signature(&mut self, start: &[u32], reuse: bool) -> Result<CaptureSignature, Error>;
    /// `_UNANSWERED.count`, the thread's git calls that could not run.
    fn unanswered(&mut self) -> u64;
    /// `_probe_worktree_root(Path(cwd))`.
    fn probe_worktree_root(&mut self, cwd: &[u32]) -> Result<Root, Error>;
    /// `_git_remote_url_and_alternates(Path(cwd))`.
    fn remote_url_and_alternates(&mut self, cwd: &[u32]) -> Result<Remote, Error>;
    /// `_git_branch(Path(cwd))`.
    fn branch(&mut self, cwd: &[u32]) -> Result<Option<PyStr>, Error>;
}

/// Where a capture registers its remote's other spellings
/// (`_register_caller_alternates`).
pub trait Registry {
    fn register(&self, repo: PyStr, alternates: Vec<PyStr>);
}

impl Registry for OriginMatcher {
    fn register(&self, repo: PyStr, alternates: Vec<PyStr>) {
        self.register_caller_alternates(repo, alternates);
    }
}

/// The key `_clear_origin_cache` is registered under with [`caches`].
pub const CLEAR_KEY: &str = "origin._clear_origin_cache";

static ORIGIN_CACHE: LazyLock<Mutex<OriginCache>> = LazyLock::new(|| {
    caches::register(CLEAR_KEY, clear_origin_cache);
    Mutex::default()
});

/// The process's origin cache, registered with [`caches`] on first use.
pub fn process_origin_cache() -> &'static Mutex<OriginCache> {
    &ORIGIN_CACHE
}

/// `_clear_origin_cache`.
pub fn clear_origin_cache() {
    lock(&ORIGIN_CACHE).clear();
}

/// The cache's guard. A panic elsewhere while it was held leaves the
/// cache whole (lookup and remember do not panic), so a poisoned lock is
/// taken as it stands.
fn lock(cache: &Mutex<OriginCache>) -> MutexGuard<'_, OriginCache> {
    cache.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `str(Path(text))` under the host's flavour.
fn spelled(flavour: Flavour, text: &[u32]) -> Result<PyStr, Error> {
    pure_text(flavour, text).map_err(|_| Error::NotPorted("a path pure_text cannot spell"))
}

/// `_resolved(cwd)`, `cwd` being `str(cwd)`: the text of `cwd`, else of
/// `Path.cwd()`, None where it holds a NUL; else `str(Path(realpath))`.
/// An OSError or ValueError of either read is None.
pub fn resolved<R: CaptureReads + ?Sized>(
    cwd: Option<&[u32]>,
    reads: &mut R,
) -> Result<Option<PyStr>, Error> {
    let flavour = reads.flavour();
    let path = match cwd {
        Some(text) => text.to_vec(),
        None => match reads.process_cwd()? {
            Some(text) => spelled(flavour, &text)?,
            None => return Ok(None),
        },
    };
    if path.contains(&0) {
        return Ok(None);
    }
    match reads.realpath(&path)? {
        Some(real) => spelled(flavour, &real).map(Some),
        None => Ok(None),
    }
}

/// `capture(cwd, source=source)`, `cwd` being `str(cwd)`. Without a
/// `cwd` a declared workspace names the directory and its source (a
/// passed source is dropped); with none, a missing source is the process
/// cwd's. An explicit `cwd` keeps the caller's source, None included.
pub fn capture<R: CaptureReads + ?Sized, M: Registry + ?Sized>(
    cwd: Option<&[u32]>,
    mut source: Option<PyStr>,
    reads: &mut R,
    cache: &Mutex<OriginCache>,
    matcher: &M,
) -> Result<CapturedOrigin, Error> {
    let mut cwd = cwd.map(<[u32]>::to_vec);
    if cwd.is_none() {
        match reads.declaration()? {
            Some((path, declared)) => (cwd, source) = (Some(path), Some(declared)),
            None if reads.workspace_unknown() => {
                return Ok(CapturedOrigin::new(Origin {
                    source: source
                        .filter(|s| !s.is_empty())
                        .or_else(|| Some(cps(SOURCE_HEADER))),
                    ..Origin::default()
                }));
            }
            None if source.is_none() => source = Some(cps(SOURCE_PROCESS_CWD)),
            None => {}
        }
    }
    let Some(key) = resolved(cwd.as_deref(), reads)? else {
        return Ok(CapturedOrigin::new(Origin {
            source,
            ..Origin::default()
        }));
    };
    let started = reads.monotonic();
    let started_wall = reads.wall();
    // The entry first: a signature compared with one never reuses a
    // machine config read (ENG-207). The lock is released before any read.
    let entry = lock(cache).lookup(&key).cloned();
    let signature = reads.signature(&key, entry.is_none())?;
    let hit = entry.filter(|e| e.matches(started, started_wall, &signature));
    let (root, indeterminate, refusal, repo, alternates, branch, keep);
    if let Some(hit) = hit {
        let cached = hit.origin.origin;
        root = cached.worktree_root;
        indeterminate = hit.origin.git_indeterminate;
        // A refused capture is indeterminate, never kept.
        refusal = None;
        (repo, alternates, branch) = (cached.repo, hit.alternates, cached.branch);
        keep = false;
    } else {
        let unanswered = reads.unanswered();
        let (found, mut unknown, why) = reads.probe_worktree_root(&key)?;
        // A root read from the files of a repository git refused is
        // indeterminate: git refuses the remote and the branch there too.
        if found.is_some() && !unknown {
            let (url, others, unread) = reads.remote_url_and_alternates(&key)?;
            unknown |= unread;
            (repo, alternates, branch) = (url, others, reads.branch(&key)?);
        } else {
            (repo, alternates, branch) = (None, Vec::new(), None);
        }
        // Kept only when every probe ran and the signature did not move.
        keep = !unknown
            && reads.unanswered() == unanswered
            && reads.signature(&key, false)? == signature;
        (root, indeterminate, refusal) = (found, unknown, why);
    }
    let mut origin = CapturedOrigin::new(Origin {
        cwd: Some(key.clone()),
        repo,
        branch,
        worktree_root: root,
        source,
    });
    origin.git_indeterminate = indeterminate;
    origin.git_refusal = refusal;
    if let Some(repo) = &origin.origin.repo {
        matcher.register(repo.clone(), alternates.clone());
        origin.repo_url_alternates.clone_from(&alternates);
    }
    if keep {
        let entry = OriginEntry {
            origin: origin.clone(),
            alternates,
            signature,
            captured_at: started,
            captured_wall: started_wall,
        };
        lock(cache).remember(key, entry);
    }
    Ok(origin)
}

/// `capture_caller(cwd)`: `capture()` without a `cwd`, else the capture
/// of `cwd` labelled as the process cwd.
pub fn capture_caller<R: CaptureReads + ?Sized, M: Registry + ?Sized>(
    cwd: Option<&[u32]>,
    reads: &mut R,
    cache: &Mutex<OriginCache>,
    matcher: &M,
) -> Result<CapturedOrigin, Error> {
    let source = cwd.map(|_| cps(SOURCE_PROCESS_CWD));
    capture(cwd, source, reads, cache, matcher)
}

/// `os.fsencode` under the host's flavour; None where it raises.
fn encode(flavour: Flavour, text: &[u32]) -> Option<Vec<u8>> {
    let encoding = match flavour {
        Flavour::Posix => FsEncoding::SurrogateEscape,
        Flavour::Windows => FsEncoding::SurrogatePass,
    };
    fsencode_as(text, encoding)
}

fn encoded(flavour: Flavour, text: &[u32]) -> Result<Vec<u8>, Error> {
    // A path host_realpath resolved encodes again: each component was
    // encoded for an lstat, or decoded from a link's target or getcwd.
    encode(flavour, text).ok_or(Error::NotPorted("an unencodable resolved path"))
}

/// `os.getcwd()` of this process; None where it fails (a deleted
/// directory).
pub fn std_getcwd() -> Option<PyStr> {
    let dir = std::env::current_dir().ok()?;
    Some(crate::fsutil::fsdecode(dir.as_os_str()))
}

/// `time.monotonic()`: seconds since this process first read the clock.
pub fn std_monotonic() -> f64 {
    static BASE: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);
    BASE.elapsed().as_secs_f64()
}

/// `time.time()`: seconds since the epoch, negative before it.
pub fn std_wall() -> f64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(since) => since.as_secs_f64(),
        Err(before) => -before.duration().as_secs_f64(),
    }
}

/// One entry of the walk's stack: a name still to resolve, or the mark
/// that the link before it is resolved (`None` in the reference's list).
enum Part {
    Name(PyStr),
    Resolved(PyStr),
}

/// A path of the walk as text and as the bytes `os.fsencode` makes of it,
/// None where it does not encode (a working directory only a script
/// gives). The encoding is one code point at a time, so the bytes of a
/// whole are the bytes of its parts, and only `/` encodes to `0x2F`: each
/// name is encoded once, not with every prefix the walk asks about.
#[derive(Clone)]
struct Spelled {
    text: PyStr,
    bytes: Option<Vec<u8>>,
}

/// `os.path.realpath(path)` (non-strict) of a `str` over `fs`, walked as
/// CPython 3.13.13's `posixpath` walks one: split at `/`, each candidate
/// encoded with `os.fsencode` only for its `lstat` and `readlink`, the
/// given text of every component that is no link kept, a link's target
/// decoded as `os.fsdecode` decodes it, and the links seen keyed by their
/// text. So a name whose surrogate escapes spell valid UTF-8
/// (`\udcc3\udca9`) keeps that text where a walk of the bytes would
/// answer it decoded (`é`). None where the reference raises an OSError
/// (`os.getcwd()` for a relative path in a deleted directory) or a
/// ValueError (an unencodable candidate's UnicodeEncodeError, a NUL, or
/// `str.rindex` of a working directory without a separator). The Windows
/// flavour is not ported.
pub fn host_realpath<F: Fs + ?Sized>(
    fs: &F,
    flavour: Flavour,
    path: &[u32],
    getcwd: &mut dyn FnMut() -> Option<PyStr>,
) -> Result<Option<PyStr>, Error> {
    const SEP: u32 = b'/' as u32;
    const DOT: u32 = b'.' as u32;
    if flavour == Flavour::Windows {
        return Err(Error::NotPorted("realpath under the Windows flavour"));
    }
    let split = |text: &[u32]| -> Vec<Part> {
        let parts = text.split(|&c| c == SEP).rev();
        parts.map(|name| Part::Name(name.to_vec())).collect()
    };
    let root = || Spelled {
        text: vec![SEP],
        bytes: Some(b"/".to_vec()),
    };
    let mut rest = split(path);
    let mut count = rest.len();
    let mut at = if path.first() == Some(&SEP) {
        root()
    } else {
        match getcwd() {
            Some(dir) => Spelled {
                bytes: encode(flavour, &dir),
                text: dir,
            },
            None => return Ok(None),
        }
    };
    let mut seen: HashMap<PyStr, Option<Spelled>> = HashMap::new();
    while count > 0 {
        let name = match rest.pop() {
            Some(Part::Resolved(link)) => {
                seen.insert(link, Some(at.clone()));
                continue;
            }
            Some(Part::Name(name)) => name,
            None => break,
        };
        count -= 1;
        if name.is_empty() || name == [DOT] {
            continue;
        }
        if name == [DOT, DOT] {
            // `path[:path.rindex(sep)] or sep`, the bytes cut at the same
            // separator.
            let Some(cut) = at.text.iter().rposition(|&c| c == SEP) else {
                return Ok(None);
            };
            at.text.truncate(cut.max(1));
            at.bytes = match at.bytes.take() {
                Some(mut bytes) => {
                    let cut = bytes.iter().rposition(|&b| b == b'/').unwrap_or(0);
                    bytes.truncate(cut.max(1));
                    Some(bytes)
                }
                None => encode(flavour, &at.text),
            };
            continue;
        }
        // `os.lstat(newpath)` raises UnicodeEncodeError, a ValueError,
        // where the path so far or the name does not encode.
        let (Some(mut bytes), Some(encoded)) = (at.bytes.take(), encode(flavour, &name)) else {
            return Ok(None);
        };
        // newpath, built in place on both spellings; `held` is where the
        // path before it ends.
        let held = (at.text.len(), bytes.len());
        if at.text != [SEP] {
            at.text.push(SEP);
            bytes.push(b'/');
        }
        at.text.extend_from_slice(&name);
        bytes.extend_from_slice(&encoded);
        match fs.lstat(&bytes) {
            Ok(Kind::Link) => {}
            Err(PyErr::Value) => return Ok(None),
            // Not a link, or an ignored OSError: newpath stands.
            Ok(_) | Err(_) => {
                at.bytes = Some(bytes);
                continue;
            }
        }
        if let Some(cached) = seen.get(&at.text) {
            match cached {
                Some(target) => at = target.clone(),
                // A link still being resolved is a loop: newpath stands.
                None => at.bytes = Some(bytes),
            }
            continue;
        }
        let target = match fs.readlink(&bytes) {
            Ok(target) => surrogateescape(&target),
            Err(PyErr::Value) => return Ok(None),
            Err(_) => {
                at.bytes = Some(bytes);
                continue;
            }
        };
        let link = at.text.clone();
        if target.first() == Some(&SEP) {
            at = root();
        } else {
            at.text.truncate(held.0);
            bytes.truncate(held.1);
            at.bytes = Some(bytes);
        }
        seen.insert(link.clone(), None);
        rest.push(Part::Resolved(link));
        let parts = split(&target);
        count += parts.len();
        rest.extend(parts);
    }
    Ok(Some(at.text))
}

/// The production reads: the declaration over the published caller and
/// the environment, the process's directory, `realpath` over the rule's
/// file system, the signature over discovery and the stamped config
/// reads, and the probes and their count over one runner.
pub struct Live<'a, 'r, F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> {
    pub published: &'a Published,
    pub environ: &'a mut dyn FnMut(&str) -> Option<PyStr>,
    /// `expanduser`'s home, read by `workspace_declaration`.
    pub config_fs: &'a dyn config::Fs,
    /// `os.getcwd()` ([`std_getcwd`]).
    pub getcwd: &'a mut dyn FnMut() -> Option<PyStr>,
    /// [`std_monotonic`] and [`std_wall`].
    pub monotonic: &'a dyn Fn() -> f64,
    pub wall: &'a dyn Fn() -> f64,
    pub rule: &'a Rule<'a, F, A, R>,
    pub host: &'a Host<'a, O>,
    pub head_env: &'a HeadEnv,
    pub stamped: &'a mut StampedReads,
    pub inputs: &'a Inputs<'a>,
    pub darwin: bool,
    pub runner: &'a mut OriginRunner<'r>,
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> Live<'_, '_, F, A, R, O> {
    fn bytes(&self, text: &[u32]) -> Result<Vec<u8>, Error> {
        encoded(self.rule.ctx.flavour, text)
    }
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> CaptureReads
    for Live<'_, '_, F, A, R, O>
{
    fn declaration(&mut self) -> Result<Option<(PyStr, PyStr)>, Error> {
        let flavour = match self.rule.ctx.flavour {
            Flavour::Posix => config::Flavour::Posix,
            Flavour::Windows => config::Flavour::Windows,
        };
        identity::workspace_declaration(
            self.published,
            self.environ,
            self.getcwd,
            self.config_fs,
            flavour,
        )
        .map_err(Error::Declaration)
    }
    fn workspace_unknown(&self) -> bool {
        self.published.workspace_unknown()
    }
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error> {
        Ok((self.getcwd)())
    }
    fn realpath(&mut self, path: &[u32]) -> Result<Option<PyStr>, Error> {
        host_realpath(self.rule.ctx.fs, self.rule.ctx.flavour, path, self.getcwd)
    }
    fn flavour(&self) -> Flavour {
        self.rule.ctx.flavour
    }
    fn monotonic(&mut self) -> f64 {
        (self.monotonic)()
    }
    fn wall(&mut self) -> f64 {
        (self.wall)()
    }
    fn signature(&mut self, start: &[u32], reuse: bool) -> Result<CaptureSignature, Error> {
        let start = self.bytes(start)?;
        let config = Config {
            reads: self.stamped,
            inputs: self.inputs,
            reuse,
            now: (self.monotonic)(),
            darwin: self.darwin,
        };
        capture_signature(self.rule, self.host, self.head_env, &start, config)
            .map_err(Error::Signature)
    }
    fn unanswered(&mut self) -> u64 {
        self.runner.unanswered()
    }
    fn probe_worktree_root(&mut self, cwd: &[u32]) -> Result<Root, Error> {
        let cwd = self.bytes(cwd)?;
        self.runner.probe_worktree_root(&cwd).map_err(Error::Git)
    }
    fn remote_url_and_alternates(&mut self, cwd: &[u32]) -> Result<Remote, Error> {
        let cwd = self.bytes(cwd)?;
        self.runner
            .remote_url_and_alternates(&cwd)
            .map_err(Error::Git)
    }
    fn branch(&mut self, cwd: &[u32]) -> Result<Option<PyStr>, Error> {
        let cwd = self.bytes(cwd)?;
        self.runner.branch(&cwd).map_err(Error::Git)
    }
}
