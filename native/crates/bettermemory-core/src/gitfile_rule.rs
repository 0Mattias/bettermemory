//! The rule a `.git` entry is followed by (`gitfile_rule.py`), unit 1:
//! the leaves every later unit reads through (native/README.md, "The rule
//! a .git entry is followed by").
//!
//! - the bounds (`_GITFILE_LIMIT`, `_REF_LIMIT`, `_READ_CHUNK`,
//!   `_HEADREF_READ`, `_SPACE`) and `_HEX_PREFIX` ([`headref_content`]);
//! - what a `gitdir:` file's bytes name ([`parse_gitfile`], lines
//!   100-114), read through [`Fs`] ([`gitfile_target`], 90-97), and a small
//!   text file's content ([`small_text`], 117-127);
//! - a repository's format from its config's bytes ([`format`]:
//!   `object_format` 398-419, `_judge_format` 422-515 with `_take`,
//!   `_dies` and `_extension_reads`), the git on PATH taken as data;
//! - the probe's reading of an error as nothing at a path ([`probe`],
//!   `_location_probe.py` 60-106);
//! - the bounded reads ([`bounded`], `location_reads.py`), the time bound
//!   arriving as data;
//! - the host's `os.path` for the parse, as data ([`hostpath`]).
//!
//! No clock, timer or thread decides an answer here, and every file is
//! read through [`Fs`].
//!
//! The later units are modules of this one: git's reading of a git
//! directory ([`gitdir`]) and the identity helpers ([`identity`]), the
//! format from files and the trust of a `commondir` ([`trust`]), the pin
//! records and the follow ([`follow`]), the judge and discovery
//! ([`discovery`]). With them the module is whole on POSIX.

pub mod bounded;
pub mod discovery;
pub mod follow;
pub mod format;
pub mod gitdir;
pub mod hostpath;
pub mod identity;
pub mod probe;
pub mod trust;

use crate::fsdata::{read_leading, Flavour, Fs, PyErr};

use gitdir::{Ctx, Failure};

/// `_GITFILE_LIMIT`: git refuses a `.git` file over 1 MiB.
pub const GITFILE_LIMIT: usize = 1 << 20;
/// `_REF_LIMIT`: a ref file or a `commondir` file's bound.
pub const REF_LIMIT: usize = 1 << 16;
/// `_READ_CHUNK`: the size of each read of a bounded file.
pub const READ_CHUNK: usize = 1 << 16;
/// `_HEADREF_READ`: git's `validate_headref` reads 255 bytes of HEAD.
pub const HEADREF_READ: usize = 255;
/// `_SPACE`: git's `isspace` (space, tab, LF, CR).
pub const SPACE: &[u8] = b" \t\n\r";

/// `_headref_content`: git's `validate_headref` of a HEAD whose leading
/// bytes are `content` (255 of them read): a `ref:` line naming something
/// under `refs/`, or 40 hex digits of either case (`_HEX_PREFIX`).
pub fn headref_content(content: &[u8]) -> bool {
    let content = &content[..content.len().min(HEADREF_READ)];
    if let Some(rest) = content.strip_prefix(b"ref:") {
        let start = rest
            .iter()
            .position(|b| !SPACE.contains(b))
            .unwrap_or(rest.len());
        if rest[start..].starts_with(b"refs/") {
            return true;
        }
    }
    content.len() >= 40 && content[..40].iter().all(u8::is_ascii_hexdigit)
}

/// `str.strip()` with no argument: Python's whitespace (`str.isspace`) off
/// both ends.
fn py_strip(text: &str) -> &str {
    text.trim_matches(|c: char| crate::unicode::is_space(c as u32))
}

/// `data.decode("utf-8", errors="replace").strip()`.
pub(crate) fn stripped_text(data: &[u8]) -> String {
    py_strip(&String::from_utf8_lossy(data)).to_owned()
}

