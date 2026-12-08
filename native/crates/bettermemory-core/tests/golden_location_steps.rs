//! Every case of `location_steps.jsonl` (not gated) against
//! `location::steps::peel`: the tag peel of `githead.head_commit` over
//! loose objects in memory, read by `ObjectReader` as the reference's
//! loop reads them, so every case runs on every platform.

mod common;

use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitobjects::files::ObjectReader;
use bettermemory_core::location::steps::peel;
use common::gitobjects_files::spelled;
use common::parity::Ledger;
use serde_json::{json, Value};

const FACTS: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

/// The row's objects under `/m/g/objects`, in memory.
pub fn objects(row: &Value) -> MemFs {
    let mut fs = MemFs::new(Flavour::Posix);
    fs.insert(b"/m/g/objects/pack", Node::Dir);
    for o in row["objects"].as_array().unwrap() {
        let path = format!("/m/g/objects/{}", o[0].as_str().unwrap());
        fs.insert(path.as_bytes(), Node::File(spelled(&o[1])));
    }
    fs
}

fn answer(row: &Value) -> Value {
    let fs = objects(row);
    let mut reader = ObjectReader::new(&fs, Flavour::Posix, b"/", FACTS, b"/m/g");
    match peel(&mut reader, row["target"].as_str().unwrap()) {
        Ok(found) => json!(found),
        Err(fault) => json!({ "fault": format!("{fault:?}") }),
    }
}

#[test]
fn location_steps_every_case() {
    let name = "location_steps.jsonl";
    let rows = common::jsonl(name);
    let mut ledger = Ledger::new("golden_location_steps", name);
    for (i, row) in rows.iter().enumerate().skip(1) {
        ledger.case(format!("{name}:{i}"), || {
            assert_eq!(answer(row), row["a"], "{name} row {i}: {}", row["note"]);
        });
    }
    assert!(rows.len() > 1, "{name} holds no case");
    assert_eq!(rows[0]["cases"].as_u64(), Some(rows.len() as u64 - 1));
    ledger.finish(rows.len() - 1);
}
