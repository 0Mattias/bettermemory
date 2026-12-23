//! `handlers/admin.py`: `memory_admin`'s dispatch over a live call.

use super::{
    acknowledge_miss, capture_relations, conflicts, questions, rename_scope, restore, scope_toggle,
    standing, tombstones,
};
use crate::live::{dict, health, text, text_list, value_error, Call};
use crate::pyvalue::{repr_str, PyStr, PyValue};
use crate::tool_handlers::forwarders::AdminArgs;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, py_strip};

/// `_need(value, name, action)`.
fn need<'v>(value: &'v PyValue, name: &str, action: &[u32]) -> Result<&'v PyStr, Failure> {
    match text(value).filter(|v| !py_strip(v).is_empty()) {
        Some(given) => Ok(given),
        None => {
            let mut message = cps("action=");
            message.extend(repr_str(action));
            message.extend(cps(&format!(" needs `{name}`")));
            Err(Failure::Value(message))
        }
    }
}

/// `memory_admin(deps, action, ...)`.
pub fn memory_admin(call: Call<'_>, args: &AdminArgs) -> Result<PyValue, Failure> {
    let action = text(&args.action).cloned().unwrap_or_default();
    let name = crate::live::spelled(&action);
    if args.section != PyValue::None && name != "health" {
        return Err(value_error("`section` is health's; this action takes none"));
    }
    if args.query != PyValue::None && name != "tombstones" {
        return Err(value_error(
            "`query` is tombstones'; this action takes none",
        ));
    }
    match name.as_str() {
        "tombstones" => {
            let scopes = text_list(&args.scopes);
            let named = scopes.as_ref().is_some_and(|s| !s.is_empty());
            let rows = tombstones::memory_list_tombstones(call, scopes)?;
            if let Some(query) = text(&args.query).filter(|q| !q.is_empty()) {
                let rows = tombstones::matching(rows, query);
                return Ok(dict(vec![("tombstones", PyValue::List(rows))]));
            }
            if named {
                return Ok(dict(vec![("tombstones", PyValue::List(rows))]));
            }
            Ok(tombstones::counts(&rows))
        }
        "rename_scope" => rename_scope::memory_rename_scope(
            call,
            need(&args.old_scope, "old_scope", &action)?,
            need(&args.new_scope, "new_scope", &action)?,
        ),
        "disable_scope" | "enable_scope" => scope_toggle::memory_scope(
            call,
            need(&args.scope, "scope", &action)?,
            name == "disable_scope",
        ),
        "answer_standing" => {
            standing::answer_standing(call, args.standing.as_ref(), text(&args.said))
        }
        "answer_question" => questions::answer_question(
            call,
            text(&args.id),
            text(&args.answer),
            text(&args.target),
            text(&args.said),
        ),
        "join_project" => questions::join_project(call, text(&args.id), text(&args.said)),
        "unjoin_project" => questions::unjoin_project(call, text(&args.id)),
        "restore" => {
            restore::memory_restore(call, need(&args.id, "id", &action)?, text(&args.said))
        }
        "health" => health::memory_health(call, text(&args.section)),
        "conflicts" => conflicts::memory_conflicts(call, args),
        "acknowledge_miss" => match text(&args.before) {
            Some(before) => {
                acknowledge_miss::acknowledge_misses_before(call, before, text(&args.reason))
            }
            None => acknowledge_miss::memory_acknowledge_miss(
                call,
                need(&args.id, "id", &action)?,
                need(&args.reason, "reason", &action)?,
            ),
        },
        "relations" => capture_relations::capture_relations(call, args.relations.as_ref()),
        _ => {
            let mut message = cps("unknown memory_admin action ");
            message.extend(repr_str(&action));
            Err(Failure::Value(message))
        }
    }
}
