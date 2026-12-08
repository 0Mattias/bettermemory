//! `origin_dates.py`'s hold on the shallow file and its pathspec readers
//! (lines at v9): `_hold_shallow` 205-218, `_shallow_held` 236-248 (with
//! `_cut_held` 221-233 the provided method of [`ShallowHold`]),
//! `commit_author_timestamps_touching_pathspecs` 442-510,
//! `commit_author_sha_pairs_touching_pathspecs` 513-556,
//! `paths_in_history` 559-585, `_touching_log` 588-667,
//! `_touching_records` 670-696, `_checked_cut` 699-710 and `_dated_sha`
//! 713-720.
//!
//! Git runs through the caller's [`OriginRunner`], the root (where none is
//! given) is `origin_reach::repo_toplevel`'s and the pair `_checked_cut`
//! keys on is `origin_reach::toplevel_and_head_from_files`', both over the
//! caller's [`Reads`]. The files the cut check reads are the caller's
//! [`ShallowFiles`]: [`HostFiles`] over the membership rule, the owner
//! check, discovery's variables and a [`RefFs`], or a script. The
//! remembered whole histories are the caller's [`TimestampsMemo`], only
//! read here.

use super::memo::{instant, Place, ShallowHold};
use super::{is_full_commit_sha, OriginGit, WALK_MARK};
use crate::datetime::{git_seconds, DateTime};
use crate::difflib::splitlines;
use crate::fsdata::{Flavour, Fs};
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::Rule;
use crate::gitfile_rule::follow::{fsencode, Records};
use crate::gitfile_rule::gitdir::Failure;
use crate::githead::discovery::{Env, Host, Owners};
use crate::githead::RefFs;
use crate::origin_git::{self, OriginRunner, Output};
use crate::origin_gitfiles::facts::{directories_held, hold_directory, Held, HoldFault};
use crate::origin_history::{
    self, author_dates, author_instant, log_stdin, read_lines, Cut, Key, TimestampsMemo,
    AS_STORED_DIFF, AS_STORED_PATHS,
};
use crate::origin_reach::{repo_toplevel, toplevel_and_head_from_files, Error, Reads};
use crate::pyvalue::PyStr;
use crate::response_write::{fsencode_as, FsEncoding};
use crate::unicode::{cps, py_strip};

/// The timeout of the path log.
pub const LOG_TIMEOUT: f64 = 5.0;

/// The reads of a repository's files the cut check makes.
pub trait ShallowFiles {
    /// `origin_history.shallow_file(start, walk=walk)`:
    /// `Failure::NotPorted` where the files cannot say whether a shallow
    /// file is named (the Windows flavour, whose discovery declines).
    fn shallow_file(&mut self, start: &[u8], walk: bool) -> Result<Option<Vec<u8>>, Failure>;
    /// `origin_history.cuts_in(path)`: `Failure::Value` is the ValueError
    /// of a NUL in the path, `Failure::NotPorted` the Windows flavour's
    /// decline.
    fn cuts_in(&mut self, path: &[u8]) -> Result<Option<Cut>, Failure>;
    /// `origin._hold_directory(path, held)`.
    fn hold_directory(&mut self, path: &[u8], held: &mut Held) -> Result<(), HoldFault>;
    /// `origin.directories_held(held)`.
    fn directories_held(&mut self, held: &Held) -> bool;
    /// `origin_history.located_key(cwd)`.
    fn located_key(&mut self, cwd: &[u8]) -> Option<Key>;
}

/// [`ShallowFiles`] over the ported readers: discovery through the
/// membership rule, the owner check through `host`, discovery's variables
/// through `env` and HEAD through `refs`.
pub struct HostFiles<'a, F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> {
    pub rule: &'a Rule<'a, F, A, R>,
    pub host: &'a Host<'a, O>,
    pub env: &'a Env,
    pub refs: &'a dyn RefFs,
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> ShallowFiles
    for HostFiles<'_, F, A, R, O>
{
    /// Under the Windows flavour discovery answers None for every start,
    /// because `realpath` and the owner's check are not ported for it
    /// (ENG-124). That None would read as "no shallow file" and pass a log
    /// unchecked, so the flavour declines here instead.
    fn shallow_file(&mut self, start: &[u8], walk: bool) -> Result<Option<Vec<u8>>, Failure> {
        match self.rule.ctx.flavour {
            Flavour::Windows => Err(Failure::NotPorted),
            Flavour::Posix => Ok(origin_history::shallow_file(
                self.rule, self.host, self.env, start, walk,
            )),
        }
    }
    fn cuts_in(&mut self, path: &[u8]) -> Result<Option<Cut>, Failure> {
        origin_history::cuts_in(self.rule, path)
    }
    fn hold_directory(&mut self, path: &[u8], held: &mut Held) -> Result<(), HoldFault> {
        hold_directory(self.rule.ctx.fs, self.rule.ctx.flavour, path, held)
    }
    fn directories_held(&mut self, held: &Held) -> bool {
        directories_held(self.rule.ctx.fs, held)
    }
    fn located_key(&mut self, cwd: &[u8]) -> Option<Key> {
        origin_history::located_key(self.rule, self.env, self.refs, cwd)
    }
}

