//! The bodies no client is served (`live::upkeep`), called as `tools/call`
//! calls a served one: the result a client of the release candidates read.
//! The arguments reach the body unchecked, one it does not have is left
//! out, and a required one that is missing is None.

use bettermemory_core::control_tokens::defang_control_tokens;
use bettermemory_core::live::upkeep::{AdminArgs, EpisodeArgs, RecordUseArgs, Upkeep};
use bettermemory_core::live::LiveTools;
use bettermemory_core::mcp_call::content::{call_tool_result, error_result};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::tool_handlers::forwarders::VerifyArgs;
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::{cps, to_string};

macro_rules! read {
    ($args:ident, $variant:ident, $given:expr, [$($req:ident),+]) => {{
        $(let $req = PyValue::None;)+
        let mut args = $args::new($($req),+);
        if let PyValue::Dict(pairs) = $given {
            for (name, value) in pairs {
                if let PyValue::Str(name) = name {
                    args.set(&to_string(name).unwrap_or_default(), value.clone());
                }
            }
        }
        Upkeep::$variant(args)
    }};
}

/// The `result` of a call of `tool`, or None for a tool that is served.
pub fn upkeep(tools: &LiveTools, tool: &str, given: &PyValue) -> Option<PyValue> {
    let call = match tool {
        VerifyArgs::TOOL => read!(VerifyArgs, Verify, given, [id]),
        RecordUseArgs::TOOL => read!(RecordUseArgs, RecordUse, given, [memory_ids, outcome]),
        EpisodeArgs::TOOL => read!(EpisodeArgs, Episode, given, [action]),
        AdminArgs::TOOL => read!(AdminArgs, Admin, given, [action]),
        _ => return None,
    };
    let failed = |detail: &[u32]| {
        let mut text = cps(&format!("Error executing tool {tool}"));
        text.extend_from_slice(detail);
        error_result(defang_control_tokens(&text))
    };
    Some(match tools.upkeep(call) {
        // A value the wire has no text for (a lone surrogate) is an error.
        Ok(value) => call_tool_result(&value, false).unwrap_or_else(|_| failed(&[])),
        Err(Failure::Tool(refusal)) => failed(&[cps(": "), refusal.text].concat()),
        Err(_) => failed(&[]),
    })
}
