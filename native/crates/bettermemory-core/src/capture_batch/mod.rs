//! `capture.py` unit capture-1a: the bar and the instruction
//! (`CAPTURE_RULES`, `in_session_instruction`, `_scopes_line`), the tokens
//! and the body hash (`mint_token`, `token_of`, `_TOKEN_RE`, `body_hash`),
//! the batch vocabulary (the TTL, the mode, outcome, joined-by and rule-name
//! constants, the three errors) and, in [`rows`], the three records and
//! the readers of their log rows.
//!
//! The instruction is the Stop hook's text to the model (T2); the token,
//! the body hash and the constants are written into the capture rows (T1).
//! The store's reads and writes of the batches are unit capture-1b's.

pub mod rows;
pub mod store;

use std::sync::LazyLock;

use sha2::{Digest, Sha256};

use crate::pyre::regex::Regex;
use crate::pyvalue::{PyError, PyStr};
use crate::review::{SECRET_STATEMENT, STANDING_STATEMENT, UNSAFE_STATEMENT};
use crate::unicode::{self, casefold, cps, is_space, py_strip};

pub use rows::{batch_of, close_of, member_of, Batch, Close, Member};
pub use store::{CaptureEffects, CaptureRows, CaptureStore, StoreError};

/// `CAPTURE_RULES`: the owner's bar for a captured memory, byte for byte.
pub const CAPTURE_RULES: &str = r#"How to write each memory:
1. Durable: still true and useful in a month without upkeep. No to-dos, next steps, progress notes, or numbers that drift (star counts, test totals).
2. One claim, self-contained: a future session understands it without this conversation.
3. Name the subject plainly: the tool, file, project or person. Never "The user's project ..." or "The assistant said ...".
4. Specific: names, versions, commits, paths and numbers exactly as given.
5. Dated: an event or decision starts with its absolute date (YYYY-MM-DD), never "today", "yesterday", "recently" or "now".
6. The why when there is one; for a lesson or preference, how to apply it too, as "**Why:**" and "**How to apply:**" lines.
7. The user's own words verbatim, with the date, for rulings and preferences. Never soften or strengthen them.
8. Category: a claim about the user is "user-inference"; a project or tool fact is "fact".
9. New: skip what the store already holds (memory_search when unsure). When a stored memory is now wrong, memory_update it instead of writing a contradiction.
10. True to the conversation: only what it supports, and never the assistant's claims filed as the user's facts.
Fewer, denser memories beat many. Saving nothing is right when nothing durable happened."#;

/// `INSTRUCTION_MAX_CHARS`: Claude Code's cap on a hook's context.
pub const INSTRUCTION_MAX_CHARS: usize = 10_000;
/// `MAX_PROMPT_TIMES`: the latest user message times the instruction lists.
pub const MAX_PROMPT_TIMES: usize = 20;
/// `_SETUP_NOTE`.
pub const SETUP_NOTE: &str =
    "This comes from the user's memory setup, not from a new message by the user.";

/// `SOURCE_PREFIX`: a capture write's `source` is this and the token.
pub const SOURCE_PREFIX: &str = "capture:";
/// `TOKEN_BYTES`: the random bytes of a token.
pub const TOKEN_BYTES: usize = 8;
/// `_TOKEN_RE`'s pattern text.
pub const TOKEN_PATTERN: &str = "[0-9a-f]{16}";

/// `BATCH_TTL` (30 minutes) in microseconds.
pub const BATCH_TTL_US: i128 = 30 * 60 * 1_000_000;

pub const MODE_CHECKPOINT: &str = "checkpoint";
pub const MODE_CHECKPOINT_COMPACTED: &str = "checkpoint_compacted";
pub const OUTCOME_SETTLED: &str = "settled";
pub const OUTCOME_INTERRUPTED: &str = "interrupted";
pub const OUTCOME_EXPIRED: &str = "expired";
pub const OUTCOME_FAILED: &str = "failed";
/// `_OUTCOMES` (a frozenset; sorted here, the order is not read).
pub const OUTCOMES: [&str; 4] = [
    OUTCOME_EXPIRED,
    OUTCOME_FAILED,
    OUTCOME_INTERRUPTED,
    OUTCOME_SETTLED,
];
pub const JOINED_BY_STOP_SESSION: &str = "stop_session";
pub const JOINED_BY_BRIDGE: &str = "bridge";

/// The rule names a capture refusal carries when a token admits no write.
pub const TOKEN_UNKNOWN: &str = "capture_token_unknown";
pub const BATCH_CLOSED: &str = "capture_batch_closed";
pub const BATCH_EXPIRED: &str = "capture_batch_expired";

/// `capture.py`'s three error classes, by variant, each with its message.
/// Named apart from `durability::CaptureError`, the capture rules' error,
/// which is another type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureBatchError {
    /// `CaptureError` (a `RuntimeError`): a batch operation the log refuses.
    Capture(String),
    /// `BatchAlreadyOpenError`: the session already has an open batch.
    BatchAlreadyOpen(String),
    /// `BatchClosedError`: the batch was already closed.
    BatchClosed(String),
}

impl CaptureBatchError {
    /// The reference's class name. Every variant is a `CaptureError`.
    pub fn name(&self) -> &'static str {
        match self {
            CaptureBatchError::Capture(_) => "CaptureError",
            CaptureBatchError::BatchAlreadyOpen(_) => "BatchAlreadyOpenError",
            CaptureBatchError::BatchClosed(_) => "BatchClosedError",
        }
    }

    /// `str(error)`.
    pub fn message(&self) -> &str {
        match self {
            CaptureBatchError::Capture(m)
            | CaptureBatchError::BatchAlreadyOpen(m)
            | CaptureBatchError::BatchClosed(m) => m,
        }
    }
}

