//! `handlers/rename_scope.py`: `memory_rename_scope` over a live call.

use super::scope_toggle::checked;
use crate::config::Setting;
use crate::handler_checks::validate_scope;
use crate::live::{dict, failure, texts, value_error, Call};
use crate::pyvalue::{repr, repr_str, PyValue};
use crate::store::write::WriteBoundary;
use crate::tool_handlers::Failure;
use crate::unicode::cps;

/// `memory_rename_scope(deps, old_scope, new_scope)`: the tombstones too.
pub fn memory_rename_scope(call: Call<'_>, old: &[u32], new: &[u32]) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    let old = validate_scope(old).map_err(checked)?;
    let new = validate_scope(new).map_err(checked)?;
    if old == new {
        return Err(value_error("old_scope and new_scope must differ"));
    }
    if let Setting::List(allowed) = call.deps.config.get("scopes", "allowed") {
        let mut allowed: Vec<_> = allowed.iter().map(|s| cps(s)).collect();
        if !allowed.is_empty() && !allowed.contains(&new) {
            allowed.sort();
            let mut text = cps("new_scope ");
            text.extend(repr_str(&new));
            text.extend(cps(" is not in the allowed list: "));
            text.extend(repr(&texts(&allowed)).map_err(Failure::Py)?);
            return Err(Failure::Value(text));
        }
    }
    let done = call
        .deps
        .store
        .binding
        .with_owner(|store, provider, commits| {
            let mut each = |at| {
                if at == WriteBoundary::Committed {
                    *commits += 1;
                }
            };
            store
                .rename_scope_hooked(provider, &old, &new, true, None, Some(&mut each))
                .map(|done| done.value)
        })
        .map_err(failure::record_write)?;
    let failed: Vec<PyValue> = done
        .failed
        .iter()
        .map(|(id, reason)| {
            dict(vec![
                ("id", PyValue::Str(id.clone())),
                (
                    "reason",
                    reason.clone().map_or(PyValue::None, PyValue::Str),
                ),
            ])
        })
        .collect();
    let count = |n: usize| PyValue::int(n as i128);
    call.record(
        "rename_scope",
        vec![
            ("old", PyValue::Str(old.clone())),
            ("new", PyValue::Str(new.clone())),
            ("include_tombstones", PyValue::Bool(true)),
            ("active_count", count(done.active.len())),
            ("tombstoned_count", count(done.tombstoned.len())),
            ("failed_count", count(failed.len())),
        ],
    )?;
    Ok(dict(vec![
        ("old_scope", PyValue::Str(old)),
        ("new_scope", PyValue::Str(new)),
        ("active", texts(&done.active)),
        ("tombstoned", texts(&done.tombstoned)),
        ("failed", PyValue::List(failed)),
    ]))
}
