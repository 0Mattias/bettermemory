//! `hook_rule_check_posix.jsonl` against `rule_check_hook`: each case's
//! store made anew in the generator's sandbox, its seeds written with the
//! store's writer a few milliseconds apart, its outside-input rows
//! recorded, its ledger folder made as the case makes it, and each call
//! through the body the daemon binds; every reply and the session
//! ledgers after each call are the reference's, with each seed's id
//! written `<seed:N>` and the sandbox's directory `<root>`. One test,
//! since a case sets the process's working directory.

#![cfg(unix)]

mod common;
mod hook_recall_support;
mod hook_rule_check_support;

use std::os::unix::fs::PermissionsExt;

use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::rule_check::{ledger_name, LEDGER_DIR};
use bettermemory_core::unicode::to_string;
use common::{assert_count, jsonl};
use hook_recall_support::{open, store_key, World};
use hook_rule_check_support::{call, outside, payload, seed};
use serde_json::{json, Value};

const FILE: &str = "hook_rule_check_posix.jsonl";

fn ledgers(folder: &std::path::Path, root: &str) -> Value {
    let mut texts: Vec<String> = match std::fs::read_dir(folder) {
        Ok(entries) => entries
            .map(|e| {
                std::fs::read_to_string(e.unwrap().path())
                    .unwrap()
                    .replace(root, "<root>")
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    texts.sort();
    json!(texts)
}

fn run(case: &Value) -> Vec<String> {
    let name = case["case"].as_str().unwrap();
    let world = World::new(&format!("rule-{name}"));
    let root = world.text();
    std::env::set_current_dir(world.0.join("alpha")).unwrap();
    let temp = world.0.join("tmp");
    std::fs::create_dir(&temp).unwrap();
    let opened = open(&world, &json!({}));
    let mut ids: Vec<String> = Vec::new();
    for given in case["seeds"].as_array().into_iter().flatten() {
        let id = seed(&opened.tools, given, &ids);
        ids.push(id);
    }
    for row in case["outside"].as_array().into_iter().flatten() {
        outside(&opened.tools, row, &ids);
    }
    let folder = temp.join(LEDGER_DIR);
    if let Some(made) = case.get("ledger_dir") {
        std::fs::create_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        if let Some(mode) = made.get("mode") {
            let mode = mode.as_u64().unwrap() as u32;
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        if let Some(text) = made.get("file").and_then(Value::as_str) {
            let file =
                ledger_name(&store_key(&opened), &bettermemory_core::unicode::cps("s1")).unwrap();
            let escaped = serde_json::to_string(&root).unwrap();
            std::fs::write(
                folder.join(file),
                text.replace("<root>", &escaped[1..escaped.len() - 1]),
            )
            .unwrap();
        }
    }
    let mut wrong = Vec::new();
    for (n, given) in case["calls"].as_array().unwrap().iter().enumerate() {
        match call(&opened, payload(given, &root), temp.clone()) {
            Ok(reply) => {
                let mut text = to_string(&dumps(&reply, DumpOptions::DEFAULT).unwrap()).unwrap();
                for (k, id) in ids.iter().enumerate() {
                    text = text.replace(id, &format!("<seed:{k}>"));
                }
                let escaped = serde_json::to_string(&root).unwrap();
                let text = text.replace(&escaped[1..escaped.len() - 1], "<root>");
                let got: Value = serde_json::from_str(&text).unwrap();
                if got != given["reply"] {
                    wrong.push(format!("{name}[{n}]: reply {got} != {}", given["reply"]));
                }
            }
            Err(e) => wrong.push(format!("{name}[{n}]: raised {e:?}")),
        }
        let held = ledgers(&folder, &root);
        if held != given["ledger"] {
            wrong.push(format!("{name}[{n}]: ledger {held} != {}", given["ledger"]));
        }
    }
    drop(opened);
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    wrong
}

#[test]
fn every_case_answers_as_the_reference() {
    let rows = jsonl(FILE);
    let cases: Vec<&Value> = rows.iter().skip(1).collect();
    assert_eq!(rows[0]["rows"].as_u64().unwrap() as usize, cases.len());
    let mut wrong = Vec::new();
    let mut checked = 0;
    for case in &cases {
        wrong.extend(run(case));
        checked += 1;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_count(FILE, checked, cases.len());
}
