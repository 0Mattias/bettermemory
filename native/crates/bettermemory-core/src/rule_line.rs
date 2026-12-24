//! The lines of a body that state a rule about where planning or
//! documentation is written (`rule_check.py` 73-132, `rule_lines`), and
//! the hash a row keeps of one (`outside_input.line_sha`).

use std::collections::HashSet;
use std::sync::OnceLock;

use sha2::{Digest, Sha256};

use crate::pyre::fold::IGNORECASE;
use crate::pyre::regex::Regex;
use crate::pyvalue::PyStr;
use crate::unicode::{self, casefold, is_space, py_strip};

/// `_MAX_LINE_CHARS`.
const MAX_LINE: usize = 400;

/// `_NORMATIVE`.
const NORMATIVE: &str = r"\b(?:no|never|nothing|only|must|mustn'?t|don'?t|do\s+not|shouldn'?t|should\s+not|not\s+allowed|forbidden|keep|always)\b";
/// `_SUBJECT`.
const SUBJECT: &str = r"\b(?:plans?|planning|planners?|documentation|docs|notes?|prose|briefs?|write-?ups?|todos?)\b|\bnote\.txt\b";
/// `_PLACE`.
const PLACE: &str = r"\b(?:files?|disk|director(?:y|ies)|folders?|bettermemory|store|memory|memories|markdown|cache)\b|\.(?:md|txt|json)\b";

fn patterns() -> &'static [Regex; 3] {
    static BUILT: OnceLock<[Regex; 3]> = OnceLock::new();
    BUILT.get_or_init(|| {
        [NORMATIVE, SUBJECT, PLACE]
            .map(|p| Regex::new_str(p, IGNORECASE).expect("the engine builds the rule patterns"))
    })
}

fn found(pattern: &Regex, text: &[u32]) -> bool {
    pattern
        .search(text, 0, isize::MAX)
        .expect("a search without a budget answers")
        .is_some()
}

/// `_NORMATIVE.search(text)`.
pub fn is_normative(text: &[u32]) -> bool {
    found(&patterns()[0], text)
}

fn is_one_of(c: u32, of: &str) -> bool {
    of.chars().any(|o| u32::from(o) == c)
}

/// `str.rstrip()`.
fn trimmed(text: &[u32]) -> &[u32] {
    let end = text.iter().rposition(|c| !is_space(*c));
    &text[..end.map_or(0, |at| at + 1)]
}

/// `raw.strip().lstrip("-*#> ").strip()`, None where that is empty.
fn bared(raw: &[u32]) -> Option<&[u32]> {
    let line = py_strip(raw);
    let marks = line.iter().take_while(|c| is_one_of(**c, "-*#> ")).count();
    let line = py_strip(&line[marks..]);
    (!line.is_empty()).then_some(line)
}

/// The sentences of `body` as `rule_lines` reads them, whether or not one
/// is a rule: cut by `_SENTENCE_SPLIT`, bared of the marks of a list, and
/// each trimmed past the hard cap.
pub fn sentences(body: &[u32]) -> Vec<PyStr> {
    whole(body).into_iter().map(capped).collect()
}

fn capped(line: &[u32]) -> PyStr {
    if line.len() <= MAX_LINE {
        return line.to_vec();
    }
    let mut line = trimmed(&line[..MAX_LINE - 1]).to_vec();
    line.push(u32::from('…'));
    line
}

fn whole(body: &[u32]) -> Vec<&[u32]> {
    let newline = u32::from('\n');
    let mut cut = Vec::new();
    let (mut start, mut at) = (0, 0);
    while at < body.len() {
        let ended = at > 0 && is_one_of(body[at - 1], ".!?") && is_space(body[at]);
        if !ended && body[at] != newline {
            at += 1;
            continue;
        }
        cut.push(&body[start..at]);
        while at < body.len() && (body[at] == newline || ended && is_space(body[at])) {
            at += 1;
        }
        start = at;
    }
    cut.push(&body[start..]);
    cut.into_iter().filter_map(bared).collect()
}

/// `rule_lines(body)`: the sentences that hold a normative word, a subject
/// and a place, read before the cap trims one, each once.
pub fn rule_lines(body: &[u32]) -> Vec<PyStr> {
    let mut seen = HashSet::new();
    whole(body)
        .into_iter()
        .filter(|line| patterns().iter().all(|p| found(p, line)))
        .map(capped)
        .filter(|line| seen.insert(line.clone()))
        .collect()
}

/// `line_sha(line)`: the sha256 of the line with its whitespace and its
/// case folded; None for a line UTF-8 cannot spell, which no store holds.
pub fn line_sha(line: &[u32]) -> Option<PyStr> {
    let words: Vec<&[u32]> = line
        .split(|c| is_space(*c))
        .filter(|word| !word.is_empty())
        .collect();
    let text = unicode::to_string(&casefold(&words.join(&u32::from(' '))))?;
    let hex: String = Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Some(unicode::cps(&hex))
}

/// `outside_input._spellings(line)`: the spans of a rule line that may be
/// the user's words as typed, the line without its closing mark and what
/// follows its last colon when what comes before says no rule of its own.
pub fn spellings(line: &[u32]) -> Vec<PyStr> {
    let line = trimmed(line);
    let end = line.iter().rposition(|c| !is_one_of(*c, ".!?…"));
    let bare = trimmed(&line[..end.map_or(0, |at| at + 1)]);
    let mut out = vec![bare.to_vec()];
    let colon = [u32::from(':'), u32::from(' ')];
    if let Some(at) = bare.windows(2).rposition(|pair| pair == colon) {
        let (head, tail) = (&bare[..at], py_strip(&bare[at + 2..]));
        if !head.is_empty() && !tail.is_empty() && !is_normative(head) {
            out.push(tail.to_vec());
        }
    }
    out
}
