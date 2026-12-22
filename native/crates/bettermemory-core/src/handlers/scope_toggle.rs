//! `handlers/scope_toggle.py`: `memory_scope_disable` and
//! `memory_scope_enable` over a live call.

use crate::handler_checks::{validate_scope, CheckError};
use crate::live::{dict, texts, Call};
use crate::pyvalue::PyValue;
use crate::tool_handlers::Failure;

/// `validate_scope`'s ValueError at the tool boundary.
pub(crate) fn checked(e: CheckError) -> Failure {
    Failure::Value(e.message().to_vec())
}

/// The scope turned on or off for the session: the scopes off, sorted.
pub fn memory_scope(call: Call<'_>, scope: &[u32], disable: bool) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    let clean = validate_scope(scope).map_err(checked)?;
    let disabled = {
        let mut st = state.lock();
        if disable {
            st.disable(clean.clone())
        } else {
            st.enable(&clean)
        }
    };
    let kind = if disable {
        "scope_disable"
    } else {
        "scope_enable"
    };
    call.record(kind, vec![("scope", PyValue::Str(clean))])?;
    Ok(dict(vec![("disabled_scopes", texts(&disabled))]))
}
