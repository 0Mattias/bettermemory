//! The served surface of `builder.build_server` as data: the server's
//! name and `INSTRUCTIONS` (70-86), the nine tools `_register_tools`
//! registers (238-291) in served order with their schemas as
//! `_strip_schema_titles` (381-453) leaves them, the `initialize` result
//! with mcp 2.3.0's protocol version negotiation, and the empty prompt,
//! resource and resource-template lists (see the README's "The server
//! builder (`builder.py`)").
//!
//! Every value is the result object as the wire carries it, in the key
//! order the SDK sends: the per-version result models are dumped by field
//! name, so a tool is `description`, `inputSchema`, `name`,
//! `outputSchema`, and the `initialize` result is `capabilities`,
//! `instructions`, `protocolVersion`, `serverInfo`. A schema keeps the
//! order pydantic writes it in: its properties in signature order.

use crate::json;
use crate::pyvalue::PyValue;
use crate::tool_handlers::descriptions::{
    DESC_EPISODE, DESC_MEMORY_ADMIN, DESC_MEMORY_RECORD_USE, DESC_MEMORY_REMOVE,
    DESC_MEMORY_SEARCH, DESC_MEMORY_SHOW, DESC_MEMORY_UPDATE, DESC_MEMORY_VERIFY,
    DESC_MEMORY_WRITE,
};
use crate::unicode::cps;

/// `serverInfo.name` (`build_server`'s `_Served("bettermemory", ...)`).
pub const SERVER_NAME: &str = "bettermemory";

/// `builder.INSTRUCTIONS`: the `initialize` result's `instructions`.
pub const INSTRUCTIONS: &str = concat!(
    "Memory between sessions lives in these tools, not in files.\n",
    "Search when the user refers to shared context you lack or a stored ",
    "preference could settle an ambiguity; otherwise do not.\n",
    "Write unasked whenever something durable appears: a preference, a ",
    "decision, a tool or config fact, finished work and its reason.\n",
    "A staleness_verdict other than fresh means a check failed or a record ",
    "objects; `reason` names it and its remedy. Act on it before relying ",
    "on the memory.\n",
    "Say briefly when a memory shaped your reply. In a loop, call ",
    "episode(action='handoff') at each iteration's start."
);

/// `mcp_types.version.HANDSHAKE_PROTOCOL_VERSIONS` of mcp_types 2.3.0:
/// the revisions an `initialize` can agree on.
pub const HANDSHAKE_PROTOCOL_VERSIONS: [&str; 4] =
    ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// `mcp_types.version.LATEST_HANDSHAKE_VERSION`: the answer to a requested
/// version outside the handshake set, the modern `2026-07-28` included.
pub const LATEST_HANDSHAKE_VERSION: &str = "2025-11-25";

/// `ServerRunner._negotiate_initialize`'s choice over a request whose
/// params validated: the requested version when the handshake set holds
/// it, else the latest handshake version.
pub fn negotiate(requested: &str) -> &str {
    if HANDSHAKE_PROTOCOL_VERSIONS.contains(&requested) {
        requested
    } else {
        LATEST_HANDSHAKE_VERSION
    }
}

/// One served tool: its name, its description and its scrubbed schemas
/// as JSON text in the wire's key order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServedTool {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: &'static str,
    pub output_schema: &'static str,
}

/// The output schema of a tool that returns a `dict`.
const DICT_OUTPUT: &str = r#"{"type":"object","additionalProperties":true}"#;

/// `memory_search`'s: a `list[dict]`, which the SDK wraps as `result`.
const LIST_OUTPUT: &str = concat!(
    r#"{"properties":{"result":{"items":{"additionalProperties":true,"type":"object"},"#,
    r#""type":"array"}},"required":["result"],"type":"object"}"#
);

const SEARCH_INPUT: &str = concat!(
    r#"{"properties":{"query":{"type":"string"},"#,
    r#""scopes":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""exclude_scopes":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""max_results":{"type":["integer","null"]},"#,
    r#""expand_top":{"default":false,"type":"boolean"},"#,
    r#""auto_scope":{"default":true,"type":"boolean"},"#,
    r#""since_prior_session":{"default":false,"type":"boolean"},"#,
    r#""mode":{"type":["string","null"]},"client":{"type":["string","null"]},"#,
    r#""model":{"type":["string","null"]}},"required":["query"],"type":"object"}"#
);

const SHOW_INPUT: &str =
    r#"{"properties":{"id":{"type":"string"}},"required":["id"],"type":"object"}"#;

