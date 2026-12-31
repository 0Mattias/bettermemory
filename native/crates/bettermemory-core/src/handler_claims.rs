//! The declared-claims check of `handlers/_shared.py` (305-430, unit
//! h__shared-2): `_CLAIM_REMEDY` and `_validate_declared_claims`, which
//! `memory_write` and `memory_verify` share.
//!
//! The parsers (`parse_claims`, `parse_claim`, `Claim.render`),
//! `claim_reason_is_indeterminate` and `refuse_control_tokens` are the
//! crate's own. `os.path.isdir` and `check_claim` are closures, each
//! given the root as `str(Path(worktree_root))` spells it and called
//! where the reference calls it and not otherwise. The `isinstance`
//! refusal of a `claims` that is no list of strings is the JSON layer's,
//! which raises [`CLAIMS_TYPE_REFUSAL`].
//!
//! The root is spelled for the POSIX flavour (`PurePosixPath`: empty and
//! `.` parts dropped, a trailing `/` dropped, exactly two leading
//! slashes kept, `.` for nothing). Under [`Flavour::Windows`] the check
//! declines once it has a root to spell ([`ClaimsError::NotPorted`]);
//! every refusal before that is the reference's on any host.

use crate::claims::literal::{parse_claim, parse_claims, ClaimError};
use crate::claims::{claim_reason_is_indeterminate, Claim};
use crate::control_tokens::{refuse_control_tokens, FIELD_WHY};
use crate::fsdata::Flavour;
use crate::pysyntax::literal::LiteralError;
use crate::pyvalue::{repr_str, PyStr};
use crate::unicode::cps;

/// `_CLAIM_REMEDY`.
pub const CLAIM_REMEDY: &str =
    "Claim the path alone rather than a value it holds, or leave the claim out.";

/// The ValueError for a `claims` that is not a list of `str`.
pub const CLAIMS_TYPE_REFUSAL: &str = "claims must be a list of strings if provided";

/// The `surface` of `memory_write`, whose refusal of a missing root
/// differs.
pub const WRITE_SURFACE: &str = "memory_write";

/// What `_validate_declared_claims` gives in place of the claims.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimsError {
    /// The reference raised ValueError (a `ControlTokenError` included)
    /// with this message.
    Value(PyStr),
    /// A claim's value needs a table the crate does not hold: the
    /// reference answers, the port cannot say how.
    Gap(LiteralError),
    /// The Windows flavour's `Path` spelling is not ported.
    NotPorted,
}

impl From<ClaimError> for ClaimsError {
    fn from(e: ClaimError) -> Self {
        match e {
            ClaimError::Refused(m) => ClaimsError::Value(m),
            ClaimError::Gap(g) => ClaimsError::Gap(g),
        }
    }
}

const SLASH: u32 = '/' as u32;
const DOT: u32 = '.' as u32;

/// `str(PurePosixPath(text))`.
pub fn posix_path_text(text: &[u32]) -> PyStr {
    let lead = text.iter().take_while(|&&c| c == SLASH).count();
    let mut out = vec![SLASH; if lead == 2 { 2 } else { lead.min(1) }];
    let parts: Vec<&[u32]> = text[lead..]
        .split(|&c| c == SLASH)
        .filter(|p| !p.is_empty() && *p != [DOT])
        .collect();
    out.extend(parts.join(&SLASH));
    if out.is_empty() {
        out.push(DOT);
    }
    out
}

fn refuse_tokens(index: usize, text: &[u32]) -> Result<(), ClaimsError> {
    refuse_control_tokens(
        &cps(&format!("claims[{index}]")),
        Some(text),
        &cps(CLAIM_REMEDY),
        &cps(FIELD_WHY),
    )
    .map_err(|e| ClaimsError::Value(e.message))
}

