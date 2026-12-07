//! `bettermemory eval`'s parser, flag checks and window plan against
//! `cli_eval.jsonl` (the plans of accepted argvs, each refusal by its
//! status and kind), each through the product parser and `cli::eval`'s
//! plan and again through the product's `main`; and the `eval`
//! declaration and the `int` probes against `cli_surface.json`'s.

mod common;

use bettermemory_core::argparse::{Action, Kind, Parsed, Type, Unfilled};
use bettermemory_core::cli::root::{build_product_parser, subparser};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::{cps, to_string};
use common::cli_eval::{answer, argv, kind, now, product, row_of, Ended};
use common::parity::Ledger;
use common::{golden_path, jsonl};
use serde_json::{json, Value};

#[test]
fn cli_eval_every_case() {
    let name = "cli_eval.jsonl";
    let rows = jsonl(name);
    let header = &rows[0];
    let mut ledger = Ledger::new("cli_eval_every_case", name);
    let (mut plans, mut refusals) = (0, 0);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{name}:{}", i + 1), || {
            if i == 0 {
                assert_eq!(row["fixture"], "cli_eval");
                assert_eq!(row["now"], json!(now().isoformat()));
                return;
            }
            let a = argv(row);
            match answer(&a, 78, now()) {
                Ended::Plan(p) => {
                    assert_eq!(p.now, now());
                    let want = json!({ "mode": row["mode"], "call": row["call"] });
                    assert_eq!(row_of(&p), want, "{row}");
                    assert_eq!(product(&a, 78, now()), Err(()), "a plan is not ported yet");
                    plans += 1;
                }
                Ended::Exit(o, r) => {
                    assert_eq!(json!(o.code), row["code"], "{row}");
                    assert_eq!(kind(&o, &r), row["refusal"], "{row}");
                    assert!(o.stdout.is_empty());
                    assert_eq!(product(&a, 78, now()), Ok(o), "{row}");
                    refusals += 1;
                }
            }
        });
    }
    assert_eq!(header["cases"].as_u64(), Some(rows.len() as u64 - 1));
    assert!(plans > 0 && refusals > 0);
    ledger.finish(rows.len());
}

fn spell(text: &[u32]) -> Value {
    json!(to_string(text).expect("UTF-8"))
}

fn default_of(v: &Option<PyValue>) -> Value {
    match v {
        None | Some(PyValue::None) => Value::Null,
        Some(PyValue::Bool(b)) => json!(b),
        Some(PyValue::Str(s)) => spell(s),
        Some(PyValue::Int(t)) => json!(t.parse::<i64>().expect("a small int")),
        Some(other) => panic!("a default the eval parser does not hold: {other:?}"),
    }
}

/// An action as `gen_cli`'s surface describes it.
fn argument(a: &Action) -> Value {
    let flags: Vec<Value> = a.option_strings.iter().map(|f| spell(f)).collect();
    let help = a.help.as_deref().map(spell).unwrap_or(Value::Null);
    let dest = a.dest.as_deref().map(spell);
    match &a.kind {
        Kind::Help => json!({
            "action": "help", "dest": "help", "flags": flags, "help": help,
            "required": a.required,
        }),
        Kind::StoreTrue => json!({
            "action": "store_true", "choices": null, "default": default_of(&a.default),
            "dest": dest, "flags": flags, "help": help,
            "metavar": null, "nargs": 0, "required": a.required, "type": null,
        }),
        Kind::Store => json!({
            "action": "store", "choices": null, "default": default_of(&a.default),
            "dest": dest, "flags": flags, "help": help,
            "metavar": a.metavar.as_deref().map(spell), "nargs": null,
            "required": a.required,
            "type": match a.ty {
                None => Value::Null,
                Some(Type::Str) => json!("str"),
                Some(Type::Int) => json!("int"),
            },
        }),
        other => panic!("an action the eval parser does not hold: {other:?}"),
    }
}

#[test]
fn the_eval_declaration_is_cli_surfaces() {
    let name = "cli_surface.json";
    let surface: Value =
        serde_json::from_str(&std::fs::read_to_string(golden_path(name)).expect("read"))
            .expect("JSON");
    let root = build_product_parser("0.0.0+fixture", 78).expect("the parser");
    let mut ledger = Ledger::new("the_eval_declaration_is_cli_surfaces", name);
    let mut checked = 0;
    checked += 1;
    ledger.case("eval", || {
        let want = surface["parsers"]
            .as_array()
            .expect("parsers")
            .iter()
            .find(|p| p["command"] == json!(["eval"]))
            .expect("the surface lists it");
        let parser = subparser(&root, &cps("eval")).expect("a ported parser");
        let help = root
            .subparsers
            .as_ref()
            .expect("subparsers")
            .choices_help
            .iter()
            .find(|(n, _)| *n == cps("eval"))
            .map(|(_, h)| spell(h))
            .expect("its help row");
        let got = json!({
            "arguments": parser.actions.iter().map(argument).collect::<Vec<_>>(),
            "command": ["eval"],
            "description": parser.description.as_deref().map(spell),
            "help": help,
        });
        assert_eq!(&got, want);
    });
    // `type_rules.int`: each probe text through `--min-retrievals`.
    let probes = surface["type_rules"]["int"].as_array().expect("int probes");
    for probe in probes {
        checked += 1;
        ledger.case(format!("int {probe}"), || {
            let text = probe["text"].as_str().expect("a probe text");
            let argv = [cps("eval"), cps("--min-retrievals"), cps(text)];
            match root.parse_args(&argv, 78, &Unfilled).expect("ported") {
                Parsed::Namespace(ns) => {
                    let got = &ns
                        .iter()
                        .find(|(k, _)| *k == cps("min_retrievals"))
                        .expect("set")
                        .1;
                    let want = probe["value"].as_i64().expect("a value");
                    assert_eq!(got, &PyValue::int(i128::from(want)), "{probe}");
                }
                Parsed::Exit(o) => {
                    let err = to_string(&o.stderr).expect("UTF-8");
                    let refused = probe["refused"].as_str().expect("a refusal");
                    let line =
                        format!("bettermemory eval: error: argument --min-retrievals: {refused}\n");
                    assert!(err.ends_with(&line), "{probe}: {err}");
                    assert_eq!(o.code, 2);
                }
            }
        });
    }
    assert!(probes.len() > 10);
    ledger.finish(checked);
}