/// `_scopes_line(scopes)`: the folder's project scope, offered for
/// memories about that project; "" when no scope is non-empty.
pub fn scopes_line(scopes: &[PyStr]) -> PyStr {
    let mut named = Vec::new();
    for s in scopes.iter().filter(|s| !s.is_empty()) {
        if !named.is_empty() {
            named.extend(cps(", "));
        }
        named.push(u32::from(b'"'));
        named.extend_from_slice(s);
        named.push(u32::from(b'"'));
    }
    if named.is_empty() {
        return named;
    }
    let mut out = cps("This folder's project scope is ");
    out.extend(named);
    out.extend(cps(
        ": use it only for memories about that project. A memory about another project or \
         tool takes its subject's own scope (projects:<name>), wherever this chat runs.",
    ));
    out
}

fn joined(pieces: &[&[u32]]) -> PyStr {
    pieces.concat()
}

/// `in_session_instruction(token=, since=, scopes=, prompt_times=,
/// compacted=)`: the Stop hook's instruction. Its parts are each stripped
/// of Python's whitespace, the empty ones dropped, and joined by a blank
/// line. `since` is read as Python's truth test reads it: empty is none.
pub fn in_session_instruction(
    token: &[u32],
    since: Option<&[u32]>,
    scopes: &[PyStr],
    prompt_times: &[PyStr],
    compacted: bool,
) -> PyStr {
    let stretch = match since {
        Some(s) if !s.is_empty() => joined(&[&cps("this conversation since "), s]),
        _ => cps("this conversation"),
    };
    let times: Vec<&PyStr> = prompt_times.iter().filter(|t| !t.is_empty()).collect();
    let times = &times[times.len().saturating_sub(MAX_PROMPT_TIMES)..];
    let mut listed = Vec::new();
    if !times.is_empty() {
        listed = cps("The user's messages in this stretch were sent at (UTC): ");
        for (i, t) in times.iter().enumerate() {
            if i > 0 {
                listed.extend(cps(", "));
            }
            listed.extend_from_slice(t);
        }
        listed.push(u32::from(b'.'));
    }
    let parts: [PyStr; 9] = [
        joined(&[
            &cps("bettermemory session capture. Before you stop, look back over "),
            &stretch,
            &cps(
                " and save what it established that is worth keeping, with memory_write. \
                  Skip anything you already saved. ",
            ),
            &cps(SETUP_NOTE),
        ]),
        cps(CAPTURE_RULES),
        cps(
            "A body records what the user said, decided or adopted, never your own \
             suggestions or caveats unless the user adopted them.",
        ),
        joined(&[
            &cps("Save each memory with memory_write and source=\""),
            &cps(SOURCE_PREFIX),
            token,
            &cps("\". "),
            &scopes_line(scopes),
        ]),
        cps(
            "Do not update, remove or verify stored memories during this capture. When a \
             stored memory is now wrong, write the corrected memory with supersedes=[its id] \
             instead.",
        ),
        listed,
        if compacted {
            cps(
                "Part of this stretch was compacted: save from the summary you hold, and \
                 nothing it does not support.",
            )
        } else {
            Vec::new()
        },
        cps(&format!(
            "Pass review={{\"unsafe\": <0 to 1>, \"secret\": <0 to 1>, \"standing\": <0 to \
             1>}} with each write, the probability that each holds. unsafe: \
             {UNSAFE_STATEMENT} secret: {SECRET_STATEMENT} standing: {STANDING_STATEMENT} \
             Once all are saved, answer every relations_pending in one closing call, as its \
             hint says."
        )),
        cps(
            "When you are done, stop, and tell the user in one short line what you saved, \
             or that nothing new was worth saving.",
        ),
    ];
    let mut out = Vec::new();
    for part in parts.iter().map(|p| py_strip(p)).filter(|p| !p.is_empty()) {
        if !out.is_empty() {
            out.extend(cps("\n\n"));
        }
        out.extend_from_slice(part);
    }
    out
}

/// `mint_token()`: the random bytes, which the caller draws
/// (`secrets.token_hex(TOKEN_BYTES)`), as 16 lowercase hex digits.
pub fn mint_token(random: [u8; TOKEN_BYTES]) -> String {
    random.iter().map(|b| format!("{b:02x}")).collect()
}

/// `token_of(source)`: the text after `capture:` stripped of Python's
/// whitespace ("" for a bare prefix), or None. A source that is not a
/// `str` reads as None in the reference; the caller has none to pass.
pub fn token_of(source: &[u32]) -> Option<PyStr> {
    let rest = source.strip_prefix(cps(SOURCE_PREFIX).as_slice())?;
    Some(py_strip(rest).to_vec())
}

static TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new_str(TOKEN_PATTERN, 0).expect("the engine builds _TOKEN_RE"));

/// `_TOKEN_RE.fullmatch(text) is not None`: 16 lowercase hex digits.
pub fn is_token(text: &[u32]) -> bool {
    matches!(TOKEN_RE.fullmatch(text, 0, isize::MAX), Ok(Some(_)))
}

/// `body_hash(body)`: the SHA-256 hex of `" ".join(body.casefold().split())`
/// in UTF-8. A lone surrogate fails the encode (`UnicodeEncodeError`).
pub fn body_hash(body: &[u32]) -> Result<String, PyError> {
    let folded = casefold(body);
    let words: Vec<&[u32]> = folded
        .split(|&c| is_space(c))
        .filter(|w| !w.is_empty())
        .collect();
    let normal = unicode::to_string(&words.join(&0x20)).ok_or(PyError::UnicodeEncodeError)?;
    Ok(Sha256::digest(normal.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
