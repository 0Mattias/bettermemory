//! `owner_prompt.probe_text` with `_ENVELOPES` (`owner_prompt.py` 98-114):
//! the text as the probe reads it, every complete envelope block of
//! `ENVELOPE_TAGS` replaced by a space, each pattern built by `pyre` from
//! the reference's own spelling, then cut at `PROMPT_CUT_CHARS`. It is the
//! [`Probe`](crate::owner_prompt::Probe) the callers of `owner_prompt`
//! supply.

use std::sync::LazyLock;

use crate::owner_prompt::{ENVELOPE_TAGS, PROMPT_CUT_CHARS};
use crate::pyre::atom::escape;
use crate::pyre::regex::{Regex, RegexError};
use crate::pyre::tree::{DOTALL, IGNORECASE};
use crate::pyvalue::PyStr;
use crate::unicode::cps;

/// `rf"<{re.escape(tag)}\b[^>]*?(?:/>|>.*?</{re.escape(tag)}\s*>)"`.
pub fn envelope_pattern(tag: &str) -> PyStr {
    let tag = escape(&cps(tag));
    let mut out = cps("<");
    out.extend_from_slice(&tag);
    out.extend(cps(r"\b[^>]*?(?:/>|>.*?</"));
    out.extend_from_slice(&tag);
    out.extend(cps(r"\s*>)"));
    out
}

static ENVELOPES: LazyLock<Result<Vec<Regex>, RegexError>> = LazyLock::new(|| {
    ENVELOPE_TAGS
        .iter()
        .map(|tag| Regex::new(&envelope_pattern(tag), DOTALL | IGNORECASE))
        .collect()
});

/// `probe_text(text, cut=cut)`. The engine builds every envelope pattern
/// (`golden_pyre_inventory` holds them), and a literal space is no
/// template, so neither step can refuse.
pub fn probe_text(text: &[u32], cut: bool) -> PyStr {
    let envelopes = ENVELOPES
        .as_ref()
        .expect("the engine builds owner_prompt._ENVELOPES");
    let space = cps(" ");
    let mut text = text.to_vec();
    for envelope in envelopes {
        text = envelope
            .sub(&space, &text, 0)
            .expect("a literal space is no template");
    }
    if cut {
        text.truncate(PROMPT_CUT_CHARS);
    }
    text
}

/// [`probe_text`] as the [`Probe`](crate::owner_prompt::Probe) type.
pub fn probe(text: &[u32], cut: bool) -> PyStr {
    probe_text(text, cut)
}
