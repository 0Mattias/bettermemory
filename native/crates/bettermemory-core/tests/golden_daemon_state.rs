//! Every case of `daemon_state.jsonl` and `daemon_state_darwin.jsonl`
//! against `daemon_state`, and the daemon's files of `state_files.json`.
//! Each case is built again in a scratch folder of this machine (`@`, and
//! `<scratch>` in an answer, standing for it), resolved first, and run
//! over the machine's file system (`StdFs`, `StdStateFs`): a digest of a
//! scratch path is written `<digest16>`, and the name this build derives
//! is compared with its digest hidden the same way. The second file's
//! answers need a volume that folds case and normalization, and it is
//! gated on the platform.
//!
//! The fixtures make links and a folder this user cannot list, so they
//! exist on POSIX only (`daemon_state_not_posix`).

#![cfg(unix)]

mod common;

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use bettermemory_core::config::{Flavour as ConfigFlavour, Locations, ManagedSource};
use bettermemory_core::daemon_state::{
    file_for, name_stem, read_state_file, remove_state, resolve_state_dir, write_state, Host,
    StateFile, StdStateFs, ALIASES, DAEMON_HELD_STATUS, DEFAULT_PORT, HOOK_EVENTS, HOOK_PATH,
    KEYS_DIR_ENV, LOCK_WAIT_SECONDS, PATH_ENVS, POLL_SECONDS, SHUTDOWN_PATH,
    SHUTDOWN_TIMEOUT_SECONDS, STATE_DIR_ENV, STATE_KEYS, STDIN_CAP_BYTES, STORE_DIR_ENV,
    UNINTERRUPTED_STEP_SECONDS,
};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::json::{self, DumpOptions};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_anchoring::attest::pure_text;
use bettermemory_core::verify_candidates::scan::UserHome;
use common::parity::Ledger;
use serde_json::{json, Value};

const PID: u32 = 4242;
const SCRATCH: &str = "<scratch>";

/// A fresh scratch folder, resolved, removed (its modes healed) on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let made = std::env::temp_dir().join(format!(
            "bm-daemon-state-{}-{}",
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

    /// `@` written as the folder, over code points.
    fn at(&self, text: &[u32]) -> PyStr {
        let root = cps(&self.text());
        let mut out = Vec::new();
        for &c in text {
            if c == u32::from(b'@') {
                out.extend_from_slice(&root);
            } else {
                out.push(c);
            }
        }
        out
    }

    /// The folder written back as `<scratch>`.
    fn back(&self, text: &[u32]) -> PyStr {
        let root = cps(&self.text());
        let mut out = Vec::new();
        let mut i = 0;
        while i < text.len() {
            if text[i..].starts_with(&root) {
                out.extend(cps(SCRATCH));
                i += root.len();
            } else {
                out.push(text[i]);
                i += 1;
            }
        }
        out
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        heal(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn heal(dir: &Path) {
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            heal(&entry.path());
        }
    }
}

fn path_of(text: &[u32]) -> PathBuf {
    let bytes = bettermemory_core::gitfile_rule::follow::fsencode(text).expect("encodable");
    PathBuf::from(std::ffi::OsStr::from_bytes(&bytes))
}

/// A text field of a row as code points.
fn field(row: &Value, name: &str) -> Option<PyStr> {
    if row.get(name).is_none() && row.get(format!("{name}_cps")).is_none() {
        return None;
    }
    Some(common::text_field(row, name))
}

/// An answer as the row writes it: the text (`r` or `r_cps`) or the class.
fn answer(result: Result<PyStr, &'static str>) -> Value {
    match result {
        Ok(text) => match to_string(&text) {
            Some(s) => json!({ "r": s }),
            None => json!({ "r_cps": text }),
        },
        Err(class) => json!({ "r": { "raised": class } }),
    }
}

