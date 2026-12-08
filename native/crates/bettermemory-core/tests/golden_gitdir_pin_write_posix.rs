//! Every case of `gitdir_pin_write_posix.jsonl` (POSIX only): `put` and
//! `writable` through `StdFs` over trees laid out in a scratch folder,
//! with the files left on disk, their modes and their bytes. A `put` over
//! a previous record runs twice: after the store's own `recorded`, and on
//! a fresh store that names the file again from the git directory (once
//! only where the git directory is made again in between). A row with
//! `text` gives the store the paths as text (`PinStore::put_text`).

#![cfg(unix)]

mod common;
mod gitdir_pin_support;

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use bettermemory_core::fsdata::{Flavour, Fs, PyErr, StdFs};
use bettermemory_core::gitdir_pin::{name, writable, Store};
use bettermemory_core::gitfile_rule::follow::{fsencode, PinPaths};
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::location::leaves::PinStore;
use bettermemory_core::unicode::cps;
use common::{assert_count, jsonl, text_field};
use gitdir_pin_support::{bytes, err, open_up, scratch, Rigged};
use serde_json::{json, Value};

const FILE: &str = "gitdir_pin_write_posix.jsonl";

fn strs(row: &Value, key: &str) -> Vec<String> {
    row[key]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|v| v.as_str().expect("text").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn pin_of(root: &Path, git: &str) -> String {
    let st = StdFs
        .stat(&bytes(&root.join(git)))
        .expect("a git directory");
    name(st.dev.expect("dev"), st.ino.expect("ino"))
}

fn at(root: &Path, rel: &str, gits: &[String]) -> std::path::PathBuf {
    let mut rel = rel.to_owned();
    for g in gits {
        rel = rel.replace(&format!("<pin:{g}>"), &pin_of(root, g));
    }
    root.join(rel)
}

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("mode");
}

fn octal(text: &str) -> u32 {
    u32::from_str_radix(text, 8).expect("a mode")
}

fn lay_out(root: &Path, row: &Value) {
    let gits = strs(row, "gits");
    for g in &gits {
        std::fs::create_dir(root.join(g)).expect("git dir");
        chmod(&root.join(g), 0o755);
    }
    let none = Vec::new();
    for action in row["pre"].as_array().unwrap_or(&none) {
        let path = at(root, action[1].as_str().expect("a path"), &gits);
        let rel = path.strip_prefix(root).expect("under the root");
        let mut above: Vec<&Path> = rel.ancestors().skip(1).collect();
        above.reverse();
        for a in above.into_iter().filter(|a| !a.as_os_str().is_empty()) {
            if !root.join(a).exists() {
                std::fs::create_dir(root.join(a)).expect("folder");
                chmod(&root.join(a), 0o755);
            }
        }
        match action[0].as_str() {
            Some("d") => {
                std::fs::create_dir(&path).expect("folder");
                chmod(&path, octal(action[2].as_str().expect("mode")));
            }
            Some("f") => {
                let text = action[2].as_str().expect("text");
                let root_text = root.to_str().expect("UTF-8 scratch");
                let mut data = text.replace("<root>", root_text).into_bytes();
                if let Some(size) = action.get(4) {
                    let size = size.as_u64().expect("a size") as usize;
                    data.resize(size.max(data.len()), b' ');
                }
                std::fs::write(&path, data).expect("file");
                chmod(&path, octal(action[3].as_str().expect("mode")));
            }
            Some("l") => {
                std::os::unix::fs::symlink(action[2].as_str().expect("target"), &path)
                    .expect("link");
            }
            other => panic!("an action this test lays out: {other:?}"),
        }
    }
}

fn listing(root: &Path, gits: &[String]) -> Value {
    let names: Vec<(String, String)> = gits
        .iter()
        .filter(|g| root.join(g).exists())
        .map(|g| (pin_of(root, g), format!("<pin:{g}>")))
        .collect();
    let root_text = root.to_str().expect("UTF-8").to_owned();
    let mut out = Vec::new();
    fn walk(
        folder: &Path,
        rel: &str,
        gits: &[String],
        names: &[(String, String)],
        root_text: &str,
        out: &mut Vec<Value>,
    ) {
        let mut entries: Vec<String> = std::fs::read_dir(folder)
            .expect("a listing")
            .map(|e| e.expect("entry").file_name().into_string().expect("UTF-8"))
            .collect();
        entries.sort();
        for entry in entries {
            if rel.is_empty() && gits.contains(&entry) {
                continue;
            }
            let shown = names
                .iter()
                .find(|(n, _)| *n == entry)
                .map_or(entry.clone(), |(_, s)| s.clone());
            let sub = if rel.is_empty() {
                shown
            } else {
                format!("{rel}/{shown}")
            };
            let path = folder.join(&entry);
            let meta = std::fs::symlink_metadata(&path).expect("lstat");
            let mode = format!("{:o}", meta.mode() & 0o7777);
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).expect("link");
                out.push(json!([sub, "l", null, target.to_str().expect("UTF-8")]));
            } else if meta.is_dir() {
                out.push(json!([sub, "d", mode, null]));
                walk(&path, &sub, gits, names, root_text, out);
            } else {
                let data = String::from_utf8(std::fs::read(&path).expect("file")).expect("ASCII");
                out.push(json!([sub, "f", mode, data.replace(root_text, "<root>")]));
            }
        }
    }
    walk(root, "", gits, &names, &root_text, &mut out);
    Value::Array(out)
}

