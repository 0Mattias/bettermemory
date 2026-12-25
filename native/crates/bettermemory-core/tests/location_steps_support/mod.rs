//! What the POSIX tests of `location::steps` share with
//! `tests/contract/gen_location_steps.py`: a case's tree written in a
//! scratch folder, the live steps built over the machine's file system as
//! the generator patches the reference (the git on PATH as data, no pin
//! records, the ceiling at the case's parent, the host `host-a`, the
//! random bytes a fixed pattern, the remotes the row's), and the capture
//! in the fixture's spelling with its stat-derived values labelled.

#![cfg(unix)]
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use bettermemory_core::capture::{Capture, Key};
use bettermemory_core::checkout_token::write::Machine as TokenMachine;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitdir_pin::Store;
use bettermemory_core::gitfile_rule::discovery::Rule;
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::Env as DiscoveryEnv;
use bettermemory_core::location::capture::{
    capture_uncached, AboveCache, Declined, Options, Remotes, CACHE_CAP, MODE_T_BITS,
};
use bettermemory_core::location::leaves::HOST_PLATFORM;
use bettermemory_core::location::steps::{Live, LiveFiles, LiveObjects};
use bettermemory_core::location_discovery::Env;
use bettermemory_core::location_probe::{Host, StdHost};
use bettermemory_core::location_reads::{Board, Clock};
use bettermemory_core::location_stamps::{Machine, Platform, MOUNTINFO};
use bettermemory_core::pyvalue::PyStr;
use serde_json::{json, Value};

pub const FACTS: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

pub fn cps(s: &str) -> PyStr {
    s.chars().map(u32::from).collect()
}

pub fn st(t: &[u32]) -> String {
    t.iter().map(|&c| char::from_u32(c).unwrap()).collect()
}

/// The generator's `pattern(n)`.
pub fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| ((7 * i + 3) % 256) as u8).collect()
}

/// A fresh scratch folder, removed on drop.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(tag: &str) -> Scratch {
        let n = std::process::id();
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("bm-steps-{tag}-{n}-{t}"));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(std::fs::canonicalize(&dir).unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn unsp(v: &Value) -> Vec<u8> {
    let hex = |s: &str| -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    };
    match v {
        Value::String(s) => hex(s),
        Value::Array(pieces) => pieces
            .iter()
            .flat_map(|p| match p {
                Value::String(s) => hex(s),
                run => vec![hex(run[0].as_str().unwrap())[0]; run[1].as_u64().unwrap() as usize],
            })
            .collect(),
        other => panic!("bytes spelled {other}"),
    }
}

/// The generator's `_build`.
pub fn build(base: &Path, tree: &Value) {
    let b = base.to_str().unwrap();
    for item in tree.as_array().unwrap() {
        let path = base.join(item[1].as_str().unwrap());
        if item[0] == "d" {
            std::fs::create_dir_all(&path).unwrap();
            continue;
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        if item[0] == "p" {
            let made = std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .expect("mkfifo runs");
            assert!(made.success(), "mkfifo {}", path.display());
            continue;
        }
        let data = match item[0].as_str().unwrap() {
            "t" => item[2].as_str().unwrap().replace('@', b).into_bytes(),
            _ => unsp(&item[2]),
        };
        std::fs::write(&path, data).unwrap();
    }
}

/// The host the generator patches in: `host-a`, the machine's strerror.
pub struct HostA;

impl Host for HostA {
    fn hostname(&self) -> Option<Vec<u8>> {
        Some(b"host-a".to_vec())
    }
    fn strerror(&self, errno: &str) -> Option<String> {
        StdHost.strerror(errno)
    }
    fn strerror_code(&self, code: i32) -> Option<String> {
        StdHost.strerror_code(code)
    }
}

/// The token's machine: this process's owner, the fixed pattern.
pub struct Tokens {
    pub euid: u32,
    pub start: Instant,
}

impl TokenMachine for Tokens {
    fn euid(&mut self) -> u32 {
        self.euid
    }
    fn win32(&self) -> bool {
        false
    }
    fn urandom(&mut self, count: usize) -> Vec<u8> {
        pattern(count)
    }
    fn monotonic(&mut self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }
    fn sleep(&mut self, seconds: f64) {
        std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
    }
}

pub fn stamps_platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::Darwin
    } else if cfg!(target_env = "musl") {
        Platform::LinuxMusl
    } else {
        Platform::Linux
    }
}

/// What the remotes read was asked: (common, git_dir, base).
pub type Asked = Vec<(String, String, String)>;

/// The pin records the live steps read: none, in no state folder.
pub type Pins<'a> = Store<'a, StdFs, fn() -> [u8; 6]>;

/// The live steps as the tests build them.
pub type LiveSteps<'a, 'p> = Live<'a, StdFs, StdFs, Pins<'p>>;

fn no_pin_token() -> [u8; 6] {
    [0u8; 6]
}

