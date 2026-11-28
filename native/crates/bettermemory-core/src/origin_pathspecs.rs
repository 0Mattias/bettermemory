//! Units origin-4 and origin-5 of `origin.py` (see the README's "Claim
//! pathspecs and the patch stream"):
//!
//! - [`resolve_repo_pathspecs`] (reference lines 1591-1679): a record's
//!   claimed paths as repository-root-relative, forward-slash pathspecs;
//!   [`anchor_paths`] is its loop over a known root;
//! - [`commit_patch_stream`] (1689-1830): the `-U0` patch stream of
//!   exactly the named commits, the diff shape pinned at the invocation
//!   ([`patch_stream_args`]) and the headers dequoted.
//!
//! `None` and an empty list are kept apart: None is git not answering
//! (no folder, no repository), an empty list that git answered and no
//! claimed path anchors in this repository. Git runs through
//! [`OriginRunner`]; the root, where the caller gives none, is
//! `origin_reach::repo_toplevel`'s. The paths are read through
//! [`PathReads`]: the file system, the process's `os.name` and folder,
//! the home and the user table.

use std::collections::HashMap;

use crate::claims::COMMIT_MARK;
use crate::commit_anchors::{expanduser, PathHost};
use crate::fsdata::{samestat, Flavour, Fs, Kind, OsError, PyErr};
use crate::gitfile_rule::follow::fsencode;
use crate::gitsystem::answers;
use crate::origin_git::{self, OriginRunner, Output};
use crate::origin_gitfiles::dequote_patch_headers;
use crate::origin_history::{log_stdin, AS_STORED_DIFF, AS_STORED_PATHS};
use crate::origin_reach::{repo_toplevel, Error, Reads};
use crate::pyvalue::PyStr;
use crate::response_write::{fsencode_as, FsEncoding};
use crate::unicode::cps;
use crate::verify::weak::MAX_PATCH_STREAM_COMMITS;
use crate::verify_candidates::scan::UserLookup;

const SLASH: u32 = b'/' as u32;
const TILDE: u32 = b'~' as u32;
const DOT: u32 = b'.' as u32;

/// What `Path.expanduser` and `Path.resolve` read beside the path.
pub struct PathReads<'a, 'u, F: Fs + ?Sized> {
    pub fs: &'a F,
    /// `os.name == "nt"` (the Windows flavour, which declines) and
    /// `os.getcwd()`: `realpath` joins a relative path onto it, and
    /// `relative_to_root` reads a relative root below it, so both read
    /// the one folder. Where it is an error, `os.stat` of a relative root
    /// still reads the process's folder, which is the file system's own
    /// relative read.
    pub host: &'a PathHost,
    /// What `~` expands to: `$HOME`, else the running user's password
    /// entry; None where neither is known.
    pub home: Option<&'a [u32]>,
    /// `pwd.getpwnam`.
    pub lookup: &'a mut UserLookup<'u>,
}

/// A `PurePosixPath`: its root (empty, `/` or exactly `//`) and its
/// parts, empty and `.` parts dropped (`..` kept).
struct Pure {
    root: PyStr,
    tail: Vec<PyStr>,
}

impl Pure {
    fn parse(text: &[u32]) -> Pure {
        let lead = text.iter().take_while(|&&c| c == SLASH).count();
        let tail = text[lead..]
            .split(|&c| c == SLASH)
            .filter(|p| !p.is_empty() && *p != [DOT])
            .map(<[u32]>::to_vec)
            .collect();
        Pure {
            root: vec![SLASH; if lead == 2 { 2 } else { lead.min(1) }],
            tail,
        }
    }

    /// `str(path)`: the root and the parts joined by `/`, `.` for none.
    fn spelled(&self) -> PyStr {
        let mut out = self.root.clone();
        out.extend_from_slice(&self.tail.join(&SLASH));
        if out.is_empty() {
            out.push(DOT);
        }
        out
    }
}