fn row_answer(row: &Value) -> Value {
    match (row.get("r"), row.get("r_cps")) {
        (Some(r), _) => json!({ "r": r }),
        (None, Some(c)) => json!({ "r_cps": c }),
        _ => panic!("no answer: {row}"),
    }
}

/// A state folder's name with its digest hidden.
fn hidden(name: &str) -> String {
    assert!(name.starts_with("daemon-"), "{name}");
    format!("daemon-<digest16>{}", &name["daemon-".len() + 16..])
}

fn name_of(path: &[u32]) -> String {
    let text = to_string(path).expect("a name");
    text.rsplit('/').next().expect("a name").to_owned()
}

fn locations() -> Locations {
    Locations {
        user_config: String::new(),
        managed: ManagedSource::File(String::new()),
        default_keys_dir: String::new(),
        default_state_dir: "/default//state/".to_owned(),
        system_dirs: Vec::new(),
        flavour: ConfigFlavour::Posix,
    }
}

fn dir_case(row: &Value) -> Value {
    let scratch = Scratch::new();
    let home = scratch.at(&cps(row["home"].as_str().expect("home")));
    let value = field(row, "v");
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let got = resolve_state_dir(value.as_deref(), &locations(), Some(&home), &mut lookup);
    if value.as_deref().is_none_or(<[u32]>::is_empty) {
        let default = pure_text(Flavour::Posix, &cps(&locations().default_state_dir)).ok();
        assert_eq!(got.ok(), default, "the default: {row}");
        return json!({ "r": "<default>" });
    }
    answer(got.map(|p| scratch.back(&p)).map_err(|e| e.name()))
}

fn make_tree(scratch: &Scratch, row: &Value) {
    let rel = |p: &Value| scratch.0.join(p.as_str().expect("a path"));
    for d in row["d"].as_array().into_iter().flatten() {
        std::fs::create_dir_all(rel(d)).expect("dir");
    }
    for f in row["f"].as_array().into_iter().flatten() {
        std::fs::write(rel(f), b"").expect("file");
    }
    for (link, target) in row["l"].as_object().into_iter().flatten() {
        let target = target
            .as_str()
            .expect("target")
            .replace('@', &scratch.text());
        std::os::unix::fs::symlink(target, scratch.0.join(link)).expect("link");
    }
    for (path, mode) in row["m"].as_object().into_iter().flatten() {
        let mode = u32::from_str_radix(mode.as_str().expect("mode"), 8).expect("octal");
        std::fs::set_permissions(scratch.0.join(path), std::fs::Permissions::from_mode(mode))
            .expect("mode");
    }
}

fn host<'a>(fs: &'a StdFs, cwd: &'a [u8]) -> Host<'a, StdFs> {
    Host {
        fs,
        flavour: Flavour::Posix,
        cwd,
        cached: false,
    }
}

fn canon_case(row: &Value) -> Value {
    let scratch = Scratch::new();
    make_tree(&scratch, row);
    let cwd = row["cwd"]
        .as_str()
        .expect("cwd")
        .replace('@', &scratch.text());
    let fs = StdFs;
    let host = host(&fs, cwd.as_bytes());
    let query = scratch.at(&common::text_field(row, "q"));
    let got = bettermemory_core::daemon_state::canonical_store_path(&host, &query);
    let mut out = answer(got.clone().map(|p| scratch.back(&p)).map_err(|e| e.name()));
    let under_scratch = got
        .as_ref()
        .is_ok_and(|p| p.starts_with(&cps(&scratch.text())));
    let state = cps(&format!("{}/s", scratch.text()));
    let names: Vec<Value> = [
        StateFile::State,
        StateFile::Log,
        StateFile::Lock,
        StateFile::SpawnLock,
    ]
    .into_iter()
    .map(|which| match file_for(&host, &state, &query, which) {
        Ok(path) => {
            let name = name_of(&path);
            let canonical = got.as_ref().expect("a canonical path");
            let stem = name_stem(canonical).expect("a stem");
            assert_eq!(name, format!("{stem}{}", which.suffix()), "{row}");
            json!(if under_scratch { hidden(&name) } else { name })
        }
        Err(e) => json!({ "raised": e.name() }),
    })
    .collect();
    out["n"] = json!(names);
    out
}

