//! Every case of `daemon_spawn.jsonl` against `daemon_spawn`. Each case
//! is built again in a scratch folder of this machine (`@` in an input,
//! `<scratch>` in an answer, standing for it), resolved first, holding the
//! header's tree, and run over the machine's file system (`StdFs`,
//! `StdStateFs`, `StdLogFs`); the working folder is the host's `cwd` and
//! `$HOME` an argument, so the process itself never moves. This
//! process's environment is a recording `ProcessEnv` and the child a
//! recording `Launch`.
//!
//! The fixture makes links and reads POSIX modes, so it exists on POSIX
//! only (`daemon_spawn_not_posix`).

#![cfg(unix)]

mod common;

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use bettermemory_core::daemon_spawn::{
    daemon_process_env, enter_state_dir, last_log_line, open_log, pin_keys_dir, spawn,
    ChildOptions, DaemonExited, Environ, Launch, LogFs, LogStat, Paths, ProcessEnv, SpawnRequest,
    Started, StdLogFs, Stream, LOG_TAIL_BYTES,
};
use bettermemory_core::daemon_state::{Host, StateError, StdStateFs, PATH_ENVS, STATE_DIR_ENV};
use bettermemory_core::fsdata::{Flavour, OsError, StdFs};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_candidates::scan::UserHome;
use common::parity::Ledger;
use serde_json::{json, Value};

const FILE: &str = "daemon_spawn.jsonl";
const SCRATCH: &str = "<scratch>";

