//! `recall_brief.py`'s orphan notice (recall_brief-3, lines 458-518):
//! `_NOTICE_PATH_CHARS`, `_home_as_tilde`, `_notice_path`,
//! `_down_command` and `orphan_notice`.
//!
//! The notice is text the model and the owner read at the head of the
//! session brief (T2): reproduced exactly. The store's connection and
//! path, the file system `Path.resolve` walks, the working directory, the
//! `HOME` variable and the user table's home of the process's user are
//! arguments. `shlex.quote`'s `_find_unsafe`
//! (`re.compile(r'[^\w@%+=:,./-]', re.ASCII).search`) is matched by hand
//! over its ASCII class, since the engine refuses `re.ASCII` by name
//! (README, \"Unit recall_brief-3\").

use std::path::Path;

use rusqlite::Connection;

use crate::commit_anchors::{expanduser, PathHost};
use crate::fsdata::realpath::{realpath, Unresolved};
use crate::fsdata::{Flavour, Fs};
use crate::fsutil::fsdecode;
use crate::gitfile_rule::follow::fsencode;
use crate::gitsystem::record::surrogateescape;
use crate::pyvalue::PyStr;
use crate::recall_prompt::PyException;
use crate::store::create::store_orphans;
use crate::store::versions::path_text;
use crate::store::StoreError;
use crate::verify_anchoring::attest::pure_text;
use crate::verify_candidates::scan::UserHome;

/// `_NOTICE_PATH_CHARS` (460): the most code points a path in the notice
/// takes; a longer one keeps its two ends.
pub const NOTICE_PATH_CHARS: usize = 200;
/// `shlex._find_unsafe`'s pattern, compiled with `re.ASCII`.
pub const UNSAFE_PATTERN: &str = r"[^\w@%+=:,./-]";

const SLASH: u32 = b'/' as u32;
const TILDE: u32 = b'~' as u32;
const QUOTE: u32 = b'\'' as u32;

/// What `orphan_notice` raises.
#[derive(Debug)]
pub enum OrphanError {
    /// `Store.store_orphans`'s raise, passed up.
    Store(StoreError),
    /// RuntimeError (`Path.home` with no home), the ValueError of a path
    /// `realpath` refuses, or `NotPorted` (the Windows flavour).
    Raised(PyException),
}

fn raise(class: &str, message: &str) -> PyException {
    PyException {
        class: class.into(),
        message: message.chars().map(u32::from).collect(),
    }
}

/// `str(Path(text))` of a POSIX text.
fn pure(text: &[u32]) -> PyStr {
    pure_text(Flavour::Posix, text).unwrap_or_else(|_| text.to_vec())
}

/// The effects the notice reads.
pub struct NoticeHost<'a, F: Fs + ?Sized> {
    pub fs: &'a F,
    pub flavour: Flavour,
    /// `os.getcwd()`, for a relative store path's `resolve`.
    pub cwd: &'a [u8],
    /// `HOME`, None where it is unset.
    pub home: Option<&'a [u32]>,
    /// `pwd.getpwuid(os.getuid()).pw_dir`, None for its KeyError; asked
    /// only with `HOME` unset.
    pub own_home: &'a mut dyn FnMut() -> Option<PyStr>,
}

impl<F: Fs + ?Sized> NoticeHost<'_, F> {
    /// `str(Path.home())` (3.13: `Path("~").expanduser()`).
    pub fn path_home(&mut self) -> Result<PyStr, PyException> {
        let host = PathHost {
            nt: self.flavour == Flavour::Windows,
            cwd: Ok(Vec::new()),
        };
        let own;
        let home = match self.home {
            Some(h) => Some(h),
            None => {
                own = (self.own_home)();
                own.as_deref()
            }
        };
        match expanduser(&[TILDE], &host, home, &mut |_| UserHome::Unknown) {
            Ok(h) if h.first() == Some(&TILDE) => {
                Err(raise("RuntimeError", "Could not determine home directory."))
            }
            Ok(h) => Ok(pure(&h)),
            Err(_) => Err(raise("NotPorted", "ntpath.expanduser")),
        }
    }
}

/// `_home_as_tilde` (463-471) of `shown` (`str(path)`) against `home`
/// (`str(Path.home())`), POSIX separators.
///
/// Stated difference D2: a home of slashes only (`//`) is guarded as `/`
/// is; the reference strips it to the empty text and reads every
/// absolute path as under it.
pub fn home_as_tilde(shown: &[u32], home: &[u32]) -> PyStr {
    let end = home.iter().rposition(|&c| c != SLASH).map_or(0, |k| k + 1);
    if end == 0 {
        return shown.to_vec();
    }
    let under =
        shown == home || (shown.len() > end && shown[..end] == home[..end] && shown[end] == SLASH);
    if !under {
        return shown.to_vec();
    }
    let mut out = vec![TILDE];
    out.extend_from_slice(&shown[end..]);
    out
}

