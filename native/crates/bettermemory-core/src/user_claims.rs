//! The user-claim detector of `handlers/write_gates.py` and
//! `UserClaimGate`'s decision (unit userclaims): the sentence and list
//! patterns (`_SENTENCE_SPLIT_RE`, `_HARD_WRAP_RE`, `_LIST_PREFIX_RE`,
//! `_SMART_APOSTROPHES`, `_PREFERENCE_RE`, reference lines 47-67),
//! `_USER_CLAIM_RE`, `_sentence_spans`, `_first_unquoted`,
//! `_find_user_claims` and `UserClaimGate.evaluate` (lines 321-495).
//!
//! Every pattern is the engine's [`Regex`] built from the reference's own
//! text and flags and called as the reference calls it, compiled once on
//! first use. A pattern the engine does not build, or a call that answers
//! no value, is [`UserClaimError`], never a panic; none is reachable from
//! the reference's patterns as the engine builds them.
//!
//! The gate's refusal is the dict `memory_write` returns (T2: the markers
//! and the hint) and the write event's fields (T1: `status`, `scopes`,
//! `forced`, `category`, `claim_phrases`); the hits are what the commit
//! row records (T1). Text is code points.

use std::sync::LazyLock;

use crate::durability::quoted_spans;
use crate::pyre::regex::{CallError, Match, Regex, RegexError};
use crate::pyre::replace::ReplaceError;
use crate::pyre::tree::IGNORECASE;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Category;
use crate::unicode::{self, is_space, py_strip};
use crate::write_gates::{Reject, UserClaimHit};

/// `_SENTENCE_SPLIT_RE`: its text and flags.
pub const SENTENCE_SPLIT_RE: (&str, u32) = (r"(?<!\be\.g\.)(?<!\bi\.e\.)(?<=[.!?])\s+|\n+", 0);

/// `_HARD_WRAP_RE`: a single newline not after terminal punctuation, a
/// colon or another newline, and not before a list or quote marker.
pub const HARD_WRAP_RE: (&str, u32) = (r"(?<![.!?:\n])\n(?=\S)(?![-*+•>])(?!\d{1,3}[.)]\s)", 0);

/// `_LIST_PREFIX_RE`: leading markdown list or quote markers, stacked.
pub const LIST_PREFIX_RE: (&str, u32) = (r"^(?:[-*+•]\s+|\d{1,3}[.)]\s+|>\s+)+", 0);

/// `_PREFERENCE_RE`: the first-person preference shapes, IGNORECASE.
pub const PREFERENCE_RE: (&str, u32) = (
    concat!(
        r"\b(i (?:prefer|like|love|hate|avoid|always|never|usually|use)\b",
        r"|i (?:want|need)\b(?!\s+you\b)",
        r"|i(?:'?m| am) using|i(?:'?ve| have) been using",
        r"|we (?:use|prefer|avoid|always|never)\b",
        r"|we(?:'?re| are) using|we(?:'?ve| have) been using",
        r"|^(?:my|our)\s+(?:\w+\s+){0,4}?(?:is|are|was|were|prefers?|uses?|runs?|lives)\b)",
    ),
    IGNORECASE,
);

/// `_USER_CLAIM_RE`: the third-person claim shapes, case-sensitive but for
/// the scoped `(?i:)` groups.
pub const USER_CLAIM_RE: (&str, u32) = (
    concat!(
        r"(?i:\bthe user\b)\s+(?:(?:always|never|usually|typically|generally)\s+)?",
        r"(?i:(?:prefers|likes|dislikes|loves|hates|avoids|wants|needs|uses|runs",
        r"|works|lives|is|was|has)\b)",
        r"|(?i:\bthe user's\s+(?:\w+\s+){0,4}?",
        r"(?:is|are|was|were|prefers?|uses?|runs?|lives)\b)",
        r"|\b[A-Z][a-z]+(?<!ly)\b\s+(?:(?:always|never|usually|typically|generally)\s+)?",
        r"(?i:(?:prefers|likes|dislikes|loves|hates|avoids)\b)",
    ),
    0,
);

/// The five patterns by their inventory ids, in the reference's order.
pub const PATTERNS: [(&str, &str, u32); 5] = [
    (
        "_SENTENCE_SPLIT_RE",
        SENTENCE_SPLIT_RE.0,
        SENTENCE_SPLIT_RE.1,
    ),
    ("_HARD_WRAP_RE", HARD_WRAP_RE.0, HARD_WRAP_RE.1),
    ("_LIST_PREFIX_RE", LIST_PREFIX_RE.0, LIST_PREFIX_RE.1),
    ("_PREFERENCE_RE", PREFERENCE_RE.0, PREFERENCE_RE.1),
    ("_USER_CLAIM_RE", USER_CLAIM_RE.0, USER_CLAIM_RE.1),
];

