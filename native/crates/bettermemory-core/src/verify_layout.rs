//! `verify_layout.py` whole (see the README's "The spellings a claim's
//! path is read under and the literal floor"):
//!
//! - [`literal_floor`] (reference lines 29-108): the literal claims'
//!   paths whose binding no patch can address in some version the
//!   window's listing reads, and the commits that touched them, as
//!   `verify::weak::LiteralFloor`;
//! - [`read_blobs`] (`_read_blobs`, 111-148): the local blobs from one
//!   `cat-file --batch`, the framing checked byte for byte;
//! - [`single_line_assignments`] (`_single_line_assignments`, 151-166):
//!   the first single-line, column-zero assignment of each name, read by
//!   `pysyntax` after `ast.parse`'s decoding of bytes ([`decode`]).

use std::collections::{BTreeMap, BTreeSet};

use crate::claims::{path_key, Claim, Kind};
use crate::gitfile_rule::gitdir::Failure;
use crate::origin_dates::{is_full_commit_sha, OriginGit};
use crate::origin_history::{AS_STORED_CONFIG, AS_STORED_ENV};
use crate::origin_patch::{self, held, listed, Effects, Held, MAX_PATCH_STREAM_BYTES};
use crate::origin_reach::repo_toplevel;
use crate::pysyntax::module_expr::{
    parse_module_blocks, parse_module_blocks_refused_at, ExprError,
};
use crate::pysyntax::module_lex::{tokens_before_refusal, Kind as TokKind};
use crate::pyvalue::PyStr;
use crate::symbols::MAX_MODULE_BYTES;
use crate::unicode::cps;
use crate::verify::weak::{LiteralFloor, Place, Set, Spelling};
use crate::verify_spelling::encoded;

/// What `literal_floor` lets out, or where the port does not answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutError {
    /// What `repo_toplevel`, `_listed`, `_held` or the runner lets out.
    Patch(origin_patch::Error),
    /// What `gitfile_rule.discovery_refusal` raises: ValueError (a NUL in
    /// the root), an OSError, or git's walk unsettled.
    Discovery(Failure),
    /// `ast.parse`'s MemoryError (the parser's stack), which the
    /// reference does not catch.
    MemoryError,
    /// Not answered here (a gap, never an answer): the discovery rule
    /// under the Windows flavour, a coding cookie naming a codec other
    /// than UTF-8 or Latin-1, or a parse `pysyntax` declines.
    NotPorted,
}

impl From<origin_patch::Error> for LayoutError {
    fn from(error: origin_patch::Error) -> LayoutError {
        LayoutError::Patch(error)
    }
}

impl From<crate::origin_reach::Error> for LayoutError {
    fn from(error: crate::origin_reach::Error) -> LayoutError {
        LayoutError::Patch(error.into())
    }
}

impl From<crate::origin_git::Error> for LayoutError {
    fn from(error: crate::origin_git::Error) -> LayoutError {
        LayoutError::Patch(error.into())
    }
}

/// `gitfile_rule.discovery_refusal(os.fspath(root)) is not None`, given
/// the root as code points.
pub type DiscoveryRefused<'a> = &'a mut dyn FnMut(&[u32]) -> Result<bool, Failure>;

