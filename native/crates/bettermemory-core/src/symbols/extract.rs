//! `symbols.py`'s parser of citations (unit symbols-1b):
//! `extract_symbol_citations` with `_SYMBOL_IN_MODULE` and
//! `_SUPPRESSING_PROSE` on the regular expression engine, and
//! `check_symbol_citations` taking a body.
//!
//! Both patterns are the reference's own text, built by the engine with
//! the reference's flags; the engine's inventory holds each
//! (`pyre_inventory.jsonl`, and `pyre_unicode.jsonl` for the one that
//! folds case), under the ids of [`PATTERNS`].

use std::sync::LazyLock;

use super::{
    check_symbol_citations, Anchor, Declined, Machine, ModuleNames, SymbolDriftReport,
    FILE_SUFFIXES, MAX_BODY_SCAN_CHARS, MAX_CITATIONS_PER_BODY, MAX_MODULE_PATH_LEN,
    MAX_SYMBOL_LEN,
};
use crate::fsdata::Fs;
use crate::pyre::regex::{CallError, Match, Regex, RegexError};
use crate::pyre::tree::IGNORECASE;
use crate::pyvalue::PyStr;

/// `_SYMBOL_IN_MODULE`: its text and flags. Group 1 is `sym`, group 2
/// `mod`.
pub const SYMBOL_IN_MODULE: (&str, u32) = (
    concat!(
        r"`{1,2}(?P<sym>[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*){0,3})",
        r"(?:\(\))?`{1,2}",
        r"\*{0,2}(?:\s[A-Za-z][A-Za-z-]{1,14}){0,2}\s+in\s+",
        r"`{1,2}(?P<mod>[A-Za-z0-9_.][\w./-]{0,255}\.py)`{1,2}",
    ),
    0,
);

/// `_SUPPRESSING_PROSE`: its text and flags (`re.I`).
pub const SUPPRESSING_PROSE: (&str, u32) = (
    concat!(
        r"\b(?:lived|moved|used\s+to|previously|formerly|no\s+longer|was|were",
        r"|removed|dropped|renamed|once|before|pre-\w+|until|old|former",
        r"|not|never|no|nowhere|isn't|wasn't|doesn't|didn't|instead\s+of",
        r"|rather\s+than|would\s+be|should\s+be|will\s+be|planned|proposed",
        r"|such\s+as|for\s+example|for\s+instance|like|say|imagine|suppose",
        r"|e\.?g\.?|i\.?e\.?)\b",
    ),
    IGNORECASE,
);

/// `_SUPPRESSION_LOOKBACK`: the code points before a citation that the
/// suppressing prose is looked for in, with the citation itself.
pub const SUPPRESSION_LOOKBACK: usize = 60;

/// The two patterns by their inventory ids, in the reference's order.
pub const PATTERNS: [(&str, &str, u32); 2] = [
    ("_SYMBOL_IN_MODULE", SYMBOL_IN_MODULE.0, SYMBOL_IN_MODULE.1),
    (
        "_SUPPRESSING_PROSE",
        SUPPRESSING_PROSE.0,
        SUPPRESSING_PROSE.1,
    ),
];

/// Why the parser answers no value. Neither is reachable from the
/// reference's patterns as the engine builds them; each is a fault inside
/// the port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtractError {
    /// The engine did not build the pattern of this id.
    Pattern(&'static str, RegexError),
    /// A call of the pattern of this id answered no value.
    Call(&'static str, CallError),
}

/// Why `check_symbol_citations` over a body answers no value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BodyError {
    /// The parser's fault.
    Extract(ExtractError),
    /// The checker declined (the Windows flavour's `realpath`).
    Declined(Declined),
}

type Built = LazyLock<Result<Regex, RegexError>>;

static SYMBOL_IN_MODULE_RE: Built =
    LazyLock::new(|| Regex::new_str(SYMBOL_IN_MODULE.0, SYMBOL_IN_MODULE.1));
