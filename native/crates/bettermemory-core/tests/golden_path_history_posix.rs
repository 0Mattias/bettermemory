//! Every case of `path_history_posix.jsonl` (POSIX only) against
//! `verify_anchoring::history`: the root trees walked back from HEAD,
//! `in_past_head` over the scratch tree of the first row (twice, the
//! second answered from the memo), and `detect_path_drift` over it through
//! `anchor_host::HostDrift`. Then what the fixture cannot hold: a HEAD that
//! moves under the memo, the memo's cap, history that arrives later, a FIFO
//! or a device for an index, and the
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
use bettermemory_core::verify_anchoring::history::{in_past_head, walked, FolderMemo, FOLDERS_CAP};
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

/// The root trees walked back from HEAD of the checkout `at`.
fn walk(w: &World, at: &str, limit: usize) -> Vec<String> {
    with_rule(Flavour::Posix, |rule| {
        let start = format!("{}/{at}", w.root);
        let found = locate(rule, &Env::default(), start.as_bytes(), true, false).unwrap();
        walked(rule, &found.gd, limit).unwrap()
    })
}

/// `in_past_head` of `path` in the checkout `at` of the tree.
fn past(w: &World, at: &str, path: &str, memo: &mut FolderMemo) -> bool {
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
                "w" => {
                    let limit = row["limit"].as_u64().unwrap() as usize;
                    let got = walk(&w, row["at"].as_str().unwrap(), limit);
                    assert_eq!(serde_json::json!(got), row["o"]);
                }
                "i" => {
                    let mut memo = FolderMemo::default();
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

/// The memo holds a head's folders by its commit: another commit is read
/// for itself, the first is still held, and the oldest leave at the cap.
#[test]
fn a_head_that_moves_is_read_again() {
    let w = tree("moved");
    let mut memo = FolderMemo::default();
    let head = format!("{}/w/.git/refs/heads/main", w.root);
    let last = std::fs::read_to_string(&head).unwrap();
    assert!(past(&w, "w", "src/a.py", &mut memo));
    assert!(!past(&w, "w", "other/o.py", &mut memo));
    assert_eq!(memo.heads(), [last.trim()]);
    let log = std::fs::read_to_string(format!("{}/w/.git/logs/HEAD", w.root)).unwrap();
    let other = &log.lines().nth(1).unwrap()[41..81];
    std::fs::write(&head, format!("{other}\n")).unwrap();
    assert!(past(&w, "w", "other/o.py", &mut memo));
    assert!(!past(&w, "w", "side/s.py", &mut memo));
    assert_eq!(memo.heads(), [last.trim(), other]);
    for n in 0..FOLDERS_CAP {
        std::fs::write(&head, format!("{n:040}\n").replace('0', "a")).unwrap();
        assert!(!past(&w, "w", "src/a.py", &mut memo));
    }
    assert_eq!(memo.heads().len(), FOLDERS_CAP);
    assert!(!memo.heads().contains(&other));
}

/// History that was missing is read once it arrives behind the same HEAD:
/// a fetch of it moves the `shallow` file.
#[test]
fn a_missing_part_of_the_history_is_read_when_it_arrives() {
    let w = tree("arrives");
    let mut memo = FolderMemo::default();
    let git = format!("{}/w/.git", w.root);
    std::fs::rename(format!("{git}/objects"), format!("{git}/away")).unwrap();
    std::fs::create_dir(format!("{git}/objects")).unwrap();
    std::fs::write(format!("{git}/shallow"), "x").unwrap();
    assert!(!past(&w, "w", "src/a.py", &mut memo));
    std::fs::remove_dir(format!("{git}/objects")).unwrap();
    std::fs::rename(format!("{git}/away"), format!("{git}/objects")).unwrap();
    std::fs::remove_file(format!("{git}/shallow")).unwrap();
    assert!(past(&w, "w", "src/a.py", &mut memo));
}

/// Neither a FIFO in the place of the index nor an endless device holds the
/// read: nothing is known.
#[test]
fn what_is_no_file_for_the_index_answers_false() {
    let w = tree("fifo");
    let index = format!("{}/w/.git/index", w.root);
    let made = std::process::Command::new("mkfifo")
        .arg(format!("{}/fifo", w.root))
        .status();
    assert!(made.unwrap().success());
    for target in [format!("{}/fifo", w.root), "/dev/zero".to_owned()] {
        std::fs::remove_file(&index).unwrap();
        std::os::unix::fs::symlink(target, &index).unwrap();
        assert_eq!(once(&w, "src/deep/b.py"), Ok(false));
    }
}

/// `once_tracked` of `path` in the checkout `w`.
fn once(w: &World, path: &str) -> Result<bool, Failure> {
    let path = format!("{}/w/{path}", w.root);
    with_rule(Flavour::Posix, |rule| {
        once_tracked(
            rule,
            &Env::default(),
            &|p| p.to_vec(),
            &mut SkipMemo::new(),
            path.as_bytes(),
        )
    })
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
