//! The live steps of the uncached capture (`location.py` 542-691): each
//! call `_capture_uncached` makes outside itself answered by the ported
//! reader the reference calls ([`Live`], [`LiveFiles`], [`LiveObjects`]),
//! and HEAD's tag peel of `githead.head_commit` (1040-1074, [`peel`]).
//!
//! Effects are arguments: the file system, its flavour and the working
//! directory come in the gitfile rule's [`Rule`]; the environment, the
//! host, the bounded reads' board, the clocks, the token's machine and
//! the remotes read are fields. A path the capture holds is the
//! reference's `str`; it is handed to a reader as `os.fsencode` spells it
//! and read back as `os.fsdecode` gives it. A text that does not encode,
//! or that is not the decoding of its own bytes, declines.
//!
//! A step's error is the reference's `Class: message` wherever the
//! reference raises on an input a capture can meet (a reader's fault, a
//! project file's integer past `int()`'s digit limit, `os.stat` of a
//! path holding a NUL). Where the ported reader does not carry the
//! message, or the input cannot reach the step, the step declines
//! `NotPorted: ` and a plain reason.

use crate::capture::{Key, Manifest, Stamp};
use crate::checkout_token::read::{read as token_read, Fault as TokenFault};
use crate::checkout_token::token_path;
use crate::checkout_token::write::{write as token_write, Machine as TokenMachine, TokenFs};
use crate::fsdata::realpath::Unresolved;
use crate::fsdata::{Flavour, Fs, Kind as FileKind, PyErr, StatResult};
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::Rule;
use crate::gitfile_rule::follow::{fsencode, Records};
use crate::gitfile_rule::gitdir::Failure;
use crate::gitfile_rule::gitfile_target;
use crate::gitfile_rule::hostpath::join;
use crate::gitfile_rule::hostpath::text::{self, Process, Raised as TextRaised};
use crate::githead::discovery::{across_filesystems, probed, Env as DiscoveryEnv};
use crate::githead::signature::CtxRefs;
use crate::githead::{full_hash, PEEL_DEPTH};
use crate::gitobjects::files::reader::{Fault, MAX_OBJECT_BYTES};
use crate::gitobjects::files::ObjectReader;
use crate::gitsystem::record::surrogateescape as dec;
use crate::location::capture::{
    Declined, Discovery, GitPaths, ObjectReads, PathState, ProjectFile, ProjectFiles, Remotes,
    Steps, TokenRead, TokenWrite, TreeEntries, Walk,
};
use crate::location::leaves::{self, BirthError, Platform};
use crate::location_discovery::{discover, Dies, Env, Raised, DISCOVERY_DIES};
use crate::location_early::{realpath_text, view_path_live};
use crate::location_git::{self, probed_binding, Git};
use crate::location_probe::{self, Declined as ProbeDeclined, Host, PathState as Probed};
use crate::location_reads::Board;
use crate::location_stamps::{self, Machine, StampError, NUL_IN_PATH};
use crate::membership::Error;
use crate::project_file::{self, Above};
use crate::project_walk;
use crate::pyvalue::PyStr;
use crate::repository_history_readers::{fault_error, ReaderDeclined};
use crate::toml;
use crate::unicode::cps;

fn no(why: &str) -> Declined {
    Declined(why.into())
}

/// A decline that is not the reference's raise: `NotPorted: ` and why.
fn not_ported(why: &str) -> Declined {
    Declined(format!("NotPorted: {why}"))
}

/// A raise whose class the reader carries and whose message it does not.
fn untold(class: &str) -> Declined {
    not_ported(&format!("{class} without its message"))
}

/// `location_stamps`' error as the reference raises it.
fn stamp_error(e: StampError) -> Declined {
    match e {
        StampError::Overflow(m) => Declined(format!("OverflowError: {m}")),
        StampError::Value(m) => Declined(format!("ValueError: {m}")),
        StampError::Index => Declined("IndexError: tuple index out of range".into()),
        StampError::NotPorted(what) => not_ported(what),
    }
}

/// A path the realpath of `_real_git` does not resolve.
fn unresolved(u: Unresolved) -> Declined {
    match u {
        Unresolved::Raised(class) => untold(class.name()),
        Unresolved::NotPorted => not_ported("realpath under the Windows flavour"),
    }
}