/// `literal_floor(cwd, shas, specs, pathspecs, claims, spell, toplevel=)`.
/// None where no root is found or the window is not listed.
#[allow(clippy::too_many_arguments)]
pub fn literal_floor(
    fx: &mut Effects<'_, '_>,
    discovery_refused: DiscoveryRefused<'_>,
    at: Place<'_>,
    shas: &[PyStr],
    specs: &[PyStr],
    pathspecs: &[PyStr],
    claims: &[Claim],
    spell: &dyn Spelling,
) -> Result<Option<LiteralFloor>, LayoutError> {
    let governed: BTreeSet<PyStr> = specs.iter().map(|path| path_key(path)).collect();
    let mut wanted: BTreeMap<PyStr, BTreeSet<PyStr>> = BTreeMap::new();
    for claim in claims {
        if claim.kind == Kind::Literal && governed.contains(&path_key(&claim.rel_path)) {
            for name in spell.of(&claim.rel_path) {
                wanted.entry(name).or_default().insert(claim.name.clone());
            }
        }
    }
    if wanted.is_empty() {
        return Ok(Some(LiteralFloor::default()));
    }
    let flavour = fx.git_reads.flavour();
    let root = match at.toplevel {
        Some(given) => given.to_vec(),
        None => {
            let cwd = encoded(flavour, at.cwd)?;
            match repo_toplevel(fx.runner, fx.git_reads, Some(&cwd))? {
                Some(found) => found,
                None => return Ok(None),
            }
        }
    };
    let Some(listing) = listed(fx, &root, shas, pathspecs)? else {
        return Ok(None);
    };
    let (changes, listed_held) = &*listing;
    let mut by_path: BTreeMap<&PyStr, BTreeSet<PyStr>> =
        wanted.keys().map(|path| (path, BTreeSet::new())).collect();
    let mut blocked = Set::new();
    for change in changes.values().flatten() {
        if let Some(blobs) = by_path.get_mut(&change.path) {
            blobs.extend(change.blobs.iter().cloned());
            if change.status == cps("T") {
                blocked.insert(change.path.clone());
            }
        }
    }
    let missing: BTreeSet<&PyStr> = by_path
        .values()
        .flatten()
        .filter(|blob| !listed_held.contains_key(*blob))
        .collect();
    let mut sizes: Held = listed_held.clone();
    if !missing.is_empty() {
        // A loose object can arrive without moving the listing's memo key.
        if let Some(found) = held(fx.runner, flavour, &root, missing)? {
            sizes.extend(found);
        }
    }
    let bound = u128::from(MAX_MODULE_BYTES);
    for (path, blobs) in &by_path {
        if blobs.is_empty()
            || blobs
                .iter()
                .any(|blob| sizes.get(blob).is_none_or(|&size| size > bound))
        {
            blocked.insert((*path).clone());
        }
        if blobs.iter().any(|blob| !sizes.contains_key(blob)) {
            fx.runner.note_failed();
        }
    }
    let mut asked: BTreeSet<PyStr> = by_path
        .iter()
        .filter(|(path, _)| !blocked.contains(**path))
        .flat_map(|(_, blobs)| blobs.iter().cloned())
        .collect();
    // Every asked size is at most `MAX_MODULE_BYTES`: the sum cannot wrap.
    let total = asked
        .iter()
        .fold(0u128, |sum, blob| sum.saturating_add(sizes[blob]));
    if total > MAX_PATCH_STREAM_BYTES {
        blocked.extend(wanted.keys().cloned());
        asked.clear();
    }
    let sources = if asked.is_empty() {
        Some(BTreeMap::new())
    } else {
        read_blobs(fx, discovery_refused, &root, &asked, &sizes)?
    };
    let sources = sources.unwrap_or_else(|| {
        blocked.extend(wanted.keys().cloned());
        BTreeMap::new()
    });
    let mut layouts = BTreeMap::new();
    for (blob, source) in &sources {
        layouts.insert(blob, single_line_assignments(source)?);
    }
    for (path, blobs) in &by_path {
        if !blocked.contains(*path)
            && blobs
                .iter()
                .any(|blob| !wanted[*path].is_subset(&layouts[blob]))
        {
            blocked.insert((*path).clone());
        }
    }
    let commits = changes
        .iter()
        .filter(|(_, found)| found.iter().any(|c| blocked.contains(&c.path)))
        .map(|(sha, _)| sha.clone())
        .collect();
    let listed_paths = changes.values().flatten().map(|c| c.path.clone()).collect();
    Ok(Some(LiteralFloor {
        paths: blocked,
        commits,
        listed: listed_paths,
    }))
}