/// A fresh scratch folder, resolved, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tree: &Value) -> Scratch {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let made = std::env::temp_dir().join(format!(
            "bm-daemon-spawn-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&made);
        std::fs::create_dir_all(&made).expect("scratch");
        let s = Scratch(std::fs::canonicalize(&made).expect("canonical scratch"));
        for d in tree["d"].as_array().expect("d") {
            std::fs::create_dir_all(s.0.join(d.as_str().expect("a folder"))).expect("folder");
        }
        for (link, target) in tree["l"].as_object().expect("l") {
            let target = target.as_str().expect("a target").replace('@', &s.text());
            std::os::unix::fs::symlink(target, s.0.join(link)).expect("link");
        }
        s
    }

    fn text(&self) -> String {
        self.0.to_str().expect("an ASCII scratch folder").to_owned()
    }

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

    fn cwd(&self, row: &Value) -> Vec<u8> {
        self.text_at(row["cwd"].as_str().expect("cwd")).into_bytes()
    }

    fn text_at(&self, text: &str) -> String {
        text.replace('@', &self.text())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn path_of(text: &[u32]) -> PathBuf {
    let bytes = bettermemory_core::gitfile_rule::follow::fsencode(text).expect("encodable");
    PathBuf::from(std::ffi::OsStr::from_bytes(&bytes))
}

/// A text of the fixture: a string, or `{"cps": [...]}`.
fn text(value: &Value) -> PyStr {
    match value {
        Value::String(s) => cps(s),
        Value::Object(o) => o["cps"]
            .as_array()
            .expect("cps")
            .iter()
            .map(|c| u32::try_from(c.as_u64().expect("a code point")).expect("u32"))
            .collect(),
        other => panic!("no text: {other}"),
    }
}

/// A text as the fixture writes it.
fn written(text: &[u32]) -> Value {
    match to_string(text) {
        Some(s) => json!(s),
        None => json!({ "cps": text }),
    }
}

fn env_of(s: &Scratch, value: &Value) -> Environ {
    value
        .as_array()
        .expect("an environment")
        .iter()
        .map(|pair| (s.at(&text(&pair[0])), s.at(&text(&pair[1]))))
        .collect()
}

fn env_written(s: &Scratch, env: &[(PyStr, PyStr)]) -> Value {
    json!(env
        .iter()
        .map(|(k, v)| json!([written(&s.back(k)), written(&s.back(v))]))
        .collect::<Vec<_>>())
}

fn raised(e: StateError) -> Value {
    json!({ "raised": e.name() })
}

fn octal(path: &Path) -> String {
    format!(
        "{:o}",
        std::fs::metadata(path).expect("stat").mode() & 0o777
    )
}

fn modes(s: &Scratch, rels: &[&str]) -> Value {
    let mut out = serde_json::Map::new();
    for rel in rels {
        let at = s.0.join(rel);
        if at.is_dir() {
            out.insert((*rel).to_owned(), json!(octal(&at)));
        }
    }
    Value::Object(out)
}

fn unknown(_: &[u32]) -> UserHome {
    UserHome::Unknown
}

/// Runs `f` over the paths of a case: the scratch folder's file system,
/// the row's working folder and `home`.
fn with_paths<T>(
    s: &Scratch,
    row: &Value,
    home: &str,
    f: impl FnOnce(&mut Paths<'_, '_, StdFs>) -> T,
) -> T {
    let fs = StdFs;
    let cwd = s.cwd(row);
    let home = cps(&s.text_at(home));
    let mut lookup = unknown;
    let mut paths = Paths {
        host: Host {
            fs: &fs,
            flavour: Flavour::Posix,
            cwd: &cwd,
            cached: false,
        },
        home: Some(&home),
        lookup: &mut lookup,
    };
    f(&mut paths)
}

fn env_case(s: &Scratch, row: &Value) -> Value {
    let env = env_of(s, &row["env"]);
    let got = with_paths(s, row, row["home"].as_str().expect("home"), |paths| {
        daemon_process_env(
            paths,
            &env,
            &s.at(&text(&row["state"])),
            &s.at(&text(&row["store"])),
        )
    });
    json!({ "r": got.map_or_else(raised, |e| env_written(s, &e)) })
}

fn pin_case(s: &Scratch, row: &Value) -> Value {
    let got = with_paths(s, row, row["home"].as_str().expect("home"), |paths| {
        pin_keys_dir(paths, &s.at(&text(&row["v"])))
    });
    json!({ "r": got.map_or_else(raised, |t| written(&s.back(&t))) })
}

/// This process's environment and folder, recorded.
struct Recorded {
    env: Environ,
    cwd: Option<PyStr>,
}

impl ProcessEnv for Recorded {
    fn environ(&self) -> Environ {
        self.env.clone()
    }

    fn set(&mut self, name: &[u32], value: &[u32]) -> Result<(), OsError> {
        match self.env.iter_mut().find(|(k, _)| k == name) {
            Some(slot) => slot.1 = value.to_vec(),
            None => self.env.push((name.to_vec(), value.to_vec())),
        }
        Ok(())
    }

    fn unset(&mut self, name: &[u32]) -> Result<(), OsError> {
        self.env.retain(|(k, _)| k != name);
        Ok(())
    }

    fn chdir(&mut self, path: &[u32]) -> Result<(), OsError> {
        self.cwd = Some(path.to_vec());
        Ok(())
    }
}

fn enter_case(s: &Scratch, row: &Value) -> Value {
    let mut process = Recorded {
        env: env_of(s, &row["env"]),
        cwd: None,
    };
    let home = get(&process.env, "HOME").unwrap_or_default();
    let home = to_string(&s.back(&home))
        .expect("home")
        .replace(SCRATCH, "@");
    let got = with_paths(s, row, &home, |paths| {
        enter_state_dir(
            paths,
            &mut StdStateFs,
            &mut process,
            &s.at(&text(&row["state"])),
            &s.at(&text(&row["store"])),
        )
    });
    let cwd = process
        .cwd
        .clone()
        .unwrap_or_else(|| cps(&s.text_at(row["cwd"].as_str().expect("cwd"))));
    json!({
        "r": got.map_or_else(raised, |t| written(&s.back(&t))),
        "environ": env_written(s, &process.env),
        "cwd_after": written(&s.back(&cwd)),
        "modes": modes(s, &["state", "state/a", "h/s"]),
    })
}

fn get(env: &[(PyStr, PyStr)], name: &str) -> Option<PyStr> {
    env.iter()
        .find(|(k, _)| *k == cps(name))
        .map(|(_, v)| v.clone())
}

fn my_uid(s: &Scratch) -> u32 {
    std::fs::metadata(&s.0).expect("stat").uid()
}

fn log_case(s: &Scratch, row: &Value) -> Value {
    let folder = s.0.join("logs");
    std::fs::create_dir(&folder).expect("logs");
    let mut path = folder.join("daemon.log");
    match &row["pre"] {
        Value::Null => {}
        Value::String(p) if p == "dir" => std::fs::create_dir(&path).expect("dir"),
        Value::String(p) if p == "noparent" => path = s.0.join("none/daemon.log"),
        Value::String(mode) => {
            std::fs::write(&path, b"abc").expect("log");
            let mode = u32::from_str_radix(mode, 8).expect("octal");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("mode");
        }
        other => panic!("pre {other}"),
    }
    let win32 = row.get("win32").is_some();
    let uid = my_uid(s);
    let mut logs = StdLogFs;
    match open_log(&mut logs, win32, || uid, path.as_os_str().as_bytes()) {
        Err(e) => json!({ "r": { "raised": e.class.name() } }),
        Ok(mut handle) => {
            let mode = octal(&path);
            std::io::Write::write_all(&mut handle, b"x").expect("write");
            logs.close(handle).expect("close");
            let after: String = std::fs::read(&path)
                .expect("read")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            json!({ "mode": mode, "after": after })
        }
    }
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
        .collect()
}

fn tail_case(s: &Scratch, row: &Value) -> Value {
    let path = s.0.join("daemon.log");
    match &row["x"] {
        Value::Null => {}
        Value::String(d) if d == "dir" => std::fs::create_dir(&path).expect("dir"),
        Value::Array(segments) => {
            let mut data = Vec::new();
            for seg in segments {
                let count = seg[1].as_u64().expect("count") as usize;
                data.extend(unhex(seg[0].as_str().expect("hex")).repeat(count));
            }
            std::fs::write(&path, data).expect("log");
        }
        other => panic!("x {other}"),
    }
    let started = Started {
        pid: 0,
        log: cps(path.to_str().expect("ASCII")),
        log_offset: row["offset"].as_u64().expect("offset"),
    };
    let got = last_log_line(&mut StdLogFs, &started).expect("no raise");
    json!({ "r": got.map_or(Value::Null, |t| written(&t)) })
}

fn exited_case(row: &Value) -> Value {
    let exited = DaemonExited {
        store_path: text(&row["store"]),
        status: row["status"].as_i64().expect("status"),
        error: (!row["error"].is_null()).then(|| text(&row["error"])),
        log: text(&row["log"]),
    };
    json!({ "r": written(&exited.message()) })
}

/// [`StdLogFs`] with its opens and closes counted.
#[derive(Default)]
struct Counted {
    opened: usize,
    closed: usize,
}

impl LogFs for Counted {
    type Handle = std::fs::File;
    fn open_append(&mut self, path: &[u8]) -> Result<std::fs::File, OsError> {
        let got = StdLogFs.open_append(path);
        self.opened += usize::from(got.is_ok());
        got
    }
    fn fstat(&mut self, handle: &std::fs::File) -> Result<LogStat, OsError> {
        StdLogFs.fstat(handle)
    }
    fn fchmod(&mut self, handle: &std::fs::File, mode: u32) -> Result<(), OsError> {
        StdLogFs.fchmod(handle, mode)
    }
    fn close(&mut self, handle: std::fs::File) -> Result<(), OsError> {
        self.closed += 1;
        StdLogFs.close(handle)
    }
    fn read_tail(&mut self, path: &[u8], start: &dyn Fn(u64) -> u64) -> Result<Vec<u8>, OsError> {
        StdLogFs.read_tail(path, start)
    }
}

/// The child, recorded.
struct Child {
    uid: u32,
    fails: bool,
    seen: Option<Value>,
    handle_id: Option<(u64, u64)>,
}

impl Launch<std::fs::File> for Child {
    fn spawn(
        &mut self,
        argv: &[PyStr],
        env: &[(PyStr, PyStr)],
        cwd: &[u32],
        log: &std::fs::File,
        options: &ChildOptions,
    ) -> std::io::Result<u32> {
        let found = log.metadata().expect("fstat");
        self.handle_id = Some((found.dev(), found.ino()));
        assert_eq!(options.windows_flags, 0);
        // The row's spelling of each stream (`_spawn`'s keyword arguments):
        // the value is the port's, the words are the generator's.
        let stream = |s: Stream| match s {
            Stream::Null => "devnull",
            Stream::Log => "log",
            Stream::Stdout => "stdout",
        };
        self.seen = Some(json!({
            "argv": argv.iter().map(|a| written(a)).collect::<Vec<_>>(),
            "env": env.iter().map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>(),
            "cwd": cwd,
            "options": { "close_fds": options.close_fds, "start_new_session": options.new_session },
            "stdio": {
                "stdin": stream(options.stdin),
                "stdout": stream(options.stdout),
                "stderr": stream(options.stderr),
            },
        }));
        if self.fails {
            return Err(std::io::Error::from_raw_os_error(2));
        }
        Ok(4242)
    }

    fn uid(&self) -> u32 {
        self.uid
    }

    fn win32(&self) -> bool {
        false
    }
}

fn spawn_case(s: &Scratch, row: &Value) -> Value {
    let state = s.0.join("state/a");
    let state_text = cps(state.to_str().expect("ASCII"));
    let store = s.at(&text(&row["store"]));
    let env = env_of(s, &row["env"]);
    let port = row["port"]
        .as_u64()
        .map(|p| u16::try_from(p).expect("a port"));
    let program: Vec<PyStr> = ["<python>", "-m", "bettermemory"]
        .iter()
        .map(|a| cps(a))
        .collect();
    let mut logs = Counted::default();
    let mut child = Child {
        uid: my_uid(s),
        fails: row.get("fails").is_some(),
        seen: None,
        handle_id: None,
    };
    let fs = StdFs;
    let cwd = s.text().into_bytes();
    let home = s.at(&cps("@/h"));
    let mut lookup = unknown;
    let mut paths = Paths {
        host: Host {
            fs: &fs,
            flavour: Flavour::Posix,
            cwd: &cwd,
            cached: false,
        },
        home: Some(&home),
        lookup: &mut lookup,
    };
    let log_path = || {
        bettermemory_core::daemon_state::file_for(
            &Host {
                fs: &fs,
                flavour: Flavour::Posix,
                cwd: &cwd,
                cached: false,
            },
            &state_text,
            &store,
            bettermemory_core::daemon_state::StateFile::Log,
        )
        .expect("a log name")
    };
    if let Some(pre) = row.get("pre") {
        std::fs::create_dir_all(&state).expect("state");
        for folder in [s.0.join("state"), state.clone()] {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).expect("mode");
        }
        let log = path_of(&log_path());
        std::fs::write(&log, unhex(pre.as_str().expect("hex"))).expect("log");
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).expect("mode");
    }
    let process = Recorded {
        env: Vec::new(),
        cwd: None,
    };
    let request = SpawnRequest {
        state_dir: &state_text,
        store_path: &store,
        port,
        env: Some(&env),
        program: &program,
    };
    let got = spawn(
        &mut paths,
        &mut StdStateFs,
        &mut logs,
        &mut child,
        &process,
        &request,
    );
    let mut out = json!({ "modes": modes(s, &["state", "state/a"]) });
    match got {
        Ok(started) => {
            let name = to_string(&started.log).expect("ASCII log");
            let (dir, base) = name.rsplit_once('/').expect("a folder");
            assert_eq!(dir, state.to_str().expect("ASCII"));
            out["started"] = json!({
                "pid": started.pid,
                "log": format!("daemon-<digest16>{}", &base["daemon-".len() + 16..]),
                "offset": started.log_offset,
            });
        }
        Err(e) => out["r"] = raised(e),
    }
    if let Some(seen) = child.seen.take() {
        let env: Vec<(PyStr, PyStr)> =
            serde_json::from_value(seen["env"].clone()).expect("an environment");
        out["argv"] = seen["argv"].clone();
        out["child_env"] = env_written(s, &env);
        out["child_cwd"] =
            written(&s.back(&serde_json::from_value::<PyStr>(seen["cwd"].clone()).expect("cwd")));
        out["options"] = seen["options"].clone();
        let log = std::fs::metadata(path_of(&log_path())).expect("the log");
        let is_log = child.handle_id == Some((log.dev(), log.ino()));
        // The handle a `Stream::Log` names is the log itself.
        out["stdio"] = seen["stdio"].clone();
        if !is_log {
            out["stdio"]["stdout"] = json!("?");
        }
        out["closed"] = json!(logs.opened == 1 && logs.closed == 1);
    }
    if state.is_dir() {
        let log = path_of(&log_path());
        if log.exists() {
            out["mode"] = json!(octal(&log));
        }
    }
    out
}