/// `location_probe`'s and `location_early`'s declines.
fn probe_declined(d: ProbeDeclined) -> Declined {
    match d {
        ProbeDeclined::NotPorted => not_ported("the Windows flavour"),
        ProbeDeclined::Unknown => not_ported("a text the reads do not carry"),
    }
}

/// `checkout_token`'s fault: a ValueError (a NUL in the path) or the
/// OSError of a failed `os.close`, neither with its message.
fn token_fault(f: TokenFault) -> Declined {
    match f {
        TokenFault::Raised(e) => untold(e.class.name()),
        TokenFault::NotPorted => no("NotPorted"),
    }
}

/// `os.path.relpath`'s raise in `_manifest`.
fn relpath_raised(r: TextRaised) -> Declined {
    match r {
        TextRaised::Value(m) => Declined(format!("ValueError: {}", dec_text(&m))),
        TextRaised::Os(class) => untold(class.name()),
    }
}

/// A message held as code points, as `str()` gives it.
fn dec_text(m: &[u32]) -> String {
    m.iter()
        .map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// `os.fsencode(path)`, declining where it raises.
fn enc(path: &[u32]) -> Result<Vec<u8>, Declined> {
    fsencode(path).ok_or_else(|| no("NotPorted"))
}

/// A path as the `str` the token's readers take: its bytes, UTF-8.
fn utf8(path: &[u32]) -> Result<String, Declined> {
    String::from_utf8(enc(path)?).map_err(|_| no("NotPorted"))
}

fn failure(f: Failure) -> Declined {
    match f {
        // A NUL in a path, which no realpath'd capture holds.
        Failure::Value => untold("ValueError"),
        Failure::Raised(class) => untold(class),
        // An OSError carries no filename and no strerror here, so its
        // `str` cannot be built; `_Unsettled` rises out of the capture.
        Failure::Os(_) | Failure::NotPorted => no("NotPorted"),
        Failure::Unsettled => no("_Unsettled"),
    }
}

/// A reader's fault as the reference's class and `str()` of it.
pub fn fault_text(fault: Fault) -> Declined {
    match fault_error::<ReaderDeclined>(fault) {
        Error::Raised(r) => Declined(format!("{}: {}", r.class, r.message)),
        Error::Store(_) => no("NotPorted"),
    }
}

/// The peel of `githead.head_commit` (1065-1074): up to [`PEEL_DEPTH`]
/// reads from `target`; a commit answers its name, a tag whose body
/// starts with `object ` is followed to the first line's name
/// (`bytes.strip()` of it, a full lowercase hash), anything else, an
/// object not found, or the depth spent answers None. A fault the reader
/// raises rises.
pub fn peel<F: Fs + ?Sized>(
    reader: &mut ObjectReader<'_, F>,
    target: &str,
) -> Result<Option<String>, Fault> {
    let mut target = target.to_owned();
    for _ in 0..PEEL_DEPTH {
        let Some((kind, body)) = reader.read(&target, MAX_OBJECT_BYTES)? else {
            return Ok(None);
        };
        if kind == "commit" {
            return Ok(Some(target));
        }
        let rest = match body.strip_prefix(b"object ") {
            Some(rest) if kind == "tag" => rest,
            _ => return Ok(None),
        };
        let line = rest.split(|&b| b == b'\n').next().unwrap_or(&[]);
        let space = |b: &u8| b" \t\n\r\x0b\x0c".contains(b);
        let start = line.iter().position(|b| !space(b)).unwrap_or(line.len());
        let end = line
            .iter()
            .rposition(|b| !space(b))
            .map_or(start, |i| i + 1);
        let line = &line[start..end];
        if !full_hash(line) {
            return Ok(None);
        }
        target = String::from_utf8_lossy(line).into_owned();
    }
    Ok(None)
}

/// `os.getcwd()` as the text readers ask it: the working directory read.
struct Cwd(PyStr);

impl Process for Cwd {
    fn getcwd(&self) -> Result<PyStr, PyErr> {
        Ok(self.0.clone())
    }
}

fn git_bytes(g: &GitPaths) -> Result<Git, Declined> {
    let opt = |p: &Option<PyStr>| p.as_deref().map(enc).transpose();
    Ok(Git {
        dotgit: opt(&g.dotgit)?,
        git_dir: enc(&g.git_dir)?,
        common_dir: enc(&g.common_dir)?,
        root: opt(&g.root)?,
        kind: g.kind,
    })
}

fn git_text(g: Git) -> GitPaths {
    GitPaths {
        dotgit: g.dotgit.as_deref().map(dec),
        git_dir: dec(&g.git_dir),
        common_dir: dec(&g.common_dir),
        root: g.root.as_deref().map(dec),
        kind: g.kind,
    }
}

/// `_discover(real)`'s answer as the capture's clauses catch it. An
/// OSError declines: [`Failure::Os`] carries no filename and no strerror,
/// so `str(exc)` cannot be built.
pub fn discovery_of(found: Result<Option<Git>, Raised>) -> Result<Discovery, Declined> {
    match found {
        Ok(found) => Ok(Discovery::Found(found.map(git_text))),
        Err(Raised::Dies(Dies::Discovery)) => Ok(Discovery::Dies(dec(DISCOVERY_DIES))),
        Err(Raised::Dies(Dies::Git(why))) => Ok(Discovery::Format(dec(&why))),
        Err(Raised::Failure(f)) => Err(failure(f)),
    }
}

/// The remotes read the capture is handed: `read_remotes(common_dir,
/// git_dir, lambda u: remote_key(u, base))` given (common, git_dir, base).
pub type ReadRemotes<'a> = dyn FnMut(&[u32], &[u32], &[u32]) -> Result<Remotes, Declined> + 'a;

/// The live [`Steps`] over the ported readers.
///
/// The working directory in `rule.ctx` is the binding's obligation: it
/// reads `os.getcwd()` afresh for each capture and builds a `Live` over
/// that text. Where the read fails and the cwd is relative, it builds
/// none and answers as the reference does: `_path_state(cwd)` through the
/// process's own directory, then `_indeterminate(view_path(cwd), "cwd
/// unreadable: " + str(exc))` where that is present. The steps resolve a
/// relative cwd under the directory they are given and never meet that
/// failure, so a `Live` kept across a `chdir`, or over a directory since
/// deleted, answers for a stale one.
pub struct Live<'a, F, A, R>
where
    F: TokenFs + Clone + Send + 'static,
    A: Answers + ?Sized,
    R: Records + ?Sized,
{
    /// The file system, its flavour and working directory, the pin
    /// records, `GIT_COMMON_DIR` and the git on PATH.
    pub rule: Rule<'a, F, A, R>,
    /// `GIT_DIR` and `GIT_WORK_TREE`.
    pub env: Env<'a>,
    /// What `githead.probed` and `across_filesystems` read.
    pub discovery: &'a DiscoveryEnv,
    pub host: &'a dyn Host,
    /// The bounded reads of `_fetch`, and its budget.
    pub board: &'a Board<&'static str, (), PyErr>,
    pub budget: f64,
    /// `REPORT_BIRTH` and `sys.platform` for `object_key`.
    pub report: bool,
    pub platform: Platform,
    pub stamps: Machine<'a, F>,
    /// The token's effects (`os.geteuid`, random bytes, the clock and
    /// `time.sleep`, which is also the read's pause).
    pub token: &'a mut dyn TokenMachine,
    /// `(time.monotonic(), time.time())`.
    pub clock: &'a mut dyn FnMut() -> (f64, f64),
    pub remotes: &'a mut ReadRemotes<'a>,
}

impl<F, A, R> Live<'_, F, A, R>
where
    F: TokenFs + Clone + Send + 'static,
    A: Answers + ?Sized,
    R: Records + ?Sized,
{
    fn fs(&self) -> &F {
        self.rule.ctx.fs
    }

    fn flavour(&self) -> Flavour {
        self.rule.ctx.flavour
    }

    fn cwd(&self) -> PyStr {
        dec(self.rule.ctx.cwd)
    }

    /// The path the OS is asked for, a relative one under the working
    /// directory.
    fn at(&self, path: &[u32]) -> Result<Vec<u8>, Declined> {
        self.rule.ctx.at(&enc(path)?).map_err(failure)
    }
}

impl<F, A, R> Steps for Live<'_, F, A, R>
where
    F: TokenFs + Clone + Send + 'static,
    A: Answers + ?Sized,
    R: Records + ?Sized,
{
    type Stat = StatResult;

    fn path_state(&mut self, cwd: &[u32]) -> Result<PathState<StatResult>, Declined> {
        let at = self.at(cwd)?;
        if dec(&enc(cwd)?) != cwd {
            return Err(no("NotPorted"));
        }
        let state =
            location_probe::path_state(self.fs(), self.host, &at).map_err(probe_declined)?;
        let name = state.name().to_owned();
        Ok(match state {
            Probed::Present(st) => (name, Some(st), Vec::new()),
            Probed::Gone(why) | Probed::Unreachable(why) => (name, None, cps(&why)),
        })
    }

    fn view_path(&mut self, cwd: &[u32]) -> Result<PyStr, Declined> {
        let ctx = self.rule.ctx;
        view_path_live(ctx.fs, ctx.flavour, Some(ctx.cwd), cwd).map_err(probe_declined)
    }

    fn realpath(&mut self, cwd: &[u32]) -> Result<Result<PyStr, PyStr>, Declined> {
        if self.flavour() == Flavour::Windows {
            return Err(no("NotPorted"));
        }
        // None where the reference raises, whose text is not carried.
        let real = realpath_text(self.fs(), cwd, Some(&self.cwd()));
        real.map(Ok).ok_or_else(|| no("NotPorted"))
    }

    fn object_key(
        &mut self,
        path: &[u32],
        st: Option<&StatResult>,
    ) -> Result<Option<Key>, Declined> {
        let at = match (self.at(path), st) {
            (Ok(at), _) => at,
            // `os.stat` of a text that does not encode: a ValueError, caught.
            (Err(_), None) => return Ok(None),
            (Err(e), Some(_)) => return Err(e),
        };
        leaves::object_key(self.fs(), &at, st.cloned(), self.report, self.platform).map_err(|e| {
            no(match e {
                BirthError::Overflow => "OverflowError: cannot convert float infinity to integer",
                BirthError::Value => "ValueError: cannot convert float NaN to integer",
                BirthError::NotPorted => "NotPorted",
            })
        })
    }

    fn hostname(&mut self) -> Option<PyStr> {
        location_probe::hostname(self.host).map(|name| dec(&name))
    }

    fn discover(&mut self, real: &[u32]) -> Result<Discovery, Declined> {
        let start = enc(real)?;
        let across = across_filesystems(self.discovery);
        let probed = probed_binding(self.rule.ctx, self.discovery);
        discovery_of(discover(
            &self.rule, &self.env, &start, across, probed, None, true,
        ))
    }

    fn lost_git_dir(&mut self, real: &[u32]) -> Result<Option<PyStr>, Declined> {
        let ctx = self.rule.ctx;
        for dir in probed(ctx, self.discovery, &enc(real)?, None).map_err(failure)? {
            let dotgit = join(ctx.flavour, &dir.map_err(failure)?, b".git");
            if !Steps::isfile(self, &dec(&dotgit)) {
                continue;
            }
            let Some(named) = gitfile_target(ctx, &dotgit).map_err(failure)? else {
                return Ok(None);
            };
            let state =
                location_probe::path_state(self.fs(), self.host, &named).map_err(probe_declined)?;
            let mut how = match state {
                Probed::Present(_) => return Ok(None),
                Probed::Gone(_) => dec(b"is gone, "),
                Probed::Unreachable(_) => dec(b"cannot be read, "),
            };
            how.extend(dec(&named));
            return Ok(Some(how));
        }
        Ok(None)
    }

    fn kept_apart(&mut self, git: &GitPaths) -> Result<bool, Declined> {
        leaves::kept_apart(self.rule.ctx, &git_bytes(git)?, self.rule.git).map_err(failure)
    }

    fn has_main_tree(&mut self, git: &GitPaths) -> Result<bool, Declined> {
        leaves::has_main_tree(self.rule.ctx, &git_bytes(git)?, self.rule.git).map_err(failure)
    }

    fn real_git(&mut self, git: &GitPaths) -> Result<GitPaths, Declined> {
        let ctx = self.rule.ctx;
        leaves::real_git(ctx.fs, ctx.flavour, ctx.cwd, &git_bytes(git)?)
            .map(git_text)
            .map_err(unresolved)
    }

    fn stat_each(&mut self, paths: [Option<&[u32]>; 3]) -> Vec<Option<StatResult>> {
        // A path that does not encode raises ValueError, which is None.
        paths
            .iter()
            .map(|p| p.and_then(|p| self.at(p).ok()))
            .map(|p| location_stamps::stat_each(self.fs(), &[p.as_deref()]).remove(0))
            .collect()
    }

    fn stat(&mut self, path: &[u32]) -> Result<Option<StatResult>, Declined> {
        match self.fs().stat(&self.at(path)?) {
            Ok(st) => Ok(Some(st)),
            Err(e) if e.class == PyErr::Value => {
                Err(Declined(format!("ValueError: {NUL_IN_PATH}")))
            }
            Err(_) => Ok(None),
        }
    }

    fn join(&self, a: &[u32], b: &str) -> PyStr {
        text::join(self.flavour(), a, &[&cps(b)])
    }

    fn evicted(&mut self, st: &StatResult) -> bool {
        leaves::evicted(st)
    }

    fn fetch(&mut self, path: &[u32]) -> Result<bool, Declined> {
        let path = utf8(path)?;
        // `_fetch` reads a path `os.stat` has just answered: no NUL.
        leaves::fetch(self.fs(), self.board, &path, self.budget).map_err(|e| untold(e.name()))
    }

    fn token_path(&mut self, git_dir: &[u32]) -> Result<PyStr, Declined> {
        Ok(cps(&token_path(&utf8(git_dir)?, self.flavour())))
    }

    fn token_read(&mut self, git_dir: &[u32]) -> Result<TokenRead, Declined> {
        let (ctx, machine) = (self.rule.ctx, &mut *self.token);
        let found =
            token_read(ctx, &utf8(git_dir)?, &mut |s| machine.sleep(s)).map_err(token_fault)?;
        Ok((found.state.name().into(), found.token.as_deref().map(cps)))
    }

    fn token_write(&mut self, git_dir: &[u32], bare: bool) -> Result<TokenWrite, Declined> {
        let wrote = token_write(self.rule.ctx, self.token, &utf8(git_dir)?, true, bare)
            .map_err(token_fault)?;
        Ok((wrote.status.name().into(), wrote.token.as_deref().map(cps)))
    }

    fn resolve_head(&mut self, git: &GitPaths) -> Result<(Option<PyStr>, Option<PyStr>), Declined> {
        let g = git_bytes(git)?;
        let ctx = self.rule.ctx;
        let refs = CtxRefs(ctx);
        let mut raised = None;
        let mut reader = None;
        let mut read = |id: &str| {
            let r = reader.get_or_insert_with(|| {
                ObjectReader::new(ctx.fs, ctx.flavour, ctx.cwd, *self.rule.git, &g.common_dir)
            });
            peel(r, id).unwrap_or_else(|f| {
                raised.get_or_insert(f);
                None
            })
        };
        let (head, branch) = location_git::resolve_head(&refs, &g, &mut read);
        if let Some(f) = raised {
            return Err(fault_text(f));
        }
        if head.is_none()
            && branch.is_none()
            && location_git::refs_in_reftable(ctx.fs, ctx.flavour, &g.git_dir)
        {
            return Err(not_ported("git is asked for the refs of a reftable"));
        }
        Ok((head.as_deref().map(cps), branch.as_deref().map(cps)))
    }

    fn ref_tips(&mut self, common_dir: &[u32]) -> Vec<PyStr> {
        // Every path a live capture holds is the decoding of bytes.
        let Ok(at) = self.at(common_dir) else {
            return Vec::new();
        };
        let tips = location_git::ref_tips(self.fs(), &at);
        tips.iter().map(|t| cps(t)).collect()
    }

    fn read_remotes(
        &mut self,
        common: &[u32],
        git_dir: &[u32],
        base: &[u32],
    ) -> Result<Remotes, Declined> {
        (self.remotes)(common, git_dir, base)
    }

    fn manifest(&mut self, root: &[u32]) -> Result<Option<Manifest>, Declined> {
        let (root, cwd) = (enc(root)?, Cwd(self.cwd()));
        location_git::manifest(self.fs(), self.flavour(), &cwd, &root)
            .map(Some)
            .map_err(relpath_raised)
    }

    fn init_stamps(&mut self, git_dir: &[u32], linked: bool) -> Result<Vec<Stamp>, Declined> {
        let made =
            location_stamps::init_stamps(&self.stamps, self.flavour(), &enc(git_dir)?, linked)
                .map_err(stamp_error)?;
        Ok(made
            .into_iter()
            .map(|s| Stamp {
                name: cps(s.name),
                numbers: [
                    s.ino.to_string(),
                    s.mtime_ns.to_string(),
                    s.ctime_ns.to_string(),
                    s.size.to_string(),
                ],
            })
            .collect())
    }

    fn capture_ticks(
        &mut self,
        own: Option<&StatResult>,
        own_key: Option<&Key>,
        read: &[Option<StatResult>],
        stamps: &[Stamp],
    ) -> Result<Option<bool>, Declined> {
        let key = own_key.map(|k| [false, false, k.2.is_none()]);
        let number = |s: &String| {
            s.parse::<i128>()
                .map_err(|_| not_ported("a stamp time past i128"))
        };
        let times = stamps
            .iter()
            .map(|s| Ok((number(&s.numbers[1])?, number(&s.numbers[2])?)))
            .collect::<Result<Vec<_>, Declined>>()?;
        location_stamps::capture_ticks(
            &self.stamps,
            own,
            key.as_ref().map(|k| &k[..]),
            read,
            &times,
        )
        .map_err(stamp_error)
    }

    fn isfile(&mut self, path: &[u32]) -> bool {
        self.at(path).is_ok_and(|at| {
            self.fs()
                .stat(&at)
                .is_ok_and(|st| st.kind == FileKind::Regular)
        })
    }

    fn clock(&mut self) -> (f64, f64) {
        (self.clock)()
    }
}

fn walk_fault(f: project_walk::Fault) -> Declined {
    use project_walk::Fault as W;
    match f {
        W::Value(m) => Declined(format!("ValueError: {}", dec_text(&m))),
        W::NoDirectory(m) => Declined(format!("FileNotFoundError: {}", dec_text(&m))),
        W::Os(e) => untold(e.class.name()),
        W::Cwd(class) => untold(class.name()),
        W::Encode => untold("UnicodeEncodeError"),
        W::NotPorted => no("NotPorted"),
    }
}

/// `_parse_stat`'s raise. `int()` past its digit limit is the one a file
/// on disk reaches (`tomllib` lets that ValueError rise); `parse_stat`
/// keeps its class only, so the message is read again from `tomllib`'s
/// port over the file's bytes.
fn parse_fault<F: Fs + ?Sized>(
    host: &project_file::Host<'_, F>,
    path: &[u32],
    f: project_file::Fault,
) -> Declined {
    match f {
        project_file::Fault::Raised("ValueError") => {
            let raw = project_file::read_bounded(host, path);
            let text = match &raw {
                Ok(Ok(raw)) => std::str::from_utf8(raw).ok(),
                _ => None,
            };
            match text.map(toml::loads) {
                Some(Err(toml::Error::IntDigits(m))) => Declined(format!("ValueError: {m}")),
                _ => untold("ValueError"),
            }
        }
        project_file::Fault::Raised(class) => untold(class),
        project_file::Fault::NotPorted => no("NotPorted"),
    }
}

/// The live [`ProjectFiles`]: `project_file.above_start` and `find` over
/// the file system, each file read by `_parse_stat`. `darwin` is
/// `sys.platform == "darwin"`.
pub struct LiveFiles<'a, F: Fs + ?Sized> {
    pub fs: &'a F,
    pub flavour: Flavour,
    /// `os.getcwd()`.
    pub cwd: PyStr,
    pub darwin: bool,
}

