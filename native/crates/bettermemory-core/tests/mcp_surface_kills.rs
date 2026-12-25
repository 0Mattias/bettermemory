//! Plausible wrong surfaces, each failed by `mcp_surface_served.jsonl`: a tool
//! out of order, a description, a default or a required set changed, the
//! properties sorted, a capability flag turned on, `serverInfo` given a
//! key, and three wrong negotiations (always the latest, always the
//! request, and the deprecated union that also echoes `2026-07-28`). The
//! port itself passes the same check, and its negotiation holds over
//! hostile requested versions.

mod common;

use bettermemory_core::builder::surface::{
    initialize_result, negotiate, tools_list_result, HANDSHAKE_PROTOCOL_VERSIONS,
    LATEST_HANDSHAKE_VERSION,
};
use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::to_string;
use serde_json::Value;

const VERSION: &str = "0.0.0+fixture";

fn wire_text(value: &PyValue) -> String {
    let options = DumpOptions {
        sort_keys: false,
        item_separator: ",",
        key_separator: ":",
        ..DumpOptions::DEFAULT
    };
    to_string(&dumps(value, options).unwrap()).unwrap()
}

/// Whether a surface (its `tools/list` result and its `initialize`
/// answer) gives every row of the file its pinned text.
fn passes(tools: &PyValue, init: &dyn Fn(&str) -> PyValue) -> bool {
    let rows = common::jsonl("mcp_surface_served.jsonl");
    let mut seen = 0;
    for row in &rows[1..] {
        if row.get("owner").is_some() || row["case"] == "order" {
            continue;
        }
        let port = match row["method"].as_str().unwrap() {
            "initialize" => init(row["params"]["protocolVersion"].as_str().unwrap()),
            "tools/list" => tools.clone(),
            _ => continue,
        };
        seen += 1;
        if wire_text(&port) != row["result_text"].as_str().unwrap() {
            return false;
        }
    }
    assert_eq!(
        seen, 13,
        "rows read: eight initialize and tools/list under five requested versions"
    );
    true
}

fn port_init(requested: &str) -> PyValue {
    initialize_result(requested, VERSION)
}

fn tool_list(result: &mut PyValue) -> &mut Vec<PyValue> {
    match result {
        PyValue::Dict(pairs) => match &mut pairs[0].1 {
            PyValue::List(items) => items,
            _ => panic!(),
        },
        _ => panic!(),
    }
}

fn entry<'a>(value: &'a mut PyValue, key: &str) -> &'a mut PyValue {
    match value {
        PyValue::Dict(pairs) => {
            &mut pairs
                .iter_mut()
                .find(|(k, _)| *k == PyValue::str(key))
                .unwrap_or_else(|| panic!("no key {key}"))
                .1
        }
        _ => panic!("not a dict at {key}"),
    }
}

fn mutated(edit: impl FnOnce(&mut Vec<PyValue>)) -> PyValue {
    let mut result = tools_list_result();
    edit(tool_list(&mut result));
    result
}

#[test]
fn the_port_passes() {
    assert!(passes(&tools_list_result(), &port_init));
}

#[test]
fn a_tool_out_of_order_fails() {
    for (a, b) in [(0, 1), (7, 8), (2, 3)] {
        let t = mutated(|tools| tools.swap(a, b));
        assert!(!passes(&t, &port_init), "swap {a} {b}");
    }
}

#[test]
fn a_changed_description_fails() {
    let t = mutated(|tools| {
        let d = entry(&mut tools[4], "description");
        *d = PyValue::str("Forget a memory for good: its text goes from the store and its log");
    });
    assert!(!passes(&t, &port_init));
}

#[test]
fn a_changed_default_fails() {
    let t = mutated(|tools| {
        let props = entry(entry(&mut tools[2], "inputSchema"), "properties");
        *entry(entry(props, "confidence"), "default") = PyValue::str("high");
    });
    assert!(!passes(&t, &port_init));
    // A default stated where the reference states none (a `null` the
    // scrub would have removed).
    let t = mutated(|tools| {
        let props = entry(entry(&mut tools[0], "inputSchema"), "properties");
        if let PyValue::Dict(pairs) = entry(props, "mode") {
            pairs.insert(0, (PyValue::str("default"), PyValue::None));
        }
    });
    assert!(!passes(&t, &port_init));
}