/// `_notice_path` (474-481) past `_home_as_tilde`: a text longer than
/// `NOTICE_PATH_CHARS` keeps `(200 - 3) // 2` code points of each end.
pub fn notice_path(shown: &[u32]) -> PyStr {
    if shown.len() <= NOTICE_PATH_CHARS {
        return shown.to_vec();
    }
    let half = (NOTICE_PATH_CHARS - 3) / 2;
    let mut out = shown[..half].to_vec();
    out.extend([0x2E; 3]);
    out.extend_from_slice(&shown[shown.len() - half..]);
    out
}

/// `_find_unsafe(text) is not None`: a code point outside `\w` under
/// `re.ASCII` (`[0-9A-Za-z_]`) and `@%+=:,./-`.
pub fn unsafe_for_shell(text: &[u32]) -> bool {
    text.iter().any(|&c| {
        !(c < 0x80 && {
            let b = c as u8;
            b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b)
        })
    })
}

/// `shlex.quote(text)`.
pub fn shlex_quote(text: &[u32]) -> PyStr {
    if text.is_empty() {
        return vec![QUOTE, QUOTE];
    }
    if !unsafe_for_shell(text) {
        return text.to_vec();
    }
    let mut out = vec![QUOTE];
    for &c in text {
        if c == QUOTE {
            out.extend("'\"'\"'".chars().map(u32::from));
        } else {
            out.push(c);
        }
    }
    out.push(QUOTE);
    out
}

/// `_down_command` (484-494) past the resolve: the store's folder, home
/// as `~`, quoted.
pub fn down_command(directory: &[u32]) -> PyStr {
    let mut out: PyStr = "BETTERMEMORY_DIR=".chars().map(u32::from).collect();
    out.extend(shlex_quote(directory));
    out.extend(" bettermemory down".chars().map(u32::from));
    out
}

/// `(str(path.parent), path.name)` of a POSIX path as `str(Path)` spells
/// it: the root and `.` are their own parents.
fn parent_and_name(path: &[u32]) -> (&[u32], &[u32]) {
    let lead = path.iter().take_while(|&&c| c == SLASH).count();
    match path.iter().rposition(|&c| c == SLASH) {
        Some(i) if i >= lead => (&path[..i], &path[i + 1..]),
        _ if lead > 0 => (&path[..lead], &path[lead..]),
        _ if path == [0x2E] => (path, &[]),
        _ => (&[0x2E], path),
    }
}

/// `store.path.parent.resolve()` as `str`: non-strict `realpath`.
fn resolved_parent<F: Fs + ?Sized>(
    host: &NoticeHost<'_, F>,
    parent: &[u32],
) -> Result<PyStr, PyException> {
    let bytes = fsencode(parent).ok_or_else(|| raise("UnicodeEncodeError", "fsencode"))?;
    match realpath(host.fs, host.flavour, &bytes, host.cwd) {
        Ok(real) => Ok(pure(&surrogateescape(&real))),
        Err(Unresolved::Raised(e)) => Err(raise(e.name(), "realpath")),
        Err(Unresolved::NotPorted) => Err(raise("NotPorted", "ntpath.realpath")),
    }
}

/// `str(Path.home())` for `_home_as_tilde`, or the empty text (no `~`)
/// where there is no home. Stated difference D1: the reference lets
/// `Path.home`'s RuntimeError out of the notice, so the data-loss alarm,
/// which its caller shows whatever else the brief holds, raises instead
/// of showing the path as it is.
fn home_or_none<F: Fs + ?Sized>(host: &mut NoticeHost<'_, F>) -> Result<PyStr, OrphanError> {
    match host.path_home() {
        Ok(home) => Ok(home),
        Err(e) if e.class == "RuntimeError" => Ok(Vec::new()),
        Err(e) => Err(OrphanError::Raised(e)),
    }
}

/// `orphan_notice(store)` (497-518) over the store's connection and the
/// path of its file: empty when `store_orphans` lists none, else the
/// notice naming the newest.
pub fn orphan_notice<F: Fs + ?Sized>(
    conn: &Connection,
    store_path: &Path,
    host: &mut NoticeHost<'_, F>,
) -> Result<PyStr, OrphanError> {
    let orphans = store_orphans(conn, store_path).map_err(OrphanError::Store)?;
    let Some(newest) = orphans.last() else {
        return Ok(Vec::new());
    };
    let path = path_text(store_path);
    let (parent, name) = parent_and_name(&path);
    let directory = resolved_parent(host, parent).map_err(OrphanError::Raised)?;
    let home = home_or_none(host)?;
    let down = down_command(&home_as_tilde(&directory, &home));
    let home = home_or_none(host)?;
    let shown = notice_path(&home_as_tilde(&path, &home));
    let saved = fsdecode(newest.file_name().unwrap_or_default());
    let text = |s: &str| -> PyStr { s.chars().map(u32::from).collect() };
    Ok([
        text("bettermemory: "),
        shown,
        text(" was created fresh after the previous store was lost; that store is saved beside it as "),
        saved,
        text(". To restore it: close every session using bettermemory (Claude Code, Codex, ...), run `"),
        down,
        text("`, move "),
        name.to_vec(),
        text(", "),
        name.to_vec(),
        text("-wal and "),
        name.to_vec(),
        text("-shm there aside (only they hold what was saved since), then copy the saved file to "),
        name.to_vec(),
        text("."),
    ]
    .concat())
}
