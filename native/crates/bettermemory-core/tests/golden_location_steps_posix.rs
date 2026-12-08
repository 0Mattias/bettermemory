//! Every case of `location_steps_posix.jsonl` (POSIX only) against
//! `capture_uncached` over `location::steps::Live`: the same tree written
//! in a scratch folder, the capture compared whole under the fixture's
//! labels, with the arguments the remotes read was given and the token
//! file after the capture. A `gap` row holds the reference's answer where
//! this build declines: the decline is asserted instead.

#![cfg(unix)]

mod common;
mod location_steps_support;

use bettermemory_core::fsdata::{OsError, PyErr, StdFs};
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::location::capture::{Declined, Steps};
use bettermemory_core::location::steps::discovery_of;
use bettermemory_core::location_discovery::Raised;
use bettermemory_core::location_early::realpath_text;
use bettermemory_core::location_stamps::MOUNTINFO;
use common::parity::Ledger;
use location_steps_support::{cps, run_row, stamps_platform, with_live, Scratch};
use serde_json::Value;
use std::os::unix::ffi::OsStrExt;

fn gap(row: &Value) {
    match row["gap"].as_str().unwrap() {
        // `Failure::Os` holds no filename or strerror for `str(exc)`.
        "discovery" => {
            let os = OsError::new(PyErr::Permission, "EACCES");
            let got = discovery_of(Err(Raised::Failure(Failure::Os(os))));
            assert_eq!(got, Err(Declined("NotPorted".into())));
        }
        // `os.getcwd()` raises: the reference answers `cwd unreadable:`
        // and the error. The steps are given the working directory the
        // binding reads at each capture, and where that read fails the
        // binding answers the capture itself (README, unit loc2steps), so
        // no `Live` meets this row: what the steps do with "." is resolve
        // it under the directory they are given.
        _ => {
            let detail = row["a"]["detail"].as_str().unwrap();
            assert!(detail.starts_with("cwd unreadable: "), "{row}");
            assert_eq!(realpath_text(&StdFs, &cps("."), None), None);
            let top = Scratch::new("gap");
            let here = top.0.as_os_str().as_bytes().to_vec();
            let stamps = (stamps_platform(), MOUNTINFO);
            let (got, _) = with_live(&top.0, &here, stamps, None, |live, _, _| {
                live.realpath(&cps("."))
            });
            let want = cps(top.0.to_str().unwrap());
            assert_eq!(got, Ok(Ok(want)));
        }
    }
    assert!(row["a"]["state"] == "indeterminate", "{row}");
}

#[test]
fn location_steps_posix_every_case() {
    let name = "location_steps_posix.jsonl";
    let rows = common::jsonl(name);
    let mut ledger = Ledger::new("golden_location_steps_posix", name);
    for (i, row) in rows.iter().enumerate().skip(1) {
        ledger.case(format!("{name}:{i}"), || {
            if row.get("gap").is_some() {
                return gap(row);
            }
            let (answer, asked, token) = run_row(row);
            let note = &row["note"];
            assert_eq!(answer, row["a"], "{name} row {i}: {note}");
            let want: Vec<Value> = row["remotes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["args"].clone())
                .collect();
            assert_eq!(asked, Value::Array(want), "{name} row {i}: {note}");
            assert_eq!(token, row["token_file"], "{name} row {i}: {note}");
        });
    }
    assert!(rows.len() > 1, "{name} holds no case");
    assert_eq!(rows[0]["cases"].as_u64(), Some(rows.len() as u64 - 1));
    ledger.finish(rows.len() - 1);
}