impl<F: Fs + ?Sized> ProjectFiles for LiveFiles<'_, F> {
    type Above = Above;

    fn above_start(&mut self, cwd: &[u32], root: &[u32]) -> Result<Option<PyStr>, Declined> {
        project_walk::above_start(self.flavour, &Cwd(self.cwd.clone()), cwd, Some(root))
            .map_err(walk_fault)
    }

    fn find(
        &mut self,
        cwd: &[u32],
        root: Option<&[u32]>,
        above: Option<&Above>,
    ) -> Result<Walk<Above>, Declined> {
        let process = Cwd(self.cwd.clone());
        let host = project_file::Host {
            fs: self.fs,
            flavour: self.flavour,
            process: &process,
            darwin: self.darwin,
        };
        let mut parsed = None;
        let mut look = |path: &[u32], st: &StatResult| {
            project_file::parse_stat(&host, path, st).map_err(|f| {
                parsed = Some(parse_fault(&host, path, f));
                project_walk::Fault::NotPorted
            })
        };
        let found = project_walk::find(
            self.fs,
            self.flavour,
            &process,
            cwd,
            root,
            above.cloned(),
            &mut look,
        );
        let walk = match (found, parsed) {
            (Ok(walk), _) => walk,
            (Err(_), Some(f)) => return Err(f),
            (Err(f), None) => return Err(walk_fault(f)),
        };
        let file = |f: &project_file::ProjectFile| ProjectFile {
            id: f.id.clone(),
            name: f.name.clone(),
            directory: project_file::directory(self.flavour, &f.path),
            path: f.path.clone(),
        };
        Ok(Walk {
            files: walk.files().into_iter().map(file).collect(),
            errors: walk.errors().into_iter().map(|e| e.line()).collect(),
            folder: walk.folder().map(file),
            root: walk.root().map(file),
            above: walk.above,
        })
    }
}

