//! Every case of `path_history_posix.jsonl` (POSIX only) against
//! `verify_anchoring::history`: `probe_positions`, the commits a reflog
//! names, `in_past_head` over the scratch tree of the first row (twice, the
//! second answered from the memo), and `detect_path_drift` over it through
//! `anchor_host::HostDrift`. Then what the fixture cannot hold: a reflog
//! longer than its read tail, a log rewritten under the memo, and the
//! Windows flavour, which declines.
#![cfg(unix)]

mod common;

use bettermemory_core::anchor_host::ClaimRead;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitfile_rule::discovery::Rule;
use bettermemory_core::gitfile_rule::follow::NoRecords;
use bettermemory_core::gitfile_rule::gitdir::{Ctx, Failure};
use bettermemory_core::githead::discovery::{locate, Env};
use bettermemory_core::verify_anchoring::anchor::ClaimAnchor;
use bettermemory_core::verify_anchoring::history::{
    heads, in_past_head, probe_positions, RootsMemo, LOG_TAIL_BYTES,
};
use bettermemory_core::verify_anchoring::passes::ReadAnchor;
use bettermemory_core::verify_anchoring::skip::{once_tracked, SkipMemo};
use common::anchor_host::{detect, outcome, world, NoPaths, World, GIT};
use common::parity::Ledger;
use serde_json::Value;

const FILE: &str = "path_history_posix.jsonl";

fn with_rule<T>(flavour: Flavour, f: impl FnOnce(&Rule<'_, StdFs, StdFs, NoRecords>) -> T) -> T {
    let ctx = Ctx {
        fs: &StdFs,
        flavour,
        cwd: b"/",
    };
    f(&Rule {
        ctx: &ctx,
        answers: &StdFs,
        records: &NoRecords,
        env: None,
        git: &GIT,
    })
}

/// `in_past_head` of `path` in the checkout `at` of the tree.
fn past(w: &World, at: &str, path: &str, memo: &mut RootsMemo) -> bool {
    with_rule(Flavour::Posix, |rule| {
        let start = format!("{}/{at}", w.root);
        let found = locate(rule, &Env::default(), start.as_bytes(), true, false).unwrap();
        let parts: Vec<Vec<u8>> = path
            .split('/')
            .filter(|p| !p.is_empty())
            .map(|p| p.as_bytes().to_vec())
            .collect();
        in_past_head(rule, &found.gd, &parts, memo).unwrap()
    })
}

fn drift(row: &Value, root: &str) {
    let at = |s: &str| s.replace('@', root);
    let anchor = row
        .get("anchor")
        .map(|a| ClaimAnchor::new(a[0].as_str().map(at), a[1].as_str().unwrap()));
    let read = anchor.as_ref().map(|anchor| ClaimRead {
        anchor,
        paths: &NoPaths,
    });
    let got = detect(
        Flavour::Posix,
        root,
        Some(&at(row["home"].as_str().unwrap())),
        &mut SkipMemo::new(),
        row["body"].as_str().unwrap(),
        &[],
        &[],
        row.get("root").map(|r| at(r.as_str().unwrap())).as_deref(),
        read.as_ref().map(|r| r as &dyn ReadAnchor),
    );
    assert_eq!(outcome(&got, root), row["o"]);
}

#[test]
fn path_history_posix_every_case() {
    let lines = common::jsonl(FILE);
    let rows = &lines[1..];
    assert_eq!(lines[0]["cases"].as_u64().unwrap() as usize, rows.len());
    let w = world(&rows[0]["t"], "history");
    let mut ledger = Ledger::new("path_history_posix_every_case", FILE);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("line {}", i + 2), || {
            match row["k"].as_str().unwrap() {
                "tree" => {}
                "p" => {
                    let got = probe_positions(row["n"].as_u64().unwrap() as usize);
                    assert_eq!(serde_json::json!(got), row["o"]);
                }
                "h" => {
                    let got = heads(row["log"].as_str().unwrap().as_bytes());
                    assert_eq!(serde_json::json!(got), row["o"]);
                }
                "i" => {
                    let mut memo = RootsMemo::default();
                    let (at, path) = (row["at"].as_str().unwrap(), row["parts"].as_str().unwrap());
                    for _ in 0..2 {
                        assert_eq!(past(&w, at, path, &mut memo), row["o"]);
                    }
                }
                "d" => drift(row, &w.root),
                k => panic!("unknown row kind {k}"),
            }
        });
    }
    ledger.finish(rows.len());
}

fn tree(tag: &str) -> World {
    world(&common::jsonl(FILE)[1]["t"], tag)
}

/// The memo holds a log's trees on its stamp: a log cut to its last entry
/// is read again, and no longer knows what the older commits held.
#[test]
fn a_rewritten_log_is_read_again() {
    let w = tree("rewritten");
    let mut memo = RootsMemo::default();
    assert!(past(&w, "w", "src/a.py", &mut memo));
    assert_eq!(memo.keys().len(), 1);
    let log = format!("{}/w/.git/logs/HEAD", w.root);
    let text = std::fs::read_to_string(&log).unwrap();
    let last = text.lines().last().unwrap();
    // The same commit twice: the oldest name of a cut log counts too.
    let new = &last[41..81];
    std::fs::write(&log, format!("{new} {new}{}\n", &last[81..])).unwrap();
    assert!(!past(&w, "w", "src/a.py", &mut memo));
    assert!(past(&w, "w", "docs/g.md", &mut memo));
    assert_eq!(memo.keys().len(), 1);
}

/// Only the log's last [`LOG_TAIL_BYTES`] are read, from a line's start.
#[test]
fn a_long_log_is_read_from_its_tail() {
    let w = tree("long");
    let log = format!("{}/w/.git/logs/HEAD", w.root);
    let text = std::fs::read_to_string(&log).unwrap();
    let newest = text.lines().last().unwrap();
    let new = &newest[41..81];
    let line = format!("{new} {new}{}\n", &newest[81..]);
    let filler = line.repeat(LOG_TAIL_BYTES / line.len() + 1);
    std::fs::write(&log, format!("{text}{filler}")).unwrap();
    let mut memo = RootsMemo::default();
    assert!(!past(&w, "w", "src/a.py", &mut memo));
    assert!(past(&w, "w", "docs/g.md", &mut memo));
}

#[test]
fn the_windows_flavour_declines() {
    let w = tree("windows");
    let path = format!("{}/w/src/deep/b.py", w.root);
    let mut memo = SkipMemo::new();
    let mut ask = |flavour| {
        with_rule(flavour, |rule| {
            once_tracked(
                rule,
                &Env::default(),
                &|p| p.to_vec(),
                &mut memo,
                path.as_bytes(),
            )
        })
    };
    assert_eq!(ask(Flavour::Posix), Ok(true));
    assert_eq!(ask(Flavour::Windows), Err(Failure::NotPorted));
}
