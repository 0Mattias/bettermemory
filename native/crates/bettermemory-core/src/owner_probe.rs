//! `owner_prompt.py`'s `_ENVELOPES` and `probe_text` (98-114) over the
//! engine, and `owner_text` with them: the owner's words as the prompt
//! recall and the Stop probe read them. [`probe`] is the
//! [`Probe`](crate::owner_prompt::Probe) the capture and the audit pass to
//! `owner_prompt`.
//!
//! Each envelope pattern is built from the reference's own text
//! (`rf"<{re.escape(tag)}\b[^>]*?(?:/>|>.*?</{re.escape(tag)}\s*>)"`
//! under `DOTALL | IGNORECASE`) by `pyre`, and each `sub(" ", text)` runs
//! in the tags' order, as the reference's loop does.

use std::sync::LazyLock;

use crate::owner_prompt::{owner_text as owner_text_with, ENVELOPE_TAGS, PROMPT_CUT_CHARS};
use crate::pyre::atom::escape;
use crate::pyre::regex::Regex;
use crate::pyre::tree::{DOTALL, IGNORECASE};
use crate::pyvalue::PyStr;
use crate::unicode::cps;

/// Why the engine gave no answer: it refused a pattern or stopped a scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineStop(pub String);

/// `_ENVELOPES[i].pattern` for the tag.
pub fn envelope_pattern(tag: &str) -> PyStr {
    let tag = escape(&cps(tag));
    let mut out = cps("<");
    out.extend_from_slice(&tag);
    out.extend(cps(r"\b[^>]*?(?:/>|>.*?</"));
    out.extend_from_slice(&tag);
    out.extend(cps(r"\s*>)"));
    out
}

/// `_ENVELOPES[i].flags` as `re.compile` is given them.
pub const ENVELOPE_FLAGS: u32 = DOTALL | IGNORECASE;

type Built = Result<Regex, String>;

static ENVELOPES: LazyLock<Vec<Built>> = LazyLock::new(|| {
    ENVELOPE_TAGS
        .iter()
        .map(|tag| Regex::new(&envelope_pattern(tag), ENVELOPE_FLAGS).map_err(|e| format!("{e:?}")))
        .collect()
});

/// `probe_text(text, cut=cut)`: every complete envelope block replaced by
/// a space, then cut at `PROMPT_CUT_CHARS` code points.
pub fn probe_text(text: &[u32], cut: bool) -> Result<PyStr, EngineStop> {
    let mut out = text.to_vec();
    for (tag, built) in ENVELOPE_TAGS.iter().zip(ENVELOPES.iter()) {
        let regex = built
            .as_ref()
            .map_err(|e| EngineStop(format!("the engine refuses the {tag} envelope: {e}")))?;
        out = regex
            .sub(&[u32::from(b' ')], &out, 0)
            .map_err(|e| EngineStop(format!("the engine stopped on the {tag} envelope: {e}")))?;
    }
    if cut {
        out.truncate(PROMPT_CUT_CHARS);
    }
    Ok(out)
}

/// `owner_text(text, cut=cut)`: the probed text, or None where it is
/// blank or opens with a composed shape.
pub fn owner_text(text: &[u32], cut: bool) -> Result<Option<PyStr>, EngineStop> {
    let probed = probe_text(text, cut)?;
    Ok(owner_text_with(text, cut, &|_, _| probed.clone()))
}

/// [`probe_text`] as the [`Probe`](crate::owner_prompt::Probe) type. The
/// engine builds every envelope pattern (`golden_pyre_inventory` holds
/// them), and a literal space is no template, so neither step refuses.
pub fn probe(text: &[u32], cut: bool) -> PyStr {
    probe_text(text, cut).expect("the engine builds owner_prompt._ENVELOPES")
}
