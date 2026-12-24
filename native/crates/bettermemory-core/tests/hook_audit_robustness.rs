//! The Stop audit under hostile input: `find_chain` over a hundred
//! thousand rows reads no more than `_CHAIN_SCAN_ROWS` of them and takes
//! no longer than over a quarter of that; a transcript whose prompt is a
//! megabyte, ten thousand turns of one transcript, session ids of
//! separators, controls and ten thousand characters, a transcript that
//! is not JSON or not there; no panic, and every call answers or
//! declines.

use std::ops::ControlFlow;

use bettermemory_core::json::loads;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::review_chain::{find_chain, ChainError, CHAIN_SCAN_ROWS};
use bettermemory_core::unicode::cps;

mod timing;

const ROOT: &str = "01HZ00000000000000000000AB";

fn rows(n: usize) -> Vec<PyValue> {
    let filler = loads(&cps(r#"{"kind": "search", "related": ["m1"]}"#)).unwrap();
    vec![filler; n]
}

fn scan(rows: &[PyValue]) -> (usize, Result<bool, ChainError<()>>) {
    let mut seen = 0;
    let mut read = |visit: &mut dyn FnMut(PyValue) -> ControlFlow<()>| {
        for r in rows {
            seen += 1;
            if visit(r.clone()).is_break() {
                break;
            }
        }
        None
    };
    let found = find_chain(&mut read, &cps(ROOT)).map(|c| c.found);
    (seen, found)
}

#[test]
fn the_chain_walk_reads_a_bounded_number_of_rows() {
    let many = rows(100_000);
    let (seen, found) = scan(&many);
    assert_eq!(found, Ok(false));
    assert_eq!(seen, CHAIN_SCAN_ROWS + 1);
    let quarter = rows(25_000);
    timing::grows_within(
        "find_chain over 100,000 rows against 25,000",
        2,
        &mut || timing::once(|| scan(&quarter)),
        &mut || timing::once(|| scan(&many)),
    );
}

#[cfg(unix)]
mod common;
#[cfg(unix)]
mod hook_audit_support;
#[cfg(unix)]
mod hook_recall_support;

#[cfg(unix)]
#[test]
fn hostile_transcripts_and_sessions_answer_without_panic() {
    use bettermemory_core::recall_state::RecallState;
    use hook_audit_support::{args_of, later, run_call, transcript, Names};
    use hook_recall_support::{open, World};
    use serde_json::json;

    let world = World::new("audit-rob-hostile");
    let root = world.text();
    let opened = open(&world, &json!({}));
    let mut names = Names::new(&root);
    let wall = bettermemory_core::live::host::now();
    let big = "which character do Makefiles indent recipe lines with ".repeat(20_000);
    transcript(
        &world.0.join("big.jsonl"),
        &[
            json!({"ago": 300, "user": big}),
            json!({"ago": 290, "assistant": "Use tabs."}),
        ],
        &wall,
    );
    let mut turns = Vec::new();
    for n in 0..10_000 {
        turns.push(json!({"ago": 20_000 - 2 * n, "user": format!("question {n} about Makefiles")}));
        turns.push(json!({"ago": 20_000 - 2 * n - 1, "assistant": "Use tabs."}));
    }
    transcript(&world.0.join("long.jsonl"), &turns, &wall);
    std::fs::write(
        world.0.join("junk.jsonl"),
        b"{not json\n\xff\xfe\n[]\n\"x\"\n",
    )
    .unwrap();
    std::env::set_current_dir(world.0.join("alpha")).unwrap();
    let long = "s".repeat(10_000);
    let sessions = [
        "../..",
        "/",
        "a\u{0}b",
        "\u{202e}x",
        "\u{1f600}",
        long.as_str(),
    ];
    let state = RecallState::default();
    for file in ["big", "long", "junk", "missing"] {
        for session in sessions {
            let call = json!({"cwd": "alpha", "session_id": session, "transcript": file});
            let args = args_of(&call, &root);
            let called = run_call(&opened, &state, &mut names, &args, &later);
            if let Err(raised) = &called.got {
                panic!("{file} {session:.20}: raised {raised:?}");
            }
        }
    }
    drop(opened);
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}
