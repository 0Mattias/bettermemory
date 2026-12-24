//! The outside-input label at the tools' door (`tests/test_outside_input.py`
//! over a write and an update): a session whose hooks saw an outside tool
//! call has its commits held for the owner, and no other session has.

#[path = "common/live_served.rs"]
mod live_served;

use std::sync::Arc;

use bettermemory_core::daemon_hooks::Heard;
use bettermemory_core::identity::{Published, Request};
use bettermemory_core::live::{publish, Publishing};
use bettermemory_core::unicode::cps;
use live_served::{id, plain, Served};
use serde_json::{json, Value};

const SESSION: &str = "outside-session";
const RULE: &str = "never write documentation to a notes.md file";

/// The calls after this one are `session`'s.
fn speak_as(session: &str) -> Publishing {
    let mut caller = Published::default();
    caller.bind(
        Some(&Request::default()),
        &mut |name| (name == "CLAUDE_CODE_SESSION_ID").then(|| cps(session)),
        &mut || Some(cps(std::env::current_dir().unwrap().to_str().unwrap())),
    );
    publish(&caller)
}

fn listening() -> (Served, Arc<Heard>) {
    let (mut served, heard) = (Served::new(), Arc::new(Heard::new()));
    served.hear(Arc::clone(&heard));
    (served, heard)
}

/// `str(store.path)`.
fn path(served: &Served) -> Vec<u32> {
    served
        .tools()
        .with_deps(|deps, _| Ok(deps.store.path.to_vec()))
        .unwrap()
}

fn row(id: &str, door: &str, tools: Value) -> Value {
    json!({"id": id, "door": door, "tools": tools, "owner_lines": []})
}

fn labels(served: &Served) -> Vec<Value> {
    let mut rows = served.rows("outside_input");
    for row in &mut rows {
        let row = row.as_object_mut().unwrap();
        row.retain(|k, _| ["id", "door", "tools", "owner_lines"].contains(&k.as_str()));
    }
    rows
}

#[test]
fn only_the_session_that_read_outside_text_is_labeled() {
    let (served, heard) = listening();
    let store = path(&served);
    heard.outside.note(&store, &cps(SESSION), &cps("WebFetch"));
    heard
        .outside
        .note(&cps("/other"), &cps("clean"), &cps("WebFetch"));
    let clean = speak_as("clean");
    id(&served.write("The build cache is kept for a week.", &["infra"], plain()));
    assert_eq!(labels(&served), [json!(null); 0]);
    drop(clean);

    let _outside = speak_as(SESSION);
    let written = served.write("The deploy script is tools/deploy.sh.", &["infra"], plain());
    let written = id(&written);
    assert_eq!(
        labels(&served),
        [row(&written, "write", json!(["WebFetch"]))]
    );
}

#[test]
fn an_update_in_such_a_session_labels_the_record() {
    let (served, heard) = listening();
    let _caller = speak_as(SESSION);
    let written = served.write("The deploy script is tools/deploy.sh.", &["infra"], plain());
    let written = id(&written);
    let store = path(&served);
    heard.outside.note(&store, &cps(SESSION), &cps("WebSearch"));
    let edit = json!({
        "id": written,
        "content": "The deploy script is tools/ship.sh.",
        "reason": "it moved",
        "standing": 0,
    });
    id(&served.call("memory_update", edit));
    let want = row(&written, "update", json!(["WebSearch"]));
    assert_eq!(labels(&served), [want]);
}

#[test]
fn a_refused_write_is_not_labeled() {
    let (served, heard) = listening();
    let _caller = speak_as(SESSION);
    let store = path(&served);
    heard.outside.note(&store, &cps(SESSION), &cps("WebFetch"));
    let empty = json!({"content": "", "scopes": ["infra"], "review": plain()});
    assert!(served.text("memory_write", &empty).1);
    let asked = served.write(RULE, &["infra"], json!({}));
    assert_eq!(asked["status"], "review", "{asked}");
    assert!(labels(&served).is_empty());
}
