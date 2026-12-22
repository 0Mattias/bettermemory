//! `handlers/tombstones.py`: the tombstones a session may see, and the
//! `tombstones` action's answers over them (`handlers/admin.py`).

use super::scope_toggle::checked;
use crate::handler_checks::validate_scope;
use crate::live::{dict, failure, texts, Call};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::tombstone_reads::list_tombstones;
use crate::tool_handlers::Failure;
use crate::unicode::casefold;

/// `TOMBSTONE_SCOPES_NAMED`.
pub const SCOPES_NAMED: usize = 100;
/// `TOMBSTONE_ROWS_HINT`.
pub const ROWS_HINT: &str =
    "Pass scopes=[...] or query=<text in the summary or id> for the rows.";

/// `memory_list_tombstones(deps, scopes=)`.
pub fn memory_list_tombstones(
    call: Call<'_>,
    scopes: Option<Vec<PyStr>>,
) -> Result<Vec<PyValue>, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    if let Some(given) = &scopes {
        for scope in given {
            validate_scope(scope).map_err(checked)?;
        }
    }
    let excluded = state.lock().disabled_scopes.clone();
    let found = call
        .deps
        .store
        .binding
        .with_connection(|c| list_tombstones(c, scopes.as_deref()))
        .map_err(failure::read)?;
    let kept: Vec<_> = found
        .iter()
        .filter(|s| !s.scopes.iter().any(|scope| excluded.contains(scope)))
        .collect();
    let rows: Vec<PyValue> = kept
        .iter()
        .map(|s| call.deps.responses.tombstone_summary_to_dict(s))
        .collect();
    call.record(
        "list_tombstones",
        vec![
            (
                "scopes_filter",
                scopes.as_ref().map_or(PyValue::None, texts),
            ),
            ("count", PyValue::int(rows.len() as i128)),
            ("returned", texts(kept.iter().map(|s| &s.id))),
        ],
    )?;
    Ok(rows)
}

/// The scopes of a rendered row.
fn scopes_of(row: &PyValue) -> Vec<PyStr> {
    match row.get("scopes") {
        Some(list) => crate::live::text_list(list).unwrap_or_default(),
        None => Vec::new(),
    }
}

/// `_tombstone_counts(rows)`.
pub fn counts(rows: &[PyValue]) -> PyValue {
    // `Counter`: first occurrence first, then a stable sort by count.
    let mut ranked: Vec<(PyStr, usize)> = Vec::new();
    let mut place = std::collections::HashMap::new();
    for scope in rows.iter().flat_map(scopes_of) {
        let at = *place.entry(scope.clone()).or_insert_with(|| {
            ranked.push((scope, 0));
            ranked.len() - 1
        });
        ranked[at].1 += 1;
    }
    ranked.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let named = ranked
        .iter()
        .take(SCOPES_NAMED)
        .map(|(scope, n)| (PyValue::Str(scope.clone()), PyValue::int(*n as i128)))
        .collect();
    let mut out = vec![
        ("tombstones_total", PyValue::int(rows.len() as i128)),
        ("by_scope", PyValue::Dict(named)),
    ];
    if ranked.len() > SCOPES_NAMED {
        out.push((
            "other_scopes",
            PyValue::int((ranked.len() - SCOPES_NAMED) as i128),
        ));
    }
    if !rows.is_empty() {
        out.push(("hint", PyValue::str(ROWS_HINT)));
    }
    dict(out)
}

/// `_matching(rows, query)`: the rows whose id or summary holds `query`,
/// case folded.
pub fn matching(rows: Vec<PyValue>, query: &[u32]) -> Vec<PyValue> {
    let needle = casefold(query);
    let holds = |row: &PyValue, key: &str| match row.get(key) {
        Some(PyValue::Str(text)) => {
            needle.is_empty()
                || casefold(text)
                    .windows(needle.len())
                    .any(|w| w == needle.as_slice())
        }
        _ => false,
    };
    rows.into_iter()
        .filter(|row| holds(row, "id") || holds(row, "summary"))
        .collect()
}