/// `body` given the live steps, project files and object reads over the
/// machine's file system, `here` the working directory, the ceiling at
/// `top`, `stamps` the platform and mount table `location_stamps` reads,
/// and the remotes read answering `remotes`; with what that read was
/// asked.
pub fn with_live<T>(
    top: &Path,
    here: &[u8],
    stamps: (Platform, &[u8]),
    remotes: Option<Remotes>,
    body: impl FnOnce(
        &mut LiveSteps<'_, '_>,
        &mut LiveFiles<'_, StdFs>,
        &mut LiveObjects<'_, StdFs>,
    ) -> T,
) -> (T, Asked) {
    let fs = StdFs;
    let ctx = Ctx {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: here,
    };
    let pins: Pins<'_> = Store::new(
        Ctx {
            fs: &fs,
            flavour: Flavour::Posix,
            cwd: here,
        },
        None,
        no_pin_token as fn() -> [u8; 6],
    );
    let rule = Rule {
        ctx: &ctx,
        answers: &fs,
        records: &pins,
        env: None,
        git: &FACTS,
    };
    let discovery = DiscoveryEnv {
        ceilings: Some(top.as_os_str().as_bytes().to_vec()),
        ..DiscoveryEnv::default()
    };
    let start = Instant::now();
    let clock: Clock = Arc::new(move || start.elapsed().as_secs_f64());
    let board = Board::new(clock);
    let owner = std::fs::metadata(top).unwrap().uid();
    let mut tokens = Tokens {
        euid: owner,
        start: Instant::now(),
    };
    let wall = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
    };
    let mut clocks = move || (start.elapsed().as_secs_f64(), wall());
    let asked = RefCell::new(Vec::new());
    let mut read = |c: &[u32], g: &[u32], b: &[u32]| {
        asked.borrow_mut().push((st(c), st(g), st(b)));
        remotes.clone().ok_or_else(|| Declined("no remotes".into()))
    };
    let mut live = Live {
        rule,
        env: Env::default(),
        discovery: &discovery,
        host: &HostA,
        board: &board,
        budget: 1.0,
        report: true,
        platform: HOST_PLATFORM,
        stamps: Machine {
            fs: &fs,
            platform: stamps.0,
            mountinfo: stamps.1,
        },
        token: &mut tokens,
        clock: &mut clocks,
        remotes: &mut read,
    };
    let mut files = LiveFiles {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: bettermemory_core::gitsystem::record::surrogateescape(here),
        darwin: cfg!(target_os = "macos"),
    };
    let mut objects = LiveObjects::new(&fs, Flavour::Posix, here, FACTS);
    let got = body(&mut live, &mut files, &mut objects);
    let seen = asked.borrow().clone();
    (got, seen)
}

/// `_capture_uncached` of `cwd` over the live steps, `here` the working
/// directory, the ceiling at `top` and the remotes `remotes` answers.
pub fn capture_in(
    top: &Path,
    here: &[u8],
    cwd: &[u32],
    write_token: bool,
    manifest: bool,
    remotes: Option<Remotes>,
) -> (Result<Capture, Declined>, Asked) {
    let cache = AboveCache::new(CACHE_CAP);
    let opts = Options {
        write_token,
        manifest,
        mode_bits: MODE_T_BITS,
    };
    let stamps = (stamps_platform(), MOUNTINFO);
    with_live(top, here, stamps, remotes, |live, files, objects| {
        capture_uncached(live, files, &cache, objects, &opts, cwd)
    })
}

/// `_capture_uncached` of `cwd` over the live steps, the process's own
/// working directory, the ceiling at `top` and the remotes `remotes`
/// answers.
pub fn capture(
    top: &Path,
    cwd: &[u32],
    write_token: bool,
    manifest: bool,
    remotes: Option<Remotes>,
) -> (Result<Capture, Declined>, Asked) {
    let here = std::env::current_dir().unwrap();
    let here = here.as_os_str().as_bytes().to_vec();
    capture_in(top, &here, cwd, write_token, manifest, remotes)
}

/// The generator's `_Labels`: paths under `base` as `@`, each key by its
/// first appearance.
pub struct Labels {
    pub base: String,
    pub keys: HashMap<Key, String>,
}

impl Labels {
    pub fn text(&self, t: &[u32]) -> Value {
        json!(st(t).replace(&self.base, "@"))
    }

    pub fn opt(&self, t: &Option<PyStr>) -> Value {
        t.as_ref().map_or(Value::Null, |t| self.text(t))
    }

    pub fn key(&mut self, k: &Option<Key>) -> Value {
        let Some(k) = k else {
            return Value::Null;
        };
        let n = self.keys.len() + 1;
        json!(self
            .keys
            .entry(k.clone())
            .or_insert_with(|| format!("K{n}")))
    }
}

fn list(v: &[PyStr]) -> Value {
    json!(v.iter().map(|s| st(s)).collect::<Vec<_>>())
}

fn stamp(s: &Option<[i128; 5]>) -> Value {
    s.map_or(Value::Null, |s| {
        json!(s.iter().map(|n| *n as i64).collect::<Vec<_>>())
    })
}

