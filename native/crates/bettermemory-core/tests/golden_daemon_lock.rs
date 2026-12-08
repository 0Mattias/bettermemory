//! Every case of `daemon_lock.jsonl` against `daemon_lock`. Each case is
//! built again in a scratch folder of this machine (`@` and `<scratch>`
//! stand for it), resolved first, over the machine's file system and
//! processes (`StdFs`, `StdStateFs`, `StdLockFs`, `StdProcesses`); a
//! digest of a scratch store path is written `<digest16>`. A case with a
//! umask runs in a child of this test binary started under that umask
//! (`umask_child`), and its modes are read here. `acquire_lock`'s cases
//! run over a scripted clock and lock.
//!
//! The fixture is POSIX only (`daemon_lock_not_posix`).

#![cfg(unix)]

mod common;

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use bettermemory_core::daemon_lock::{
    acquire_lock, daemon_locks, pid_alive, release_lock, try_lock, Clock, LockFs, StdLockFs,
    StdProcesses,
};
use bettermemory_core::daemon_state::{
    file_for, Host, StateError, StateFile, StdStateFs, POLL_SECONDS,
};
use bettermemory_core::fsdata::{Flavour, Numbered, OsError, PyErr, StdFs};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "daemon_lock.jsonl";
const CASE_ENV: &str = "BM_TEST_DAEMON_LOCK_CASE";
const PATH_ENV: &str = "BM_TEST_DAEMON_LOCK_PATH";
const OUT_ENV: &str = "BM_TEST_DAEMON_LOCK_OUT";