/// The live [`ObjectReads`]: `gitobjects.ObjectReader(common_dir)`'s
/// `commit` and `tree` at `_MAX_OBJECT_BYTES`. As `_file_tracked` makes a
/// reader per call and reads the commit and then its tree through it,
/// `commit` opens a fresh reader (the object format, the alternates and
/// the packs read anew) and `tree` reads through that one while the
/// common directory is the same, opening its own otherwise. One
/// `LiveObjects` may serve any number of captures.
pub struct LiveObjects<'a, F: Fs + ?Sized> {
    pub fs: &'a F,
    pub flavour: Flavour,
    pub cwd: &'a [u8],
    pub git: crate::gitfile_rule::format::GitFacts,
    held: Option<(Vec<u8>, ObjectReader<'a, F>)>,
}

impl<'a, F: Fs + ?Sized> LiveObjects<'a, F> {
    pub fn new(
        fs: &'a F,
        flavour: Flavour,
        cwd: &'a [u8],
        git: crate::gitfile_rule::format::GitFacts,
    ) -> Self {
        LiveObjects {
            fs,
            flavour,
            cwd,
            git,
            held: None,
        }
    }

    /// The reader of `common`: a new one when `fresh`, or when the one
    /// held reads another directory.
    fn reader(
        &mut self,
        common: &[u32],
        fresh: bool,
    ) -> Result<&mut ObjectReader<'a, F>, Declined> {
        let common = enc(common)?;
        if fresh || self.held.as_ref().is_none_or(|(c, _)| *c != common) {
            let r = ObjectReader::new(self.fs, self.flavour, self.cwd, self.git, &common);
            self.held = Some((common, r));
        }
        Ok(&mut self.held.as_mut().expect("held").1)
    }
}

/// The object name as the reader is asked it. A code point that is not
/// a char (a lone surrogate) is U+FFFD: not a hex digit, so the reader
/// loads and answers None, as `_raw` does for a name that is not hex.
fn sha_text(sha: &[u32]) -> String {
    sha.iter()
        .map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

impl<F: Fs + ?Sized> ObjectReads for LiveObjects<'_, F> {
    fn commit(&mut self, common: &[u32], sha: &[u32]) -> Result<Option<PyStr>, Declined> {
        let found = self
            .reader(common, true)?
            .commit(&sha_text(sha), MAX_OBJECT_BYTES);
        Ok(found.map_err(fault_text)?.map(|c| cps(&c.tree)))
    }

    fn tree(&mut self, common: &[u32], sha: &[u32]) -> Result<Option<TreeEntries>, Declined> {
        let found = self
            .reader(common, false)?
            .tree(&sha_text(sha), MAX_OBJECT_BYTES);
        let entries = found.map_err(fault_text)?;
        Ok(entries.map(|e| e.into_iter().map(|t| (t.name, t.mode)).collect()))
    }
}
