//! The native writing open against `store_open.jsonl` and
//! `store_open_python.jsonl` (the nested `schema_steps`, gated on the
//! Python release): for every case,
//! the same starting store (a base of `store_bases.json` rebuilt, or the
//! store `store_create.json` pins, then the case's recipe), the native
//! open and close (twice where the case opens twice), and then:
//!
//! - `same`: every compared part equals what the reference's open left
//!   (all tables as one hash, `log` and the digest's tables on their own,
//!   meta and `digest_state` row by row, `sqlite_master`, the pragmas, the
//!   store and keys directories' names, the key ring's texts, the modes);
//! - `refused`: the reference's class and text, with the parts the
//!   reference's refusal changed changed (`reference_changed`: the modes
//!   `_connect` sets before meta is read);
//! - `not_ported:<state>`: refused as that state, with every compared part
//!   as it was before (nothing written; the reference's own writes are in
//!   the fixture as the parts it changed), or, beside a hot journal, as
//!   the journal's rollback alone leaves it (`rolled_back`);
//! - `raises`: the reference's class and text, raised after the same
//!   writes (every compared part as the reference's open left it).
//!
//! A case whose reference open read the schema steps' clock or the
//! membership step's draw (`draws`), or applies an op as the steps begin
//! (`at_steps`, at [`Boundary::Connected`] of each open, as the generator
//! applies it at each writing `run_steps`), opens through
//! `open_for_writing_mut_with` with those draws, each used once; the rest
//! through `open_for_writing`. A second connection is held through the
//! open where the case says (`hold`). A refusal recorded by its class alone
//! (`class_only`) is compared by its class; the lines the steps logged
//! (`steps_logged`) equal the reference's, those of an open that raised
//! read from its error (`OpenError::schema_logged`). A key ring text longer than
//! 1024 UTF-8 bytes is compared by its sha256 (`text_sha256`, as
//! `gen_store_open._case_state` spells it). The header's `steps` is
//! `store_steps.STEPS`, compared with [`STEPS`] entry by entry.
//!
//! POSIX only: the fixture is (the binding is a resolved path, modes are
//! read); `store_open_not_posix.rs` records the gap elsewhere.

#![cfg(unix)]

mod common;

use std::path::Path;

use bettermemory_core::store::open::{
    open_for_writing, open_for_writing_mut_with, Boundary, OpenError, WritableStore,
};
use bettermemory_core::store::steps::{Apply, STEPS};
use common::opened::{self, differing, scrub, Draws};
use common::parity::Ledger;
use common::stores::scratch;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// `gen_store_open.LONG`: a key ring text past this many UTF-8 bytes is
/// compared by its sha256.
const LONG: usize = 1024;

/// `gen_store_open._case_state`: [`opened::state`], a key ring text longer
/// than [`LONG`] spelled as `text_sha256`.
fn state(c: &Path, root: &Path, store_id: &str, pragmas: &[Value]) -> Value {
    let mut out = opened::state(c, root, store_id, pragmas);
    if let Some(keys) = out.get_mut("keys").and_then(Value::as_array_mut) {
        for item in keys {
            let long = item
                .get("text")
                .and_then(Value::as_str)
                .filter(|t| t.len() > LONG)
                .map(|t| common::hex(&Sha256::digest(t.as_bytes())));
            if let Some(digest) = long {
                let item = item.as_object_mut().expect("item");
                item.remove("text");
                item.insert("text_sha256".into(), json!(digest));
            }
        }
    }
    out
}

