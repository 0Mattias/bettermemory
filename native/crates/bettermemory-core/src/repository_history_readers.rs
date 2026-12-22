//! `RepositoryHistory` over the real object reader, as the tally asks it
//! (`location_git.py` 1582-1817 with `gitobjects.py` 310-476).
//!
//! Five trait impls and one error mapping, no history logic of their own:
//!
//! - [`Objects`] for [`ObjectReader`]: `complete`, `name_length`,
//!   `has_many`, `resolve`, `read`, `commit`, `tree` and `header`, the
//!   reads at `_MAX_OBJECT_BYTES` as the reference's defaults are. Its
//!   `Raised` is the reader's [`Fault`].
//! - [`HistoryReader`], [`IndependentReader`], [`MigrationHistory`] and
//!   [`AnswerHistory`] for [`RepositoryHistory`] (the tally's
//!   `TallyHistory` is `HistoryReader`): each question calls the
//!   inherent method and hands the reader's raise back as the caller's
//!   error at the point the reference's exception unwinds, before any
//!   further question.
//! - [`fault_error`]: a [`Fault`] as the class and `str()` the reference
//!   raises, or [`ReaderDeclined`] where this build does not port the
//!   read (the Windows flavour's `realpath`).
//! - [`spawn_refusal`]: the error the spawn of git raises for a commit it
//!   cannot hand over (on POSIX a lone surrogate, [`fsencode_refusal`], or
//!   a NUL; on Windows a NUL), which `fingerprint` and `parents` raise
//!   where the reader is incomplete ([`SPAWN`]).
//!
//! The factory that makes the reader is the caller's; git (`GitRun`) is
//! bound by the caller too.

use std::collections::{BTreeSet, HashSet};

use crate::fsdata::{Fs, PyErr};
use crate::git_calls::RunRaised;
use crate::gitobjects::files::reader::{Fault, MAX_OBJECT_BYTES};
use crate::gitobjects::files::{ObjectReader, Stop};
use crate::gitobjects::{Commit, Raised as ObjectRaised, TreeEntry};
use crate::location_answer::{AnswerHistory, HistoryRaised};
use crate::location_git::Reach;
use crate::membership::{Error, Result2};
use crate::membership_lines::Raised;
use crate::membership_migrate::MigrationHistory;
use crate::membership_records::records::{HistoryReader, IndependentReader, ReachRead};
use crate::pyvalue::PyStr;
use crate::repository_history::{GitRun, HistoryError, Objects, RepositoryHistory};
use crate::unicode::{cps, lower};

/// Whether `FileIO.seek` converts its offset as a C `long long`
/// (CPython's `HAVE_LARGEFILE_SUPPORT`, defined on Windows, where `off_t`
/// is wider than `long`) rather than a C `long` (Linux and macOS).
pub const SEEK_TAKES_LONG_LONG: bool = cfg!(windows);

/// `str()` of the OverflowError `FileIO.seek` raises for an offset of
/// 2**63 or more: `PyLong_AsLong`'s text, or `PyLong_AsLongLong`'s
/// (`_PyLong_AsByteArray`) where the seek takes a `long long`.
pub fn overflow_text(long_long: bool) -> &'static str {
    if long_long {
        "int too big to convert"
    } else {
        "Python int too large to convert to C long"
    }
}

/// `str()` of the ValueError the reader's `Stop::Raised` carries: the
/// only path to it in 3.13 is `os.path.realpath` of an alternates entry
/// holding a NUL, whose `os.lstat` raises it.
pub const NUL_TEXT: &str = "lstat: embedded null character in path";

/// How the spawn of git (`subprocess.run`) converts an argument before
/// git starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spawn {
    /// POSIX: `_posixsubprocess.fork_exec` converts each argument with
    /// `PyUnicode_FSConverter`, which encodes it whole with `os.fsencode`
    /// (UTF-8 with surrogateescape; a lone surrogate it cannot escape
    /// raises UnicodeEncodeError) and then refuses an encoding holding a
    /// NUL (ValueError "embedded null byte").
    Posix,
    /// Windows: `list2cmdline` joins the arguments and
    /// `_winapi.CreateProcess` takes the line through
    /// `PyUnicode_AsWideCharString` without a size, which keeps a lone
    /// surrogate (git answers nothing for it) and refuses a NUL
    /// (ValueError "embedded null character"). Read from CPython's
    /// source, not run.
    Windows,
}