#[test]
fn a_changed_required_set_fails() {
    let t = mutated(|tools| {
        if let PyValue::List(req) = entry(entry(&mut tools[2], "inputSchema"), "required") {
            req.pop();
        }
    });
    assert!(!passes(&t, &port_init));
}

#[test]
fn sorted_properties_fail() {
    let t = mutated(|tools| {
        if let PyValue::Dict(pairs) = entry(entry(&mut tools[0], "inputSchema"), "properties") {
            pairs.sort_by_key(|(k, _)| format!("{k:?}"));
        }
    });
    assert!(!passes(&t, &port_init));
}

#[test]
fn a_capability_flag_turned_on_fails() {
    for (cap, flag) in [
        ("tools", "listChanged"),
        ("resources", "subscribe"),
        ("prompts", "listChanged"),
    ] {
        let init = |requested: &str| {
            let mut r = port_init(requested);
            *entry(entry(entry(&mut r, "capabilities"), cap), flag) = PyValue::Bool(true);
            r
        };
        assert!(!passes(&tools_list_result(), &init), "{cap}.{flag}");
    }
}

#[test]
fn a_server_info_title_fails() {
    let init = |requested: &str| {
        let mut r = port_init(requested);
        if let PyValue::Dict(pairs) = entry(&mut r, "serverInfo") {
            pairs.push((PyValue::str("title"), PyValue::str("bettermemory")));
        }
        r
    };
    assert!(!passes(&tools_list_result(), &init));
}

fn with_version(requested: &str, answer: &str) -> PyValue {
    let mut r = port_init(requested);
    *entry(&mut r, "protocolVersion") = PyValue::str(answer);
    r
}

#[test]
fn always_the_latest_fails() {
    assert!(!passes(&tools_list_result(), &|v| with_version(
        v,
        LATEST_HANDSHAKE_VERSION
    )));
}

#[test]
fn always_the_request_fails() {
    assert!(!passes(&tools_list_result(), &|v| with_version(v, v)));
}

#[test]
fn negotiating_over_the_union_fails() {
    // mcp_types' deprecated SUPPORTED_PROTOCOL_VERSIONS: the handshake set
    // and the modern revision.
    let union = |v: &str| {
        let echo = HANDSHAKE_PROTOCOL_VERSIONS.contains(&v) || v == "2026-07-28";
        with_version(v, if echo { v } else { LATEST_HANDSHAKE_VERSION })
    };
    assert!(!passes(&tools_list_result(), &union));
}

#[test]
fn negotiation_over_hostile_versions() {
    let long = "2025-11-25".repeat(100_000);
    for v in [
        "",
        " 2025-06-18",
        "2025-06-18 ",
        "2025-06-1",
        "2025-06-188",
        "2O25-06-18",
        "２０２５-06-18",
        "2025-06-18\0",
        long.as_str(),
    ] {
        assert_eq!(
            negotiate(v),
            LATEST_HANDSHAKE_VERSION,
            "{:?}",
            v.chars().take(20).collect::<String>()
        );
    }
    for v in HANDSHAKE_PROTOCOL_VERSIONS {
        // A request's text is not the constant: the answer echoes it.
        let owned: String = v.into();
        assert_eq!(negotiate(&owned), v);
    }
    // A very large product version is carried as given.
    let big = "9".repeat(1 << 20);
    let r = initialize_result("2024-11-05", &big);
    let text = wire_text(&r);
    assert!(text.ends_with(&format!("\"version\":\"{big}\"}}}}")));
    // Surrounding spaces and a non-ASCII letter are carried as given too.
    let spaced = initialize_result("2024-11-05", " 9.0.0 \u{e9}");
    assert!(wire_text(&spaced).ends_with("\"version\":\" 9.0.0 \\u00e9\"}}"));
    assert_eq!(
        spaced.get("serverInfo").unwrap().get("version"),
        Some(&PyValue::str(" 9.0.0 \u{e9}"))
    );
}

#[test]
fn the_file_holds_the_modern_revision() {
    let rows: Vec<Value> = common::jsonl("mcp_surface_served.jsonl");
    let modern = rows
        .iter()
        .find(|r| r["case"] == "initialize.2026-07-28")
        .expect("the modern revision's row");
    assert_eq!(
        modern["result"]["protocolVersion"],
        LATEST_HANDSHAKE_VERSION
    );
}
