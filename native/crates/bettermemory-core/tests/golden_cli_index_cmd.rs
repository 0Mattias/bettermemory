//! `bettermemory index` against its fixtures: every case of
//! `cli_index_cmd.jsonl` (the reports, refusals and endings over the
//! generator's stand-in store, stated difference D1 among them) and of
//! `cli_index_cmd_python.jsonl` (the parser's exits and the bare `index`
//! help), each through the product's `main`; and the `index` and `index
//! rebuild` declarations against `cli_surface.json`'s.

mod common;

use std::collections::BTreeSet;

use bettermemory_core::argparse::{Action, ArgumentParser, Kind};
use bettermemory_core::cli::root::{build_product_parser, subparser};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::{cps, to_string};
use common::cli_index_cmd::{answer_of, argv, replay, run};
use common::parity::Ledger;
use common::{golden_path, jsonl};
use serde_json::{json, Value};

#[test]
fn cli_index_cmd_every_case() {
    let name = "cli_index_cmd.jsonl";
    let rows = jsonl(name);
    let header = &rows[0];
    let stated: BTreeSet<String> = header["stated_differences"]
        .as_object()
        .expect("stated differences")
        .keys()
        .cloned()
        .collect();
    let mut ledger = Ledger::new("cli_index_cmd_every_case", name);
    let mut differences = 0;
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{name}:{}", i + 1), || {
            if i == 0 {
                assert_eq!(row["fixture"], "cli_index_cmd");
                return;
            }
            let got = replay(row);
            let mut want = answer_of(row);
            want["calls"] = row["calls"].clone();
            assert_eq!(got, want, "{row}");
        });
        if let Some(id) = row.get("difference") {
            differences += 1;
            assert!(stated.contains(id.as_str().expect("an id")), "{row}");
            assert!(row.get("reference").is_some(), "{row}");
        }
    }
    assert!(!stated.is_empty() && differences > 0, "D1 has no row");
    assert_eq!(header["cases"].as_u64(), Some(rows.len() as u64 - 1));
    ledger.finish(rows.len());
}

#[test]
fn cli_index_cmd_python_every_case() {
    let name = "cli_index_cmd_python.jsonl";
    let rows = jsonl(name);
    let header = &rows[0];
    let mut ledger = Ledger::new("cli_index_cmd_python_every_case", name);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{name}:{}", i + 1), || {
            if i == 0 {
                assert_eq!(row["python"], "3.13.13");
                assert!(row.get("declined").is_none(), "declined: {row}");
                return;
            }
            assert_eq!(row["calls"], json!([]), "the parser's exits open nothing");
            let got = run(&argv(row), || panic!("the parser's exits open no store"));
            assert_eq!(got, answer_of(row), "{row}");
        });
    }
    if header.get("declined").is_none() {
        assert_eq!(header["cases"].as_u64(), Some(rows.len() as u64 - 1));
        assert!(rows.len() > 1);
    }
    ledger.finish(rows.len());
}

fn spell(text: &[u32]) -> Value {
    json!(to_string(text).expect("UTF-8"))
}

/// An action as `gen_cli`'s surface describes it, for the kinds the
/// `index` parsers hold.
fn argument(a: &Action, parser: &ArgumentParser) -> Value {
    let flags: Vec<Value> = a.option_strings.iter().map(|f| spell(f)).collect();
    let help = a.help.as_deref().map(spell).unwrap_or(Value::Null);
    match &a.kind {
        Kind::Help => json!({
            "action": "help", "dest": "help", "flags": flags, "help": help,
            "required": a.required,
        }),
        Kind::Parsers => {
            let sub = parser.subparsers.as_ref().expect("subparsers");
            let choices: Vec<Value> = sub.parsers.iter().map(|(n, _)| spell(n)).collect();
            json!({
                "action": "subcommands", "aliases": {}, "choices": choices,
                "dest": a.dest.as_deref().map(spell), "flags": flags, "help": help,
                "required": a.required,
            })
        }
        Kind::StoreTrue => json!({
            "action": "store_true", "choices": null,
            "default": a.default.as_ref().map(|d| match d {
                PyValue::Bool(b) => json!(b),
                other => panic!("a store_true default {other:?}"),
            }),
            "dest": a.dest.as_deref().map(spell), "flags": flags, "help": help,
            "metavar": null, "nargs": 0, "required": a.required, "type": null,
        }),
        other => panic!("an action the index parsers do not hold: {other:?}"),
    }
}

#[test]
fn the_index_declarations_are_cli_surfaces() {
    let name = "cli_surface.json";
    let surface: Value =
        serde_json::from_str(&std::fs::read_to_string(golden_path(name)).expect("read"))
            .expect("JSON");
    let root = build_product_parser("0.0.0+fixture", 78).expect("the parser");
    let mut ledger = Ledger::new("the_index_declarations_are_cli_surfaces", name);
    let mut checked = 0;
    for path in [vec!["index"], vec!["index", "rebuild"]] {
        checked += 1;
        ledger.case(path.join(" "), || {
            let want = surface["parsers"]
                .as_array()
                .expect("parsers")
                .iter()
                .find(|p| p["command"] == json!(path))
                .expect("the surface lists it");
            let mut parent = &root;
            let mut parser = &root;
            for word in &path {
                parent = parser;
                parser = subparser(parser, &cps(word)).expect("a ported parser");
            }
            let last = cps(path.last().expect("a word"));
            let help = parent
                .subparsers
                .as_ref()
                .expect("subparsers")
                .choices_help
                .iter()
                .find(|(n, _)| *n == last)
                .map(|(_, h)| spell(h))
                .expect("its help row");
            let got = json!({
                "arguments": parser.actions.iter().map(|a| argument(a, parser)).collect::<Vec<_>>(),
                "command": path,
                "description": parser.description.as_deref().map(spell),
                "help": help,
            });
            assert_eq!(&got, want);
        });
    }
    assert_eq!(checked, 2);
    ledger.finish(2);
}