/// `_read_blobs(root, blobs, held)`: each blob's bytes from one `git
/// cat-file --batch` over the blobs in sorted order, each framed as
/// `<name> blob <size>\n<bytes>\n` with the held size, and nothing after
/// the last. None (a failure noted where git answered) where discovery
/// refuses the root, a name is not a full hash, git does not answer or
/// exits nonzero, or the framing breaks.
pub fn read_blobs(
    fx: &mut Effects<'_, '_>,
    discovery_refused: DiscoveryRefused<'_>,
    root: &[u32],
    blobs: &BTreeSet<PyStr>,
    sizes: &Held,
) -> Result<Option<BTreeMap<PyStr, Vec<u8>>>, LayoutError> {
    let refused = match discovery_refused(root) {
        Ok(refused) => refused,
        Err(Failure::NotPorted) => return Err(LayoutError::NotPorted),
        Err(failure) => return Err(LayoutError::Discovery(failure)),
    };
    if refused || !blobs.iter().all(|name| is_full_commit_sha(name)) {
        fx.runner.note_failed();
        return Ok(None);
    }
    // A full hash is ASCII.
    let mut stdin = Vec::new();
    for name in blobs {
        stdin.extend(name.iter().map(|&c| c as u8));
        stdin.push(b'\n');
    }
    let mut args: Vec<PyStr> = AS_STORED_CONFIG.iter().map(|w| cps(w)).collect();
    args.push(cps("cat-file"));
    args.push(cps("--batch"));
    let env: Vec<(PyStr, PyStr)> = AS_STORED_ENV
        .iter()
        .map(|(key, value)| (cps(key), cps(value)))
        .collect();
    let at = encoded(fx.git_reads.flavour(), root)?;
    let Some(done) = fx.runner.run_bytes(&at, &args, &env, 5.0, Some(&stdin))? else {
        return Ok(None);
    };
    let raw = match done.stdout {
        crate::git_run::Out::Bytes(raw) if done.returncode == 0 => raw,
        _ => {
            fx.runner.note_failed();
            return Ok(None);
        }
    };
    let mut found = BTreeMap::new();
    let mut offset = 0usize;
    for name in blobs {
        let size = sizes[name];
        let mut header: Vec<u8> = name.iter().map(|&c| c as u8).collect();
        header.extend_from_slice(format!(" blob {size}\n").as_bytes());
        if !raw[offset..].starts_with(&header) {
            break;
        }
        let start = offset + header.len();
        let Some(end) = usize::try_from(size)
            .ok()
            .and_then(|n| start.checked_add(n))
        else {
            break;
        };
        if raw.get(end) != Some(&b'\n') {
            break;
        }
        found.insert(name.clone(), raw[start..end].to_vec());
        offset = end + 1;
    }
    if found.len() != blobs.len() || offset != raw.len() {
        fx.runner.note_failed();
        return Ok(None);
    }
    Ok(Some(found))
}

/// `_single_line_assignments(source)`: the names whose first assignment
/// among the module's statements (`x = ...`, one Name target) starts at
/// column zero and ends on its first line. The empty set where
/// `ast.parse` raises SyntaxError, ValueError or RecursionError; its
/// MemoryError passes out.
pub fn single_line_assignments(source: &[u8]) -> Result<BTreeSet<PyStr>, LayoutError> {
    let (text, replaced) = match decode(source) {
        Decoded::Text(text, replaced) => (text, replaced),
        Decoded::Syntax => return Ok(BTreeSet::new()),
        Decoded::NotPorted => return Err(LayoutError::NotPorted),
    };
    if let Some(cut) = first_outside_comments(&text, &replaced) {
        // The undecodable token is a SyntaxError where the parser asks
        // for it, unless the parser's stack runs out first.
        return match parse_module_blocks_refused_at(&text, cut) {
            ExprError::Refused("stack") => Err(LayoutError::MemoryError),
            ExprError::Refused(_) => Ok(BTreeSet::new()),
            ExprError::Declined(_) => Err(LayoutError::NotPorted),
        };
    }
    let tree = match parse_module_blocks(&text) {
        Ok(tree) => tree,
        Err(ExprError::Refused("stack")) => return Err(LayoutError::MemoryError),
        Err(ExprError::Refused(_)) | Err(ExprError::Declined("second pass")) => {
            return Ok(BTreeSet::new())
        }
        Err(ExprError::Declined(_)) => return Err(LayoutError::NotPorted),
    };
    let mut found = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for &n in &tree.body {
        let node = &tree.nodes[n as usize];
        let kids = tree.kids(n);
        if node.kind != "Assign" || kids.len() != 2 {
            continue;
        }
        let target = &tree.nodes[kids[0] as usize];
        let (true, Some(name)) = (target.kind == "Name", &target.name) else {
            continue;
        };
        if seen.insert(name.to_vec()) {
            let (start, end) = (node.start as usize, node.end as usize);
            let column_zero = start == 0 || text[start - 1] == 10;
            if column_zero && !text[start..end].contains(&10) {
                found.insert(name.to_vec());
            }
        }
    }
    Ok(found)
}

