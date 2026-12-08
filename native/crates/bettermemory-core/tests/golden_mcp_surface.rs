//! Every case of `mcp_surface_served.jsonl` and the whole of
//! `tool_surface.json` against `builder::surface`: each `initialize`
//! result, the `tools/list` result, the empty lists and `ping` under each
//! handshake version and the modern `2026-07-28`, as values and as text in
//! the wire's key order; the served order of the tools, their keys and their
//! properties; the handshake versions. The rows marked `owner: mcp_call`
//! (an `initialize` refused before negotiation) are the envelope's, not
//! this unit's: they are listed by name and skipped.
//!
//! Beside the files: each served input schema against the forwarder's
//! parameters (order, required set, defaults), and the scrubs, which
//! leave every constant schema as it is.

mod common;

use bettermemory_core::builder::surface::{
    initialize_result, ping_result, prompts_list_result, resource_templates_list_result,
    resources_list_result, tools_list_result, ServedTool, HANDSHAKE_PROTOCOL_VERSIONS,
    INSTRUCTIONS, LATEST_HANDSHAKE_VERSION, SERVER_NAME, TOOLS,
};
use bettermemory_core::builder::{fold_nullable, strip_titles};
use bettermemory_core::json::{dumps, loads, DumpOptions};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::tool_handlers::forwarders::{
    AdminArgs, EpisodeArgs, RecordUseArgs, RemoveArgs, SearchArgs, ShowArgs, UpdateArgs,
    VerifyArgs, WriteArgs,
};
use bettermemory_core::unicode::{cps, to_string};
use serde_json::Value;

const FILE: &str = "mcp_surface_served.jsonl";
const VERSION: &str = "0.0.0+fixture";
const MCP_CALL_ROWS: [&str; 8] = [
    "initialize.version_not_a_string",
    "initialize.version_null",
    "initialize.version_missing",
    "initialize.capabilities_missing",
    "initialize.capabilities_null",
    "initialize.client_info_missing",
    "initialize.client_info_without_version",
    "initialize.no_params",
];
/// The methods each listed connection asks after `initialize`.
const LISTS: [&str; 5] = [
    "tools/list",
    "prompts/list",
    "resources/list",
    "resources/templates/list",
    "ping",
];
/// The requested versions whose connection asks `LISTS`.
const LISTS_UNDER: [&str; 5] = [
    "2024-11-05",
    "2025-03-26",
    "2025-06-18",
    "2025-11-25",
    "2026-07-28",
];

/// A schema constant as a tree.
fn schema(text: &str) -> PyValue {
    loads(&cps(text)).unwrap()
}

/// `json.dumps(value, ensure_ascii=True, separators=(",", ":"))`, the
/// generator's `result_text`: the key order as held.
fn wire_text(value: &PyValue) -> String {
    let options = DumpOptions {
        sort_keys: false,
        item_separator: ",",
        key_separator: ":",
        ..DumpOptions::DEFAULT
    };
    to_string(&dumps(value, options).unwrap()).unwrap()
}

fn sorted_text(value: &PyValue) -> String {
    to_string(&dumps(value, DumpOptions::SORTED_ASCII_COMPACT).unwrap()).unwrap()
}

/// A golden value as a tree (serde's map is sorted, so only a sorted
/// comparison reads it).
fn tree(value: &Value) -> PyValue {
    loads(&cps(&serde_json::to_string(value).unwrap())).unwrap()
}

