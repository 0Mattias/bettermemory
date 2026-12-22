//! What `claims.check_claim` and `symbols` read of a parsed module:
//! `ast.parse(source)` through [`parse_module_blocks`], its body's
//! definitions and single-Name assignments ([`Bindings`]) and the names
//! `symbols._top_level_names` and `symbols._all_names` collect. The walks
//! are explicit stacks, as the reference's are.
//!
//! [`ParsedModules`] serves both oracles and keeps whether a source was
//! one this port does not answer (a parse or a literal it declines, or
//! the parser's MemoryError, which the reference lets out): the oracles
//! then read None, and their caller must ask [`ParsedModules::declined`]
//! before it takes that for "does not parse".

use std::cell::Cell;
use std::collections::BTreeSet;

use super::literal::{canonical_repr, literal_eval, LiteralError};
use super::module_expr::{parse_module_blocks, Ctx, ExprError, Node, Tree};
use super::module_lex::translated;
use crate::claims::oracle::{Bindings, ModuleBindings};
use crate::pyvalue::PyStr;
use crate::symbols::{ModuleNames, NameSets};

/// `ast.parse`, read for the two oracles.
#[derive(Default)]
pub struct ParsedModules(Cell<bool>);

impl ParsedModules {
    /// Whether an answer so far was one this port does not have.
    pub fn declined(&self) -> bool {
        self.0.get()
    }

    /// `ast.parse(source)`; None where it raises what the reference
    /// catches, or declined.
    fn parse(&self, source: &[u32]) -> Option<Tree> {
        match parse_module_blocks(source) {
            Ok(tree) => Some(tree),
            // `second pass`: a SyntaxError or a ValueError, both caught.
            Err(ExprError::Declined("second pass")) => None,
            Err(ExprError::Refused("stack") | ExprError::Declined(_)) => {
                self.0.set(true);
                None
            }
            Err(ExprError::Refused(_)) => None,
        }
    }
}

fn is_definition(node: &Node) -> bool {
    matches!(node.kind, "FunctionDef" | "AsyncFunctionDef" | "ClassDef")
}

/// `_canonical_repr(ast.literal_eval(node))` of the node `text` spells,
/// None where it raises. The text is read in parentheses, since a value
/// may run over lines its own brackets, outside the span, joined.
fn literal(text: &[u32]) -> Result<Option<PyStr>, LiteralError> {
    let wrapped = [&[u32::from(b'(')], text, &[u32::from(b')')]].concat();
    match literal_eval(&wrapped).and_then(|value| canonical_repr(&value)) {
        Ok(text) => Ok(Some(text)),
        Err(LiteralError::Invalid(_)) => Ok(None),
        Err(gap) => Err(gap),
    }
}

impl ModuleBindings for ParsedModules {
    fn bindings(&self, source: &[u32]) -> Option<Bindings> {
        let tree = self.parse(source)?;
        let text = translated(source).ok()?;
        let mut out = Bindings::default();
        for &n in &tree.body {
            let node = &tree.nodes[n as usize];
            if is_definition(node) {
                out.defs.extend(node.name.as_deref().map(<[u32]>::to_vec));
                continue;
            }
            let ("Assign", &[target, value]) = (node.kind, tree.kids(n)) else {
                continue;
            };
            let target = &tree.nodes[target as usize];
            let ("Name", Some(name)) = (target.kind, &target.name) else {
                continue;
            };
            // Only a name's first binding is ever read.
            if out.assigns.iter().any(|(bound, _)| bound[..] == name[..]) {
                continue;
            }
            let value = &tree.nodes[value as usize];
            let value = literal(&text[value.start as usize..value.end as usize]);
            let value = value.unwrap_or_else(|_| {
                self.0.set(true);
                None
            });
            out.assigns.push((name.to_vec(), value));
        }
        Some(out)
    }
}

/// `(alias.asname or alias.name).split(".")[0]`.
fn imported(alias: &Node) -> Option<PyStr> {
    let name = alias.asname.as_deref().or(alias.name.as_deref())?;
    Some(name.split(|&c| c == u32::from(b'.')).next()?.to_vec())
}

fn is_import(node: &Node) -> bool {
    matches!(node.kind, "Import" | "ImportFrom")
}

/// `_top_level_names(tree)`.
fn top_level_names(tree: &Tree) -> BTreeSet<PyStr> {
    let mut names = BTreeSet::new();
    let mut stack = tree.body.clone();
    while let Some(n) = stack.pop() {
        let node = &tree.nodes[n as usize];
        if is_definition(node) {
            names.extend(node.name.as_deref().map(<[u32]>::to_vec));
            continue;
        }
        if node.kind == "Lambda" {
            continue;
        }
        let kids = tree.kids(n);
        if is_import(node) {
            names.extend(
                kids.iter()
                    .filter_map(|&k| imported(&tree.nodes[k as usize])),
            );
            continue;
        }
        if node.kind == "Name" && node.ctx == Ctx::Store {
            names.extend(node.name.as_deref().map(<[u32]>::to_vec));
        }
        stack.extend(kids);
    }
    names
}

/// `_all_names(tree)`.
fn all_names(tree: &Tree) -> BTreeSet<PyStr> {
    let mut names = BTreeSet::new();
    let mut stack = tree.body.clone();
    while let Some(n) = stack.pop() {
        let node = &tree.nodes[n as usize];
        let kids = tree.kids(n);
        let named = match node.kind {
            "Name" => node.ctx == Ctx::Store,
            "arg" | "Attribute" | "keyword" | "ExceptHandler" => true,
            _ => is_definition(node),
        };
        if named {
            names.extend(node.name.as_deref().map(<[u32]>::to_vec));
        }
        if is_import(node) {
            names.extend(
                kids.iter()
                    .filter_map(|&k| imported(&tree.nodes[k as usize])),
            );
        }
        stack.extend(kids);
    }
    names
}

impl ModuleNames for ParsedModules {
    fn names(&self, source: &[u32]) -> Option<NameSets> {
        let tree = self.parse(source)?;
        Some((top_level_names(&tree), all_names(&tree)))
    }
}
