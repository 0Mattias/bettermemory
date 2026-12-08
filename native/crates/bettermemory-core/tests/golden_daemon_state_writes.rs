//! Every case of `daemon_state_writes.jsonl` (not gated) against
//! `daemon_state::write_state` over a scripted machine: the stated
//! difference D1, a failed rename that removes the temporary file. Each
//! row's `reference` holds the reference's answer on the keys where it
//! differs, and this build's answer must differ there.

mod common;

use std::collections::BTreeMap;

use bettermemory_core::daemon_state::{write_state, Host, StateError, StateFs};
use bettermemory_core::fsdata::{Flavour, MemFs, OsError, PyErr};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::cps;
use common::parity::Ledger;
use serde_json::{json, Value};

/// A state folder in memory whose rename and unlink fail as a row says.
struct Script {
    files: BTreeMap<Vec<u8>, Vec<u8>>,
    replace: OsError,
    unlink: Option<OsError>,
}

impl StateFs for Script {
    type File = Vec<u8>;
    fn owner_only_dir(&mut self, _path: &[u8]) -> Result<(), OsError> {
        Ok(())
    }
    fn open_new(&mut self, path: &[u8]) -> Result<Vec<u8>, OsError> {
        self.files.insert(path.to_vec(), Vec::new());
        Ok(path.to_vec())
    }
    fn write_synced(&mut self, file: Vec<u8>, data: &[u8]) -> Result<(), OsError> {
        self.files.insert(file, data.to_vec());
        Ok(())
    }
    fn unlink(&mut self, path: &[u8]) -> Result<(), OsError> {
        if let Some(e) = self.unlink {
            return Err(e);
        }
        self.files
            .remove(path)
            .map(drop)
            .ok_or(OsError::new(PyErr::FileNotFound, "ENOENT"))
    }
    fn replace(&mut self, _src: &[u8], _dst: &[u8]) -> Result<(), OsError> {
        Err(self.replace)
    }
    fn read(&mut self, _path: &[u8]) -> Result<Vec<u8>, OsError> {
        Err(OsError::new(PyErr::FileNotFound, "ENOENT"))
    }
    fn win32(&self) -> bool {
        false
    }
    fn sleep(&mut self, _seconds: f64) {}
}

fn os_error(name: &str) -> OsError {
    let errno: &'static str = match name {
        "EISDIR" => "EISDIR",
        "EACCES" => "EACCES",
        "EXDEV" => "EXDEV",
        other => panic!("errno {other}"),
    };
    OsError::new(PyErr::of_errno(errno), errno)
}

/// The state folder of every case; nothing is made at it.
const STATE_DIR: &str = "/nonexistent-bm-fixture/state";

/// A file name with the digest after `daemon-` written `<digest16>`.
fn hidden(name: &str) -> String {
    let rest = name.strip_prefix("daemon-").expect("daemon-");
    format!("daemon-<digest16>{}", &rest[16..])
}

fn case(header: &Value, row: &Value) -> Value {
    let fs = MemFs::new(Flavour::Posix);
    let host = Host {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: b"/",
        cached: false,
    };
    let mut script = Script {
        files: BTreeMap::new(),
        replace: os_error(row["replace"].as_str().expect("replace")),
        unlink: row["unlink"].as_str().map(os_error),
    };
    let store = header["store"].as_str().expect("store");
    let state = PyValue::Dict(vec![(PyValue::Str(cps("store")), PyValue::Str(cps(store)))]);
    let dir = STATE_DIR;
    let pid = header["pid"].as_u64().expect("pid") as u32;
    let r = match write_state(&host, &mut script, &cps(dir), &state, pid) {
        Ok(path) => panic!("written: {path:?}"),
        Err(StateError::Os(e)) => json!({ "raised": e.class.name() }),
        Err(e) => json!({ "raised": e.name() }),
    };
    let prefix = format!("{dir}/");
    let left: Vec<String> = script
        .files
        .keys()
        .map(|k| {
            let k = String::from_utf8(k.clone()).expect("UTF-8");
            hidden(k.strip_prefix(&prefix).expect("in the folder"))
        })
        .collect();
    json!({ "r": r, "left": left })
}

#[test]
fn daemon_state_writes_every_case() {
    let file = "daemon_state_writes.jsonl";
    let lines = common::jsonl(file);
    let (header, rows) = (&lines[0], &lines[1..]);
    let count = header["count"].as_u64().expect("count") as usize;
    assert_eq!(count, rows.len(), "{file}: the header's count");
    let stated = header["stated_differences"]
        .as_object()
        .expect("stated_differences");
    let mut differences = 0;
    let mut ledger = Ledger::new("daemon_state_writes_every_case", file);
    for (i, row) in rows.iter().enumerate() {
        if let Some(id) = row.get("difference") {
            let id = id.as_str().expect("an id");
            assert!(stated.contains_key(id), "{id} is not in the header");
            assert!(row.get("reference").is_some(), "{row}: no reference");
            differences += 1;
        }
        ledger.case(format!("{file} case {i}"), || {
            let got = case(header, row);
            let want = json!({ "r": row["r"], "left": row["left"] });
            assert_eq!(got, want, "{row}");
            if let Some(reference) = row.get("reference") {
                let reference = reference.as_object().expect("an object");
                assert!(!reference.is_empty(), "{row}");
                for (key, theirs) in reference {
                    assert!(got.get(key).is_some(), "{key} is no answer key");
                    assert_ne!(&got[key], theirs, "{row}: {key}");
                }
            }
        });
    }
    ledger.finish(count);
    assert!(
        stated.is_empty() || differences > 0,
        "{file}: the header names a difference no row carries"
    );
}
