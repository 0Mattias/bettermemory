//! `hook_brief_project.jsonl` against the brief of a caller in a project
//! (`brief_hook` over `brief_select`): each case's store made anew in the
//! generator's sandbox (with `beta` and the case's files), its seeds
//! written from their folders with their categories, sources, ages,
//! standing answers and links, its `outside_input` rows, log rows and
//! pending pairs put, its calls through
//! `recall_hook::session_brief` over the daemon's one `RecallState`; each
//! reply and each row of the brief's kinds is the reference's, ids and
//! stamps as placeholders, and the lines warned are the reference's. One
//! test, since a case sets the process's working directory.

#![cfg(unix)]

mod common;
mod hook_brief_project_support;
mod hook_prompt_support;
mod hook_recall_support;

use bettermemory_core::daemon_hooks::hook_response;
use bettermemory_core::json::loads;
use bettermemory_core::unicode::{cps, to_string};
use common::{assert_count, jsonl};
use hook_brief_project_support::{
    conflict, event, last_seq, outside, rows_after, run_brief, seed, transcript,
};
use hook_prompt_support::{beta, Names};
use hook_recall_support::{open, World};
use serde_json::{json, Value};

const FILE: &str = "hook_brief_project.jsonl";

fn run(case: &Value) -> Vec<String> {
    let name = case["case"].as_str().unwrap();
    let world = World::new(&format!("brief-project-{name}"));
    beta(&world);
    let root = world.text();
    for (name, content) in case["files"].as_object().unwrap() {
        let path = world.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content.as_str().unwrap()).unwrap();
    }
    let opened = open(&world, &case["config"]);
    let mut names = Names::new(&root);
    let mut ids: Vec<String> = Vec::new();
    for given in case["seeds"].as_array().unwrap() {
        let id = seed(&world, &opened.tools, given, &ids);
        ids.push(id);
    }
    names.seen.extend(ids.iter().cloned());
    for n in case["outside"].as_array().unwrap() {
        outside(&opened.tools, &ids[n.as_u64().unwrap() as usize]);
    }
    for given in case["events"].as_array().unwrap() {
        event(&opened.tools, given, &ids);
    }
    for pair in case["conflicts"].as_array().unwrap() {
        let at = |i: usize| ids[pair[i].as_u64().unwrap() as usize].clone();
        conflict(&opened.tools, pair[0].as_str().unwrap(), &at(1), &at(2));
    }
    let mut wrong = Vec::new();
    for (n, given) in case["calls"].as_array().unwrap().iter().enumerate() {
        let path = given.get("words").map(|w| transcript(&world, w));
        let before = last_seq(&opened.tools);
        match run_brief(&world, &opened, given, path.as_deref()) {
            Ok(result) => {
                let mut reply = names.walk(&hook_response(&result));
                let held = to_string(&result.stdout).unwrap().matches(&root).count();
                let chars = reply["chars"].as_u64().unwrap() as usize;
                reply["chars"] = json!(chars - held * (root.chars().count() - "<root>".len()));
                if reply != given["reply"] {
                    wrong.push(format!("{name}[{n}]: reply {reply} != {}", given["reply"]));
                }
            }
            Err(e) => wrong.push(format!("{name}[{n}]: raised {e:?}")),
        }
        let rows: Vec<Value> = rows_after(&opened.tools, before)
            .into_iter()
            .map(|(kind, session, payload)| {
                let payload = loads(&cps(&payload)).unwrap();
                let session = names.text(&session);
                json!([kind, session, names.walk(&payload)])
            })
            .collect();
        let want = given["rows"].as_array().unwrap();
        if rows.len() != want.len() {
            wrong.push(format!(
                "{name}[{n}]: {} rows {rows:?} != {} {want:?}",
                rows.len(),
                want.len()
            ));
        }
        for (i, (got, want)) in rows.iter().zip(want).enumerate() {
            if got != want {
                wrong.push(format!("{name}[{n}] row {i}: {got} != {want}"));
            }
        }
    }
    let lines: Vec<String> = opened
        .lines
        .lock()
        .unwrap()
        .iter()
        .filter_map(|l| {
            l.strip_prefix("bettermemory.recall: ")
                .map(|l| names.text(l))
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
fn every_case_answers_and_records_as_the_reference() {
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
