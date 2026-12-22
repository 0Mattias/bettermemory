//! Every case of `daemon_watch_posix.jsonl` against `daemon_watch` over
//! this machine's file system (`StdFs`): each scene is built again in a
//! fresh scratch folder (`<scratch>`), resolved first, by the row's steps.
//!
//! The fixture is POSIX only (`daemon_watch_not_posix`).

#![cfg(unix)]

mod common;

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use bettermemory_core::daemon_watch::{OnFs, StoreWatch, OPTIMIZE_EVERY_SECONDS, SIBLINGS};
use bettermemory_core::float_repr::repr;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::unicode::to_string;
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "daemon_watch_posix.jsonl";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let made = std::env::temp_dir().join(format!(
            "bm-daemon-watch-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&made);
        std::fs::create_dir_all(&made).expect("scratch");
        Scratch(std::fs::canonicalize(&made).expect("canonical scratch"))
    }

    fn text(&self) -> String {
        self.0.to_str().expect("an ASCII scratch folder").to_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn step(root: &Path, step: &Value) {
    let parts: Vec<&str> = step
        .as_array()
        .expect("step")
        .iter()
        .map(|p| p.as_str().expect("text"))
        .collect();
    let at = |i: usize| root.join(parts[i]);
    match parts[0] {
        "write" => {
            let p = at(1);
            let name = p.to_str().expect("utf-8");
            let mut bytes = b"SQLite format 3\x00".to_vec();
            bytes.extend_from_slice(&name.as_bytes()[name.len().saturating_sub(6)..]);
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&p)
                .and_then(|mut f| std::io::Write::write_all(&mut f, &bytes))
                .expect("write");
        }
        "overwrite" => {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .open(at(1))
                .expect("open");
            std::io::Write::write_all(&mut f, b"rewritten in place").expect("write");
            f.set_len(18).expect("truncate");
        }
        "copy" => {
            let bytes = std::fs::read(at(1)).expect("read");
            std::fs::write(at(2), bytes).expect("copy");
        }
        "mkdir" => std::fs::create_dir(at(1)).expect("mkdir"),
        "rename" => std::fs::rename(at(1), at(2)).expect("rename"),
        "unlink" => std::fs::remove_file(at(1)).expect("unlink"),
        "symlink" => std::os::unix::fs::symlink(parts[1], at(2)).expect("symlink"),
        "link" => std::fs::hard_link(at(1), at(2)).expect("link"),
        other => panic!("no step {other}"),
    }
}

fn scene_row(row: &Value) -> Value {
    let s = Scratch::new();
    let root = s.text();
    for each in row["before"].as_array().expect("before") {
        step(&s.0, each);
    }
    let path = row["path"].as_str().expect("path");
    let relative = row["relative"].as_bool().expect("relative");
    let given = if relative {
        path.to_owned()
    } else {
        format!("{root}/{path}")
    };
    let mut watch: StoreWatch<()> =
        StoreWatch::new(Flavour::Posix, given.as_bytes(), root.as_bytes(), 30.0);
    let mut logs: Vec<Vec<u32>> = Vec::new();
    let fs = StdFs;
    let r = watch
        .start(false, &mut OnFs(&fs), &mut logs, || ())
        .expect("an answer");
    let target = row["target"].as_str().expect("target");
    let same = if target.is_empty() {
        Value::Null
    } else {
        let meta = std::fs::metadata(s.0.join(target)).expect("target");
        json!(watch.identity == Some((meta.dev(), meta.ino())))
    };
    for each in row["after"].as_array().expect("after") {
        step(&s.0, each);
    }
    let moved = watch.moved(&mut OnFs(&fs), &mut logs).expect("an answer");
    let shown = |t: &str| t.replace(&root, "<scratch>");
    json!({
        "k": "scene",
        "name": row["name"],
        "before": row["before"],
        "path": path,
        "relative": relative,
        "target": target,
        "after": row["after"],
        "watched": shown(std::str::from_utf8(watch.path()).expect("utf-8")),
        "r": r,
        "files": watch.files.iter().map(|(s, _)| *s).collect::<Vec<_>>(),
        "started": watch.started_at.is_some(),
        "same": same,
        "moved": moved,
        "logs": logs.iter().map(|t| shown(&format!("WARNING {}", to_string(t).expect("text")))).collect::<Vec<_>>(),
    })
}

#[test]
fn daemon_watch_posix_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["siblings"], json!(SIBLINGS));
    assert_eq!(
        header["optimize_every_seconds"],
        json!(repr(OPTIMIZE_EVERY_SECONDS))
    );
    let rows = &lines[1..];
    assert!(!rows.is_empty());
    let mut ledger = Ledger::new("daemon_watch_posix_every_case", FILE);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || {
            assert_eq!(row["k"], "scene");
            assert_eq!(&scene_row(row), row, "case {i}");
        });
    }
    common::assert_count(
        FILE,
        rows.len(),
        header["count"].as_u64().expect("count") as usize,
    );
    ledger.finish(rows.len());
}
