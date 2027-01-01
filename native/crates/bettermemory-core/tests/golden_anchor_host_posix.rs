//! Every case of `anchor_host_posix.jsonl` (POSIX only) against
//! `anchor_host::HostDrift`: the scratch tree rebuilt from the first row
//! (the sparse checkout's index written from the pinned bytes, no git
//! run), each row's `detect_path_drift` over `HostReads` with `StdFs` as
//! the file system, its bounded reads' `Answers` and `NoRecords` for the
//! rule, `HOME` the row's, no named user known, and a fresh skip memo.
#![cfg(unix)]

mod common;

use bettermemory_core::anchor_host::ClaimRead;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::verify_anchoring::anchor::ClaimAnchor;
use bettermemory_core::verify_anchoring::passes::ReadAnchor;
use bettermemory_core::verify_anchoring::skip::SkipMemo;
use common::anchor_host::{detect, outcome, world, NoPaths};
use common::parity::Ledger;
use serde_json::Value;

fn strings(row: &Value, key: &str, root: &str) -> Vec<String> {
    row.get(key).map_or_else(Vec::new, |v| {
        v.as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().replace('@', root))
            .collect()
    })
}

fn check(row: &Value, root: &str) {
    let at = |s: &str| s.replace('@', root);
    let anchor = row
        .get("anchor")
        .map(|a| ClaimAnchor::new(a[0].as_str().map(at), a[1].as_str().unwrap()));
    let read = anchor.as_ref().map(|anchor| ClaimRead {
        anchor,
        paths: &NoPaths,
    });
    let mut memo = SkipMemo::new();
    let got = detect(
        Flavour::Posix,
        root,
        Some(&at(row["home"].as_str().unwrap())),
        &mut memo,
        &at(row["body"].as_str().unwrap()),
        &strings(row, "vp", root),
        &strings(row, "ap", root),
        row.get("root").map(|r| at(r.as_str().unwrap())).as_deref(),
        read.as_ref().map(|r| r as &dyn ReadAnchor),
    );
    assert_eq!(outcome(&got, root), row["o"]);
}

#[test]
fn anchor_host_posix_every_case() {
    let file = "anchor_host_posix.jsonl";
    let lines = common::jsonl(file);
    let rows = &lines[1..];
    assert_eq!(lines[0]["cases"].as_u64().unwrap() as usize, rows.len());
    assert_eq!(rows[0]["k"], "tree");
    let w = world(&rows[0]["t"], "golden");
    let mut ledger = Ledger::new("anchor_host_posix_every_case", file);
    let mut drifts = 0;
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("line {}", i + 2), || {
            match row["k"].as_str().unwrap() {
                "tree" => {}
                "d" => check(row, &w.root),
                k => panic!("unknown row kind {k}"),
            }
        });
        if row["k"] == "d" {
            drifts += 1;
            // No path in a text ends the read of it.
            assert!(row["o"].get("raised").is_none(), "line {}", i + 2);
        }
    }
    assert!(drifts > 0);
    ledger.finish(rows.len());
}