const WRITE_INPUT: &str = concat!(
    r#"{"properties":{"content":{"type":"string"},"#,
    r#""scopes":{"items":{"type":"string"},"type":"array"},"#,
    r#""confidence":{"default":"medium","type":"string"},"#,
    r#""source":{"default":"inferred","type":"string"},"#,
    r#""force":{"default":false,"type":"boolean"},"#,
    r#""acknowledge_transient":{"default":false,"type":"boolean"},"#,
    r#""acknowledge_scope_mismatch":{"default":false,"type":"boolean"},"#,
    r#""acknowledge_credential":{"default":false,"type":"boolean"},"#,
    r#""acknowledge_user_claim":{"default":false,"type":"boolean"},"#,
    r#""category":{"default":"fact","type":"string"},"#,
    r#""claims":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""supersedes":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""review":{"additionalProperties":true,"type":"object"}},"#,
    r#""required":["content","scopes"],"type":"object"}"#
);

const UPDATE_INPUT: &str = concat!(
    r#"{"properties":{"id":{"type":"string"},"content":{"type":["string","null"]},"#,
    r#""scopes":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""confidence":{"type":["string","null"]},"category":{"type":["string","null"]},"#,
    r#""links":{"items":{"additionalProperties":true,"type":"object"},"#,
    r#""type":["array","null"]},"#,
    r#""acknowledge_credential":{"default":false,"type":"boolean"},"#,
    r#""acknowledge_transient":{"default":false,"type":"boolean"},"#,
    r#""acknowledge_user_claim":{"default":false,"type":"boolean"},"#,
    r#""acknowledge_truncation":{"default":false,"type":"boolean"},"#,
    r#""standing":{"type":["number","null"]},"said":{"type":["string","null"]},"#,
    r#""review":{"additionalProperties":true,"type":"object"}},"#,
    r#""required":["id"],"type":"object"}"#
);

const REMOVE_INPUT: &str = concat!(
    r#"{"properties":{"id":{"type":"string"},"#,
    r#""reason":{"default":"","type":"string"},"said":{"type":["string","null"]},"#,
    r#""acknowledge_credential":{"default":false,"type":"boolean"},"#,
    r#""restorable":{"default":false,"type":"boolean"}},"#,
    r#""required":["id"],"type":"object"}"#
);

const VERIFY_INPUT: &str = concat!(
    r#"{"properties":{"id":{"type":"string"},"note":{"type":["string","null"]},"#,
    r#""verified_paths":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""verified_commits":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""verified_versions":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""verified_absent_paths":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""claims":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""path_mode":{"default":"auto","enum":["auto","literal","reference"],"#,
    r#""type":"string"}},"required":["id"],"type":"object"}"#
);

const RECORD_USE_INPUT: &str = concat!(
    r#"{"properties":{"memory_ids":{"items":{"type":"string"},"type":"array"},"#,
    r#""outcome":{"type":"string"},"note":{"type":["string","null"]},"#,
    r#""claim_excerpts":{"items":{"type":["string","null"]},"type":["array","null"]}},"#,
    r#""required":["memory_ids","outcome"],"type":"object"}"#
);

const EPISODE_INPUT: &str = concat!(
    r#"{"properties":{"action":{"enum":["write","handoff"],"type":"string"},"#,
    r#""body":{"type":["string","null"]},"takeaway":{"type":["string","null"]},"#,
    r#""scopes":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""swarm_id":{"type":["string","null"]},"#,
    r#""prior_session_id":{"type":["string","null"]},"#,
    r#""max_episodes":{"type":["integer","null"]},"#,
    r#""include_bodies":{"default":false,"type":"boolean"}},"#,
    r#""required":["action"],"type":"object"}"#
);

const ADMIN_INPUT: &str = concat!(
    r#"{"properties":{"action":{"enum":["restore","tombstones","health","#,
    r#""rename_scope","conflicts","acknowledge_miss","disable_scope","enable_scope","#,
    r#""relations","answer_question","join_project","unjoin_project","#,
    r#""answer_standing"],"type":"string"},"#,
    r#""id":{"type":["string","null"]},"scope":{"type":["string","null"]},"#,
    r#""scopes":{"items":{"type":"string"},"type":["array","null"]},"#,
    r#""old_scope":{"type":["string","null"]},"new_scope":{"type":["string","null"]},"#,
    r#""scan":{"default":false,"type":"boolean"},"verdict":{"type":["string","null"]},"#,
    r#""note":{"type":["string","null"]},"reason":{"type":["string","null"]},"#,
    r#""before":{"type":["string","null"]},"#,
    r#""relations":{"additionalProperties":true,"type":"object"},"#,
    r#""answer":{"type":["string","null"]},"target":{"type":["string","null"]},"#,
    r#""said":{"type":["string","null"]},"#,
    r#""standing":{"additionalProperties":true,"type":"object"},"#,
    r#""section":{"type":["string","null"]},"query":{"type":["string","null"]}},"#,
    r#""required":["action"],"type":"object"}"#
);

