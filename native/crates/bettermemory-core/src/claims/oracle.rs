//! The declare-time oracle of `claims.py` (unit 4): `_resolve_claim_path`
//! (521-545), `_occupancy` (548-578), `_is_regular_file` (581-586) and
//! `check_claim` (607-715).
//!
//! The file system is [`Fs`] through `symbols`' [`Machine`], whose path
//! helpers this shares: `Path.resolve` is `fsdata::realpath` with the
//! working directory an argument, a path is encoded as `os.fsencode`
//! encodes it, and under the Windows flavour a claim whose path must be
//! resolved is declined ([`Declined::NotPorted`]). What `check_claim`
//! reads of `ast.parse(source)` waits for the module parser's binding
//! read and comes through [`ModuleBindings`]: the top-level `def`,
//! `async def` and `class` names, and each top-level assignment to one
//! plain name with `_canonical_repr(ast.literal_eval(value))`, None where
//! that raises.
//!
//! The root is the text of the `Path` the reference is given
//! (`handler_claims` spells it); `root.resolve()` reads it against the
//! working directory.

use super::{Claim, Kind as ClaimKind, CURRENTLY, INDETERMINATE_REASON_MARKER};
use crate::fsdata::{Fs, Kind};
use crate::gitfile_rule::probe::{path_missing, Raised};
use crate::pyvalue::{repr_str, PyStr};
use crate::symbols::{
    fsencode, is_kind, is_relative_to, read_text, resolve, Declined, Machine, MAX_MODULE_BYTES,
};
use crate::unicode::cps;

/// What `check_claim` reads of a parsed module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bindings {
    /// The names of the `FunctionDef`, `AsyncFunctionDef` and `ClassDef`
    /// nodes of the module's body.
    pub defs: Vec<PyStr>,
    /// Each `Assign` of the module's body with one target that is a
    /// `Name`, and each `AnnAssign` of a `Name` with a value, in order.
    pub assigns: Vec<Assign>,
}

/// One top-level assignment to a plain name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assign {
    pub name: PyStr,
    /// `_canonical_repr(ast.literal_eval(node.value))`, None where that
    /// raises.
    pub value: Option<PyStr>,
    /// Whether it is an `AnnAssign` (`PORT: int = 25`).
    pub annotated: bool,
}

/// `ast.parse(source)` read for [`Bindings`]: None where it raises
/// SyntaxError, ValueError or RecursionError.
pub trait ModuleBindings {
    fn bindings(&self, source: &[u32]) -> Option<Bindings>;
}

const SLASH: u32 = '/' as u32;
/// `_UNDECODED`: what a byte that is no UTF-8 reads as.
const UNDECODED: u32 = 0xFFFD;

/// `_resolve_claim_path(root, rel_path)`: the claimed path resolved under
/// the resolved root, None where it escapes or a resolution raises.
pub fn resolve_claim_path<F: Fs + ?Sized>(
    root: &[u32],
    rel_path: &[u32],
    machine: &Machine<'_, F>,
) -> Result<Option<Vec<u8>>, Declined> {
    let (tilde, colon, dot) = (u32::from('~'), u32::from(':'), u32::from('.'));
    if matches!(rel_path.first(), Some(&c) if c == SLASH || c == tilde) {
        return Ok(None);
    }
    if rel_path.len() > 1 && rel_path[1] == colon {
        return Ok(None);
    }
    if rel_path
        .split(|&c| c == SLASH)
        .any(|part| part.is_empty() || part == [dot] || part == [dot, dot])
    {
        return Ok(None);
    }
    let Some(resolved_root) = resolve(&fsencode(root), machine)? else {
        return Ok(None);
    };
    let mut joined = resolved_root.clone();
    if joined.last() != Some(&b'/') {
        joined.push(b'/');
    }
    joined.extend_from_slice(&fsencode(rel_path));
    let Some(target) = resolve(&joined, machine)? else {
        return Ok(None);
    };
    Ok(is_relative_to(&target, &resolved_root).then_some(target))
}

