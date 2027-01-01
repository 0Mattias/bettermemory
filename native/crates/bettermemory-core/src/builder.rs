//! The two pure schema scrubs of `builder.py`: `_strip_titles` (294-332)
//! and `_fold_types` (335-378), each an in-place walk over a JSON tree
//! (see the README's "The server builder (`builder.py`)").
//!
//! Both walk with an explicit stack, not native recursion. Each node's
//! edit reads only that node, and the walk then visits what the node
//! holds after the edit, so the order of visits does not change the
//! answer.
//!
//! [`surface`] holds the served surface `build_server` assembles: the
//! instructions, the five tools with their scrubbed schemas, the
//! `initialize` result and its protocol version negotiation, and the
//! empty prompt and resource lists.

pub mod surface;

use crate::pyvalue::PyValue;
use crate::unicode;

/// Whether `key` is the `str` `name`.
fn is_key(key: &PyValue, name: &str) -> bool {
    matches!(key, PyValue::Str(k) if *k == unicode::cps(name))
}

fn position(pairs: &[(PyValue, PyValue)], name: &str) -> Option<usize> {
    pairs.iter().position(|(k, _)| is_key(k, name))
}

/// The children a walk visits: a dict's values, except that a dict held
/// under `properties`, `$defs` or `definitions` is passed through to its
/// values; a list's items.
fn children<'a>(node: &'a mut PyValue, stack: &mut Vec<&'a mut PyValue>) {
    match node {
        PyValue::Dict(pairs) => {
            for (key, value) in pairs.iter_mut() {
                let named_map = ["properties", "$defs", "definitions"]
                    .iter()
                    .any(|name| is_key(key, name));
                if named_map && matches!(value, PyValue::Dict(_)) {
                    if let PyValue::Dict(subs) = value {
                        stack.extend(subs.iter_mut().map(|(_, sub)| sub));
                    }
                } else {
                    stack.push(value);
                }
            }
        }
        PyValue::List(items) => stack.extend(items.iter_mut()),
        _ => {}
    }
}

/// `_strip_titles(node)`: from every schema node, `title` popped and a
/// `default` of `None` deleted.
pub fn strip_titles(root: &mut PyValue) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let PyValue::Dict(pairs) = node {
            if let Some(i) = position(pairs, "title") {
                pairs.remove(i);
            }
            if let Some(i) = position(pairs, "default") {
                if matches!(pairs[i].1, PyValue::None) {
                    pairs.remove(i);
                }
            }
        }
        children(node, &mut stack);
    }
}

/// The type a branch of an `anyOf` names, for one that folds: a dict of one
/// named type with no `$ref` and no `anyOf` of its own.
fn named_type(branch: &PyValue) -> Option<&PyValue> {
    let PyValue::Dict(pairs) = branch else {
        return None;
    };
    if position(pairs, "anyOf").is_some() || position(pairs, "$ref").is_some() {
        return None;
    }
    match &pairs[position(pairs, "type")?].1 {
        named @ PyValue::Str(_) => Some(named),
        _ => None,
    }
}

/// The edit `_fold_types` makes to one dict, if its shape folds.
fn fold_one(pairs: &mut Vec<(PyValue, PyValue)>) {
    let Some(at) = position(pairs, "anyOf") else {
        return;
    };
    let PyValue::List(branches) = &pairs[at].1 else {
        return;
    };
    let bare = |branch: &PyValue| matches!(branch, PyValue::Dict(said) if said.len() == 1);
    if branches.len() != 2
        || position(pairs, "type").is_some()
        || branches.iter().any(|branch| named_type(branch).is_none())
        || !branches.iter().any(bare)
    {
        return;
    }
    let mut named = branches.clone();
    named.sort_by_key(|branch| named_type(branch) == Some(&PyValue::str("null")));
    let types = named.iter().filter_map(named_type).cloned().collect();
    pairs.remove(at);
    let said = named.iter().filter_map(|branch| match branch {
        PyValue::Dict(said) => Some(said),
        _ => None,
    });
    let folded: Vec<_> = said
        .flatten()
        .filter(|(key, _)| !is_key(key, "type"))
        .cloned()
        .chain([(PyValue::str("type"), PyValue::List(types))])
        .collect();
    for (key, value) in folded {
        match pairs.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => pairs.push((key, value)),
        }
    }
}

/// `_fold_types(node)`: every two-branch `anyOf` of named types, one
/// of them bare, folded into a type list.
pub fn fold_types(root: &mut PyValue) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let PyValue::Dict(pairs) = node {
            fold_one(pairs);
        }
        children(node, &mut stack);
    }
}
