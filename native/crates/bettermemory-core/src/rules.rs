//! `rules.py`'s reading of one record: what it says first, a rule without
//! its reasons, whether the words are the user's, and whether they read as
//! a rule. What reads the store (`unanswered_rules`, `rule_ids`,
//! `RuleView`) is the submodule `reads`, re-exported here.

use std::sync::LazyLock;

use crate::models_text::strip;
use crate::pyre::regex::Regex;
use crate::pyre::tree::IGNORECASE;
use crate::pyvalue::PyStr;
use crate::records::{Category, Memory, Source};

mod reads;
pub use reads::*;

/// `_PARAGRAPH`, no flags.
pub const PARAGRAPH_RE: &str = r"\n\s*\n";
/// `_LABEL`, IGNORECASE: a paragraph that names itself a rule.
pub const LABEL_RE: &str = concat!(
    r"^[\s#>*_`-]*(?:owner(?:'s)?\s+|user(?:'s)?\s+|standing\s+|house\s+)?",
    r"(?:rule|ruling|standing\s+order|directive)\b[^:.\n]{0,60}:",
);
/// `_LABELS`, IGNORECASE: one that names several rules.
pub const LABELS_RE: &str = concat!(
    r"^[\s#>*_`-]*(?:the\s+)?(?:(?:owner|user)(?:'s)?\s+)?(?:standing\s+|house\s+)?",
    r"(?:rules|rulings|standing\s+orders|directives)\b[^:.\n]{0,60}:",
);
/// `_LISTED`, no flags: a paragraph that is an item of a list.
pub const LISTED_RE: &str = r"(?:[-*+\u2022]|[0-9]+[.)])\s";
/// `_CLOSERS` and `_STOPS`.
pub const CLOSERS: &str = "\"'\u{2019}\u{201d})]*_`";
pub const STOPS: &str = ".!?\u{2026}\u{3002}\u{ff01}\u{ff1f}";
/// `_DIRECTS`, IGNORECASE: words that direct later work.
pub const DIRECTS_RE: &str = concat!(
    r"\b(?:never|always|must(?:\s+not|n't)?|do\s+not|don't|not\s+allowed|",
    r"no\s+(?:more\s+)?\w+(?:\s+\w+){0,3}\s+(?:allowed|ever)|forbidden|",
    r"from\s+now\s+on)\b",
);

static PARAGRAPH: LazyLock<Regex> = LazyLock::new(|| built(PARAGRAPH_RE, 0));
static LABEL: LazyLock<Regex> = LazyLock::new(|| built(LABEL_RE, IGNORECASE));
static LABELS: LazyLock<Regex> = LazyLock::new(|| built(LABELS_RE, IGNORECASE));
static LISTED: LazyLock<Regex> = LazyLock::new(|| built(LISTED_RE, 0));
static DIRECTS: LazyLock<Regex> = LazyLock::new(|| built(DIRECTS_RE, IGNORECASE));

fn built(pattern: &str, flags: u32) -> Regex {
    Regex::new_str(pattern, flags).expect("the engine builds rules.py's patterns")
}

/// Whether `re` is found in `text`.
fn found(re: &Regex, text: &[u32]) -> bool {
    re.search(text, 0, isize::MAX)
        .expect("a str pattern on a str")
        .is_some()
}

/// Whether `re` matches where `text` starts.
fn opens(re: &Regex, text: &[u32]) -> bool {
    re.r#match(text, 0, isize::MAX)
        .expect("a str pattern on a str")
        .is_some()
}

/// `text.replace("\u2019", "'")`.
fn plain_quotes(text: &[u32]) -> PyStr {
    text.iter()
        .map(|&c| if c == 0x2019 { 0x27 } else { c })
        .collect()
}