/// The first offset that lies inside no comment of the module's tokens
/// (those read before the tokenizer refuses, where it does). The offsets
/// and the comments both run in increasing order, so one walk over the
/// two answers.
fn first_outside_comments(text: &[u32], offsets: &[usize]) -> Option<usize> {
    if offsets.is_empty() {
        return None;
    }
    let (module, _) = tokens_before_refusal(text, None);
    let mut comments = module
        .tokens
        .iter()
        .filter(|t| t.kind == TokKind::Comment)
        .map(|t| (t.start, t.end))
        .peekable();
    offsets.iter().copied().find(|&at| {
        while comments.next_if(|&(_, end)| end <= at).is_some() {}
        comments.peek().is_none_or(|&(start, _)| start > at)
    })
}

/// What `ast.parse` makes of a module's bytes before it tokenizes them.
#[derive(Debug, PartialEq, Eq)]
pub enum Decoded {
    /// The text, line ends folded to LF and a final LF added, and the
    /// offsets where an undecodable run of UTF-8 stands as U+FFFD (the
    /// tokenizer reads none inside a comment).
    Text(Vec<u32>, Vec<usize>),
    /// SyntaxError: a NUL, a BOM with a cookie other than UTF-8, bytes a
    /// cookie's codec does not read.
    Syntax,
    /// A cookie naming a codec other than UTF-8 or Latin-1 (or no codec).
    NotPorted,
}

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// `ast.parse(source)`'s decoding of bytes: `_PyTokenizer_translate_newlines`
/// (CR and CRLF to LF, a final LF), `check_bom`, and `check_coding_spec`
/// on line 1 and, where line 1 holds nothing but blanks and a comment,
/// line 2, as `decode_str` reads them.
pub fn decode(source: &[u8]) -> Decoded {
    if source.contains(&0) {
        return Decoded::Syntax;
    }
    let mut folded = Vec::with_capacity(source.len() + 1);
    let mut bytes = source.iter().peekable();
    while let Some(&b) = bytes.next() {
        if b == b'\r' {
            bytes.next_if_eq(&&b'\n');
            folded.push(b'\n');
        } else {
            folded.push(b);
        }
    }
    if folded.last().is_some_and(|&b| b != b'\n') {
        folded.push(b'\n');
    }
    let bom = folded.starts_with(UTF8_BOM);
    let body = if bom { &folded[3..] } else { &folded[..] };
    let mut ends = body
        .iter()
        .enumerate()
        .filter(|(_, &b)| b == b'\n')
        .map(|(i, _)| i);
    let spec = match (ends.next(), ends.next()) {
        (None, _) => None,
        (Some(first), second) => coding_spec(body, 0, first).or_else(|| {
            let blank = body[..first]
                .iter()
                .take_while(|&&b| b != b'#' && b != b'\r')
                .all(|b| b" \t\x0c".contains(b));
            match second {
                Some(second) if blank => coding_spec(body, first + 1, second - first),
                _ => None,
            }
        }),
    };
    let strict = match spec.as_deref() {
        None | Some(b"utf-8") => false,
        Some(_) if bom => return Decoded::Syntax,
        Some(name) => match codec(name) {
            Some(Codec::Latin1) => {
                return Decoded::Text(body.iter().map(|&b| u32::from(b)).collect(), Vec::new())
            }
            Some(Codec::Utf8) => true,
            None => return Decoded::NotPorted,
        },
    };
    if strict {
        // `translate_into_utf8`: the whole source through the codec.
        return match std::str::from_utf8(body) {
            Ok(text) => Decoded::Text(text.chars().map(u32::from).collect(), Vec::new()),
            Err(_) => Decoded::Syntax,
        };
    }
    let mut text = Vec::with_capacity(body.len());
    let mut replaced = Vec::new();
    for chunk in body.utf8_chunks() {
        text.extend(chunk.valid().chars().map(u32::from));
        if !chunk.invalid().is_empty() {
            replaced.push(text.len());
            text.push(0xFFFD);
        }
    }
    Decoded::Text(text, replaced)
}