/// This host's [`Spawn`].
pub const SPAWN: Spawn = if cfg!(unix) {
    Spawn::Posix
} else {
    Spawn::Windows
};

fn is_surrogate(c: u32) -> bool {
    (0xD800..=0xDFFF).contains(&c)
}

/// `str()` of the UnicodeEncodeError `os.fsencode(text)` raises, or None
/// where it encodes. CPython's UTF-8 encoder takes each run of
/// surrogates whole; surrogateescape writes the run's leading U+DC80 to
/// U+DCFF as bytes, and the error spans the rest of the run from the
/// first it cannot.
pub fn fsencode_refusal(text: &[u32]) -> Option<String> {
    let mut i = 0;
    while i < text.len() {
        if !is_surrogate(text[i]) {
            i += 1;
            continue;
        }
        let mut end = i;
        while end < text.len() && is_surrogate(text[end]) {
            end += 1;
        }
        let mut start = i;
        while start < end && (0xDC80..=0xDCFF).contains(&text[start]) {
            start += 1;
        }
        if start == end {
            i = end;
            continue;
        }
        return Some(if end - start == 1 {
            format!(
                "'utf-8' codec can't encode character '\\u{:04x}' in position {start}: \
                 surrogates not allowed",
                text[start]
            )
        } else {
            format!(
                "'utf-8' codec can't encode characters in position {start}-{}: \
                 surrogates not allowed",
                end - 1
            )
        });
    }
    None
}

/// The class and `str()` of what `host`'s spawn raises for an argument
/// `arg`, or None where git is started with it.
pub fn spawn_refusal(arg: &[u32], host: Spawn) -> Option<(&'static str, String)> {
    match host {
        Spawn::Posix => match fsencode_refusal(arg) {
            Some(text) => Some(("UnicodeEncodeError", text)),
            None if arg.contains(&0) => Some(("ValueError", "embedded null byte".to_owned())),
            None => None,
        },
        Spawn::Windows if arg.contains(&0) => {
            Some(("ValueError", "embedded null character".to_owned()))
        }
        Spawn::Windows => None,
    }
}

/// The read this build does not port (the Windows flavour's `realpath`,
/// [`Stop::NotPorted`]): the tally declines, as no Python class says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReaderDeclined;

/// A store whose error is a text (the fixtures' recording stores)
/// spells the decline by its name.
impl From<ReaderDeclined> for crate::store::write::WriteError {
    fn from(_: ReaderDeclined) -> Self {
        Self::NotPorted(crate::store::write::WriteNotPorted::Value(
            "a repository's history this build does not read",
        ))
    }
}

impl From<ReaderDeclined> for crate::pyvalue::PyStr {
    fn from(_: ReaderDeclined) -> Self {
        "ReaderDeclined".chars().map(u32::from).collect()
    }
}

fn raised<E>(class: &'static str, message: impl Into<String>) -> Error<E> {
    Error::Raised(Raised {
        class,
        message: message.into(),
    })
}

/// A reader's [`Fault`] as the tally's error: the reference's exception
/// class and `str()` of it, or the caller's decline.
///
/// - `Overflow`: `OverflowError`, [`overflow_text`] of this host.
/// - `Key(code)`: `KeyError` of `_TYPE_NAMES[code]`; `str()` is the
///   code's repr.
/// - `Stop::Raised(ValueError)`: `ValueError`, [`NUL_TEXT`].
/// - `Stop::NotPorted`: `Error::Store(ReaderDeclined.into())`.
/// - `Raised(IndexError)`: `IndexError`, "index out of range" (`raw[0]`
///   of empty bytes).
/// - `Raised(StructError)`: `error` (`struct.error`'s class name),
///   `unpack_from`'s text without the sizes this build does not carry.
/// - `Raised(ValueError)`: `ValueError`, `int()`'s digit-limit text
///   without the count this build does not carry.
///
/// `Key`, the three `Raised` and a `Stop::Raised` of another class cannot
/// arise through `RepositoryHistory`'s questions (README, section
/// "`RepositoryHistory` over the object reader").
pub fn fault_error<E: From<ReaderDeclined>>(fault: Fault) -> Error<E> {
    match fault {
        Fault::Overflow => raised("OverflowError", overflow_text(SEEK_TAKES_LONG_LONG)),
        Fault::Key(code) => raised("KeyError", code.to_string()),
        Fault::Stop(Stop::NotPorted) => Error::Store(E::from(ReaderDeclined)),
        Fault::Stop(Stop::Raised(PyErr::Value)) => raised("ValueError", NUL_TEXT),
        Fault::Stop(Stop::Raised(class)) => raised(class.name(), ""),
        Fault::Raised(ObjectRaised::IndexError) => raised("IndexError", "index out of range"),
        Fault::Raised(ObjectRaised::StructError) => raised(
            "error",
            "unpack_from requires a buffer of at least 4 bytes for unpacking 4 bytes",
        ),
        Fault::Raised(ObjectRaised::ValueError) => raised(
            "ValueError",
            "Exceeds the limit (4300 digits) for integer string conversion",
        ),
    }
}