/// A fresh scratch folder, resolved, removed (its modes healed) on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let made = std::env::temp_dir().join(format!(
            "bm-daemon-lock-{}-{}",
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

    fn at(&self, text: &str) -> String {
        text.replace('@', &self.text())
            .replace("<scratch>", &self.text())
    }

    /// The folder written back as `<scratch>`, digests as `<digest16>`.
    fn back(&self, text: &str) -> String {
        hide_digests(&text.replace(&self.text(), "<scratch>"))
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

fn hide_digests(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        if rest.starts_with(b"daemon-")
            && rest.len() >= 23
            && rest[7..23].iter().all(|b| b"0123456789abcdef".contains(b))
        {
            out.push_str("daemon-<digest16>");
            i += 23;
        } else {
            let ch = text[i..].chars().next().expect("a char");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn mode(path: &Path) -> String {
    format!(
        "{:o}",
        std::fs::metadata(path).expect("stat").permissions().mode() & 0o777
    )
}

fn raised(error: StateError) -> Value {
    match error {
        StateError::Os(e) => json!({"raised": e.class.name(), "errno": e.errno}),
        other => json!({"raised": other.name()}),
    }
}

/// Holds `path`'s lock through an open of its own, as another holder.
fn hold(path: &Path) -> std::fs::File {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(path)
        .expect("open");
    file.try_lock().expect("hold");
    file
}

/// A FIFO at `path`, made by the system's `mkfifo`.
fn mkfifo(path: &Path) {
    let status = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("mkfifo");
    assert!(status.success());
}

/// A `try` case's steps, then its last `try_lock`'s answer.
fn run_try(case: &str, path: &str) -> Value {
    let target = PathBuf::from(path);
    let parent = target.parent().expect("a parent");
    let mut lfs = StdLockFs;
    let mut holders = Vec::new();
    match case {
        "held_by_other_open" | "closed_holder_then_taken" => {
            std::fs::create_dir_all(parent).expect("dir");
            let file = hold(&target);
            if case == "held_by_other_open" {
                holders.push(file);
            }
        }
        "kept_content" => {
            std::fs::create_dir_all(parent).expect("dir");
            std::fs::write(&target, b"abc").expect("write");
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))
                .expect("chmod");
        }
        "parent_is_file" | "ancestor_is_file" => {
            let root = path.split("/f/").next().expect("root");
            std::fs::write(Path::new(root).join("f"), b"").expect("file");
        }
        "path_is_dir" => std::fs::create_dir_all(&target).expect("dir"),
        "fifo" => {
            std::fs::create_dir_all(parent).expect("dir");
            mkfifo(&target);
        }
        "held_by_try" => {
            let first = try_lock(&mut lfs, &cps(path)).expect("try").expect("held");
            holders.push(first.0);
        }
        "released_then_taken" => {
            let first = try_lock(&mut lfs, &cps(path)).expect("try").expect("held");
            release_lock(&mut lfs, first);
        }
        "free" | "missing_parent" | "bare_dot_parent" => {}
        other => panic!("no case {other}"),
    }
    match try_lock(&mut lfs, &cps(path)) {
        Ok(Some(_)) => json!("held"),
        Ok(None) => json!("none"),
        Err(e) => raised(e),
    }
}

/// The child: one `try` case under the umask its parent's shell set, its
/// answer written to `$OUT`.
#[test]
#[ignore = "run by the golden test as its child"]
fn umask_child() {
    let (Ok(case), Ok(path), Ok(out)) = (
        std::env::var(CASE_ENV),
        std::env::var(PATH_ENV),
        std::env::var(OUT_ENV),
    ) else {
        return;
    };
    std::fs::write(out, run_try(&case, &path).to_string()).expect("answer");
}

fn try_row(row: &Value, s: &Scratch) -> Value {
    let case = row["case"].as_str().expect("case");
    let path = s.at(row["path"].as_str().expect("path"));
    let mut got = json!({"k": "try", "case": case, "path": row["path"]});
    if let Some(umask) = row.get("umask").and_then(Value::as_str) {
        let out = std::env::temp_dir().join(format!(
            "bm-daemon-lock-answer-{}-{}",
            std::process::id(),
            s.0.file_name().expect("name").to_string_lossy()
        ));
        let status = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                &format!(
                    "umask {umask} && exec \"$0\" --exact umask_child --ignored --test-threads=1"
                ),
            ])
            .arg(std::env::current_exe().expect("exe"))
            .env(CASE_ENV, case)
            .env(PATH_ENV, &path)
            .env(OUT_ENV, &out)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("child");
        assert!(status.success());
        let text = std::fs::read_to_string(&out).expect("the child's answer");
        let _ = std::fs::remove_file(&out);
        got["r"] = serde_json::from_str(&text).expect("JSON");
        got["umask"] = json!(umask);
        got["mode"] = json!(mode(Path::new(&path)));
        let mut dirs = serde_json::Map::new();
        let mut at = Path::new(&path).parent().expect("parent").to_path_buf();
        while at != s.0 {
            let rel = at
                .strip_prefix(&s.0)
                .expect("under")
                .to_str()
                .expect("text");
            dirs.insert(rel.to_owned(), json!(mode(&at)));
            at = at.parent().expect("parent").to_path_buf();
        }
        got["dirs"] = Value::Object(dirs);
    } else {
        got["r"] = run_try(case, &path);
    }
    let file = Path::new(&path);
    got["size"] = if file.is_file() {
        json!(std::fs::metadata(file).expect("stat").len())
    } else {
        Value::Null
    };
    got
}

/// A lock whose `lock` holds from attempt `free_at`.
struct Attempts {
    free_at: Option<u64>,
    attempts: u64,
}

impl LockFs for Attempts {
    type File = ();
    fn make_dirs(&mut self, _dir: &[u8]) -> Result<(), Numbered> {
        Ok(())
    }
    fn open_append(&mut self, _path: &[u8]) -> Result<(), Numbered> {
        Ok(())
    }
    fn lock(&mut self, _file: &()) -> Result<(), OsError> {
        self.attempts += 1;
        match self.free_at {
            Some(n) if self.attempts >= n => Ok(()),
            _ => Err(OsError::new(PyErr::BlockingIO, "EAGAIN")),
        }
    }
    fn unlock(&mut self, _file: &()) -> Result<(), OsError> {
        Ok(())
    }
}

/// The clock reads `readings` in turn.
struct Readings {
    readings: Vec<f64>,
    ticks: usize,
    sleeps: u64,
}