/// `_paragraphs(body)`.
fn paragraphs(body: &[u32]) -> Vec<&[u32]> {
    let text = strip(body);
    let breaks = PARAGRAPH
        .finditer(text, 0, isize::MAX)
        .expect("a str pattern on a str");
    let mut out = Vec::new();
    let mut from = 0;
    for at in &breaks {
        // A match lies inside the text, so neither end is negative.
        let (start, end) = at.span(0).unwrap_or((0, 0));
        out.push(strip(&text[from..usize::try_from(start).unwrap_or(0)]));
        from = usize::try_from(end).unwrap_or(0);
    }
    out.push(strip(&text[from..]));
    out.retain(|part| !part.is_empty());
    out
}

/// `directs(sentence)`.
pub fn directs(sentence: &[u32]) -> bool {
    let text = plain_quotes(sentence);
    opens(&LABEL, &text) || found(&DIRECTS, &text)
}

/// `_leads(paragraph)`: whether it only leads to the next one.
fn leads(paragraph: &[u32]) -> bool {
    if paragraph.last() == Some(&0x3a) {
        return true;
    }
    if paragraph.contains(&0x0a) {
        return false;
    }
    if paragraph.first() == Some(&0x23) {
        return true;
    }
    let among = |set: &str, c: u32| set.chars().any(|s| u32::from(s) == c);
    let ends = paragraph
        .iter()
        .rfind(|&&c| !among(CLOSERS, c))
        .is_some_and(|&c| among(STOPS, c));
    !(opens(&LISTED, paragraph) || ends || directs(paragraph))
}

/// `_statement(paragraphs)`: how many the first statement takes.
fn statement(paragraphs: &[&[u32]]) -> usize {
    paragraphs
        .iter()
        .position(|paragraph| !leads(paragraph))
        .map_or(paragraphs.len(), |at| at + 1)
}

/// `"\n\n".join(paragraphs)`.
fn joined(paragraphs: &[&[u32]]) -> PyStr {
    paragraphs.join(&[0x0a, 0x0a][..])
}

/// `first_paragraph(body)`.
pub fn first_paragraph(body: &[u32]) -> PyStr {
    let all = paragraphs(body);
    joined(&all[..statement(&all)])
}

/// `rule_text(body)`.
pub fn rule_text(body: &[u32]) -> PyStr {
    let all = paragraphs(body);
    let first = statement(&all);
    let mut shown = all[..first].to_vec();
    let mut in_list = shown.last().is_some_and(|last| opens(&LISTED, last));
    for paragraph in &all[first..] {
        let listed = opens(&LISTED, paragraph);
        let kept = (listed && in_list) || directs(paragraph);
        in_list = listed && kept;
        if kept {
            shown.push(paragraph);
        }
    }
    joined(&shown)
}

/// `USER_SOURCES`: the sources that say the words are the user's own.
pub const USER_SOURCES: [Source; 2] = [Source::Explicit, Source::Correction];

/// `said_by_user(memory)`.
pub fn said_by_user(memory: &Memory) -> bool {
    USER_SOURCES.contains(&memory.fields.source)
}

/// `_words(body)`: what the words of a first statement say, `_NEITHER`,
/// `_DIRECTING` or `_NAMED`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Words {
    Neither,
    Directing,
    Named,
}

pub(crate) fn words(body: &[u32]) -> Words {
    let body = plain_quotes(body);
    let all = paragraphs(&body);
    let first = &all[..statement(&all)];
    let directing = first.iter().any(|part| found(&DIRECTS, part));
    let named = first
        .iter()
        .any(|part| opens(&LABEL, part) || (directing && opens(&LABELS, part)));
    match (named, directing) {
        (true, _) => Words::Named,
        (false, true) => Words::Directing,
        (false, false) => Words::Neither,
    }
}

/// `_is_rule(words, category, source)`, given whether the category is
/// `hunch` and the source one of the user's.
pub(crate) fn is_rule(words: Words, hunch: bool, user: bool) -> bool {
    !hunch && (words == Words::Named || (words == Words::Directing && user))
}

/// `reads_as_rule(memory)`.
pub fn reads_as_rule(memory: &Memory) -> bool {
    let hunch = memory.fields.category == Some(Category::Hunch);
    // The words of a hunch are not read: they decide nothing.
    !hunch && is_rule(words(&memory.fields.body), hunch, said_by_user(memory))
}
