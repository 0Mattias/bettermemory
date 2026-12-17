//! Every case of `recall_brief_orphan_posix.jsonl` against
//! `recall_brief::orphan_notice` over `StdFs`: each row's tree rebuilt in
//! a scratch folder on disk (its folders, links and orphan files), a store
//! file holding the meta row the reference's `Store.create` wrote (or the
//! bytes the row's UPDATE wrote), the row's `HOME` and user-table answer
//! passed as arguments, and the notice or the class raised compared with
//! the root read as `@`. The header's `shlex.quote` sweep and texts are
//! checked too. POSIX only: the fixture's paths are spelled by the host's
//! `Path` (`recall_brief_orphan_not_posix` records the gap).

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};

use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::recall_brief::orphan::UNSAFE_PATTERN;
use bettermemory_core::recall_brief::{
    orphan_notice, shlex_quote, NoticeHost, OrphanError, NOTICE_PATH_CHARS,
};
use bettermemory_core::store::StoreError;
use common::parity::Ledger;
use common::{jsonl, text_field};
use rusqlite::Connection;
use serde_json::{json, Value};

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn text(v: &[u32]) -> String {
    v.iter()
        .map(|&c| char::from_u32(c).expect("a scalar"))
        .collect()
}

fn names(row: &Value, key: &str) -> Vec<String> {
    row.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|v| v.as_str().expect("a name").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The row's tree, orphans and store file under `root`; the store path.
fn build(row: &Value, root: &Path) -> PathBuf {
    let at = root.to_str().expect("a UTF-8 root");
    for entry in row.get("t").and_then(Value::as_array).into_iter().flatten() {
        let rel = entry[1].as_str().expect("a path");
        let path = root.join(rel);
        if entry[0] == "d" {
            std::fs::create_dir_all(&path).expect("a folder");
        } else {
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
            let target = entry[2].as_str().expect("a target").replace('@', at);
            std::os::unix::fs::symlink(target, &path).expect("a link");
        }
    }
    let folder_text = text(&text_field(row, "s"));
    let folder = root.join(&folder_text);
    std::fs::create_dir_all(&folder).expect("the store folder");
    let gone = names(row, "rm");
    for name in names(row, "o") {
        if !gone.contains(&name) {
            std::fs::write(folder.join(&name), b"").expect("an orphan");
        }
    }
    let conn = Connection::open(folder.join("memory.sqlite")).expect("a store file");
    conn.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
        .expect("meta");
    let key = "created_after_orphans";
    if let Some(hex) = row.get("meta_hex").and_then(Value::as_str) {
        conn.execute(
            "INSERT INTO meta VALUES (?, CAST(? AS TEXT))",
            rusqlite::params![key, common::unhex(hex)],
        )
        .expect("the bytes");
    } else if let Some(value) = row.get("meta").and_then(Value::as_str) {
        conn.execute("INSERT INTO meta VALUES (?, ?)", [key, value])
            .expect("the names");
    }
    if row.get("rel").and_then(Value::as_bool) == Some(true) {
        PathBuf::from(folder_text).join("memory.sqlite")
    } else {
        folder.join("memory.sqlite")
    }
}

fn run(row: &Value, root: &Path) -> Value {
    let store_path = build(row, root);
    let at = root.to_str().expect("a UTF-8 root");
    let open = if store_path.is_relative() {
        root.join(&store_path)
    } else {
        store_path.clone()
    };
    let conn = Connection::open(open).expect("the store");
    let home = row
        .get("home")
        .and_then(Value::as_str)
        .map(|h| cps(&h.replace('@', at)));
    let pw = row
        .get("pw")
        .and_then(Value::as_str)
        .map(|h| cps(&h.replace('@', at)));
    let mut own_home = || pw.clone();
    let mut host = NoticeHost {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: at.as_bytes(),
        home: home.as_deref(),
        own_home: &mut own_home,
    };
    // `store_orphans` asks a relative path from the process's working
    // directory, as the reference's does: this file's one test sets it.
    std::env::set_current_dir(root).expect("the working directory");
    match orphan_notice(&conn, &store_path, &mut host) {
        Ok(notice) => json!({ "r": text(&notice).replace(at, "@") }),
        Err(OrphanError::Store(StoreError::NotUtf8 { .. })) => json!({ "x": "OperationalError" }),
        Err(OrphanError::Store(e)) => json!({ "x": format!("StoreError {e}") }),
        Err(OrphanError::Raised(e)) => json!({ "x": e.class }),
    }
}

fn want(row: &Value) -> Value {
    match row.get("x") {
        Some(x) => json!({ "x": x }),
        None => json!({ "r": text(&text_field(row, "r")) }),
    }
}

fn check_header(header: &Value, count: usize) {
    assert_eq!(header["cases"].as_u64(), Some(count as u64));
    assert_eq!(header["chars"], json!(NOTICE_PATH_CHARS));
    assert_eq!(header["store"], json!("memory.sqlite"));
    assert_eq!(header["unsafe"], json!(UNSAFE_PATTERN));
    assert_eq!(header["unsafe_flags"], json!(256), "re.ASCII");
    let safe: String = (0..0x11_0000u32)
        .filter(|&c| shlex_quote(&[c]) == [c])
        .map(|c| char::from_u32(c).expect("a safe code point is a scalar"))
        .collect();
    assert_eq!(
        header["safe"],
        json!(safe),
        "the sweep over every code point"
    );
    let quoted = header["quote"].as_array().expect("quote rows");
    assert!(!quoted.is_empty());
    for pair in quoted {
        let given = pair[0].as_str().expect("a text");
        assert_eq!(
            text(&shlex_quote(&cps(given))),
            pair[1].as_str().expect("its quoting"),
            "shlex.quote({given:?})"
        );
    }
}

#[test]
fn recall_brief_orphan_every_case() {
    let name = "recall_brief_orphan_posix.jsonl";
    let mut lines = jsonl(name);
    let header = lines.remove(0);
    check_header(&header, lines.len());
    let base = std::env::temp_dir().join(format!("bm-orphan-golden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("the scratch folder");
    let base = std::fs::canonicalize(&base).expect("the scratch folder, resolved");
    let saved = std::env::current_dir().expect("the working directory");
    let ledger = Ledger::new("golden_recall_brief_orphan_posix", name);
    let mut failures = Vec::new();
    let named = header["stated_differences"]
        .as_object()
        .expect("stated differences");
    let mut differing = 0;
    for (i, row) in lines.iter().enumerate() {
        let root = base.join(format!("r{i}"));
        std::fs::create_dir(&root).expect("a row's folder");
        let got = run(row, &root);
        let want = want(row);
        if let Some(id) = row.get("difference").and_then(Value::as_str) {
            differing += 1;
            assert!(named.contains_key(id), "#{i}: {id} is not in the header");
            assert_ne!(got, row["reference"], "#{i}: the reference's answer");
        }
        if got != want {
            failures.push(format!("#{i} {row}: native {got}, reference {want}"));
        }
    }
    assert!(
        named.is_empty() || differing > 0,
        "the header names a difference no row carries"
    );
    std::env::set_current_dir(saved).expect("the working directory back");
    let _ = std::fs::remove_dir_all(&base);
    assert!(!lines.is_empty(), "{name}: no case checked");
    ledger.settle(lines.len(), &failures);
}
