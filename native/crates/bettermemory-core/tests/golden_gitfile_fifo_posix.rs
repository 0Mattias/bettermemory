//! Every row of `gitfile_fifo_posix.jsonl` (POSIX only): the reads on
//! membership's path through a folder's `.git` that the reference waits on
//! at a FIFO (ENG-337), against this build on disk (`StdFs`). A worktree's
//! `gitdir` (`_small_text`), its `commondir` (`_commondir`) and a pin
//! record (`gitdir_pin.recorded`) at a FIFO each answer None at once,
//! where the reference, run in a child under a two-second alarm, waited
//! (`"reference": "waits"`); a regular pin record reads as the reference
//! reads it. Each read runs on its own thread: one that does not return
//! within 20 seconds is released by opening its FIFO for writing, and the
//! test fails.

#![cfg(unix)]

mod common;

use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitdir_pin::{body, name, pins_dir, Store};
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::gitfile_rule::small_text;
use bettermemory_core::gitfile_rule::trust::commondir;
use bettermemory_core::location::leaves::PinStore;
use common::{assert_count, jsonl};
use serde_json::{json, Value};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

const FILE: &str = "gitfile_fifo_posix.jsonl";
const HEAD: &[u8] = b"ref: refs/heads/main\n";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fresh_dir() -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("bm-fifo-{}-{n}", std::process::id()));
    std::fs::create_dir(&dir).expect("a new scratch directory");
    std::fs::canonicalize(&dir).expect("a resolved scratch directory")
}

fn mkfifo(path: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("mkfifo")
        .success();
    assert!(made, "mkfifo {path:?}");
}

fn repo(path: &Path) {
    std::fs::create_dir_all(path.join("objects")).unwrap();
    std::fs::create_dir_all(path.join("refs")).unwrap();
    std::fs::write(path.join("HEAD"), HEAD).unwrap();
}

/// The fixture's tree: `main` with a worktree whose `gitdir` and
/// `commondir` are FIFOs, `pinned` whose pin record is a FIFO, `plain`
/// whose pin record is a regular file naming the root as its tree.
fn tree(root: &Path, state: &Path) -> Vec<PathBuf> {
    repo(&root.join("main"));
    let wt = root.join("main/worktrees/wt");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join("HEAD"), HEAD).unwrap();
    mkfifo(&wt.join("gitdir"));
    mkfifo(&wt.join("commondir"));
    let pins =
        PathBuf::from(String::from_utf8(pins_dir(state.to_str().unwrap().as_bytes())).unwrap());
    std::fs::create_dir_all(&pins).unwrap();
    repo(&root.join("pinned"));
    repo(&root.join("plain"));
    let record = |rel: &str| {
        let st = std::fs::metadata(root.join(rel)).unwrap();
        pins.join(name(st.dev(), st.ino()))
    };
    let fifo = record("pinned");
    mkfifo(&fifo);
    let plain = root.join("plain");
    std::fs::write(
        record("plain"),
        body(
            plain.to_str().unwrap().as_bytes(),
            root.to_str().unwrap().as_bytes(),
        ),
    )
    .unwrap();
    vec![wt.join("gitdir"), wt.join("commondir"), fifo]
}

fn spelled(data: &[u8], root: &str) -> Value {
    let text = String::from_utf8(data.to_vec()).expect("UTF-8");
    json!(format!("={}", text.replace(root, "<scratch>")))
}

/// One row's read, on this thread.
fn read(kind: &str, path: &str, root: &str, state: &str) -> Value {
    let ctx = Ctx {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: root.as_bytes(),
    };
    match kind {
        "gitdir" => match small_text(&ctx, path.as_bytes()).expect("an answer") {
            None => Value::Null,
            Some(text) => spelled(text.as_bytes(), root),
        },
        "commondir" => match commondir(&ctx, path.as_bytes()).expect("an answer") {
            None => Value::Null,
            Some(dir) => spelled(&dir, root),
        },
        "pin" => {
            let store = Store::new(ctx, Some(state.as_bytes().to_vec()), || [0u8; 6]);
            match store.recorded(path.as_bytes()).expect("an answer") {
                None => Value::Null,
                Some(pin) => {
                    let tree: String = pin
                        .tree
                        .iter()
                        .map(|&c| char::from_u32(c).unwrap())
                        .collect();
                    spelled(tree.as_bytes(), root)
                }
            }
        }
        other => panic!("a kind this test reads: {other}"),
    }
}

#[test]
fn every_row_answers_without_waiting() {
    let lines = jsonl(FILE);
    let (header, rows) = (&lines[0], &lines[1..]);
    assert_eq!(header["count"].as_u64(), Some(rows.len() as u64));
    let stated = header["stated_differences"]
        .as_object()
        .expect("differences");
    let base = Scratch(fresh_dir());
    let root = base.0.join("root");
    let state = base.0.join("state");
    std::fs::create_dir_all(&root).unwrap();
    let fifos = tree(&root, &state);
    let (root_text, state_text) = (
        root.to_str().unwrap().to_owned(),
        state.to_str().unwrap().to_owned(),
    );
    let (mut checked, mut differing) = (0, 0);
    for row in rows {
        let kind = row["k"].as_str().unwrap().to_owned();
        let path = format!("{root_text}/{}", row["path"].as_str().unwrap());
        let (r, s) = (root_text.clone(), state_text.clone());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read(&kind, &path, &r, &s));
        });
        let Ok(got) = rx.recv_timeout(Duration::from_secs(20)) else {
            for fifo in &fifos {
                let _ = std::fs::OpenOptions::new().write(true).open(fifo);
            }
            panic!("{row}: the read waited");
        };
        assert_eq!(got, row["r"], "{row}");
        if let Some(id) = row.get("difference") {
            let id = id.as_str().expect("an id");
            assert!(stated.contains_key(id), "{id} is not in the header");
            assert_eq!(row["reference"], "waits", "{row}");
            assert_ne!(got, row["reference"], "{row}");
            differing += 1;
        }
        checked += 1;
    }
    assert!(
        differing > 0,
        "the header names a difference no row carries"
    );
    assert_count(FILE, checked, rows.len());
}