fn read_case(row: &Value) -> Value {
    let scratch = Scratch::new();
    let path = scratch.0.join("daemon.json");
    match &row["x"] {
        Value::Null => {}
        Value::String(s) if s == "dir" => std::fs::create_dir(&path).expect("dir"),
        Value::String(hex) => std::fs::write(&path, common::unhex(hex)).expect("file"),
        other => panic!("x: {other}"),
    }
    let text = cps(path.to_str().expect("ASCII"));
    match read_state_file(&mut StdStateFs, &text).expect("no raise") {
        None => Value::Null,
        Some(value) => {
            let dumped = json::dumps(&value, DumpOptions::DEFAULT).expect("dumps");
            json!(to_string(&dumped).expect("ASCII"))
        }
    }
}

fn remove_case(row: &Value) -> bool {
    let scratch = Scratch::new();
    std::fs::create_dir(scratch.0.join("s")).expect("s");
    let fs = StdFs;
    let cwd = scratch.text();
    let host = host(&fs, cwd.as_bytes());
    let state = cps(&format!("{cwd}/s"));
    let store = cps(&format!("{cwd}/m/memory.sqlite"));
    let path = path_of(&file_for(&host, &state, &store, StateFile::State).expect("path"));
    if let Some(hex) = row["x"].as_str() {
        std::fs::write(&path, common::unhex(hex)).expect("state file");
    }
    let pid = row["pid"].as_i64();
    remove_state(&host, &mut StdStateFs, &state, &store, pid).expect("removed");
    !path.exists()
}