/// Runs the row in `root`; `again`: the put over a previous record on a
/// store that did not read it.
fn run(root: &Path, row: &Value, again: bool) -> Value {
    lay_out(root, row);
    let root_text = root.to_str().expect("UTF-8").to_owned();
    let state = root.join(row["state"].as_str().expect("state"));
    let mut fs = Rigged::default();
    if row["refuse"] == "link" {
        fs.fail.push(("link", err(PyErr::Permission, "EPERM")));
    }
    let ctx = Ctx {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: root_text.as_bytes(),
    };
    if row["do"] == "writable" {
        return json!({ "r": writable(&ctx, Some(&bytes(&state))).expect("an answer") });
    }
    // `R/<rel>` as text: the native build's `put_text` with `text`.
    let under = |key: &str| [cps(&format!("{root_text}/")), text_field(row, key)].concat();
    let (git_text, tree_text) = (under("git"), under("tree"));
    let as_text = row["text"] == true;
    let git = fsencode(&git_text).unwrap_or_default();
    let tree = fsencode(&tree_text).unwrap_or_default();
    let put = |store: &dyn PinStore, previous: Option<&PinPaths>| {
        if as_text {
            store.put_text(&git_text, &tree_text, previous)
        } else {
            store.put(&git, &tree, previous)
        }
    };
    let store = Store::new(ctx, Some(bytes(&state)), || [1, 2, 3, 4, 5, 6]);
    let previous = if row["prev"] == true {
        let pin = store.recorded(&git).expect("a reading").expect("a record");
        if again {
            let fresh = Ctx {
                fs: &fs,
                flavour: Flavour::Posix,
                cwd: root_text.as_bytes(),
            };
            let other = Store::new(fresh, Some(bytes(&state)), || [6, 5, 4, 3, 2, 1]);
            assert!(other.file_of(&git).is_none());
            let r = put(&other, Some(&pin));
            return json!({"r": r, "files": listing(root, &strs(row, "gits"))});
        }
        assert!(store.file_of(&git).is_some());
        if let Some(swap) = row["swap"].as_str() {
            let here = root.join(row["git"].as_str().expect("git"));
            std::fs::rename(&here, root.join(swap)).expect("moved away");
            std::fs::create_dir(&here).expect("made again");
            chmod(&here, 0o755);
        }
        Some(pin)
    } else {
        None
    };
    let r = put(&store, previous.as_ref());
    let mut gits = strs(row, "gits");
    gits.extend(row["swap"].as_str().map(str::to_owned));
    json!({"r": r, "files": listing(root, &gits)})
}

#[test]
fn every_write_answers_as_the_reference() {
    let lines = jsonl(FILE);
    let rows = &lines[1..];
    assert_eq!(lines[0]["count"].as_u64(), Some(rows.len() as u64));
    let base = scratch("write");
    let mut checked = 0;
    for (i, row) in rows.iter().enumerate() {
        let name = row["n"].as_str().expect("a name");
        // A git directory made again between `recorded` and `put` leaves
        // no stat that names the previous record's file: only the store
        // that read it runs.
        let runs: &[bool] = if row["prev"] == true && row["swap"].is_null() {
            &[false, true]
        } else {
            &[false]
        };
        for &again in runs {
            let root = base.join(format!("{i}-{again}"));
            std::fs::create_dir(&root).expect("case root");
            let got = run(&root, row, again);
            open_up(&root);
            let mut want = json!({"r": row["r"]});
            if row["do"] == "put" {
                want["files"] = row["files"].clone();
            }
            assert_eq!(got, want, "{name} (again: {again})");
        }
        checked += 1;
    }
    open_up(&base);
    let _ = std::fs::remove_dir_all(&base);
    assert_count(FILE, checked, rows.len());
}