/// `Path(start)` as the leaves read it: `cwd` as given, a key's root text
/// encoded as `os.fsencode` encodes it (None where it cannot be).
fn place(start: Place<'_>) -> Option<Vec<u8>> {
    match start {
        Place::Cwd(cwd) => Some(cwd.to_vec()),
        Place::Root(root) => fsencode(root),
    }
}

/// The hold `commit_author_timestamps` takes. `hold_directory`'s
/// `NotPorted` (no change time) is the reference's None for a stamp not
/// read; a root that cannot be encoded holds nothing and is never held.
/// Every error of `shallow_held` (the ValueError `_shallow_held`'s `cuts`
/// raises, or the Windows flavour's decline) reads as not held, so the
/// read it guards declines: the reference raises the ValueError instead,
/// but the same `cuts` ran before the log and raised first.
impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized, O: Owners + ?Sized> ShallowHold
    for HostFiles<'_, F, A, R, O>
{
    type Held = Held;
    fn hold(&mut self, start: Place<'_>, walk: bool) -> Option<Held> {
        hold_shallow(self, &place(start)?, walk)
    }
    fn shallow_held(
        &mut self,
        start: Place<'_>,
        cut: &Cut,
        held: Option<&Held>,
        walk: bool,
    ) -> bool {
        place(start).is_some_and(|at| shallow_held(self, &at, cut, held, walk) == Ok(true))
    }
}

/// `_hold_shallow(start, walk=walk)`: the shallow file's stamp, or its
/// nearest existing directory's; None where a stamp cannot be read or the
/// files decline, an empty hold where the files name no shallow file.
pub fn hold_shallow<P: ShallowFiles + ?Sized>(
    files: &mut P,
    start: &[u8],
    walk: bool,
) -> Option<Held> {
    let mut held = Held::new();
    if let Some(shallow) = files.shallow_file(start, walk).ok()? {
        files.hold_directory(&shallow, &mut held).ok()?;
    }
    Some(held)
}

/// `_shallow_held(start, cut, held, walk=walk)`: a hold, the same cuts
/// (`origin_history.cuts`) and the same stamps. The error is the one
/// `cuts_in` raises, or the files' decline.
pub fn shallow_held<P: ShallowFiles + ?Sized>(
    files: &mut P,
    start: &[u8],
    cut: &Cut,
    held: Option<&Held>,
    walk: bool,
) -> Result<bool, Failure> {
    let Some(held) = held else { return Ok(false) };
    let now = match files.shallow_file(start, walk)? {
        Some(path) => files.cuts_in(&path)?,
        None => None,
    };
    Ok(now.as_ref() == Some(cut) && files.directories_held(held))
}

/// What the readers ask through.
pub struct Asks<'r, 'a, G, P: ShallowFiles + ?Sized> {
    pub runner: &'r mut OriginRunner<'a>,
    pub reads: &'r mut dyn Reads,
    pub files: &'r mut P,
    /// The process's remembered whole histories (`_checked_cut`).
    pub memo: &'r TimestampsMemo<G>,
}

fn failure(why: Failure) -> Error {
    match why {
        Failure::NotPorted => Error::NotPorted,
        other => Error::Files(other),
    }
}

/// `str(toplevel)` as the flavour encodes a path.
fn encoded(reads: &dyn Reads, toplevel: &[u32]) -> Result<Vec<u8>, Error> {
    let encoding = match reads.flavour() {
        Flavour::Posix => FsEncoding::SurrogateEscape,
        Flavour::Windows => FsEncoding::SurrogatePass,
    };
    fsencode_as(toplevel, encoding).ok_or(Error::Git(origin_git::Error::UnicodeEncode))
}