fn keys(value: &PyValue) -> Vec<String> {
    match value {
        PyValue::Dict(pairs) => pairs
            .iter()
            .map(|(k, _)| match k {
                PyValue::Str(s) => to_string(s).unwrap(),
                other => panic!("a non-str key {other:?}"),
            })
            .collect(),
        other => panic!("not a dict: {other:?}"),
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("a list")
        .iter()
        .map(|v| v.as_str().expect("a str").to_owned())
        .collect()
}

/// The port's answer to a row, or None for an `owner: mcp_call` row.
fn answer(row: &Value) -> Option<PyValue> {
    if row.get("owner").is_some() {
        assert_eq!(row["owner"], "mcp_call");
        return None;
    }
    let method = row["method"].as_str().unwrap();
    Some(match method {
        "initialize" => {
            initialize_result(row["params"]["protocolVersion"].as_str().unwrap(), VERSION)
        }
        "tools/list" => tools_list_result(),
        "prompts/list" => prompts_list_result(),
        "resources/list" => resources_list_result(),
        "resources/templates/list" => resource_templates_list_result(),
        "ping" => ping_result(),
        other => panic!("unknown method {other}"),
    })
}

fn check_order(row: &Value) {
    let names: Vec<&str> = TOOLS.iter().map(|t| t.name).collect();
    assert_eq!(strings(&row["tools"]), names, "served order");
    let per_tool = row["per_tool"].as_array().unwrap();
    assert_eq!(per_tool.len(), TOOLS.len());
    for (entry, tool) in per_tool.iter().zip(TOOLS.iter()) {
        let value = tool.value();
        assert_eq!(entry["name"], tool.name);
        assert_eq!(strings(&entry["keys"]), keys(&value), "{}", tool.name);
        for (leg, key) in [("input", "inputSchema"), ("output", "outputSchema")] {
            let schema = value.get(key).unwrap();
            assert_eq!(
                strings(&entry[format!("{leg}_keys")]),
                keys(schema),
                "{} {key}",
                tool.name
            );
            match schema.get("properties") {
                Some(props) => assert_eq!(
                    strings(&entry[format!("{leg}_properties")]),
                    keys(props),
                    "{} {key} properties",
                    tool.name
                ),
                None => assert!(entry.get(format!("{leg}_properties")).is_none()),
            }
        }
    }
}

#[test]
fn every_row_of_mcp_surface() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["fixture"], "mcp_surface_served");
    assert_eq!(header["server_version"], VERSION);
    assert_eq!(
        strings(&header["handshake_protocol_versions"]),
        HANDSHAKE_PROTOCOL_VERSIONS
    );
    assert_eq!(header["latest_handshake_version"], LATEST_HANDSHAKE_VERSION);
    assert_eq!(strings(&header["owner_mcp_call"]), MCP_CALL_ROWS);
    assert_eq!(strings(&header["lists"]), LISTS);
    assert_eq!(strings(&header["lists_under"]), LISTS_UNDER);
    let rows = &lines[1..];
    let mut checked = 0;
    let mut skipped = Vec::new();
    for row in rows {
        let case = row["case"].as_str().unwrap();
        if case == "order" {
            check_order(row);
            checked += 1;
            continue;
        }
        match answer(row) {
            None => {
                assert!(
                    row.get("error").is_some() && row.get("result").is_none(),
                    "{case}"
                );
                skipped.push(case.to_owned());
            }
            Some(port) => {
                assert_eq!(
                    wire_text(&port),
                    row["result_text"].as_str().unwrap(),
                    "{case}"
                );
                assert_eq!(
                    sorted_text(&port),
                    sorted_text(&tree(&row["result"])),
                    "{case}"
                );
                checked += 1;
            }
        }
    }
    assert_eq!(skipped, MCP_CALL_ROWS, "the rows left to mcp_call");
    // Every handshake version is echoed, and the file asks each of them.
    for v in HANDSHAKE_PROTOCOL_VERSIONS {
        assert!(
            rows.iter().any(|r| r["case"] == format!("initialize.{v}")),
            "{v}"
        );
    }
    // Each list is asked, and compared above, under every handshake
    // version and the modern revision: a result that followed the
    // negotiated version would fail one of them.
    for v in LISTS_UNDER {
        for method in LISTS {
            let case = format!("{method}@{v}");
            let row = rows
                .iter()
                .find(|r| r["case"] == case.as_str())
                .unwrap_or_else(|| panic!("no row {case}"));
            assert_eq!(row["method"], method, "{case}");
            assert!(row.get("result_text").is_some(), "{case}");
        }
    }
    common::assert_count(FILE, checked + skipped.len(), rows.len());
}

#[test]
fn tool_surface_json_whole() {
    let path = common::golden_path("tool_surface.json");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(doc["server_name"], SERVER_NAME);
    assert_eq!(doc["instructions"], INSTRUCTIONS);
    let tools = doc["tools"].as_array().unwrap();
    assert_eq!(tools.len(), TOOLS.len());
    for (golden, tool) in tools.iter().zip(TOOLS.iter()) {
        assert_eq!(
            sorted_text(&tool.value()),
            sorted_text(&tree(golden)),
            "{}",
            tool.name
        );
    }
    common::assert_count("tool_surface.json", tools.len() + 2, tools.len() + 2);
}