/// The refusal's hint, verbatim: the text before and after the category's
/// value, which the reference's f-string puts between them.
pub const USER_CLAIM_HINT: (&str, &str) = (
    "The body reads as a claim ABOUT THE USER but was filed as `",
    "`, which would store it as an established fact. Re-issue with \
category='user-inference' \u{2014} it commits the same way, labelled as an inference \
about the user so it stays distinguishable and correctable. Pass \
acknowledge_user_claim=True when the subject is someone or something else (a teammate, \
a tool that 'prefers' a setting).",
);

/// Why the detector answers no value. None is reachable from the
/// reference's patterns as the engine builds them; each is a fault inside
/// the port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserClaimError {
    /// The engine did not build the pattern of this id.
    Pattern(&'static str, RegexError),
    /// A call of the pattern of this id answered no value.
    Call(&'static str, CallError),
    /// `sub` of the pattern of this id answered no value.
    Replace(&'static str, ReplaceError),
}

type Built = LazyLock<Result<Regex, RegexError>>;

static SENTENCE_SPLIT: Built = LazyLock::new(|| Regex::new_str(SENTENCE_SPLIT_RE.0, 0));
static HARD_WRAP: Built = LazyLock::new(|| Regex::new_str(HARD_WRAP_RE.0, 0));
static LIST_PREFIX: Built = LazyLock::new(|| Regex::new_str(LIST_PREFIX_RE.0, 0));
static PREFERENCE: Built = LazyLock::new(|| Regex::new_str(PREFERENCE_RE.0, IGNORECASE));
static USER_CLAIM: Built = LazyLock::new(|| Regex::new_str(USER_CLAIM_RE.0, 0));

fn built(re: &'static Built, id: &'static str) -> Result<&'static Regex, UserClaimError> {
    re.as_ref()
        .map_err(|e| UserClaimError::Pattern(id, e.clone()))
}

/// A match's span in code points. A match of a `str` pattern on a text
/// lies inside it, so neither end is negative.
fn span(m: &Match) -> (usize, usize) {
    let (a, b) = m.span(0).unwrap_or((0, 0));
    (
        usize::try_from(a).unwrap_or(0),
        usize::try_from(b).unwrap_or(0),
    )
}

/// `_SMART_APOSTROPHES`: U+2018 and U+2019 to `'`, one code point for one.
pub fn translate_apostrophes(text: &[u32]) -> PyStr {
    text.iter()
        .map(|&c| if c == 0x2018 || c == 0x2019 { 0x27 } else { c })
        .collect()
}

/// `str.lstrip()`: whitespace as `str.isspace` reads it, at the start.
fn lstrip(text: &[u32]) -> &[u32] {
    let k = text
        .iter()
        .position(|&c| !is_space(c))
        .unwrap_or(text.len());
    &text[k..]
}

/// `_sentence_spans`: the segments `_SENTENCE_SPLIT_RE.split(text)`
/// answers, as half-open offsets into `text`.
pub fn sentence_spans(text: &[u32]) -> Result<Vec<(usize, usize)>, UserClaimError> {
    const ID: &str = "_SENTENCE_SPLIT_RE";
    let seps = built(&SENTENCE_SPLIT, ID)?
        .finditer(text, 0, isize::MAX)
        .map_err(|e| UserClaimError::Call(ID, e))?;
    let mut out = Vec::with_capacity(seps.len() + 1);
    let mut prev = 0;
    for sep in &seps {
        let (a, b) = span(sep);
        out.push((prev, a));
        prev = b;
    }
    out.push((prev, text.len()));
    Ok(out)
}

/// `in_quoted_span` over spans as `quoted_spans` gives them: in text order
/// and disjoint, so the last span that opens at or before `start` is the
/// only one that can hold `[start, end)`, and one binary search answers as
/// the reference's scan over every span does.
fn quoted(spans: &[(usize, usize)], start: usize, end: usize) -> bool {
    let k = spans.partition_point(|&(a, _)| a <= start);
    k > 0 && {
        let (a, b) = spans[k - 1];
        a <= start && end <= b
    }
}

/// `_first_unquoted(_PREFERENCE_RE, sentence, base, spans)`: the first
/// `finditer` match not wholly inside a quoted span, `base` being the
/// sentence's offset in the text the spans were measured on.
pub fn first_unquoted_preference(
    sentence: &[u32],
    base: usize,
    spans: &[(usize, usize)],
) -> Result<Option<(usize, usize)>, UserClaimError> {
    const ID: &str = "_PREFERENCE_RE";
    let found = built(&PREFERENCE, ID)?
        .finditer(sentence, 0, isize::MAX)
        .map_err(|e| UserClaimError::Call(ID, e))?;
    Ok(found
        .iter()
        .map(span)
        .find(|&(a, b)| match (base.checked_add(a), base.checked_add(b)) {
            (Some(start), Some(end)) => !quoted(spans, start, end),
            // Past `usize::MAX` no span can hold the match: unquoted, as
            // the reference's unbounded ints answer.
            _ => true,
        }))
}

/// `_find_user_claims`: per sentence of the apostrophe-translated,
/// hard-wrap-repaired body, its list markers and outer whitespace cut,
/// the first unquoted `_PREFERENCE_RE` match, else the first
/// `_USER_CLAIM_RE` match (quoted or not); each hit holds the match's
/// group 0 and the sentence, both from the normalised text.
pub fn find_user_claims(content: &[u32]) -> Result<Vec<UserClaimHit>, UserClaimError> {
    let translated = translate_apostrophes(content);
    let text = built(&HARD_WRAP, "_HARD_WRAP_RE")?
        .sub(&unicode::cps(" "), &translated, 0)
        .map_err(|e| UserClaimError::Replace("_HARD_WRAP_RE", e))?;
    let spans = quoted_spans(&text);
    let list_prefix = built(&LIST_PREFIX, "_LIST_PREFIX_RE")?;
    let user_claim = built(&USER_CLAIM, "_USER_CLAIM_RE")?;
    let mut hits = Vec::new();
    for (start, end) in sentence_spans(&text)? {
        let raw = &text[start..end];
        let mut lead = raw.len() - lstrip(raw).len();
        let stripped = py_strip(raw);
        let delisted = list_prefix
            .sub::<u32>(&[], stripped, 0)
            .map_err(|e| UserClaimError::Replace("_LIST_PREFIX_RE", e))?;
        lead += stripped.len() - delisted.len();
        let sentence = py_strip(&delisted);
        lead += delisted.len() - lstrip(&delisted).len();
        if sentence.is_empty() {
            continue;
        }
        let base = start + lead;
        let mut found = first_unquoted_preference(sentence, base, &spans)?;
        if found.is_none() {
            found = user_claim
                .search(sentence, 0, isize::MAX)
                .map_err(|e| UserClaimError::Call("_USER_CLAIM_RE", e))?
                .as_ref()
                .map(span);
        }
        if let Some((a, b)) = found {
            hits.push(UserClaimHit {
                phrase: sentence[a..b].to_vec(),
                sentence: sentence.to_vec(),
            });
        }
    }
    Ok(hits)
}

/// The refusal's hint for a category, as the reference's f-string writes
/// it.
pub fn user_claim_hint(category: Category) -> PyStr {
    unicode::cps(&format!(
        "{}{}{}",
        USER_CLAIM_HINT.0,
        category.value(),
        USER_CLAIM_HINT.1
    ))
}

/// What `UserClaimGate.evaluate` decides: the hits it stores on the
/// context (None where it returns before the detector and leaves the
/// context's list as it was), and its refusal, if any.
#[derive(Clone, Debug, PartialEq)]
pub struct UserClaimVerdict {
    pub hits: Option<Vec<UserClaimHit>>,
    pub reject: Option<Reject>,
}

/// `UserClaimGate.evaluate`: `user-inference` passes before the detector
/// runs; otherwise the body's hits are stored, and they refuse unless
/// there are none or `acknowledge_user_claim` is set. `scopes` is
/// `payload["scopes"]`, carried into the event as it is.
pub fn user_claim_gate(
    category: Category,
    content: &[u32],
    scopes: &PyValue,
    acknowledge_user_claim: bool,
) -> Result<UserClaimVerdict, UserClaimError> {
    if category == Category::UserInference {
        return Ok(UserClaimVerdict {
            hits: None,
            reject: None,
        });
    }
    let hits = find_user_claims(content)?;
    let reject = if hits.is_empty() || acknowledge_user_claim {
        None
    } else {
        Some(refusal(category, &hits, scopes))
    };
    Ok(UserClaimVerdict {
        hits: Some(hits),
        reject,
    })
}

fn refusal(category: Category, hits: &[UserClaimHit], scopes: &PyValue) -> Reject {
    let s = PyValue::str;
    let status = || s("user_claim_warning");
    let markers = hits
        .iter()
        .map(|h| {
            PyValue::Dict(vec![
                (s("phrase"), PyValue::Str(h.phrase.clone())),
                (s("sentence"), PyValue::Str(h.sentence.clone())),
            ])
        })
        .collect();
    let phrases = hits
        .iter()
        .map(|h| PyValue::Str(h.phrase.clone()))
        .collect();
    Reject {
        response: PyValue::Dict(vec![
            (s("status"), status()),
            (s("markers"), PyValue::List(markers)),
            (s("hint"), PyValue::Str(user_claim_hint(category))),
        ]),
        event_kwargs: vec![
            ("status", status()),
            ("scopes", scopes.clone()),
            ("forced", PyValue::Bool(false)),
            ("category", s(category.value())),
            ("claim_phrases", PyValue::List(phrases)),
        ],
    }
}