/// `Path.expanduser()` (3.11 to 3.14 alike): a relative path whose first
/// part starts with `~` has that part replaced by `os.path.expanduser`'s
/// answer for it, read as a path. None where it raises: RuntimeError for
/// an answer that still starts with `~` (no such user, no home known),
/// ValueError where `pwd.getpwnam` refuses the name.
fn expanded<F: Fs + ?Sized>(path: Pure, reads: &mut PathReads<'_, '_, F>) -> Option<Pure> {
    let first = match path.tail.first() {
        Some(first) if path.root.is_empty() && first.first() == Some(&TILDE) => first,
        _ => return Some(path),
    };
    // The Windows flavour is declined before this is called, so the only
    // failure left is `pwd`'s ValueError.
    let home = expanduser(first, reads.host, reads.home, reads.lookup).ok()?;
    if home.first() == Some(&TILDE) {
        return None;
    }
    let mut out = Pure::parse(&home);
    out.tail.extend(path.tail.into_iter().skip(1));
    Some(out)
}

/// One entry of the walk's stack: a name still to resolve, or the mark
/// that the link before it has been resolved.
enum Step {
    Name(PyStr),
    Resolved(PyStr),
}

/// The path the walk has reached, as the reference's `str` holds it and
/// as `os.fsencode` gives it to the file system (a `/` is the same in
/// both, so each is cut at its own last one).
struct Reached {
    text: PyStr,
    bytes: Vec<u8>,
}

impl Reached {
    fn of(text: &[u32]) -> Result<Reached, OsError> {
        Ok(Reached {
            text: text.to_vec(),
            bytes: fsencode(text).ok_or_else(OsError::value)?,
        })
    }

    /// `path[:path.rindex(sep)] or sep`: a path with no `/` raises
    /// ValueError (only a working folder that is not absolute has none).
    fn cut(&mut self) -> Result<(), OsError> {
        let (Some(t), Some(b)) = (
            self.text.iter().rposition(|&c| c == SLASH),
            self.bytes.iter().rposition(|&c| c == b'/'),
        ) else {
            return Err(OsError::value());
        };
        self.text.truncate(t.max(1));
        self.bytes.truncate(b.max(1));
        Ok(())
    }
}

/// `os.path.realpath(path, strict=strict)` over `str` (3.13.13's
/// `posixpath`): the walk of `fsdata::realpath`, carried on the code
/// points the reference holds, so a part the path names keeps its own
/// spelling (surrogate escapes too, where their bytes spell UTF-8) and a
/// part a link or `os.getcwd()` names is `os.fsdecode`'s. `cwd` is asked
/// only for a relative path. Non-strict, an OSError of an `lstat` or a
/// `readlink` leaves the path as reached and a link met again while it is
/// resolved (a loop) stands; strict raises each, ENOTDIR for a part that
/// is no folder with parts after it and the loop's `os.stat` (ELOOP). A
/// ValueError (a NUL, a code point `os.fsencode` refuses) rises from
/// both.
fn realpath_text<F: Fs + ?Sized>(
    fs: &F,
    path: &[u32],
    cwd: &[u32],
    strict: bool,
) -> Result<PyStr, OsError> {
    let mut rest: Vec<Step> = path
        .split(|&c| c == SLASH)
        .rev()
        .map(|p| Step::Name(p.to_vec()))
        .collect();
    let mut part_count = rest.len();
    let mut at = Reached::of(if path.first() == Some(&SLASH) {
        &[SLASH]
    } else {
        cwd
    })?;
    let mut seen: HashMap<PyStr, Option<PyStr>> = HashMap::new();
    while part_count > 0 {
        let name = match rest.pop() {
            Some(Step::Resolved(link)) => {
                seen.insert(link, Some(at.text.clone()));
                continue;
            }
            Some(Step::Name(name)) => name,
            None => break,
        };
        part_count -= 1;
        if name.is_empty() || name == [DOT] {
            continue;
        }
        if name == [DOT, DOT] {
            at.cut()?;
            continue;
        }
        // newpath, built in place: `at` is it from here on.
        if at.text != [SLASH] {
            at.text.push(SLASH);
            at.bytes.push(b'/');
        }
        at.text.extend_from_slice(&name);
        at.bytes.extend(fsencode(&name).ok_or_else(OsError::value)?);
        let kind = if strict {
            fs.lstat_result(&at.bytes)?.kind
        } else {
            match fs.lstat(&at.bytes) {
                Ok(kind) => kind,
                Err(PyErr::Value) => return Err(OsError::value()),
                Err(_) => continue,
            }
        };
        if kind != Kind::Link {
            if strict && part_count > 0 && kind != Kind::Directory {
                return Err(OsError::new(PyErr::NotADirectory, "ENOTDIR"));
            }
            continue;
        }
        if let Some(cached) = seen.get(&at.text) {
            match cached {
                Some(target) => at = Reached::of(target)?,
                None if strict => {
                    fs.stat(&at.bytes)?;
                }
                None => {}
            }
            continue;
        }
        let target = if strict {
            fs.readlink_result(&at.bytes)?
        } else {
            match fs.readlink(&at.bytes) {
                Ok(target) => target,
                Err(PyErr::Value) => return Err(OsError::value()),
                Err(_) => continue,
            }
        };
        let target = answers::fsdecode(Flavour::Posix, &target).unwrap_or_default();
        let link = at.text.clone();
        if target.first() == Some(&SLASH) {
            at = Reached::of(&[SLASH])?;
        } else {
            // The folder the link is in.
            at.cut()?;
        }
        seen.insert(link.clone(), None);
        rest.push(Step::Resolved(link));
        let parts: Vec<&[u32]> = target.split(|&c| c == SLASH).collect();
        part_count += parts.len();
        rest.extend(parts.into_iter().rev().map(|p| Step::Name(p.to_vec())));
    }
    Ok(at.text)
}