/// The readers' common head: None where `cwd` is None, no pathspec is
/// given or no root is found.
fn toplevel_for<G, P: ShallowFiles + ?Sized>(
    a: &mut Asks<'_, '_, G, P>,
    cwd: Option<&[u8]>,
    pathspecs: &[PyStr],
    toplevel: Option<&[u32]>,
) -> Result<Option<PyStr>, Error> {
    let Some(cwd) = cwd.filter(|_| !pathspecs.is_empty()) else {
        return Ok(None);
    };
    match toplevel {
        Some(given) => Ok(Some(given.to_vec())),
        None => repo_toplevel(a.runner, a.reads, Some(cwd)),
    }
}

/// `commit_author_timestamps_touching_pathspecs(cwd, pathspecs,
/// toplevel=toplevel)`: None where git did not answer or a line read as no
/// date (noted as a failure), an empty list for a clean empty log, else
/// the ascending author dates.
pub fn commit_author_timestamps_touching_pathspecs<
    G: PartialEq + Clone,
    P: ShallowFiles + ?Sized,
>(
    a: &mut Asks<'_, '_, G, P>,
    cwd: Option<&[u8]>,
    pathspecs: &[PyStr],
    toplevel: Option<&[u32]>,
) -> Result<Option<Vec<DateTime>>, Error> {
    let Some(top) = toplevel_for(a, cwd, pathspecs, toplevel)? else {
        return Ok(None);
    };
    let Some(raw) = touching_log(a, &top, "%at", pathspecs, true)? else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(Some(Vec::new()));
    }
    match read_lines(&raw, |line| git_seconds(line).map(i128::from)) {
        Some(values) if !values.is_empty() => Ok(Some(author_dates(&values))),
        _ => {
            a.runner.note_failed();
            Ok(None)
        }
    }
}

/// `commit_author_sha_pairs_touching_pathspecs(cwd, pathspecs,
/// toplevel=toplevel)`: the same contract, each date beside its commit,
/// sorted stably by instant.
pub fn commit_author_sha_pairs_touching_pathspecs<
    G: PartialEq + Clone,
    P: ShallowFiles + ?Sized,
>(
    a: &mut Asks<'_, '_, G, P>,
    cwd: Option<&[u8]>,
    pathspecs: &[PyStr],
    toplevel: Option<&[u32]>,
) -> Result<Option<Vec<(DateTime, PyStr)>>, Error> {
    let Some(top) = toplevel_for(a, cwd, pathspecs, toplevel)? else {
        return Ok(None);
    };
    let Some(raw) = touching_log(a, &top, "%at %H", pathspecs, true)? else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(Some(Vec::new()));
    }
    match read_lines(&raw, dated_sha) {
        Some(mut pairs) if !pairs.is_empty() => {
            // Every date here is aware, so each has an instant.
            pairs.sort_by(|x, y| instant(&x.0).partial_cmp(&instant(&y.0)).unwrap());
            Ok(Some(pairs))
        }
        _ => {
            a.runner.note_failed();
            Ok(None)
        }
    }
}

/// `paths_in_history(cwd, pathspecs, toplevel=toplevel)`: whether HEAD's
/// visible history touches a pathspec; None where unread or a line is no
/// full commit hash (noted as a failure).
pub fn paths_in_history<G: PartialEq + Clone, P: ShallowFiles + ?Sized>(
    a: &mut Asks<'_, '_, G, P>,
    cwd: Option<&[u8]>,
    pathspecs: &[PyStr],
    toplevel: Option<&[u32]>,
) -> Result<Option<bool>, Error> {
    let Some(top) = toplevel_for(a, cwd, pathspecs, toplevel)? else {
        return Ok(None);
    };
    let Some(raw) = touching_log(a, &top, "%H", pathspecs, false)? else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(Some(false));
    }
    if !splitlines(&raw).iter().all(|line| is_full_commit_sha(line)) {
        a.runner.note_failed();
        return Ok(None);
    }
    Ok(Some(true))
}

/// `_touching_log`'s git arguments for `form`, in the reference's order;
/// HEAD and the pathspecs go on standard input.
pub fn touching_args(form: &str) -> Vec<PyStr> {
    let mut out: Vec<PyStr> = AS_STORED_PATHS.iter().map(|w| cps(w)).collect();
    out.push(cps("log"));
    out.push(cps(&format!("--format={WALK_MARK}{form}")));
    out.extend([cps("--stdin"), cps("--full-history")]);
    out.extend(AS_STORED_DIFF.iter().map(|w| cps(w)));
    for word in ["--no-renames", "-c", "--name-only"] {
        out.push(cps(word));
    }
    out
}