fn run(case: &Value, header: &Value) -> Result<(), String> {
    let name = case["case"].as_str().expect("name");
    let store_id = header["store_id"].as_str().expect("id");
    let pragmas = header["pragmas"].as_array().expect("pragmas");
    let dir = scratch("open");
    let root = dir.0.clone();
    let c = root.join("c");
    opened::made(case["base"].as_str().expect("base"), &c);
    opened::setup(case["recipe"].as_array().expect("recipe"), &c, store_id);
    let before = state(&c, &root, store_id, pragmas);
    for part in ["master", "tables"] {
        if before[part] != case["before"][part] {
            return Err(format!(
                "{name}: the rebuilt store's {part} is not the reference's"
            ));
        }
    }
    let provider = opened::provider(header);
    let opens = case.get("opens").and_then(Value::as_u64).unwrap_or(1);
    let mut outcome: Result<(), OpenError> = Ok(());
    let mut synchronous: Option<i64> = None;
    let mut logged: Vec<String> = Vec::new();
    let held = case["hold"]
        .as_str()
        .map(|how| opened::hold(&c.join("memory.sqlite"), how));
    let mut draws = Draws::of(case);
    let at_steps = case.get("at_steps");
    let drawing = case.get("draws").is_some() || at_steps.is_some();
    for _ in 0..opens {
        let file = c.join("memory.sqlite");
        let mut at_steps = at_steps.cloned();
        let opened: Result<WritableStore, OpenError> = if drawing {
            let mut hook = |b: Boundary| {
                if b == Boundary::Connected {
                    if let Some(op) = at_steps.take() {
                        opened::setup(&[op], &c, store_id);
                    }
                }
            };
            open_for_writing_mut_with(&file, &c.join("keys"), &mut draws, &mut hook)
        } else {
            open_for_writing(&file, &c.join("keys"), &provider)
        };
        match opened {
            Ok(store) => {
                synchronous = Some(
                    store
                        .connection()
                        .query_row("PRAGMA synchronous", [], |r| r.get(0))
                        .expect("synchronous"),
                );
                logged.extend(store.schema_logged().iter().map(|l| scrub(l, &root)));
                store.close().expect("close")
            }
            Err(e) => {
                // What the steps logged before the open raised, carried
                // with the error (`OpenError::SchemaLogged`).
                logged.extend(e.schema_logged().iter().map(|l| scrub(l, &root)));
                outcome = Err(e);
                break;
            }
        }
    }
    drop(held);
    if !draws.drained() {
        return Err(format!("{name}: the steps drew less than the reference"));
    }
    let want_logged = case["outcome"]
        .get("steps_logged")
        .cloned()
        .unwrap_or(json!([]));
    if json!(logged) != want_logged {
        return Err(format!(
            "{name}: the steps logged {logged:?}, the reference {want_logged}"
        ));
    }
    let after = state(&c, &root, store_id, pragmas);
    let native = case["native"].as_str().expect("native");
    if native == "same" && outcome.is_ok() {
        let want = case["outcome"]["synchronous"].as_i64();
        if want != synchronous {
            return Err(format!(
                "{name}: the writing connection's synchronous is {synchronous:?}, the reference's {want:?}"
            ));
        }
    }
    match (native, &outcome) {
        ("same", Ok(())) => {
            let want = &case["after"];
            let parts = differing(want, &after);
            if !parts.is_empty() {
                return Err(format!(
                    "{name}: differs in {parts:?}\nwant {want}\ngot  {after}"
                ));
            }
        }
        ("refused", Err(e)) => {
            let want = &case["outcome"]["refusal"];
            let got_text = scrub(&e.to_string(), &root);
            if e.class() != want["class"] || !same_text(&got_text, want) {
                return Err(format!(
                    "{name}: refused {} {got_text:?}, the reference {want}",
                    e.class()
                ));
            }
            // `_connect`'s modes, set before meta is read: what the
            // reference's refusal changed (`reference_changed`).
            let parts = differing(&before, &after);
            let want = case.get("reference_changed").cloned().unwrap_or(json!([]));
            if json!(parts) != want {
                return Err(format!(
                    "{name}: a refusal wrote {parts:?}, the reference {want}"
                ));
            }
        }
        ("raises", Err(e)) => {
            // Raised after the open's first writes, as the reference's.
            let want = &case["outcome"]["refusal"];
            let got_text = scrub(&e.to_string(), &root);
            if e.class() != want["class"] || !same_text(&got_text, want) {
                return Err(format!(
                    "{name}: raised {} {got_text:?}, the reference {want}",
                    e.class()
                ));
            }
            let parts = differing(&case["after"], &after);
            if !parts.is_empty() {
                return Err(format!("{name}: differs in {parts:?}"));
            }
        }
        (n, Err(e))
            if matches!(e.inner(), OpenError::NotPorted(state)
                if n.strip_prefix("not_ported:") == Some(state.name())) =>
        {
            // Beside a hot journal, its rollback (what any connection that
            // can write does at its first read), and nothing more.
            let want = case.get("rolled_back").unwrap_or(&before);
            let parts = differing(want, &after);
            if !parts.is_empty() {
                return Err(format!("{name}: a not-ported refusal wrote {parts:?}"));
            }
        }
        (n, got) => {
            return Err(format!(
                "{name}: expected {n}, got {:?}",
                got.as_ref().map_err(|e| format!("{} {e}", e.class()))
            ))
        }
    }
    Ok(())
}

/// The refusal's text, unless the case records its class alone.
fn same_text(got: &str, want: &Value) -> bool {
    want.get("text").is_none_or(|t| t == got)
}

fn every_case(file: &str, test: &str) {
    let mut cases = common::jsonl(file);
    let header = cases.remove(0);
    let mut failures = Vec::new();
    for case in &cases {
        if let Err(e) = run(case, &header) {
            failures.push(e);
        }
    }
    assert!(!cases.is_empty(), "{file}: no case");
    Ledger::new(test, file).settle(cases.len(), &failures);
}

#[test]
fn every_case_opens_or_refuses_as_the_reference() {
    every_case(
        "store_open.jsonl",
        "every_case_opens_or_refuses_as_the_reference",
    );
}

#[test]
fn every_nested_case_answers_as_the_reference() {
    every_case(
        "store_open_python.jsonl",
        "every_nested_case_answers_as_the_reference",
    );
}

/// `store_steps.STEPS` as the header pins it: each step's number, name,
/// additive flag, reader and writer minimums and apply, in order.
#[test]
fn the_steps_are_the_references() {
    let cases = common::jsonl("store_open.jsonl");
    let want = cases[0]["steps"].as_array().expect("the header's steps");
    let apply = |a: Apply| match a {
        Apply::MembershipTables => "_add_membership_tables",
        Apply::ReturnedMarks => "_add_returned_marks",
        Apply::ProposalsIndex => "_add_proposals_index",
        Apply::PathTargets => "_add_path_targets",
        Apply::SessionIndex => "_add_session_index",
        Apply::Nothing => "_nothing_to_add",
    };
    let got: Vec<Value> = STEPS
        .iter()
        .map(|s| {
            json!({
                "number": s.number,
                "name": s.name,
                "additive": s.additive,
                "reader": s.reader,
                "writer": s.writer,
                "apply": apply(s.apply),
            })
        })
        .collect();
    assert_eq!(&got, want);
}