/// `relative_to_root(candidate, Path(root))` over the reference's `str`
/// (`origin_gitfiles::machine::relative_to_root` is the same rule over
/// bytes): the candidate's parts below the root by spelling (the parts
/// compared as text), else below the nearest parent that is the root's
/// directory on disk (`samestat` of each `stat`, an OSError of a parent
/// passed over), in the candidate's own spelling. None for its
/// ValueError: the root cannot be read (an OSError, a NUL, a code point
/// `os.fsencode` refuses) or no parent is the root. A relative root is
/// read below `cwd` (see [`PathReads::host`]).
fn below_root<F: Fs + ?Sized>(
    fs: &F,
    cwd: &Result<PyStr, PyErr>,
    candidate: Pure,
    root: &[u32],
) -> Result<Option<Vec<PyStr>>, Error> {
    let base = Pure::parse(root);
    if candidate.root == base.root && candidate.tail.starts_with(&base.tail) {
        let n = base.tail.len();
        return Ok(Some(candidate.tail.into_iter().skip(n).collect()));
    }
    let mut at = base.spelled();
    if let (true, Ok(cwd)) = (base.root.is_empty(), cwd) {
        // `posixpath.join(os.getcwd(), root)`.
        let mut joined = cwd.clone();
        if joined.last() != Some(&SLASH) {
            joined.push(SLASH);
        }
        joined.extend_from_slice(&at);
        at = joined;
    }
    let Some(held) = fsencode(&at).and_then(|at| fs.stat(&at).ok()) else {
        return Ok(None);
    };
    // `candidate.parents`, nearest first, down to its root (or `.`): each
    // a prefix of the candidate's bytes, so none is built anew.
    let Some(mut text) = fsencode(&candidate.root) else {
        return Ok(None);
    };
    let mut ends = Vec::with_capacity(candidate.tail.len());
    for (i, part) in candidate.tail.iter().enumerate() {
        ends.push(text.len());
        if i > 0 {
            text.push(b'/');
        }
        let Some(part) = fsencode(part) else {
            return Ok(None);
        };
        text.extend(part);
    }
    for (depth, &end) in ends.iter().enumerate().rev() {
        let parent: &[u8] = if end == 0 { b"." } else { &text[..end] };
        let st = match fs.stat(parent) {
            Ok(st) => st,
            Err(e) if e.class == PyErr::Value => return Ok(None),
            Err(_) => continue,
        };
        match samestat(&st, &held) {
            Some(true) => return Ok(Some(candidate.tail[depth..].to_vec())),
            Some(false) => {}
            None => return Err(Error::NotPorted),
        }
    }
    Ok(None)
}

