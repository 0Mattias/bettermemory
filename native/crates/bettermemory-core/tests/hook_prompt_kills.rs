//! What the golden cases of the prompt recall past its turn leave open:
//! the one `RecallState` the calls share (a repeat is held, another
//! session delivers again), the clock the probe runs at (seeds
//! younger than the creation shield are no signal), the transcript's
//! actor on every row, and telemetry off keeping the delivery row but no
//! hold. The cases share the process's working directory, so they run
//! one at a time.

#![cfg(unix)]

mod common;
mod hook_prompt_support;
mod hook_recall_support;

use std::sync::Mutex;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::recall_state::RecallState;
use hook_prompt_support::{beta, later, run_call, seed, Called, Names};
use hook_recall_support::{open, Opened, World};
use serde_json::{json, Value};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const SEEDS: [&str; 3] = [
    "Makefiles indent recipe lines with a tab.",
    "Makefiles in alpha use tabs, never spaces.",
    "The indent of a Makefile recipe is one tab.",
];

struct Case {
    _world: World,
    opened: Opened,
    names: Names,
    root: String,
}

fn case(name: &str, config: Value) -> Case {
    let world = World::new(&format!("prompt-kill-{name}"));
    beta(&world);
    let root = world.text();
    let opened = open(&world, &config);
    let mut names = Names::new(&root);
    for content in SEEDS {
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

fn prompt(session: &str, id: &str) -> Value {
    json!({"cwd": "alpha", "prompt": "how do I indent Makefiles",
           "prompt_id": id, "session_id": session})
}

impl Case {
    fn call(&mut self, state: &RecallState, given: &Value) -> Called {
        self.call_at(state, given, &later)
    }

    fn call_at(
        &mut self,
        state: &RecallState,
        given: &Value,
        now: &dyn Fn() -> DateTime,
    ) -> Called {
        run_call(&self.opened, state, &mut self.names, given, &self.root, now)
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        std::env::set_current_dir(std::env::temp_dir()).unwrap();
    }
}

fn ids(called: &Called) -> usize {
    called.reply.as_ref().expect("an answer")["ids"]
        .as_array()
        .unwrap()
        .len()
}

fn kinds(called: &Called) -> Vec<String> {
    called
        .rows
        .iter()
        .map(|r| r[0].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_repeat_is_held_and_another_session_is_its_own() {
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut case = case("shared", json!({}));
    let state = RecallState::default();
    let first = case.call(&state, &prompt("s1", "p1"));
    assert_eq!(ids(&first), 3, "{:?}", first.reply);
    let repeat = case.call(&state, &prompt("s1", "p2"));
    assert_eq!(ids(&repeat), 0, "a repeat in one segment is held");
    let held = &repeat.rows.last().expect("a hold row")[2];
    assert_eq!(held["cause"], "every_hit_held");
    let other = case.call(&state, &prompt("s2", "p1"));
    assert_eq!(ids(&other), 3, "another session's segment is its own");
}

#[test]
fn the_probe_runs_at_the_clock_given() {
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut case = case("clock", json!({}));
    let state = RecallState::default();
    let now = case.call_at(
        &state,
        &prompt("s1", "p1"),
        &bettermemory_core::live::host::now,
    );
    assert_eq!(
        ids(&now),
        0,
        "seeds inside the creation shield are no signal"
    );
    assert!(
        kinds(&now).contains(&"recall_held".to_owned()),
        "{:?}",
        now.rows
    );
    let later = case.call(&state, &prompt("s1", "p2"));
    assert_eq!(ids(&later), 3);
}

#[test]
fn every_row_carries_the_bound_transcript() {
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut case = case("actor", json!({}));
    let state = RecallState::default();
    for session in ["s1", "s2"] {
        let mut given = prompt(session, "p1");
        given["harness"] = json!("codex");
        let called = case.call(&state, &given);
        assert!(!called.rows.is_empty());
        for row in &called.rows {
            assert_eq!(row[1], session);
            let actor = &row[2]["actor"];
            assert_eq!(actor["session"], session, "{row}");
            assert_eq!(actor["client"], "codex", "{row}");
        }
    }
}

#[test]
fn telemetry_off_keeps_the_delivery_and_drops_the_hold() {
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut case = case("telemetry", json!({"telemetry": {"enabled": false}}));
    let state = RecallState::default();
    let first = case.call(&state, &prompt("s1", "p1"));
    assert_eq!(ids(&first), 3);
    assert_eq!(kinds(&first), ["prompt_recall"]);
    let repeat = case.call(&state, &prompt("s1", "p2"));
    assert_eq!(ids(&repeat), 0);
    assert!(repeat.rows.is_empty(), "{:?}", repeat.rows);
}
