//! `hook_recall.jsonl` against `recall_hook`: each case's store made anew
//! in the generator's sandbox, the process standing where the case
//! stood, each call through the body the daemon binds. A reply the
//! reference gave before any record is read is answered the same, value
//! for value; a call the reference took past `_prompt_turn` or the brief's
//! `_caller_resolution` answers (what it answers is `hook_prompt.jsonl`'s
//! and `hook_brief.jsonl`'s to pin);
//! after every call the notes hold the reference's `WORDS`, checkout by
//! checkout, prompts in order; and the lines warned are the reference's.
//! One test, since a case sets the process's working directory.

#![cfg(unix)]

mod common;
mod hook_recall_support;

use bettermemory_core::daemon_hooks::hook_response;
use bettermemory_core::unicode::{cps, to_string};
use common::{assert_count, jsonl};
use hook_recall_support::{call, open, store_key, World};
use serde_json::{json, Value};

const FILE: &str = "hook_recall.jsonl";

fn value_of(v: &bettermemory_core::pyvalue::PyValue) -> Value {
    let text = bettermemory_core::json::dumps(v, bettermemory_core::json::DumpOptions::DEFAULT)
        .expect("a reply dumps");
    serde_json::from_str(&to_string(&text).unwrap()).unwrap()
}

/// The differences of one case.
fn run(case: &Value) -> Vec<String> {
    let name = case["case"].as_str().unwrap();
    let world = World::new(name);
    let root = world.text();
    std::env::set_current_dir(world.0.join(case["where"].as_str().unwrap())).unwrap();
    let opened = open(&world, &case["config"]);
    let key = store_key(&opened);
    let mut wrong = Vec::new();
    for (n, given) in case["calls"].as_array().unwrap().iter().enumerate() {
        let got = call(&opened, given, &root);
        match (&got, given.get("past")) {
            (Ok(result), None) => {
                let mut reply = value_of(&hook_response(result));
                // `chars` counted with the directory as `<root>`, as the
                // generator writes it.
                let held = reply["stdout"]
                    .as_str()
                    .unwrap()
                    .matches(root.as_str())
                    .count();
                let chars = reply["chars"].as_u64().unwrap() as usize;
                reply["chars"] = json!(chars - held * (root.chars().count() - "<root>".len()));
                let reply: Value =
                    serde_json::from_str(&reply.to_string().replace(&root, "<root>")).unwrap();
                if reply != given["reply"] {
                    wrong.push(format!("{name}[{n}]: reply {reply} != {}", given["reply"]));
                }
            }
            (Err(e), Some(step)) => {
                let message = to_string(&e.message).unwrap_or_default();
                if e.class != "NotImplementedError" || !message.contains(step.as_str().unwrap()) {
                    wrong.push(format!("{name}[{n}]: raised {e:?}, not past {step}"));
                }
            }
            // The prompt past its turn is `hook_prompt.jsonl`'s, the brief
            // past its resolution `hook_brief.jsonl`'s.
            (Ok(_), Some(step)) if step == "_prompt_turn" || step == "_caller_resolution" => {}
            (got, past) => wrong.push(format!("{name}[{n}]: got {got:?} where past is {past:?}")),
        }
        for pair in given["words"].as_array().unwrap() {
            let checkout = cps(pair[0].as_str().unwrap());
            let held: Vec<String> = opened
                .heard
                .words
                .held(&key, &checkout)
                .iter()
                .map(|p| to_string(p).unwrap())
                .collect();
            if json!(held) != pair[1] {
                wrong.push(format!("{name}[{n}]: words {held:?} != {}", pair[1]));
            }
        }
        if given["words"].as_array().unwrap().is_empty()
            && opened.heard.words.seen(&key, &cps("K001"))
        {
            wrong.push(format!(
                "{name}[{n}]: words held where the reference held none"
            ));
        }
    }
    let lines: Vec<String> = opened
        .lines
        .lock()
        .unwrap()
        .iter()
        .filter_map(|l| {
            l.strip_prefix("bettermemory.recall: ")
                .map(|l| l.replace(&root, "<root>"))
        })
        .collect();
    if json!(lines) != case["logs"] {
        wrong.push(format!("{name}: logs {lines:?} != {}", case["logs"]));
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