/// A value with `<scratch>` in each text written as the folder.
fn filled(value: &PyValue, scratch: &Scratch) -> PyValue {
    match value {
        PyValue::Str(s) => {
            let marker = cps(SCRATCH);
            match s.strip_prefix(marker.as_slice()) {
                Some(rest) => PyValue::Str([cps(&scratch.text()).as_slice(), rest].concat()),
                None => PyValue::Str(s.clone()),
            }
        }
        PyValue::List(items) => PyValue::List(items.iter().map(|v| filled(v, scratch)).collect()),
        PyValue::Dict(items) => PyValue::Dict(
            items
                .iter()
                .map(|(k, v)| (filled(k, scratch), filled(v, scratch)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn mode_of(path: &Path) -> String {
    format!(
        "{:o}",
        std::fs::metadata(path).expect("stat").permissions().mode() & 0o777
    )
}

fn write_case(row: &Value) -> Value {
    let scratch = Scratch::new();
    let fs = StdFs;
    let cwd = scratch.text();
    let host = host(&fs, cwd.as_bytes());
    let state = filled(&common::neutral(&row["state"]), &scratch);
    let directory = scratch.0.join("w/a/b");
    let dir_text = cps(directory.to_str().expect("ASCII"));
    if let Some(pre) = row["pre"].as_str() {
        std::fs::create_dir_all(&directory).expect("dirs");
        for rel in ["w", "w/a", "w/a/b"] {
            std::fs::set_permissions(scratch.0.join(rel), std::fs::Permissions::from_mode(0o755))
                .expect("mode");
        }
        let PyValue::Dict(items) = &state else {
            panic!("a dict")
        };
        let store = items
            .iter()
            .find(|(k, _)| *k == PyValue::Str(cps("store")))
            .map(|(_, v)| match v {
                PyValue::Str(s) => s.clone(),
                other => panic!("{other:?}"),
            })
            .expect("store");
        let target = path_of(&file_for(&host, &dir_text, &store, StateFile::State).expect("path"));
        if pre == "dir" {
            std::fs::create_dir(&target).expect("dir");
        } else {
            std::fs::write(&target, "old").expect("old");
        }
    }
    let mut out = json!({});
    let written = write_state(&host, &mut StdStateFs, &dir_text, &state, PID);
    match &written {
        Ok(path) => {
            out["r"] = json!(hidden(&name_of(path)));
            let text = std::fs::read(path_of(path)).expect("written");
            let text = scratch.back(&cps(std::str::from_utf8(&text).expect("UTF-8")));
            out["text"] = json!(to_string(&text).expect("text"));
        }
        Err(e) => out["r"] = json!({ "raised": e.name() }),
    }
    let mut modes = serde_json::Map::new();
    for rel in ["w", "w/a", "w/a/b"] {
        let at = scratch.0.join(rel);
        if at.is_dir() {
            modes.insert(rel.to_owned(), json!(mode_of(&at)));
        }
    }
    if let Ok(path) = &written {
        modes.insert("file".to_owned(), json!(mode_of(&path_of(path))));
    }
    out["modes"] = Value::Object(modes);
    if directory.is_dir() {
        let mut left: Vec<String> = std::fs::read_dir(&directory)
            .expect("list")
            .map(|e| {
                e.expect("entry")
                    .file_name()
                    .to_str()
                    .expect("ASCII")
                    .to_owned()
            })
            .collect();
        left.sort();
        let left: Vec<String> = left
            .into_iter()
            .map(|name| {
                let kind = if directory.join(&name).is_dir() {
                    "/"
                } else {
                    ""
                };
                hidden(&name) + kind
            })
            .collect();
        out["left"] = json!(left);
    }
    out
}

fn check_consts(header: &Value) {
    let c = &header["consts"];
    assert_eq!(c["STATE_DIR_ENV"], STATE_DIR_ENV);
    assert_eq!(c["_STORE_DIR_ENV"], STORE_DIR_ENV);
    assert_eq!(c["_KEYS_DIR_ENV"], KEYS_DIR_ENV);
    assert_eq!(c["_PATH_ENVS"], json!(PATH_ENVS));
    assert_eq!(c["DEFAULT_PORT"], DEFAULT_PORT);
    assert_eq!(c["SHUTDOWN_PATH"], SHUTDOWN_PATH);
    assert_eq!(c["HOOK_PATH"], HOOK_PATH);
    assert_eq!(c["HOOK_EVENTS"], json!(HOOK_EVENTS));
    assert_eq!(c["_ALIASES"], json!(ALIASES));
    let float = |v: f64| format!("{v:?}");
    assert_eq!(
        c["SHUTDOWN_TIMEOUT_SECONDS"],
        float(SHUTDOWN_TIMEOUT_SECONDS)
    );
    assert_eq!(
        c["UNINTERRUPTED_STEP_SECONDS"],
        float(UNINTERRUPTED_STEP_SECONDS)
    );
    assert_eq!(c["_POLL_SECONDS"], float(POLL_SECONDS));
    assert_eq!(c["_STDIN_CAP_BYTES"], STDIN_CAP_BYTES);
    assert_eq!(c["_STATE_KEYS"], json!(STATE_KEYS));
    assert_eq!(c["DAEMON_HELD_STATUS"], DAEMON_HELD_STATUS);
    assert_eq!(c["LOCK_WAIT_SECONDS"], float(LOCK_WAIT_SECONDS));
    assert_eq!(header["pid"], PID);
}

fn every_case(file: &str, test: &str) {
    let rows = common::jsonl(file);
    let count = rows[0]["count"].as_u64().expect("count") as usize;
    assert_eq!(count, rows.len() - 1, "{file}: the header's count");
    let mut ledger = Ledger::new(test, file);
    if rows[0].get("consts").is_some() {
        check_consts(&rows[0]);
    }
    for (i, row) in rows[1..].iter().enumerate() {
        ledger.case(format!("{file} case {i}"), || {
            match row["k"].as_str().expect("k") {
                "dir" => assert_eq!(dir_case(row), row_answer(row), "{row}"),
                "canon" => {
                    let mut want = row_answer(row);
                    want["n"] = row["n"].clone();
                    assert_eq!(canon_case(row), want, "{row}");
                }
                "read" => assert_eq!(read_case(row), row["r"], "{row}"),
                "remove" => assert_eq!(json!(remove_case(row)), row["gone"], "{row}"),
                "write" => {
                    let mut want = json!({ "r": row["r"], "modes": row["modes"] });
                    for key in ["text", "left"] {
                        if let Some(v) = row.get(key) {
                            want[key] = v.clone();
                        }
                    }
                    assert_eq!(write_case(row), want, "{row}");
                }
                other => panic!("unknown kind {other}"),
            }
        });
    }
    ledger.finish(count);
}

#[test]
fn daemon_state_every_case() {
    every_case("daemon_state.jsonl", "daemon_state_every_case");
}

#[test]
fn daemon_state_darwin_every_case() {
    every_case(
        "daemon_state_darwin.jsonl",
        "daemon_state_darwin_every_case",
    );
}

/// `state_files.json`'s daemon files: the state text with its
/// placeholders filled is what `write_state` writes for the same map,
/// with its modes; the siblings' names; and the name rule over each fixed
/// canonical string.
#[test]
fn state_files_daemon_state() {
    let doc: Value = serde_json::from_slice(
        &std::fs::read(common::golden_path("state_files.json")).expect("state_files.json"),
    )
    .expect("JSON");
    let spec = &doc["daemon_state"];
    let scratch = Scratch::new();
    let text = spec["text"]
        .as_str()
        .expect("text")
        .replace("<pid>", &PID.to_string())
        .replace("<timestamp>", "2001-02-03T04:05:06Z")
        .replace(SCRATCH, &scratch.text());
    let state = json::loads(&cps(&text)).expect("the state's text");
    let fs = StdFs;
    let cwd = scratch.text();
    let host = host(&fs, cwd.as_bytes());
    let dir = cps(&format!("{cwd}/state/daemon"));
    let path = write_state(&host, &mut StdStateFs, &dir, &state, PID).expect("written");
    let written = std::fs::read_to_string(path_of(&path)).expect("read");
    assert_eq!(written, text);
    assert_eq!(hidden(&name_of(&path)), spec["path"]);
    assert_eq!(
        mode_of(&path_of(&path)),
        spec["mode"].as_str().expect("mode").trim_start_matches('0')
    );
    assert_eq!(
        mode_of(&path_of(&dir)),
        spec["directory_mode"]
            .as_str()
            .expect("mode")
            .trim_start_matches('0')
    );
    let PyValue::Dict(items) = &state else {
        panic!("a dict")
    };
    let store = match &items
        .iter()
        .find(|(k, _)| *k == PyValue::Str(cps("store")))
        .expect("store")
        .1
    {
        PyValue::Str(s) => s.clone(),
        other => panic!("{other:?}"),
    };
    for (key, which) in [
        ("lock", StateFile::Lock),
        ("log", StateFile::Log),
        ("spawn_lock", StateFile::SpawnLock),
    ] {
        let name = name_of(&file_for(&host, &dir, &store, which).expect("name"));
        assert_eq!(hidden(&name), spec["siblings"][key], "{key}");
    }
    let examples = doc["name_derivation"]["examples"]
        .as_array()
        .expect("examples");
    assert!(!examples.is_empty());
    for example in examples {
        let canonical = cps(example["canonical"].as_str().expect("canonical"));
        let name = name_stem(&canonical).expect("a stem") + ".json";
        assert_eq!(name, example["state_file"], "{example}");
    }
    common::assert_count(
        "state_files.json daemon_state",
        examples.len(),
        examples.len(),
    );
}
