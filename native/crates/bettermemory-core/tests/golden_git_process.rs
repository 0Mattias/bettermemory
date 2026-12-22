//! Every case of `git_process_posix.jsonl` and
//! `git_process_posix_python.jsonl` against `git_run::run_git` over
//! `StdGitProcess`: each row's folders and sh scripts are made again under
//! a scratch root of its own, the call is run with the same environment,
//! and the answer is reduced by the generator's rule (each stream as hex
//! under 256 bytes, else its length and SHA-256; each logged line with the
//! root as `<root>` and no C library text) and compared.

#![cfg(unix)]

mod common;

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use bettermemory_core::git_calls::{RunRaised, Tally};
use bettermemory_core::git_process::StdGitProcess;
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{self as gr, Call, Level, Out};
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

static ROOTS: AtomicUsize = AtomicUsize::new(0);

/// One test at a time writes the programs it starts or starts any: a child
/// forked while a program is still open for writing keeps a copy of that
/// descriptor until its exec, and Linux refuses to run the program
/// meanwhile (ETXTBSY, "Text file busy").
static ONE: Mutex<()> = Mutex::new(());

fn one() -> MutexGuard<'static, ()> {
    ONE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A fresh scratch root, its path resolved.
fn scratch() -> PathBuf {
    let n = ROOTS.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("bm-gitproc-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::canonicalize(root).unwrap()
}

fn layout(root: &Path, dirs: &Value) {
    std::fs::create_dir(root.join("repo")).unwrap();
    std::fs::write(root.join("file"), b"").unwrap();
    for (folder, entries) in dirs.as_object().unwrap() {
        let at = root.join(folder);
        let _ = std::fs::create_dir(&at);
        for e in entries.as_array().unwrap() {
            let target = at.join(e[0].as_str().unwrap());
            let kind = e[1].as_str().unwrap();
            if kind == "d" {
                std::fs::create_dir(&target).unwrap();
                continue;
            }
            if kind == "l" {
                std::os::unix::fs::symlink(e[2].as_str().unwrap(), &target).unwrap();
                continue;
            }
            std::fs::write(&target, e[2].as_str().unwrap()).unwrap();
            let mode = if kind == "x" { 0o755 } else { 0o644 };
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).unwrap();
        }
    }
}

fn text(t: &str) -> PyStr {
    cps(t)
}

/// The stream as the generator writes it.
pub fn stream(bytes: &[u8]) -> Value {
    if bytes.len() < 256 {
        return json!(common::hex(bytes));
    }
    json!({ "len": bytes.len(), "sha256": common::hex(&Sha256::digest(bytes)) })
}

fn out_bytes(o: &Out) -> Vec<u8> {
    match o {
        Out::Text(t) => to_string(t).unwrap().into_bytes(),
        Out::Bytes(b) => b.clone(),
    }
}