/// `get_coding_spec` over `size` bytes of `buf` from `start`, the name
/// through `get_normal_name`: the cookie must stand in a comment that
/// is all the line holds.
fn coding_spec(buf: &[u8], start: usize, size: usize) -> Option<Vec<u8>> {
    let s = &buf[start..];
    let last = size.checked_sub(6)?;
    let mut i = 0;
    while i < last {
        if s[i] == b'#' {
            break;
        }
        if !b" \t\x0c".contains(&s[i]) {
            return None;
        }
        i += 1;
    }
    while i < last {
        if &s[i..i + 6] == b"coding" && matches!(s[i + 6], b':' | b'=') {
            let mut t = i + 7;
            while matches!(s.get(t), Some(b' ' | b'\t')) {
                t += 1;
            }
            let begin = t;
            while s
                .get(t)
                .is_some_and(|&c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            {
                t += 1;
            }
            if begin < t {
                return Some(normal_name(&s[begin..t]));
            }
        }
        i += 1;
    }
    None
}

/// `get_normal_name`: `utf-8` and `iso-8859-1` for their spellings
/// (the first twelve characters, `_` read as `-`, lowered), else the
/// name as written.
fn normal_name(name: &[u8]) -> Vec<u8> {
    let head: Vec<u8> = name
        .iter()
        .take(12)
        .map(|&c| {
            if c == b'_' {
                b'-'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    let utf8 = head == b"utf-8" || head.starts_with(b"utf-8-");
    let latin1 = [&b"latin-1"[..], b"iso-8859-1", b"iso-latin-1"].contains(&&head[..])
        || [&b"latin-1-"[..], b"iso-8859-1-", b"iso-latin-1-"]
            .iter()
            .any(|p| head.starts_with(p));
    if utf8 {
        b"utf-8".to_vec()
    } else if latin1 {
        b"iso-8859-1".to_vec()
    } else {
        name.to_vec()
    }
}

/// A codec this port decodes with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Codec {
    Utf8,
    Latin1,
}

/// The keys of `encodings.aliases.aliases` (CPython 3.13.13,
/// `Lib/encodings/aliases.py`) whose codec is `utf_8` or `latin_1`.
const ALIASES: [(&[u8], Codec); 18] = [
    (b"cp65001", Codec::Utf8),
    (b"u8", Codec::Utf8),
    (b"utf", Codec::Utf8),
    (b"utf8", Codec::Utf8),
    (b"utf8_ucs2", Codec::Utf8),
    (b"utf8_ucs4", Codec::Utf8),
    (b"8859", Codec::Latin1),
    (b"cp819", Codec::Latin1),
    (b"csisolatin1", Codec::Latin1),
    (b"ibm819", Codec::Latin1),
    (b"iso8859", Codec::Latin1),
    (b"iso8859_1", Codec::Latin1),
    (b"iso_8859_1", Codec::Latin1),
    (b"iso_8859_1_1987", Codec::Latin1),
    (b"iso_ir_100", Codec::Latin1),
    (b"l1", Codec::Latin1),
    (b"latin", Codec::Latin1),
    (b"latin1", Codec::Latin1),
];

/// The codec `codecs.lookup(name)` finds, where it is UTF-8 or Latin-1:
/// the name lowered (`normalizestring`), then `encodings.search_function`:
/// `normalize_encoding` (each run of characters other than ASCII letters,
/// digits and `.` between two kept ones made one `_`), the alias of that
/// or of it with `.` read as `_`, then the module of the alias or of the
/// name itself, a module name holding `.` skipped. None for any other
/// codec or none.
fn codec(name: &[u8]) -> Option<Codec> {
    let mut norm: Vec<u8> = Vec::with_capacity(name.len());
    let mut punct = false;
    for &c in name {
        if c.is_ascii_alphanumeric() || c == b'.' {
            if punct && !norm.is_empty() {
                norm.push(b'_');
            }
            norm.push(c.to_ascii_lowercase());
            punct = false;
        } else {
            punct = true;
        }
    }
    let dotted: Vec<u8> = norm
        .iter()
        .map(|&c| if c == b'.' { b'_' } else { c })
        .collect();
    let alias = |key: &[u8]| ALIASES.iter().find(|(k, _)| *k == key).map(|&(_, c)| c);
    if let Some(found) = alias(&norm).or_else(|| alias(&dotted)) {
        return Some(found);
    }
    match &norm[..] {
        b"utf_8" => Some(Codec::Utf8),
        b"latin_1" => Some(Codec::Latin1),
        _ => None,
    }
}
