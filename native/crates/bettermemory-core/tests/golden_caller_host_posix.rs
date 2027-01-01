//! Every case of `caller_host_posix.jsonl` (POSIX only) against
//! `membership::hands::resolve_caller_on`: the case's tree written in a
//! scratch folder, the caller resolved over the host of
//! `caller_host_support` (its pin records an empty folder, as the
//! generator's), and the resolution and the store's calls in
//! order compared under the fixture's spelling (paths under `@`, every
//! value that follows the disk or the clock as `#`), with what the
//! remotes read was asked and the token file after. Where the reference
//! raised out of the capture the stop is the capture's, with its text,
//! and the store saw no call.

#![cfg(unix)]

mod caller_host_support;
mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod location_steps_support;
mod membership_observe_cases;
mod membership_resolve_cases;
#[path = "common/membership_rung.rs"]
mod rung;
#[path = "membership_sight_cases/mod.rs"]
mod sight;

use std::os::unix::ffi::OsStrExt;

use bettermemory_core::location::capture::Declined;
use bettermemory_core::location_host::{CaptureError, Stopped};
use bettermemory_core::membership::hands::Stop;
use bettermemory_core::pyvalue::PyValue;
use caller_host_support::run;
use common::parity::Ledger;
use location_steps_support::{build, remotes_of, st, Scratch};
use membership_resolve_cases::resolution;
use serde_json::{json, Map, Value};

/// The generator's `VOLATILE`.
const VOLATILE: [&str; 11] = [
    "object_device",
    "object_inode",
    "object_birth",
    "common_device",
    "common_inode",
    "common_birth",
    "stamps_json",
    "minted",
    "registered",
    "first_seen",
    "last_seen",
];

/// The generator's `_scrub`, a value as `json.dumps` writes it.
fn scrub(v: &PyValue, base: &str) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(t) => json!(t.parse::<i64>().expect("a small int")),
        PyValue::Str(s) => json!(st(s).replace(base, "@")),
        PyValue::List(items) | PyValue::Tuple(items) => {
            Value::Array(items.iter().map(|x| scrub(x, base)).collect())
        }
        PyValue::Dict(items) => {
            let mut out = Map::new();
            for (k, x) in items {
                let PyValue::Str(k) = k else {
                    panic!("a key that is not text: {k:?}")
                };
                let k = st(k);
                let x = if VOLATILE.contains(&k.as_str()) && *x != PyValue::None {
                    json!("#")
                } else {
                    scrub(x, base)
                };
                out.insert(k, x);
            }
            Value::Object(out)
        }
        other => panic!("no spelling for {other:?}"),
    }
}

/// One row run here: (the answer as the row spells it, the remotes
/// asked, the token file).
fn run_row(row: &Value) -> (Value, Value, Value) {
    let top = Scratch::new("caller");
    let base = top.0.join("@");
    std::fs::create_dir_all(&base).unwrap();
    build(&base, &row["t"]);
    let b = base.to_str().unwrap().to_owned();
    let cwd = format!("{b}/{}", row["cwd"].as_str().unwrap());
    let here = std::env::current_dir().unwrap();
    let here = here.as_os_str().as_bytes().to_vec();
    let write_token = row["write_token"].as_bool().unwrap_or(false);
    // The generator's pin records: an empty folder beside `@`.
    let state = top.0.join("state");
    std::fs::create_dir_all(state.join("gitdir-pins")).unwrap();
    let state = state.as_os_str().as_bytes();
    let remotes = remotes_of(row, &b);
    let ran = run(&top.0, &here, &cwd, Some(state), write_token, remotes);
    let calls = scrub(&PyValue::List(ran.log), &b);
    let answer = match ran.got {
        Ok((_, res)) => {
            let mut o = scrub(&resolution(&res), &b);
            // `resolution` keeps a digest of a long text, and a line names
            // the scratch folder.
            o[8] = json!(res
                .lines
                .iter()
                .map(|line| st(line).replace(&b, "@"))
                .collect::<Vec<_>>());
            json!({ "o": o, "calls": calls })
        }
        Err(Stop::Capture(Stopped::Capture(CaptureError::Uncached(Declined(why))))) => {
            json!({ "raise": why, "calls": calls })
        }
        Err(other) => panic!("{}: stopped with {other:?}", row["note"]),
    };
    let asked = json!(ran
        .asked
        .iter()
        .map(|(c, g)| json!([c.replace(&b, "@"), g.replace(&b, "@")]))
        .collect::<Vec<_>>());
    let mut token = Value::Null;
    for gd in ["r/.git", "kg", "m/.git/worktrees/w", "b.git"] {
        let path = base.join(gd).join("info").join("bettermemory");
        if let Ok(text) = std::fs::read_to_string(path) {
            token = json!([gd, text]);
        }
    }
    (answer, asked, token)
}

#[test]
fn caller_host_posix_every_case() {
    let name = "caller_host_posix.jsonl";
    let rows = common::jsonl(name);
    let mut ledger = Ledger::new("golden_caller_host_posix", name);
    let mut raised = 0;
    for (i, row) in rows.iter().enumerate().skip(1) {
        ledger.case(format!("{name}:{i}"), || {
            let (answer, asked, token) = run_row(row);
            let note = &row["note"];
            for part in ["o", "raise", "calls"] {
                assert_eq!(
                    answer.get(part),
                    row["a"].get(part),
                    "{name} row {i} {part}: {note}"
                );
            }
            let want: Vec<Value> = row["remotes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["args"].clone())
                .collect();
            assert_eq!(asked, Value::Array(want), "{name} row {i}: {note}");
            assert_eq!(token, row["token_file"], "{name} row {i}: {note}");
        });
        if row["a"].get("raise").is_some() {
            assert_eq!(row["a"]["calls"], json!([]), "{name} row {i}");
            raised += 1;
        }
    }
    assert!(raised > 0, "{name} holds no capture that raised");
    assert!(rows.len() > 1, "{name} holds no case");
    assert_eq!(rows[0]["cases"].as_u64(), Some(rows.len() as u64 - 1));
    ledger.finish(rows.len() - 1);
}