/// The generator's `reduce`: the root as `<root>`, and of each `[Errno n]
/// <text>: '` the text left out.
pub fn reduce(message: &str, root: &str) -> String {
    let message = message.replace(root, "<root>");
    let mut out = String::new();
    let mut rest = message.as_str();
    while let Some(at) = rest.find("[Errno ") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 7..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let tail = &after[digits..];
        match (digits > 0, tail.strip_prefix("] "), tail.find(": '")) {
            (true, Some(_), Some(end)) => {
                out.push_str(&format!("[Errno {}]: '", &after[..digits]));
                rest = &tail[end + 3..];
            }
            _ => {
                out.push_str("[Errno ");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn stdin_of(v: &Value) -> Option<Vec<u8>> {
    match v {
        Value::Null => None,
        Value::String(h) => Some(common::unhex(h)),
        spec => Some(
            common::unhex(spec["repeat"].as_str().unwrap())
                .repeat(spec["count"].as_u64().unwrap() as usize),
        ),
    }
}

/// One row: its answer, the counts' moves and the reduced lines.
pub fn run(r: &Value, environ: &Value) -> Value {
    let root = scratch();
    layout(&root, &r["dirs"]);
    let root_text = root.to_str().unwrap().to_owned();
    let path: Vec<String> = r["path"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| match d.as_str().unwrap() {
            "" => String::new(),
            d => format!("{root_text}/{d}"),
        })
        .collect();
    let mut os_env: Env = vec![(text("PATH"), text(&path.join(":")))];
    for p in environ.as_array().unwrap() {
        os_env.push((text(p[0].as_str().unwrap()), text(p[1].as_str().unwrap())));
    }
    let args: Vec<PyStr> = r["a"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| common::text_field(a, "t"))
        .collect();
    let extra: Vec<(PyStr, PyStr)> = r["env"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                common::text_field(&p[0], "t"),
                common::text_field(&p[1], "t"),
            )
        })
        .collect();
    if r["cwd"] == "nosearch" {
        let at = root.join("nosearch");
        std::fs::create_dir(&at).unwrap();
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let cwd: Option<PyStr> = r["cwd"].as_str().map(|name| match name {
        "nul" => text(&format!("{root_text}/a\0b")),
        name => text(&format!("{root_text}/{name}")),
    });
    let stdin = stdin_of(&r["in"]);
    let call = Call {
        args: &args,
        cwd: cwd.as_deref(),
        git_dir: None,
        stdin: stdin.as_deref(),
        timeout: r["t"].as_str().unwrap().parse().unwrap(),
        text: r["text"].as_bool().unwrap(),
        env: &extra,
        unset: &[],
    };
    let unanswered = AtomicI64::new(0);
    let mut tally = Tally::default();
    let clock = || -> f64 { panic!("no budget is active: the clock is never read") };
    let (got, lines) = gr::run_git(
        &Scope::default(),
        &clock,
        &unanswered,
        &mut tally,
        &mut StdGitProcess,
        &os_env,
        &call,
        || {
            let c = to_string(cwd.as_deref().unwrap()).unwrap();
            Path::new(OsStr::from_bytes(c.as_bytes())).is_dir()
        },
    );
    let ans = match got {
        Ok(None) => json!("None"),
        Ok(Some(c)) => json!({
            "rc": c.returncode,
            "out": stream(&out_bytes(&c.stdout)),
            "err": stream(&out_bytes(&c.stderr)),
        }),
        Err(RunRaised::Other) => json!("raised"),
        Err(other) => json!(format!("{other:?}")),
    };
    let log: Vec<Value> = lines
        .iter()
        .map(|(l, m)| {
            let level = match l {
                Level::Debug => "DEBUG",
                Level::Warning => "WARNING",
            };
            json!([level, reduce(&to_string(m).unwrap(), &root_text)])
        })
        .collect();
    let _ = std::fs::remove_dir_all(&root);
    json!({
        "ans": ans,
        "moved": [unanswered.load(Ordering::SeqCst), tally.failed, tally.timed_out, tally.missing],
        "log": log,
    })
}

fn check(test: &str, file: &str) {
    let _one = one();
    let lines = common::jsonl(file);
    let header = &lines[0];
    let rows = &lines[1..];
    assert_eq!(header["cases"].as_u64().unwrap() as usize, rows.len());
    assert!(!rows.is_empty());
    let stated = header["stated_differences"].as_object();
    let mut differing = 0;
    let mut ledger = Ledger::new(test, file);
    for (i, r) in rows.iter().enumerate() {
        if let Some(id) = r["difference"].as_str() {
            differing += 1;
            assert!(
                stated.is_some_and(|s| s.contains_key(id)),
                "{id} not stated: {r}"
            );
        }
        ledger.case(i, || {
            let got = run(r, &header["environ"]);
            let name = &r["name"];
            assert_eq!(got["ans"], r["ans"], "ans of {name}");
            assert_eq!(got["moved"], r["moved"], "moved of {name}");
            assert_eq!(got["log"], r["log"], "log of {name}");
        });
    }
    if stated.is_some_and(|s| !s.is_empty()) {
        assert!(differing > 0, "{file} states a difference no row carries");
    }
    ledger.finish(rows.len());
}

#[test]
fn every_posix_case() {
    check("golden_git_process", "git_process_posix.jsonl");
}

#[test]
fn every_timeout_of_the_release() {
    check("golden_git_process", "git_process_posix_python.jsonl");
}
