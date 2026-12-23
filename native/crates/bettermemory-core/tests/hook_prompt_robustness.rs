//! The prompt recall past its turn under hostile input: a quarter
//! megabyte of words, session ids of separators, controls, surrogates
//! and ten thousand characters, fifty prompts of one session over one
//! state; no panic, and a prompt over four times the seeds within a
//! bounded factor of the time.

#![cfg(unix)]

mod common;
mod hook_prompt_support;
mod hook_recall_support;
mod timing;

use std::sync::Mutex;

use bettermemory_core::recall_state::RecallState;
use hook_prompt_support::{beta, later, run_call, seed, Names};
use hook_recall_support::{open, Opened, World};
use serde_json::{json, Value};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Case {
    _world: World,
    opened: Opened,
    names: Names,
    root: String,
}

fn case(name: &str, seeds: usize) -> Case {
    let world = World::new(&format!("prompt-rob-{name}"));
    beta(&world);
    let root = world.text();
    let opened = open(&world, &json!({}));
    let mut names = Names::new(&root);
    for n in 0..seeds {
        let content = format!("Makefiles rule {n} indents recipe lines with a tab.");
        let given = json!({"at": "alpha", "content": content, "scopes": ["build"]});
        names.seen.push(seed(&world, &opened.tools, &given));
    }
    std::env::set_current_dir(world.0.join("alpha")).unwrap();
    Case {
        _world: world,
        opened,
        names,
        root,
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        std::env::set_current_dir(std::env::temp_dir()).unwrap();
    }
}

fn prompt(text: &str, session: &str, id: &str) -> Value {
    json!({"cwd": "alpha", "prompt": text, "prompt_id": id, "session_id": session})
}

#[test]
fn hostile_prompts_and_sessions_answer_without_panic() {
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut case = case("hostile", 5);
    let state = RecallState::default();
    let big = "indent Makefiles tab recipe ".repeat(9_000);
    let long = "s".repeat(10_000);
    let sessions = [
        "../..",
        "/",
        "a\u{0}b",
        "\u{202e}x",
        "\u{1f600}",
        long.as_str(),
    ];
    for (n, session) in sessions.iter().enumerate() {
        for text in [big.as_str(), "how do I indent Makefiles", "\u{3000}\t "] {
            let given = prompt(text, session, &format!("p{n}"));
            let called = run_call(
                &case.opened,
                &state,
                &mut case.names,
                &given,
                &case.root,
                &later,
            );
            if let Some(reply) = called.reply {
                assert!(reply["ids"].as_array().unwrap().len() <= 3, "{reply}");
            }
        }
    }
}

#[test]
fn fifty_prompts_of_one_session_deliver_each_seed_once() {
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut case = case("fifty", 12);
    let state = RecallState::default();
    let mut delivered = Vec::new();
    for n in 0..50 {
        let given = prompt("how do I indent Makefiles", "s1", &format!("p{n}"));
        let called = run_call(
            &case.opened,
            &state,
            &mut case.names,
            &given,
            &case.root,
            &later,
        );
        let reply = called.reply.expect("an answer");
        for id in reply["ids"].as_array().unwrap() {
            delivered.push(id.as_str().unwrap().to_owned());
        }
    }
    let mut once = delivered.clone();
    once.sort();
    once.dedup();
    assert_eq!(
        once.len(),
        delivered.len(),
        "a seed delivered twice in a segment"
    );
    assert!(!delivered.is_empty());
}

#[test]
fn four_times_the_seeds_stays_within_a_bounded_factor() {
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let n = std::cell::Cell::new(0);
    let time = |case: &mut Case| {
        n.set(n.get() + 1);
        std::env::set_current_dir(case._world.0.join("alpha")).unwrap();
        let given = prompt("how do I indent Makefiles", &format!("s{}", n.get()), "p1");
        let state = RecallState::default();
        let (opened, names, root) = (&case.opened, &mut case.names, &case.root);
        timing::once(|| run_call(opened, &state, names, &given, root, &later))
    };
    let mut small = case("small", 50);
    let mut large = case("large", 200);
    timing::grows_within(
        "prompt recall over the seeds",
        12,
        &mut || time(&mut small),
        &mut || time(&mut large),
    );
}