static SUPPRESSING_PROSE_RE: Built =
    LazyLock::new(|| Regex::new_str(SUPPRESSING_PROSE.0, SUPPRESSING_PROSE.1));

fn built(re: &'static Built, id: &'static str) -> Result<&'static Regex, ExtractError> {
    re.as_ref()
        .map_err(|e| ExtractError::Pattern(id, e.clone()))
}

/// The span of group `g` in code points. A group of a `str` pattern that
/// took part lies inside the text; one that did not reads as empty at 0.
fn span(m: &Match, g: usize) -> (usize, usize) {
    let (a, b) = m.group(g).unwrap_or((0, 0));
    (
        usize::try_from(a).unwrap_or(0),
        usize::try_from(b).unwrap_or(0),
    )
}

/// `symbol.rsplit(".", 1)[-1] in _FILE_SUFFIXES`.
fn ends_in_file_suffix(symbol: &[u32]) -> bool {
    let last = symbol
        .rsplit(|&c| c == u32::from(b'.'))
        .next()
        .unwrap_or(symbol);
    FILE_SUFFIXES
        .iter()
        .any(|suffix| suffix.bytes().map(u32::from).eq(last.iter().copied()))
}

/// `extract_symbol_citations(body)`: the `(symbol, module)` pairs of a
/// body, each once, in the order of their first match, at most
/// [`MAX_CITATIONS_PER_BODY`]. Only the first [`MAX_BODY_SCAN_CHARS`]
/// code points are read.
pub fn extract_symbol_citations(body: &[u32]) -> Result<Vec<(PyStr, PyStr)>, ExtractError> {
    let text = &body[..body.len().min(MAX_BODY_SCAN_CHARS)];
    let citation = built(&SYMBOL_IN_MODULE_RE, PATTERNS[0].0)?;
    let prose = built(&SUPPRESSING_PROSE_RE, PATTERNS[1].0)?;
    let matches = citation
        .finditer(text, 0, isize::MAX)
        .map_err(|e| ExtractError::Call(PATTERNS[0].0, e))?;
    let mut out: Vec<(PyStr, PyStr)> = Vec::new();
    for m in &matches {
        let (sym, module) = (span(m, 1), span(m, 2));
        let (symbol, module) = (&text[sym.0..sym.1], &text[module.0..module.1]);
        if symbol.len() > MAX_SYMBOL_LEN || module.len() > MAX_MODULE_PATH_LEN {
            continue;
        }
        // A dotted "symbol" that ends in a file extension is a path.
        if ends_in_file_suffix(symbol) {
            continue;
        }
        let (start, end) = span(m, 0);
        // The window is a text of its own: `\b` at its start reads no
        // code point before it.
        let window = &text[start.saturating_sub(SUPPRESSION_LOOKBACK)..end];
        if prose
            .search(window, 0, isize::MAX)
            .map_err(|e| ExtractError::Call(PATTERNS[1].0, e))?
            .is_some()
        {
            continue;
        }
        if out.iter().any(|(s, m)| s == symbol && m == module) {
            continue;
        }
        out.push((symbol.to_vec(), module.to_vec()));
        if out.len() >= MAX_CITATIONS_PER_BODY {
            break;
        }
    }
    Ok(out)
}

/// `check_symbol_citations(body, worktree_root=..., anchor=...)`.
pub fn check_body<F: Fs + ?Sized, N: ModuleNames + ?Sized>(
    body: &[u32],
    worktree_root: Option<&[u32]>,
    anchor: Option<&Anchor>,
    machine: &Machine<'_, F>,
    names: &N,
) -> Result<SymbolDriftReport, BodyError> {
    let citations = extract_symbol_citations(body).map_err(BodyError::Extract)?;
    check_symbol_citations(&citations, worktree_root, anchor, machine, names)
        .map_err(BodyError::Declined)
}