/// `_occupancy(target)`: Some(true) occupied, Some(false) nothing there
/// (`path_missing`), None where `os.lstat` could not tell.
pub fn occupancy<F: Fs + ?Sized>(target: &[u8], machine: &Machine<'_, F>) -> Option<bool> {
    match machine.fs.lstat_result(target) {
        Ok(_) => Some(true),
        Err(e) => path_missing(Raised::from(e)).then_some(false),
    }
}

/// A message under construction.
struct Msg(PyStr);

impl Msg {
    fn new() -> Self {
        Msg(PyStr::new())
    }
    fn s(mut self, text: &str) -> Self {
        self.0.extend(cps(text));
        self
    }
    fn t(mut self, text: &[u32]) -> Self {
        self.0.extend_from_slice(text);
        self
    }
    fn r(mut self, text: &[u32]) -> Self {
        self.0.extend(repr_str(text));
        self
    }
    fn done(self) -> Option<PyStr> {
        Some(self.0)
    }
}

/// `_not_one_file(rel_path)`: a `*` or `?`, or a `:` and ASCII
/// digits at the end.
fn not_one_file(rel_path: &[u32]) -> bool {
    let (star, question, colon) = (u32::from('*'), u32::from('?'), u32::from(':'));
    if rel_path.iter().any(|&c| c == star || c == question) {
        return true;
    }
    let digits = rel_path
        .iter()
        .rev()
        .take_while(|&&c| (u32::from('0')..=u32::from('9')).contains(&c))
        .count();
    digits > 0 && rel_path[..rel_path.len() - digits].last() == Some(&colon)
}

/// `_names_unread(rel_path)`: the reason for a file whose extension is not
/// Python's, None for one that is or that has none.
fn names_unread(rel_path: &[u32]) -> Option<PyStr> {
    let name = rel_path.rsplit(|&c| c == SLASH).next().unwrap_or(rel_path);
    if [".py", ".pyi", ".pyw"]
        .iter()
        .any(|suffix| rel_path.ends_with(&cps(suffix)))
        || !name.contains(&u32::from('.'))
    {
        return None;
    }
    Msg::new()
        .s("names after `::` are checked only in Python files, and ")
        .r(rel_path)
        .s(" is not one \u{2014} claim the path alone (`")
        .t(rel_path)
        .s("`)")
        .done()
}