/// The refusal for claims declared with no worktree to check against.
fn no_root(surface: &str, anchor_rule: Option<&[u32]>, refusal: Option<&[u32]>) -> PyStr {
    let mut msg = cps(&format!(
        "claims are checked against a worktree at declaration, and {surface} has none to check against"
    ));
    let write = surface == WRITE_SURFACE;
    match (anchor_rule, refusal) {
        (Some(rule), _) => {
            msg.extend(cps(
                " (the memory's checkout is not visible from this machine: ",
            ));
            msg.extend_from_slice(rule);
            msg.extend(cps("). Verify from its checkout, or drop the claims."));
        }
        (None, Some(refusal)) if write => {
            msg.extend(cps(
                " (the caller is inside a git repository, but git refused to read it: ",
            ));
            msg.extend_from_slice(refusal);
            msg.extend(cps(
                "). Write as the account that owns it, or add it to safe.directory if you trust its configuration (git then runs what that configuration names), or drop the claims.",
            ));
        }
        (None, _) if write => msg.extend(cps(
            " (the caller is not inside a git worktree). Write from the repo the claims are about, or drop the claims.",
        )),
        (None, _) => msg.extend(cps(
            " (the memory records no origin worktree). Re-write the memory from its repo, or drop the claims.",
        )),
    }
    msg
}

/// `"; ".join(f"{rendered}: {reason}" ...)`.
fn detail(pairs: &[&(PyStr, PyStr)]) -> PyStr {
    let mut out = PyStr::new();
    for (i, (rendered, reason)) in pairs.iter().enumerate() {
        if i > 0 {
            out.extend(cps("; "));
        }
        out.extend_from_slice(rendered);
        out.extend(cps(": "));
        out.extend_from_slice(reason);
    }
    out
}

/// `_validate_declared_claims(claims, worktree_root=..., surface=...,
/// anchor_rule=..., refusal=...)`: the canonical rendered claims.
/// `isdir(root)` is `os.path.isdir(Path(worktree_root))` and
/// `check_claim(claim, root)` is `check_claim(claim, Path(worktree_root))`,
/// its reason None where the claim holds.
#[allow(clippy::too_many_arguments)]
pub fn validate_declared_claims(
    flavour: Flavour,
    claims: &[PyStr],
    worktree_root: Option<&[u32]>,
    surface: &str,
    anchor_rule: Option<&[u32]>,
    refusal: Option<&[u32]>,
    isdir: impl FnOnce(&[u32]) -> bool,
    mut check_claim: impl FnMut(&Claim, &[u32]) -> Option<PyStr>,
) -> Result<Vec<PyStr>, ClaimsError> {
    for (index, raw) in claims.iter().enumerate() {
        refuse_tokens(index, raw)?;
    }
    let parsed = parse_claims(claims)?;
    for (index, raw) in claims.iter().enumerate() {
        refuse_tokens(index, &parse_claim(raw)?.render())?;
    }
    if parsed.is_empty() {
        return Ok(Vec::new());
    }
    let Some(worktree_root) = worktree_root else {
        return Err(ClaimsError::Value(no_root(surface, anchor_rule, refusal)));
    };
    if flavour == Flavour::Windows {
        return Err(ClaimsError::NotPorted);
    }
    let root = posix_path_text(worktree_root);
    if !isdir(&root) {
        let mut msg = cps("claims cannot be checked: the origin worktree ");
        msg.extend(repr_str(worktree_root));
        msg.extend(cps(
            " is not visible from this machine. Declare claims from a machine that can see the tree.",
        ));
        return Err(ClaimsError::Value(msg));
    }
    let mut failures: Vec<(PyStr, PyStr)> = Vec::new();
    for claim in &parsed {
        if let Some(reason) = check_claim(claim, &root) {
            failures.push((claim.stated(), claim.in_refusal(&reason)));
        }
    }
    let (unchecked, contradicted): (Vec<_>, Vec<_>) = failures
        .iter()
        .partition(|(_, reason)| claim_reason_is_indeterminate(reason));
    if !contradicted.is_empty() {
        let mut msg = cps(&format!(
            "{} claim(s) do not hold against the worktree \u{2014} ",
            contradicted.len()
        ));
        msg.extend(detail(&contradicted));
        msg.extend(cps(
            ". Claims are declared true-right-now; fix the claim (or the tree) before declaring it.",
        ));
        return Err(ClaimsError::Value(msg));
    }
    if !unchecked.is_empty() {
        let mut msg = cps(&format!(
            "{} claim(s) could not be checked against the worktree \u{2014} ",
            unchecked.len()
        ));
        msg.extend(detail(&unchecked));
        msg.extend(cps(
            ". A claim is declared true-right-now, and an unchecked claim is not a checked one: declare it from a machine that can read the tree, or drop it.",
        ));
        return Err(ClaimsError::Value(msg));
    }
    Ok(parsed.iter().map(Claim::render).collect())
}