/// The anchoring of one claimed path below `root` (`str(toplevel)`), the
/// body of the reference's `try`: None where it raises an OSError, a
/// ValueError or a RuntimeError (the path is dropped) or the path is the
/// root itself; [`Error::NotPorted`] under the Windows flavour, whose
/// `expanduser` and `realpath` are not ported. The pathspec keeps the
/// code points the reference holds for each part.
fn anchored<F: Fs + ?Sized>(
    reads: &mut PathReads<'_, '_, F>,
    raw: &[u32],
    root: &[u32],
) -> Result<Option<PyStr>, Error> {
    if reads.host.nt {
        return Err(Error::NotPorted);
    }
    let Some(mut path) = expanded(Pure::parse(raw), reads) else {
        return Ok(None);
    };
    if path.root.is_empty() {
        let top = Pure::parse(root);
        path = Pure {
            root: top.root,
            tail: top.tail.into_iter().chain(path.tail).collect(),
        };
    }
    let spelled = path.spelled();
    // A relative path (only under a relative root) is joined onto
    // `os.getcwd()`, whose OSError drops it.
    let cwd: &[u32] = match (&reads.host.cwd, spelled.first() == Some(&SLASH)) {
        (_, true) => &[],
        (Ok(cwd), false) => cwd,
        (Err(_), false) => return Ok(None),
    };
    let fs = reads.fs;
    let resolved = match realpath_text(fs, &spelled, cwd, true) {
        Ok(found) => found,
        // A missing claim still anchors: resolved again, not strictly.
        Err(e) if e.class == PyErr::FileNotFound => match realpath_text(fs, &spelled, cwd, false) {
            Ok(found) => found,
            Err(_) => return Ok(None),
        },
        // A loop (ELOOP), a file with parts after it (ENOTDIR), any other
        // OSError, and a ValueError (a NUL, a code point `os.fsencode`
        // refuses, the root's among them).
        Err(_) => return Ok(None),
    };
    let rel = below_root(fs, &reads.host.cwd, Pure::parse(&resolved), root)?;
    Ok(rel
        .filter(|parts| !parts.is_empty())
        .map(|parts| parts.join(&SLASH)))
}

/// The loop of `resolve_repo_pathspecs` over a known root (`toplevel`,
/// as `str(Path)` spells it): each claimed path that is a `str` and not
/// empty (None stands for a value that is no `str`), anchored below the
/// root, in input order, duplicates kept; one that escapes the root,
/// does not resolve or is the root itself is dropped.
pub fn anchor_paths<'p, F: Fs + ?Sized>(
    reads: &mut PathReads<'_, '_, F>,
    paths: impl IntoIterator<Item = Option<&'p [u32]>>,
    toplevel: &[u32],
) -> Result<Vec<PyStr>, Error> {
    let mut out = Vec::new();
    for raw in paths.into_iter().flatten().filter(|r| !r.is_empty()) {
        if let Some(rel) = anchored(reads, raw, toplevel)? {
            out.push(rel);
        }
    }
    Ok(out)
}

/// `resolve_repo_pathspecs(cwd, paths, toplevel=toplevel)`: None where
/// `cwd` is None or, with no `toplevel` given, `repo_toplevel(cwd)`
/// answers None; else [`anchor_paths`]' list, empty where nothing
/// anchors here.
pub fn resolve_repo_pathspecs<'p, F: Fs + ?Sized>(
    runner: &mut OriginRunner<'_>,
    git_reads: &mut dyn Reads,
    reads: &mut PathReads<'_, '_, F>,
    cwd: Option<&[u8]>,
    paths: impl IntoIterator<Item = Option<&'p [u32]>>,
    toplevel: Option<&[u32]>,
) -> Result<Option<Vec<PyStr>>, Error> {
    let Some(cwd) = cwd else { return Ok(None) };
    let found;
    let toplevel = match toplevel {
        Some(given) => given,
        None => match repo_toplevel(runner, git_reads, Some(cwd))? {
            Some(top) => {
                found = top;
                &found
            }
            None => return Ok(None),
        },
    };
    anchor_paths(reads, paths, toplevel).map(Some)
}