/// How a reader's raise reaches the tally's error channel.
pub trait TallyRaised<E> {
    fn into_tally(self) -> Error<E>;
}

impl<E: From<ReaderDeclined>> TallyRaised<E> for Fault {
    fn into_tally(self) -> Error<E> {
        fault_error(self)
    }
}

/// The class and `str()` of what `_git.run_git` raises past its counts:
/// `git_read_budget.ReadDeadline()` (no text), the bare `assert` of
/// `git_read_budget.exhausted` (no text), and the spawn's own exception,
/// which through `RepositoryHistory` can only be the ValueError of a NUL
/// in the argv: in the git directory (`--git-dir=`), or in the id
/// `_commit_body` hands to `cat-file commit` unchecked (every other id is
/// checked hex or goes on stdin), worded as `host`'s spawn words it.
pub fn run_raised(raised: RunRaised, host: Spawn) -> (&'static str, &'static str) {
    match (raised, host) {
        (RunRaised::ReadDeadline, _) => ("ReadDeadline", ""),
        (RunRaised::AssertionError, _) => ("AssertionError", ""),
        (RunRaised::Other, Spawn::Posix) => ("ValueError", "embedded null byte"),
        (RunRaised::Other, Spawn::Windows) => ("ValueError", "embedded null character"),
    }
}

/// A history's raise: the reader's as [`TallyRaised`] maps it, the
/// runner's as [`run_raised`] names it.
impl<R: TallyRaised<E>, E> TallyRaised<E> for HistoryError<R> {
    fn into_tally(self) -> Error<E> {
        match self {
            HistoryError::Reader(r) => r.into_tally(),
            HistoryError::Run(r) => {
                let (class, text) = run_raised(r, SPAWN);
                raised(class, text)
            }
        }
    }
}

impl<F: Fs + ?Sized> Objects for ObjectReader<'_, F> {
    type Raised = Fault;

    fn complete(&mut self) -> Result<bool, Fault> {
        Ok(ObjectReader::complete(self)?)
    }

    fn name_length(&mut self) -> Result<Option<usize>, Fault> {
        ObjectReader::name_length(self)
    }

    fn has_many(&mut self, shas: &[String]) -> Result<HashSet<String>, Fault> {
        let asked: Vec<&str> = shas.iter().map(String::as_str).collect();
        Ok(ObjectReader::has_many(self, &asked)?.into_iter().collect())
    }

    fn resolve(&mut self, prefix: &str) -> Result<Option<String>, Fault> {
        ObjectReader::resolve(self, prefix)
    }

    fn read(&mut self, sha: &str) -> Result<Option<(String, Vec<u8>)>, Fault> {
        Ok(ObjectReader::read(self, sha, MAX_OBJECT_BYTES)?
            .map(|(kind, body)| (kind.to_owned(), body)))
    }

    fn commit(&mut self, sha: &str) -> Result<Option<Commit>, Fault> {
        ObjectReader::commit(self, sha, MAX_OBJECT_BYTES)
    }

    fn tree(&mut self, sha: &str) -> Result<Option<Vec<TreeEntry>>, Fault> {
        ObjectReader::tree(self, sha, MAX_OBJECT_BYTES)
    }

    /// The size past `u64` reads as `u64::MAX`: only its comparison with
    /// `BLOB_MIN_SIZE` is read.
    fn header(&mut self, sha: &str) -> Result<Option<(String, u64)>, Fault> {
        Ok(ObjectReader::header(self, sha)?
            .map(|(kind, size)| (kind.to_owned(), size.to_u64().unwrap_or(u64::MAX))))
    }
}

