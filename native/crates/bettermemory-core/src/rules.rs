//! `rules.py`'s reading of one record: its first paragraph, whether the
//! words are the user's, and whether they read as a rule. What reads the
//! store (`unanswered_rules`, `rule_ids`) is not ported.

use std::sync::LazyLock;

use crate::models_text::strip;
use crate::pyre::regex::Regex;
use crate::pyre::tree::IGNORECASE;
use crate::pyvalue::PyStr;
use crate::records::{Category, Memory, Source};

/// `_PARAGRAPH`, no flags.
pub const PARAGRAPH_RE: &str = r"\n\s*\n";
/// `_LABEL`, IGNORECASE: a paragraph that names itself a rule.
pub const LABEL_RE: &str = concat!(
    r"^[\s#>*_`-]*(?:owner(?:'s)?\s+|user(?:'s)?\s+|standing\s+|house\s+)?",
    r"(?:rule|ruling|standing\s+order|directive)\b[^:.\n]{0,60}:",
);
/// `_DIRECTS`, IGNORECASE: words that direct later work.
pub const DIRECTS_RE: &str = concat!(
    r"\b(?:never|always|must(?:\s+not|n't)?|do\s+not|don't|not\s+allowed|",
    r"no\s+(?:more\s+)?\w+(?:\s+\w+){0,3}\s+(?:allowed|ever)|forbidden|",
    r"from\s+now\s+on)\b",
);

static PARAGRAPH: LazyLock<Regex> = LazyLock::new(|| built(PARAGRAPH_RE, 0));
static LABEL: LazyLock<Regex> = LazyLock::new(|| built(LABEL_RE, IGNORECASE));
static DIRECTS: LazyLock<Regex> = LazyLock::new(|| built(DIRECTS_RE, IGNORECASE));

fn built(pattern: &str, flags: u32) -> Regex {
    Regex::new_str(pattern, flags).expect("the engine builds rules.py's patterns")
}

/// Where `re`'s first match in `text` starts.
fn first(re: &Regex, text: &[u32]) -> Option<usize> {
    let found = re
        .search(text, 0, isize::MAX)
        .expect("a str pattern on a str");
    let (start, _) = found?.span(0)?;
    usize::try_from(start).ok()
}

/// `first_paragraph(body)`.
pub fn first_paragraph(body: &[u32]) -> &[u32] {
    let text = strip(body);
    let end = first(&PARAGRAPH, text).unwrap_or(text.len());
    strip(&text[..end])
}

/// `said_by_user(memory)`: the source is one of `USER_SOURCES`.
pub fn said_by_user(memory: &Memory) -> bool {
    matches!(memory.fields.source, Source::Explicit | Source::Correction)
}

/// `reads_as_rule(memory)`.
pub fn reads_as_rule(memory: &Memory) -> bool {
    if memory.fields.category == Some(Category::Hunch) {
        return false;
    }
    let text: PyStr = first_paragraph(&memory.fields.body)
        .iter()
        .map(|&c| if c == 0x2019 { 0x27 } else { c })
        .collect();
    first(&LABEL, &text).is_some() || (said_by_user(memory) && first(&DIRECTS, &text).is_some())
}