impl Clock for Readings {
    fn monotonic(&mut self) -> f64 {
        self.ticks += 1;
        self.readings[self.ticks - 1]
    }
    fn sleep(&mut self, seconds: f64) {
        assert_eq!(seconds, POLL_SECONDS);
        self.sleeps += 1;
    }
}

fn acquire_row(row: &Value) -> Value {
    let wait = row["wait"].as_f64().expect("wait");
    let readings: Vec<f64> = row["clock"]
        .as_array()
        .expect("clock")
        .iter()
        .map(|v| v.as_f64().expect("a reading"))
        .collect();
    let mut lfs = Attempts {
        free_at: row["free_at"].as_u64(),
        attempts: 0,
    };
    let mut clock = Readings {
        readings,
        ticks: 0,
        sleeps: 0,
    };
    let got = acquire_lock(&mut lfs, &mut clock, &cps("unused.lock"), wait).expect("no error");
    json!({
        "k": "acquire",
        "wait": row["wait"],
        "clock": row["clock"],
        "free_at": row["free_at"],
        "r": if got.is_some() { "held" } else { "none" },
        "attempts": lfs.attempts,
        "sleeps": clock.sleeps,
        "ticks": clock.ticks,
    })
}

/// Whether another holder has the lock file at `path` (null: no file;
/// the class where `try_lock` raises).
fn probe(path: &Path) -> Value {
    if !path.exists() {
        return Value::Null;
    }
    let mut lfs = StdLockFs;
    match try_lock(&mut lfs, &cps(path.to_str().expect("text"))) {
        Err(StateError::Os(e)) => json!({"raised": e.class.name()}),
        Err(other) => panic!("probe: {other:?}"),
        Ok(None) => json!(true),
        Ok(Some(lock)) => {
            release_lock(&mut lfs, lock);
            json!(false)
        }
    }
}

fn path_of(text: &[u32]) -> PathBuf {
    let s = to_string(text).expect("no surrogate");
    PathBuf::from(std::ffi::OsStr::from_bytes(s.as_bytes()))
}