/// A Python `str` as the inherent methods' `String`: a code point that is
/// no scalar value (a lone surrogate) becomes U+FFFD. Where git would be
/// handed such a commit, [`spawn_refused`] answers first where the host's
/// spawn refuses it.
fn text(s: &[u32]) -> String {
    s.iter()
        .map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn texts(ids: &[PyStr]) -> Vec<String> {
    ids.iter().map(|s| text(s)).collect()
}

fn set_of(found: BTreeSet<String>) -> BTreeSet<PyStr> {
    found.iter().map(|s| cps(s)).collect()
}

/// Where `_commit_body(commit.lower())` would hand the commit to git
/// and `host`'s spawn refuses it ([`spawn_refusal`]): the reader is made
/// and asked `complete` (the read of a name that is not hex finds
/// nothing and raises nothing beyond `_load`), and an incomplete one
/// raises the spawn's error. Otherwise the question goes on to the
/// inherent method: a commit held nowhere answers None and () without
/// git, and one the spawn takes reaches `GitRun`.
fn spawn_refused<O, F, G, E>(
    h: &RepositoryHistory<O, F, G>,
    commit: &[u32],
    host: Spawn,
) -> Result2<(), E>
where
    O: Objects,
    O::Raised: TallyRaised<E>,
    F: FnMut(&str) -> Result<O, O::Raised>,
    G: GitRun,
{
    let Some((class, text)) = spawn_refusal(&lower(commit), host) else {
        return Ok(());
    };
    if RepositoryHistory::complete(h).map_err(TallyRaised::into_tally)? {
        return Ok(());
    }
    Err(raised(class, text))
}

/// `fingerprint(commit)` through the tally's error channel, the spawn's
/// refusal taken as `host` says.
pub fn fingerprint_of<O, F, G, E>(
    h: &RepositoryHistory<O, F, G>,
    commit: &[u32],
    host: Spawn,
) -> Result2<Option<PyStr>, E>
where
    O: Objects,
    O::Raised: TallyRaised<E>,
    F: FnMut(&str) -> Result<O, O::Raised>,
    G: GitRun,
{
    spawn_refused(h, commit, host)?;
    let found =
        RepositoryHistory::fingerprint(h, &text(commit)).map_err(TallyRaised::into_tally)?;
    Ok(found.map(|f| cps(&f)))
}

/// `parents(commit)` through the tally's error channel, as
/// [`fingerprint_of`].
pub fn parents_of<O, F, G, E>(
    h: &RepositoryHistory<O, F, G>,
    commit: &[u32],
    host: Spawn,
) -> Result2<Vec<PyStr>, E>
where
    O: Objects,
    O::Raised: TallyRaised<E>,
    F: FnMut(&str) -> Result<O, O::Raised>,
    G: GitRun,
{
    spawn_refused(h, commit, host)?;
    let found = RepositoryHistory::parents(h, &text(commit)).map_err(TallyRaised::into_tally)?;
    Ok(found.iter().map(|p| cps(p)).collect())
}

fn reach_read(reach: &Reach) -> ReachRead {
    let relations = reach
        .relations
        .iter()
        .map(|(c, from)| (cps(c), from.iter().map(|f| cps(f)).collect()))
        .collect();
    (relations, Some(reach.bounded))
}

/// The ladder's, the tally's and the witness writer's questions: each
/// calls the inherent method and hands the reader's raise back as the
/// model's error before any further question.
impl<O, F, G, E> HistoryReader<E> for RepositoryHistory<O, F, G>
where
    O: Objects,
    O::Raised: TallyRaised<E>,
    F: FnMut(&str) -> Result<O, O::Raised>,
    G: GitRun,
{
    fn holds(&self, commits: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        let found =
            RepositoryHistory::holds(self, &texts(commits)).map_err(TallyRaised::into_tally)?;
        Ok(set_of(found))
    }

    fn holds_objects(&self, ids: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        let found =
            RepositoryHistory::holds_objects(self, &texts(ids)).map_err(TallyRaised::into_tally)?;
        Ok(set_of(found))
    }

    fn fingerprint(&self, commit: &[u32]) -> Result2<Option<PyStr>, E> {
        fingerprint_of(self, commit, SPAWN)
    }

    fn parents(&self, commit: &[u32]) -> Result2<Vec<PyStr>, E> {
        parents_of(self, commit, SPAWN)
    }

    /// Only full ids are walked, and the parents walked are the objects'
    /// hex ids, so git is never handed a text its spawn refuses.
    fn reachable_among(&self, commits: &[PyStr]) -> Result2<ReachRead, E> {
        let reach = RepositoryHistory::reachable_among(self, &texts(commits))
            .map_err(TallyRaised::into_tally)?;
        Ok(reach_read(&reach))
    }

    /// `blobs` reads through the object reader alone: no git.
    fn blobs(&self, commit: &[u32]) -> Result2<Vec<PyStr>, E> {
        let found =
            RepositoryHistory::blobs(self, &text(commit)).map_err(TallyRaised::into_tally)?;
        Ok(found.iter().map(|b| cps(b)).collect())
    }
}

/// `independent` hands git full ids only; the runner's raise passes out
/// as the tally's error.
impl<O, F, G, E> IndependentReader<E> for RepositoryHistory<O, F, G>
where
    O: Objects,
    O::Raised: TallyRaised<E>,
    F: FnMut(&str) -> Result<O, O::Raised>,
    G: GitRun,
{
    fn independent(&self, commits: &[PyStr]) -> Result2<Option<BTreeSet<PyStr>>, E> {
        let named = RepositoryHistory::independent(self, &texts(commits))
            .map_err(|r| HistoryError::<O::Raised>::Run(r).into_tally())?;
        Ok(named.map(|n| n.iter().map(|c| cps(c)).collect()))
    }
}

/// The migration's reader: the ladder's questions and `expand`. A
/// caller holding it as [`crate::membership_migrate::History`] binds it
/// over a reader that lives as long as the run (`'static`).
impl<O, F, G, E> MigrationHistory<E> for RepositoryHistory<O, F, G>
where
    O: Objects,
    O::Raised: TallyRaised<E>,
    F: FnMut(&str) -> Result<O, O::Raised>,
    G: GitRun,
{
    fn expand(&self, ids: &[PyStr]) -> Result2<Vec<(PyStr, PyStr)>, E> {
        let found =
            RepositoryHistory::expand(self, &texts(ids)).map_err(TallyRaised::into_tally)?;
        Ok(found.iter().map(|(g, f)| (cps(g), cps(f))).collect())
    }
}

/// `location.answer`'s questions, a raise as [`HistoryRaised`].
impl<O, F, G> AnswerHistory for RepositoryHistory<O, F, G>
where
    O: Objects,
    O::Raised: TallyRaised<ReaderDeclined>,
    F: FnMut(&str) -> Result<O, O::Raised>,
    G: GitRun,
{
    fn holds_objects(&mut self, ids: &[PyStr]) -> Result<BTreeSet<PyStr>, HistoryRaised> {
        HistoryReader::holds_objects(&*self, ids)
    }

    fn fingerprint(&mut self, commit: &[u32]) -> Result<Option<PyStr>, HistoryRaised> {
        HistoryReader::fingerprint(&*self, commit)
    }

    fn parents(&mut self, commit: &[u32]) -> Result<Vec<PyStr>, HistoryRaised> {
        HistoryReader::parents(&*self, commit)
    }

    fn reachable_among(&mut self, commits: &[PyStr]) -> Result<Reach, HistoryRaised> {
        RepositoryHistory::reachable_among(self, &texts(commits)).map_err(TallyRaised::into_tally)
    }

    fn blobs(&mut self, commit: &[u32]) -> Result<Vec<PyStr>, HistoryRaised> {
        HistoryReader::blobs(&*self, commit)
    }

    /// The runner's raise as the tally's error: it leaves
    /// `location.answer` as the reference's does.
    fn independent(&mut self, of: &[PyStr]) -> Result<Option<Vec<String>>, HistoryRaised> {
        RepositoryHistory::independent(self, &texts(of))
            .map_err(|r| HistoryError::<O::Raised>::Run(r).into_tally())
    }
}