/// The row's answer keys.
fn want(row: &Value, keys: &[&str]) -> Value {
    let mut out = serde_json::Map::new();
    for key in keys {
        if let Some(v) = row.get(*key) {
            out.insert((*key).to_owned(), v.clone());
        }
    }
    Value::Object(out)
}

#[test]
fn daemon_spawn_every_case() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    let count = header["count"].as_u64().expect("count") as usize;
    assert_eq!(count, rows.len() - 1, "the header's count");
    let consts = &header["consts"];
    assert_eq!(consts["_LOG_TAIL_BYTES"], json!(LOG_TAIL_BYTES));
    assert_eq!(consts["STATE_DIR_ENV"], json!(STATE_DIR_ENV));
    assert_eq!(consts["_PATH_ENVS"], json!(PATH_ENVS));
    let tree = &header["tree"];
    let mut ledger = Ledger::new("daemon_spawn_every_case", FILE);
    for (i, row) in rows[1..].iter().enumerate() {
        ledger.case(format!("{FILE} case {i}"), || {
            let s = Scratch::new(tree);
            let (got, keys): (Value, &[&str]) = match row["k"].as_str().expect("k") {
                "env" => (env_case(&s, row), &["r"]),
                "pin" => (pin_case(&s, row), &["r"]),
                "enter" => (enter_case(&s, row), &["r", "environ", "cwd_after", "modes"]),
                "log" => (log_case(&s, row), &["r", "mode", "after"]),
                "tail" => (tail_case(&s, row), &["r"]),
                "exited" => (exited_case(row), &["r"]),
                "spawn" => (
                    spawn_case(&s, row),
                    &[
                        "r",
                        "started",
                        "argv",
                        "child_env",
                        "child_cwd",
                        "options",
                        "stdio",
                        "closed",
                        "mode",
                        "modes",
                    ],
                ),
                other => panic!("unknown kind {other}"),
            };
            assert_eq!(got, want(row, keys), "{row}");
        });
    }
    ledger.finish(count);
}