/// The keys the patch stream pins with `-c`, each against a setting that
/// would reshape a header or a hunk the claim parser reads.
pub const PATCH_PINS: [&str; 6] = [
    "diff.noprefix=false",
    "diff.srcPrefix=a/",
    "diff.dstPrefix=b/",
    "diff.mnemonicPrefix=false",
    "core.quotePath=false",
    "diff.interHunkContext=0",
];

/// `commit_patch_stream`'s git arguments, in the reference's order: the
/// pins, `AS_STORED_PATHS`, `log`, `AS_STORED_DIFF` and the flags that
/// read exactly the named commits as text with no program the
/// configuration names, `--format=<COMMIT_MARK>%H`, and `--stdin`.
pub fn patch_stream_args() -> Vec<PyStr> {
    let mark = char::from_u32(COMMIT_MARK).unwrap_or('\u{1}');
    let format = format!("--format={mark}%H");
    let mut out: Vec<PyStr> = Vec::new();
    for pin in PATCH_PINS {
        out.extend([cps("-c"), cps(pin)]);
    }
    out.extend(AS_STORED_PATHS.iter().map(|w| cps(w)));
    out.push(cps("log"));
    out.extend(AS_STORED_DIFF.iter().map(|w| cps(w)));
    let flags = ["--no-walk=unsorted", "-p", "--no-color", "--no-textconv"];
    out.extend(flags.iter().map(|w| cps(w)));
    out.extend([
        cps("--no-ext-diff"),
        cps("-U0"),
        cps(&format),
        cps("--stdin"),
    ]);
    out
}

/// `commit_patch_stream(cwd, shas, pathspecs, toplevel=toplevel)`: None
/// where `cwd` is None, `shas` or `pathspecs` is empty, more than
/// [`MAX_PATCH_STREAM_COMMITS`] are named, no root is found,
/// `log_stdin` cannot carry them or git fails; else git's stream as
/// `_git` trims it (an empty one is an answer), its headers dequoted.
pub fn commit_patch_stream(
    runner: &mut OriginRunner<'_>,
    git_reads: &mut dyn Reads,
    cwd: Option<&[u8]>,
    shas: &[PyStr],
    pathspecs: &[PyStr],
    toplevel: Option<&[u32]>,
) -> Result<Option<PyStr>, Error> {
    let Some(cwd) = cwd.filter(|_| !shas.is_empty() && !pathspecs.is_empty()) else {
        return Ok(None);
    };
    if shas.len() > MAX_PATCH_STREAM_COMMITS {
        return Ok(None);
    }
    let found;
    let toplevel = match toplevel {
        Some(given) => given,
        None => match repo_toplevel(runner, git_reads, Some(cwd))? {
            Some(top) => {
                found = top;
                &found
            }
            None => return Ok(None),
        },
    };
    let Some(stdin) = log_stdin(shas, pathspecs) else {
        return Ok(None);
    };
    let encoding = match git_reads.flavour() {
        Flavour::Posix => FsEncoding::SurrogateEscape,
        Flavour::Windows => FsEncoding::SurrogatePass,
    };
    let at = fsencode_as(toplevel, encoding).ok_or(origin_git::Error::UnicodeEncode)?;
    let options = Output {
        timeout: 5.0,
        empty_ok: true,
        stdin: Some(&stdin),
        ..Output::default()
    };
    let Some(raw) = runner.output(&at, &patch_stream_args(), options)? else {
        return Ok(None);
    };
    dequote_patch_headers(&raw)
        .map(Some)
        .map_err(Error::Unquote)
}
