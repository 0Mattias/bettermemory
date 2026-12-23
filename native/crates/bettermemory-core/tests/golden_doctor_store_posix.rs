//! Every case of `doctor_store_posix.jsonl` against
//! `doctor_store::check_store`: a store directory with no store file in
//! it (nothing there, a folder or a link at the store path, each kind of
//! bettermemory 8 file, no directory at all), made under a scratch
//! folder and read as the reference reads it: `Path.is_file`, then
//! `Path.exists`, both following links, and `holds_v8_files` over the
//! directory's listing. POSIX only: the paths are the host's spelling,
//! and the cases make links.

#![cfg(unix)]

mod common;

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use bettermemory_core::doctor_model::{Check, Context};
use bettermemory_core::doctor_store::{check_store, OpenFailure, Opened};
use bettermemory_core::fsdata::StdFs;
use bettermemory_core::index_check::{CheckError, Found};
use bettermemory_core::json::{dumps, DumpOptions};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::schema::holds_v8_files;
use common::jsonl;
use common::parity::Ledger;
use common::stores::scratch;
use serde_json::{json, Value};

fn text(p: &[u32]) -> String {
    p.iter()
        .map(|&c| char::from_u32(c).expect("no surrogate"))
        .collect()
}

fn py_json(v: &PyValue) -> Value {
    serde_json::from_str(&text(&dumps(v, DumpOptions::DEFAULT).expect("dumps"))).expect("json")
}

fn check_json(c: &Check, root: &str) -> Value {
    let details: Vec<Value> = c
        .details
        .iter()
        .map(|(k, v)| json!([py_json(k), py_json(v)]))
        .collect();
    let spell = |s: &[u32]| text(s).replace(root, "<T>");
    let details = serde_json::to_string(&details)
        .unwrap()
        .replace(root, "<T>");
    json!({
        "id": c.id,
        "status": c.status.as_str(),
        "summary": spell(&c.summary),
        "remedy": c.remedy.as_deref().map(spell),
        "details": serde_json::from_str::<Value>(&details).unwrap(),
    })
}

/// `Path.is_file()`, else `Path.exists()`: both follow links.
fn found(path: &Path) -> Found {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => Found::File,
        Ok(_) => Found::NotAFile,
        Err(_) => Found::Absent,
    }
}

fn make(dir: &Path, holds: &Value) {
    let Some(children) = holds.as_array() else {
        assert_eq!(holds, "missing");
        return;
    };
    std::fs::create_dir(dir).expect("dir");
    for child in children {
        let target = dir.join(child[1].as_str().unwrap());
        match child[0].as_str().unwrap() {
            "dir" => std::fs::create_dir(&target).expect("dir"),
            "file" => std::fs::write(&target, b"").expect("file"),
            "link" => std::os::unix::fs::symlink(dir.join("nowhere"), &target).expect("link"),
            _ => std::os::unix::fs::symlink(dir.join("elsewhere"), &target).expect("link"),
        }
    }
}

#[test]
fn doctor_store_posix_every_case() {
    let name = "doctor_store_posix.jsonl";
    let mut lines = jsonl(name);
    let header = lines.remove(0);
    assert_eq!(header["cases"].as_u64(), Some(lines.len() as u64));
    assert!(!lines.is_empty());
    let base = scratch("dsp");
    let root = base.0.clone();
    let shown = root.to_str().expect("utf-8").to_owned();
    let mut failures = Vec::new();
    for (i, case) in lines.iter().enumerate() {
        let dir = root.join(case["case"].as_str().unwrap());
        make(&dir, &case["holds"]);
        let mut ctx = Context {
            directory: Some(dir.clone()),
            ..Context::default()
        };
        let checks = check_store(
            &mut ctx,
            found,
            |d| holds_v8_files(&StdFs, d.as_os_str().as_bytes()),
            |_| panic!("no store file to look beside"),
            |_| panic!("no store file to look into"),
            |_| -> Result<(), OpenFailure> { panic!("no store file to open") },
            |()| -> Result<Opened, CheckError> { panic!("nothing opened") },
        )
        .expect("no raise");
        assert!(ctx.index.is_none());
        let got: Vec<Value> = checks.iter().map(|c| check_json(c, &shown)).collect();
        let mut row = case.clone();
        row["r"] = Value::Array(got);
        if row != *case {
            failures.push(format!(
                "#{i} {}:\n native    {}\n reference {}",
                case["case"], row["r"], case["r"]
            ));
        }
    }
    drop(base);
    Ledger::new("golden_doctor_store_posix", name).settle(lines.len(), &failures);
}
