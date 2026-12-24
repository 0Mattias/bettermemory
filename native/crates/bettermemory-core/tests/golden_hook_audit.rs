//! `hook_audit.jsonl` against the Stop audit the daemon binds: each
//! case's store made anew in the generator's sandbox, its seeds written
//! from their folders, its events recorded, its transcripts written, its
//! calls through `stop_live::audit_transcript_in` over one `RecallState`
//! (a new one where a call says `fresh`) at the wall clock plus two
//! minutes; each reply and each row of the audit's kinds the reference
//! wrote is the same value, ids and stamps as placeholders, and the lines
//! warned are the reference's. One test, since a case sets the process's
//! working directory.

#![cfg(unix)]

mod common;
mod hook_audit_support;
mod hook_brief_project_support;
mod hook_recall_support;

use bettermemory_core::recall_state::RecallState;
use common::{assert_count, jsonl};
use hook_audit_support::{args_of, hook_lines, later, record_event, run_call, transcript, Names};
use hook_brief_project_support::seed;
use hook_recall_support::{open, World};
use serde_json::{json, Value};

const FILE: &str = "hook_audit.jsonl";

fn run(case: &Value) -> Vec<String> {
    let name = case["case"].as_str().unwrap();
    let world = World::new(&format!("audit-{name}"));
    let root = world.text();
    let opened = open(&world, &case["config"]);
    let mut names = Names::new(&root);
    for given in case["seeds"].as_array().unwrap() {
        let id = seed(&world, &opened.tools, given, &names.seen);
        names.seen.push(id);
    }
    for given in case["events"].as_array().unwrap() {
        record_event(&world, &opened.tools, &names, given);
    }
    let wall = bettermemory_core::live::host::now();
    for (file, rows) in case["transcripts"].as_object().unwrap() {
        let path = world.0.join(format!("{file}.jsonl"));
        transcript(&path, rows.as_array().unwrap(), &wall);
    }
    std::env::set_current_dir(world.0.join("alpha")).unwrap();
    let mut state = RecallState::default();
    let mut wrong = Vec::new();
    for (n, given) in case["calls"].as_array().unwrap().iter().enumerate() {
        if given.get("fresh") == Some(&Value::Bool(true)) {
            state = RecallState::default();
        }
        let args = args_of(given, &root);
        let called = run_call(&opened, &state, &mut names, &args, &later);
        match &called.reply {
            Some(reply) if *reply == given["reply"] => {}
            Some(reply) => wrong.push(format!("{name}[{n}]: reply {reply} != {}", given["reply"])),
            None => wrong.push(format!("{name}[{n}]: raised {:?}", called.got)),
        }
        let want = given["rows"].as_array().unwrap();
        if called.rows.len() != want.len() {
            wrong.push(format!(
                "{name}[{n}]: {} rows {:?} != {} {:?}",
                called.rows.len(),
                called.rows,
                want.len(),
                want
            ));
        }
        for (i, (got, want)) in called.rows.iter().zip(want).enumerate() {
            if got != want {
                wrong.push(format!("{name}[{n}] row {i}: {got} != {want}"));
            }
        }
    }
    let lines = hook_lines(&opened, &mut names);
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
    assert!(!cases.is_empty());
    let mut wrong = Vec::new();
    let mut checked = 0;
    for case in &cases {
        wrong.extend(run(case));
        checked += 1;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_count(FILE, checked, cases.len());
}