/// The generator's `_capture`.
pub fn capture_json(c: &Capture, lab: &mut Labels) -> Value {
    let int = |s: &String| -> Value { serde_json::from_str(s).unwrap() };
    let cwd_key = lab.key(&c.cwd_key);
    let object_key = lab.key(&c.object_key);
    let common_key = lab.key(&c.common_object_key);
    let root_key = lab.key(&c.root_object_key);
    let files: Vec<Value> = c
        .files
        .iter()
        .map(|f| {
            json!([
                st(&f.id),
                st(&f.name),
                lab.text(&f.dir),
                lab.text(&f.path),
                f.boundary,
                lab.key(&f.key)
            ])
        })
        .collect();
    let config_files: Vec<Value> = c
        .config_files
        .iter()
        .map(|(p, s)| {
            json!([
                lab.text(&bettermemory_core::gitsystem::record::surrogateescape(p)),
                stamp(s)
            ])
        })
        .collect();
    json!({
        "cwd": lab.text(&c.cwd), "state": c.state.as_str(), "root": lab.opt(&c.root),
        "kind": c.kind.map(|k| k.as_str()), "git_dir": lab.opt(&c.git_dir),
        "common_dir": lab.opt(&c.common_dir), "cwd_key": cwd_key, "object_key": object_key,
        "common_object_key": common_key, "root_object_key": root_key,
        "head": c.head.as_ref().map(|h| st(h)), "branch": c.branch.as_ref().map(|h| st(h)),
        "ref_tips": list(&c.ref_tips), "remote_keys": list(&c.remote_keys),
        "alias_keys": list(&c.alias_keys), "other_keys": list(&c.other_keys), "config_files": config_files,
        "config_sources": list(&c.config_sources), "shallow": c.shallow,
        "token": c.token.as_ref().map(|t| st(t)),
        "token_written": c.token_written.as_ref().map(|t| st(t)),
        "token_status": st(&c.token_status),
        "stamps": c.stamps.iter().map(|s| json!([st(&s.name), "i", "t", "t", int(&s.numbers[3])]))
            .collect::<Vec<_>>(),
        "ticks": c.ticks, "files": files,
        "file_errors": c.file_errors.iter().map(|e| lab.text(e)).collect::<Vec<_>>(),
        "file_tracked": c.file_tracked, "evicted": c.evicted, "detail": lab.text(&c.detail),
        "manifest": c.manifest.as_ref().map(|m| json!([st(&m.name),
            m.entries.iter().map(|(p, n)| json!([st(p), int(n)])).collect::<Vec<_>>()])),
        "hostname": c.hostname.as_ref().map(|h| st(h)), "kept_apart": c.kept_apart,
        "main_tree": c.main_tree,
    })
}

/// The row's remotes answer, its paths under `base`.
pub fn remotes_of(row: &Value, base: &str) -> Option<Remotes> {
    let r = row["remotes"].as_array()?.first()?;
    let strs = |v: &Value| -> Vec<PyStr> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|s| cps(s.as_str().unwrap()))
            .collect()
    };
    let files = r["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let path = f[0].as_str().unwrap().replace('@', base).into_bytes();
            let s = f[1].as_array().map(|s| {
                let n: Vec<i128> = s.iter().map(|n| i128::from(n.as_i64().unwrap())).collect();
                [n[0], n[1], n[2], n[3], n[4]]
            });
            (path, s)
        })
        .collect();
    Some(Remotes {
        keys: strs(&r["keys"]),
        aliases: strs(&r["aliases"]),
        others: strs(&r["others"]),
        sources: strs(&r["sources"]),
        files,
        declined: r["declined"].as_str().map(cps),
    })
}

/// One row run here: (the capture or the decline, as the row spells it;
/// the remotes asked; the token file).
pub fn run_row(row: &Value) -> (Value, Value, Value) {
    let top = Scratch::new("row");
    let base = top.0.join("@");
    std::fs::create_dir_all(&base).unwrap();
    build(&base, &row["t"]);
    let b = base.to_str().unwrap().to_owned();
    let rel = row["cwd"].as_str().unwrap();
    let cwd = if rel == "." {
        ".".into()
    } else {
        format!("{b}/{rel}")
    };
    let (got, asked) = capture(
        &top.0,
        &cps(&cwd),
        row["write_token"].as_bool().unwrap_or(false),
        row["manifest"].as_bool().unwrap_or(false),
        remotes_of(row, &b),
    );
    let mut lab = Labels {
        base: b.clone(),
        keys: HashMap::new(),
    };
    let answer = match got {
        Ok(c) => capture_json(&c, &mut lab),
        Err(Declined(why)) => json!({ "raise": why }),
    };
    let asked = json!(asked
        .iter()
        .map(|(c, g, _)| json!([c.replace(&b, "@"), g.replace(&b, "@")]))
        .collect::<Vec<_>>());
    let mut token = Value::Null;
    for gd in ["r/.git", "kg", "m/.git/worktrees/w", "b.git"] {
        let path = base.join(gd).join("info").join("bettermemory");
        if let Ok(text) = std::fs::read_to_string(path) {
            token = json!([gd, text]);
        }
    }
    (answer, asked, token)
}