fn locks_row(row: &Value, s: &Scratch) -> Value {
    let root = s.0.clone();
    std::fs::create_dir_all(root.join("m")).expect("m");
    let state = row["state"].as_str().expect("state");
    let state_dir = match state {
        "under_file" => root.join("f/s"),
        "dangling_link" | "link_to_file" => root.join("a/s"),
        _ => root.join("s"),
    };
    let stores: Vec<PyStr> = row["stores"]
        .as_array()
        .expect("stores")
        .iter()
        .map(|v| cps(&s.at(v.as_str().expect("a store"))))
        .collect();
    match state {
        "dir755" => {
            std::fs::create_dir(&state_dir).expect("dir");
            std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
        }
        "file" => std::fs::write(root.join("s"), b"").expect("file"),
        "under_file" => std::fs::write(root.join("f"), b"").expect("file"),
        "dangling_link" => std::os::unix::fs::symlink("nowhere", root.join("a")).expect("link"),
        "link_to_file" => {
            std::fs::write(root.join("f"), b"").expect("file");
            std::os::unix::fs::symlink("f", root.join("a")).expect("link");
        }
        "fifo_lock" => {
            std::fs::create_dir(&state_dir).expect("dir");
            std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700))
                .expect("chmod");
        }
        _ => {}
    }
    let fs = StdFs;
    let cwd = std::env::current_dir().expect("cwd");
    let host = Host {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: cwd.as_os_str().as_bytes(),
        cached: false,
    };
    let dir_text = cps(state_dir.to_str().expect("text"));
    let name =
        |store: &PyStr, which| path_of(&file_for(&host, &dir_text, store, which).expect("name"));
    if state == "fifo_lock" {
        mkfifo(&name(&stores[0], StateFile::Lock));
    }
    let mut holder = None;
    if let Some(hold_at) = row["hold"].as_array() {
        if !state_dir.exists() {
            std::fs::create_dir(&state_dir).expect("dir");
        }
        let which = match hold_at[0].as_str() {
            Some("spawn") => StateFile::SpawnLock,
            _ => StateFile::Lock,
        };
        let index = hold_at[1].as_u64().expect("index") as usize;
        holder = Some(hold(&name(&stores[index], which)));
    }
    let pairs: Vec<[PathBuf; 2]> = stores
        .iter()
        .map(|st| [name(st, StateFile::SpawnLock), name(st, StateFile::Lock)])
        .collect();
    let probe_all = || -> Value {
        pairs
            .iter()
            .map(|pair| json!([probe(&pair[0]), probe(&pair[1])]))
            .collect()
    };
    let mut got = json!({
        "k": "locks",
        "stores": row["stores"],
        "command": row["command"],
        "hold": row["hold"],
        "state": state,
    });
    let mut sfs = StdStateFs;
    let mut lfs = StdLockFs;
    let command = row["command"].as_str().expect("command");
    let block =
        daemon_locks(&host, &mut sfs, &mut lfs, &dir_text, &stores, command).expect("no raise");
    match &block.reason {
        None => got["reason"] = Value::Null,
        Some(refusal) => {
            got["reason"] = json!(s.back(&to_string(&refusal.text).expect("text")));
            if let Some(error) = refusal.error {
                got["error"] =
                    json!({"raised": error.error.class.name(), "errno": error.error.errno});
            }
        }
    }
    got["files"] = if state_dir.is_dir() {
        let mut names: Vec<String> = std::fs::read_dir(&state_dir)
            .expect("list")
            .map(|e| s.back(e.expect("entry").file_name().to_str().expect("text")))
            .collect();
        names.sort();
        json!(names)
    } else {
        Value::Null
    };
    got["inside"] = probe_all();
    drop(block);
    got["after"] = probe_all();
    drop(holder);
    got["dir_mode"] = if state_dir.is_dir() {
        json!(mode(&state_dir))
    } else {
        Value::Null
    };
    got
}

fn pid_row(row: &Value) -> Value {
    let x = &row["x"];
    let pid = match x {
        Value::Bool(b) => PyValue::Bool(*b),
        Value::String(text) if text == "self" => PyValue::Int(std::process::id().to_string()),
        Value::String(text) if text == "child" => {
            let mut child = std::process::Command::new("true").spawn().expect("spawn");
            child.wait().expect("wait");
            PyValue::Int(child.id().to_string())
        }
        Value::String(text) => PyValue::Int(text.clone()),
        other => panic!("no pid {other}"),
    };
    let mut got = json!({"k": "pid", "x": x});
    got["r"] = match pid_alive(&mut StdProcesses, &pid) {
        Ok(answer) => json!(answer),
        Err(bettermemory_core::daemon_lock::PidError::Overflow) => {
            json!({"raised": "OverflowError"})
        }
        Err(other) => json!({"raised": format!("{other:?}")}),
    };
    let one = matches!(&pid, PyValue::Int(t) if t == "1") || pid == PyValue::Bool(true);
    if one {
        got["role"] = json!(if bettermemory_sys::getuid() == 0 {
            "root"
        } else {
            "user"
        });
    }
    got
}

#[test]
fn daemon_lock_every_case() {
    let lines = common::jsonl(FILE);
    let header = &lines[0];
    assert_eq!(header["poll"], json!(format!("{POLL_SECONDS}")));
    let rows = &lines[1..];
    let mut ledger = Ledger::new("daemon_lock_every_case", FILE);
    for (i, row) in rows.iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || {
            let s = Scratch::new();
            let got = match row["k"].as_str().expect("k") {
                "try" => try_row(row, &s),
                "acquire" => acquire_row(row),
                "locks" => locks_row(row, &s),
                "pid" => pid_row(row),
                other => panic!("no kind {other}"),
            };
            assert_eq!(&got, row, "case {i}");
        });
    }
    common::assert_count(
        FILE,
        rows.len(),
        header["count"].as_u64().expect("count") as usize,
    );
    ledger.finish(rows.len());
}