/// `gitfile_path(data)`: the path a `.git` file names, all after
/// `gitdir: ` but the line's end; None where git takes it for no such file.
pub(crate) fn gitfile_path(data: &[u8]) -> Option<&[u8]> {
    if data.len() > GITFILE_LIMIT {
        return None;
    }
    let end = data.iter().rposition(|b| !b"\r\n".contains(b))? + 1;
    let path = data[..end].strip_prefix(b"gitdir: ")?;
    (!path.is_empty() && !path.contains(&0)).then_some(path)
}

/// `_path_text(data)`, the path left as its bytes: None on Windows for one
/// that is no UTF-8 (`os.fsdecode` raises there). A lone surrogate's
/// spelling, which Windows decodes, is None here too.
fn path_text(data: &[u8], flavour: Flavour) -> Option<&[u8]> {
    (flavour == Flavour::Posix || std::str::from_utf8(data).is_ok()).then_some(data)
}

/// `_parse_gitfile(data, dotgit)`: the directory the bytes `data` of the
/// `.git` file `dotgit` name ([`gitfile_path`]), taken from the file's
/// folder when relative and normalized by the host's `os.path`
/// (`flavour`); None where they are not such a file.
pub fn parse_gitfile(data: &[u8], dotgit: &[u8], flavour: Flavour) -> Option<Vec<u8>> {
    let target = path_text(gitfile_path(data)?, flavour)?;
    let joined = if hostpath::isabs(flavour, target) {
        target.to_vec()
    } else {
        hostpath::join(flavour, &hostpath::dirname(flavour, dotgit), target)
    };
    Some(hostpath::normpath(flavour, &joined))
}

/// What `_fsutil.read_leading(path, _GITFILE_LIMIT)` reads
/// ([`read_leading`]), or None where it raises an OSError (a ValueError
/// rises: [`Failure::Value`]) and where the file is longer than
/// [`GITFILE_LIMIT`].
///
/// The path goes through [`Ctx::at`]: a relative one is taken from the
/// context's working directory, never the process's own (declined on the
/// Windows flavour).
fn read_small<F: Fs + ?Sized>(ctx: &Ctx<'_, F>, path: &[u8]) -> Result<Option<Vec<u8>>, Failure> {
    match read_leading(ctx.fs, &ctx.at(path)?, GITFILE_LIMIT) {
        // `open` raises ValueError (a NUL in the path), which neither
        // `_gitfile_target` nor `_small_text` catches: it rises.
        Err(PyErr::Value) => Err(Failure::Value),
        Err(_) => Ok(None),
        Ok(data) => Ok((data.len() <= GITFILE_LIMIT).then_some(data)),
    }
}

/// `_gitfile_target(dotgit)`: the directory the `gitdir:` file `dotgit`
/// names ([`parse_gitfile`]), or None where it cannot be read or names
/// none.
pub fn gitfile_target<F: Fs + ?Sized>(
    ctx: &Ctx<'_, F>,
    dotgit: &[u8],
) -> Result<Option<Vec<u8>>, Failure> {
    Ok(read_small(ctx, dotgit)?.and_then(|data| parse_gitfile(&data, dotgit, ctx.flavour)))
}

/// `_small_text(path)`: the path a small file of git's holds, `bytes.strip`
/// at both ends; None where it cannot be read or holds more than
/// [`GITFILE_LIMIT`] bytes.
pub fn small_text<F: Fs + ?Sized>(
    ctx: &Ctx<'_, F>,
    path: &[u8],
) -> Result<Option<Vec<u8>>, Failure> {
    let kept = |b: &u8| !b" \t\n\r\x0b\x0c".contains(b);
    Ok(read_small(ctx, path)?.and_then(|data| {
        let text = match (data.iter().position(kept), data.iter().rposition(kept)) {
            (Some(from), Some(to)) => &data[from..=to],
            _ => &[],
        };
        path_text(text, ctx.flavour).map(<[u8]>::to_vec)
    }))
}