const fn tool(
    name: &'static str,
    description: &'static str,
    input_schema: &'static str,
    output_schema: &'static str,
) -> ServedTool {
    ServedTool {
        name,
        description,
        input_schema,
        output_schema,
    }
}

/// The nine tools in the order `_register_tools` registers them, which is
/// the order `tools/list` serves.
pub const TOOLS: [ServedTool; 9] = [
    tool(
        "memory_search",
        DESC_MEMORY_SEARCH,
        SEARCH_INPUT,
        LIST_OUTPUT,
    ),
    tool("memory_show", DESC_MEMORY_SHOW, SHOW_INPUT, DICT_OUTPUT),
    tool("memory_write", DESC_MEMORY_WRITE, WRITE_INPUT, DICT_OUTPUT),
    tool(
        "memory_update",
        DESC_MEMORY_UPDATE,
        UPDATE_INPUT,
        DICT_OUTPUT,
    ),
    tool(
        "memory_remove",
        DESC_MEMORY_REMOVE,
        REMOVE_INPUT,
        DICT_OUTPUT,
    ),
    tool(
        "memory_verify",
        DESC_MEMORY_VERIFY,
        VERIFY_INPUT,
        DICT_OUTPUT,
    ),
    tool(
        "memory_record_use",
        DESC_MEMORY_RECORD_USE,
        RECORD_USE_INPUT,
        DICT_OUTPUT,
    ),
    tool("episode", DESC_EPISODE, EPISODE_INPUT, DICT_OUTPUT),
    tool("memory_admin", DESC_MEMORY_ADMIN, ADMIN_INPUT, DICT_OUTPUT),
];

fn dict(pairs: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        pairs
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

/// A schema constant as a tree. Private: only the nine tools' constants
/// reach it. It panics on text that is not JSON, which no constant is
/// (the golden test parses each one and compares it with the reference's
/// schema), so a panic here is a fault of this file, never of input.
fn schema(text: &str) -> PyValue {
    json::loads(&cps(text)).expect("a served schema constant is JSON")
}

impl ServedTool {
    /// The tool as `tools/list` serves it.
    pub fn value(&self) -> PyValue {
        dict(vec![
            ("description", PyValue::str(self.description)),
            ("inputSchema", schema(self.input_schema)),
            ("name", PyValue::str(self.name)),
            ("outputSchema", schema(self.output_schema)),
        ])
    }
}

/// The `tools/list` result.
pub fn tools_list_result() -> PyValue {
    let tools = TOOLS.iter().map(ServedTool::value).collect();
    dict(vec![("tools", PyValue::List(tools))])
}

/// The `initialize` result for a request whose params validated with the
/// protocol version `requested`; `version` is the product's version, the
/// reference's `bettermemory.__version__`.
pub fn initialize_result(requested: &str, version: &str) -> PyValue {
    let off = || PyValue::Bool(false);
    let capabilities = dict(vec![
        ("prompts", dict(vec![("listChanged", off())])),
        (
            "resources",
            dict(vec![("listChanged", off()), ("subscribe", off())]),
        ),
        ("tools", dict(vec![("listChanged", off())])),
    ]);
    dict(vec![
        ("capabilities", capabilities),
        ("instructions", PyValue::str(INSTRUCTIONS)),
        ("protocolVersion", PyValue::str(negotiate(requested))),
        (
            "serverInfo",
            dict(vec![
                ("name", PyValue::str(SERVER_NAME)),
                ("version", PyValue::str(version)),
            ]),
        ),
    ])
}

fn empty_list(key: &str) -> PyValue {
    dict(vec![(key, PyValue::List(Vec::new()))])
}

/// The `prompts/list` result: the server registers no prompt.
pub fn prompts_list_result() -> PyValue {
    empty_list("prompts")
}

/// The `resources/list` result: the server registers no resource.
pub fn resources_list_result() -> PyValue {
    empty_list("resources")
}

/// The `resources/templates/list` result.
pub fn resource_templates_list_result() -> PyValue {
    empty_list("resourceTemplates")
}

/// The `ping` result: the empty object.
pub fn ping_result() -> PyValue {
    PyValue::Dict(Vec::new())
}
