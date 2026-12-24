//! The rule check quotes a record only under a label in
//! `rule_check.QUOTED_PROVENANCE` (`local` and `imported`), past the
//! labels `_delivered` keeps: a rule whose row says `synced` (pulled from
//! another machine) never pauses a write, whether or not the brief
//! delivers it, and an imported one does, marked with its label. Kills a
//! check that quotes every label, and one that quotes `local` alone. One
//! test, since each store sets the process's working directory.

#![cfg(unix)]

mod hook_recall_support;
mod hook_rule_check_support;

use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::unicode::to_string;
use hook_recall_support::{open, World};
use hook_rule_check_support::{call, payload, seed};
use serde_json::json;

const RULE: &str = "Never write planning notes to markdown files. Keep plans in bettermemory only.";

/// The `hook_output` of a prose write in `alpha` over a store whose one
/// seed is `RULE` put under `label`.
fn answer(label: &str) -> String {
    let world = World::new(&format!("rule-label-{label}"));
    let root = world.text();
    std::env::set_current_dir(world.0.join("alpha")).unwrap();
    let temp = world.0.join("tmp");
    std::fs::create_dir(&temp).unwrap();
    let opened = open(&world, &json!({}));
    let given = json!({
        "content": RULE,
        "scopes": ["alpha"],
        "here": true,
        "category": "ambient",
        "provenance": label,
    });
    seed(&opened.tools, &given, &[]);
    let asked = json!({
        "session_id": "s1",
        "tool_name": "Bash",
        "tool_input": {"command": "echo hi > notes.md"},
        "cwd": "alpha",
    });
    let reply = call(&opened, payload(&asked, &root), temp).expect("the check answers");
    let text = to_string(&dumps(&reply, DumpOptions::DEFAULT).unwrap()).unwrap();
    drop(opened);
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
    let got: serde_json::Value = serde_json::from_str(&text).unwrap();
    got["hook_output"].as_str().unwrap().to_owned()
}

#[test]
fn only_a_delivered_label_pauses_a_write() {
    let local = answer("local");
    assert!(local.contains("deny"), "{local}");
    let synced = answer("synced");
    assert_eq!(synced, "", "a synced rule paused the write: {synced}");
    let imported = answer("imported");
    assert!(imported.contains("deny"), "{imported}");
    assert!(imported.contains("[provenance: imported]"), "{imported}");
    assert!(!imported.contains("the owner's stored rules"), "{imported}");
}