/// Each parameter of a forwarder: its name, whether it is required, and
/// the default the schema states (None: no `default` key).
fn parameters(
    fields: Vec<(&'static str, Option<&PyValue>)>,
    required: &[&str],
) -> Vec<(String, bool, Option<PyValue>)> {
    fields
        .into_iter()
        .map(|(name, value)| {
            let req = required.contains(&name);
            let default = match value {
                _ if req => None,
                None | Some(PyValue::None) => None,
                Some(v) => Some(v.clone()),
            };
            (name.to_owned(), req, default)
        })
        .collect()
}

fn forwarder(tool: &str) -> Vec<(String, bool, Option<PyValue>)> {
    let v = || PyValue::str("x");
    match tool {
        "memory_search" => parameters(SearchArgs::new(v()).fields(), SearchArgs::REQUIRED),
        "memory_show" => parameters(ShowArgs::new(v()).fields(), ShowArgs::REQUIRED),
        "memory_write" => parameters(WriteArgs::new(v(), v()).fields(), WriteArgs::REQUIRED),
        "memory_update" => parameters(UpdateArgs::new(v()).fields(), UpdateArgs::REQUIRED),
        "memory_remove" => parameters(RemoveArgs::new(v(), v()).fields(), RemoveArgs::REQUIRED),
        "memory_verify" => parameters(VerifyArgs::new(v()).fields(), VerifyArgs::REQUIRED),
        "memory_record_use" => parameters(
            RecordUseArgs::new(v(), v()).fields(),
            RecordUseArgs::REQUIRED,
        ),
        "episode" => parameters(EpisodeArgs::new(v()).fields(), EpisodeArgs::REQUIRED),
        "memory_admin" => parameters(AdminArgs::new(v()).fields(), AdminArgs::REQUIRED),
        other => panic!("no forwarder for {other}"),
    }
}

#[test]
fn each_input_schema_states_its_forwarders_parameters() {
    let tools = [
        SearchArgs::TOOL,
        ShowArgs::TOOL,
        WriteArgs::TOOL,
        UpdateArgs::TOOL,
        RemoveArgs::TOOL,
        VerifyArgs::TOOL,
        RecordUseArgs::TOOL,
        EpisodeArgs::TOOL,
        AdminArgs::TOOL,
    ];
    assert_eq!(tools.map(str::to_owned), TOOLS.map(|t| t.name.to_owned()));
    for tool in TOOLS {
        let input = schema(tool.input_schema);
        let props = input.get("properties").unwrap();
        let required: Vec<String> = match input.get("required").unwrap() {
            PyValue::List(items) => items
                .iter()
                .map(|i| match i {
                    PyValue::Str(s) => to_string(s).unwrap(),
                    _ => panic!(),
                })
                .collect(),
            _ => panic!(),
        };
        let expected = forwarder(tool.name);
        assert_eq!(
            keys(props),
            expected.iter().map(|p| p.0.clone()).collect::<Vec<_>>(),
            "{}",
            tool.name
        );
        let want: Vec<String> = expected
            .iter()
            .filter(|p| p.1)
            .map(|p| p.0.clone())
            .collect();
        assert_eq!(required, want, "{} required", tool.name);
        for (name, _, default) in expected {
            let got = props.get(&name).unwrap().get("default").cloned();
            assert_eq!(got, default, "{} {name} default", tool.name);
        }
    }
}

#[test]
fn the_scrubs_leave_every_constant_schema_as_it_is() {
    for tool in TOOLS {
        for text in [tool.input_schema, tool.output_schema] {
            let before = schema(text);
            let mut after = before.clone();
            strip_titles(&mut after);
            fold_nullable(&mut after);
            assert_eq!(after, before, "{}", tool.name);
            // The constant is compact JSON text in the order it is served.
            assert_eq!(wire_text(&before), text, "{}", tool.name);
        }
    }
}

#[test]
fn a_served_tool_holds_its_parts() {
    let t: ServedTool = TOOLS[0];
    let v = t.value();
    assert_eq!(
        keys(&v),
        ["description", "inputSchema", "name", "outputSchema"]
    );
}