/// `check_claim(claim, root, annotated=annotated)`: None where the claim
/// holds, else the reason. A claim that is stored already is asked with
/// `annotated`: an annotation added since makes it no less true.
pub fn check_claim<F: Fs + ?Sized, B: ModuleBindings + ?Sized>(
    claim: &Claim,
    root: &[u32],
    machine: &Machine<'_, F>,
    modules: &B,
    annotated: bool,
) -> Result<Option<PyStr>, Declined> {
    let path = &claim.rel_path;
    let Some(target) = resolve_claim_path(root, path, machine)? else {
        return Ok(Msg::new()
            .s("path ")
            .r(path)
            .s(" is outside the memory's worktree, and a claim names a file inside it: leave this claim out")
            .done());
    };
    let occupied = occupancy(&target, machine);
    if claim.kind == ClaimKind::Absent {
        return Ok(match occupied {
            Some(true) => Msg::new()
                .s("path ")
                .r(path)
                .s(" exists in the worktree \u{2014} an absence claim (`!path`) asserts it stays deleted; remove it, or drop the claim if it is meant to be back")
                .done(),
            None => Msg::new()
                .s("path ")
                .r(path)
                .s(&format!(" {INDETERMINATE_REASON_MARKER} in the worktree, so its absence cannot be confirmed \u{2014} an absence claim is only as good as a stat that answered"))
                .done(),
            Some(false) => None,
        });
    }
    if occupied.is_none() {
        return Ok(Msg::new()
            .s("path ")
            .r(path)
            .s(&format!(" {INDETERMINATE_REASON_MARKER} in the worktree \u{2014} the claim may well hold, but nothing here can say so"))
            .done());
    }
    if is_kind(&target, Kind::Directory, machine) {
        return Ok(Msg::new()
            .s("path ")
            .r(path)
            .s(" is a folder \u{2014} a claim names one file; claim a file in it, or leave the claim out")
            .done());
    }
    if !is_kind(&target, Kind::Regular, machine) {
        let reason = Msg::new()
            .s("path ")
            .r(path)
            .s(" does not exist in the worktree");
        return Ok(if not_one_file(path) {
            reason
                .s(" \u{2014} a claim names one file, not a pattern or a line in a file")
                .done()
        } else {
            reason.done()
        });
    }
    if claim.kind == ClaimKind::Path {
        return Ok(None);
    }
    let unread = || {
        Msg::new()
            .r(path)
            .s(&format!(" {INDETERMINATE_REASON_MARKER}"))
            .done()
    };
    match machine.fs.stat(&target) {
        Ok(st) if st.size > MAX_MODULE_BYTES => {
            return Ok(Msg::new()
                .r(path)
                .s(&format!(
                    " is too large to AST-check (> {MAX_MODULE_BYTES} bytes)"
                ))
                .done());
        }
        Ok(_) => {}
        Err(_) => return Ok(unread()),
    }
    let Some(source) = read_text(&target, machine) else {
        return Ok(unread());
    };
    let Some(parsed) = modules.bindings(&source) else {
        return Ok(names_unread(path).or_else(|| {
            Msg::new()
                .r(path)
                .s(" does not parse as Python, so no name in it can be checked \u{2014} claim the path alone (`")
                .t(path)
                .s("`)")
                .done()
        }));
    };
    let name = &claim.name;
    if claim.kind == ClaimKind::Symbol {
        if parsed.defs.contains(name) {
            return Ok(None);
        }
        if parsed
            .assigns
            .iter()
            .any(|a| !a.annotated && a.name == *name)
        {
            return Ok(Msg::new()
                .s("`")
                .t(name)
                .s("` in ")
                .r(path)
                .s(" is a constant, not a def/class \u{2014} claim it with its value (`")
                .t(path)
                .s("::")
                .t(name)
                .s("=<value>`), or the path alone")
                .done());
        }
        return Ok(names_unread(path).or_else(|| {
            Msg::new()
                .s("`")
                .t(name)
                .s("` is not a top-level def/class in ")
                .r(path)
                .s(" \u{2014} methods and nested defs are not top-level bindings; claim the enclosing class or the path")
                .done()
        }));
    }
    // The last binding of the name is what the module holds.
    let bound = parsed
        .assigns
        .iter()
        .rev()
        .find(|a| (annotated || !a.annotated) && a.name == *name);
    if let Some(bound) = bound {
        let Some(current) = &bound.value else {
            return Ok(Msg::new()
                .s("`")
                .t(name)
                .s("` in ")
                .r(path)
                .s(" is not a literal assignment \u{2014} claim the path alone instead")
                .done());
        };
        if *current == claim.value {
            return Ok(None);
        }
        if current.contains(&UNDECODED) && !claim.value.contains(&UNDECODED) {
            return Ok(Msg::new()
                .s("`")
                .t(name)
                .s("` in ")
                .r(path)
                .s(&format!(
                    " {INDETERMINATE_REASON_MARKER}: the file is not UTF-8 and names no encoding"
                ))
                .done());
        }
        return Ok(Msg::new()
            .s("`")
            .t(name)
            .s("` in ")
            .r(path)
            .s(CURRENTLY)
            .t(current)
            .s("`, not `")
            .t(&claim.value)
            .s("` \u{2014} update the claim (and the body, if it states the old value)")
            .done());
    }
    Ok(names_unread(path).or_else(|| {
        Msg::new()
            .s("`")
            .t(name)
            .s("` is not assigned at module level in ")
            .r(path)
            .s(" (annotated assignments like `")
            .t(name)
            .s(": T = ...` are not readable as literal claims; claim the path alone instead)")
            .done()
    }))
}