/// `_touching_log(toplevel, form, pathspecs,
/// require_complete=require_complete)`: the values of the records that
/// changed a path, or None where `log_stdin` cannot carry the pathspecs,
/// git does not answer, the records do not frame, or (where the files
/// name a shallow file) the cuts were not read, moved during the log, are
/// not all in the checked cut of the history kept for the root and head
/// (`require_complete` only), or the held stamps moved; the last three
/// are noted as failures. Where the files cannot say whether a shallow
/// file is named, or cannot read its cuts, the error passes out before
/// git runs (`Error::NotPorted` for the Windows flavour).
pub fn touching_log<G: PartialEq + Clone, P: ShallowFiles + ?Sized>(
    a: &mut Asks<'_, '_, G, P>,
    toplevel: &[u32],
    form: &str,
    pathspecs: &[PyStr],
    require_complete: bool,
) -> Result<Option<PyStr>, Error> {
    let Some(stdin) = log_stdin(&[cps("HEAD")], pathspecs) else {
        return Ok(None);
    };
    let at = encoded(a.reads, toplevel)?;
    let shallow = a.files.shallow_file(&at, false).map_err(failure)?;
    let cut = match &shallow {
        Some(path) => a.files.cuts_in(path).map_err(failure)?,
        None => None,
    };
    let held = hold_shallow(a.files, &at, false);
    let options = Output {
        timeout: LOG_TIMEOUT,
        stdin: Some(&stdin),
        verbatim: true,
        empty_ok: true,
        ..Output::default()
    };
    let Some(out) = a.runner.output(&at, &touching_args(form), options)? else {
        return Ok(None);
    };
    let records = touching_records(a.runner, &out);
    let (Some(records), Some(shallow)) = (records.as_ref(), shallow) else {
        return Ok(records);
    };
    let moved = match &cut {
        None => true,
        Some(cut) => {
            a.files.cuts_in(&shallow).map_err(failure)?.as_ref() != Some(cut)
                || (require_complete
                    && !cut.is_empty()
                    && !checked_cut(a.reads, a.files, a.memo, &at)?
                        .is_some_and(|checked| cut.is_subset(&checked)))
        }
    };
    if moved || !held.is_some_and(|held| a.files.directories_held(&held)) {
        a.runner.note_failed();
        return Ok(None);
    }
    Ok(Some(records.clone()))
}

/// `_touching_records(raw)`: the value after each mark whose record names
/// a path, joined by line feeds. A name line before any mark, or an empty
/// value with names, is noted as a failure and answers None.
pub fn touching_records(git: &mut dyn OriginGit, raw: &[u32]) -> Option<PyStr> {
    let mark = cps(WALK_MARK);
    let mut out: Vec<&[u32]> = Vec::new();
    let mut current: Option<&[u32]> = None;
    let mut touched = false;
    for line in raw.split(|&c| c == 0x0A).chain(std::iter::once(&mark[..])) {
        if line.starts_with(&mark) {
            if let (Some(value), true) = (current, touched) {
                if value.is_empty() {
                    git.note_failed();
                    return None;
                }
                out.push(value);
            }
            current = Some(&line[mark.len()..]);
            touched = false;
        } else if !line.is_empty() {
            if current.is_none() {
                git.note_failed();
                return None;
            }
            touched = true;
        }
    }
    Some(out.join(&0x0A))
}

/// `_checked_cut(toplevel)`: the cut the whole history kept for the root
/// and head at `toplevel` was checked against; the pair is the files'
/// (`toplevel_and_head_from_files`), else `located_key`'s.
pub fn checked_cut<G: PartialEq + Clone, P: ShallowFiles + ?Sized>(
    reads: &mut dyn Reads,
    files: &mut P,
    memo: &TimestampsMemo<G>,
    toplevel: &[u8],
) -> Result<Option<Cut>, Error> {
    let key = match toplevel_and_head_from_files(reads, Some(toplevel))? {
        Some(pair) => Some(pair),
        None => files.located_key(toplevel),
    };
    Ok(key.and_then(|key| memo.checked_cut(&key)))
}

/// `_dated_sha(line)`: the stripped line's stamp before its first space
/// and the full commit hash after it.
pub fn dated_sha(line: &[u32]) -> Option<(DateTime, PyStr)> {
    let line = py_strip(line);
    let (stamp, sha) = match line.iter().position(|&c| c == 0x20) {
        Some(i) => (&line[..i], &line[i + 1..]),
        None => (line, &[][..]),
    };
    let value = git_seconds(stamp)?;
    is_full_commit_sha(sha).then(|| (author_instant(i128::from(value)), sha.to_vec()))
}
