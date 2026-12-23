//! What the POSIX tests of `recall_hook` share: the generator's sandbox
//! world (`_sandbox.world`: the checkout `alpha`, the folder `plain`, the
//! environment pointed into it), the tools over a new store there, and a
//! call's arguments as the hook routes build them.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bettermemory_core::config::{config_from_data, Ctx, Guards, Source};
use bettermemory_core::daemon_hooks::{BriefArgs, Heard, PromptArgs};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::live::host::{Environment, Host};
use bettermemory_core::live::{LiveTools, LogLines, Setup};
use bettermemory_core::location_probe::{probe, ProbeAnswer, StdHost};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall::choose::HookResult;
use bettermemory_core::recall_hook::{prompt_recall, session_brief};
use bettermemory_core::recall_prompt::PyException;
use bettermemory_core::session::{SessionState, System as SystemEffects};
use bettermemory_core::store::create::{create, System};
use bettermemory_core::toml;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::Value;

pub const VERSION: &str = "0.0.0+fixture";

fn git(at: &Path, args: &[&str], stamp: &str, config: &Path) {
    let done = std::process::Command::new("git")
        .args(args)
        .current_dir(at)
        .env("GIT_CONFIG_GLOBAL", config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", stamp)
        .env("GIT_COMMITTER_DATE", stamp)
        .output()
        .expect("git runs");
    assert!(done.status.success(), "{args:?}: {done:?}");
}

/// `gen_store_path._repo`.
fn repo(path: &Path, remote: &str, day: u32, config: &Path) {
    let stamp = format!("2026-01-{day:02}T00:00:00Z");
    let day = stamp.as_str();
    std::fs::create_dir(path).unwrap();
    let name = path.file_name().unwrap().to_str().unwrap();
    git(path, &["init", "-q", "-b", "main"], day, config);
    std::fs::write(path.join("README.md"), format!("{name}\n")).unwrap();
    git(path, &["add", "-A"], day, config);
    git(
        path,
        &["commit", "-q", "-m", &format!("{name} initial")],
        day,
        config,
    );
    git(path, &["remote", "add", "origin", remote], day, config);
}

/// The sandbox's folders, removed on drop.
pub struct World(pub PathBuf);

impl World {
    pub fn new(case: &str) -> World {
        let root = std::env::temp_dir().join(format!("bm-recall-{case}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        for folder in ["home/.config", "mem", "keys", "state", "plain"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let config = root.join("gitconfig-empty");
        std::fs::write(&config, "[core]\n\tautocrlf = false\n\teol = lf\n").unwrap();
        repo(
            &root.join("alpha"),
            "https://example.invalid/fixture/alpha.git",
            1,
            &config,
        );
        World(root)
    }

    pub fn text(&self) -> String {
        self.0.to_str().unwrap().to_owned()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The process's environment as `_sandbox.world` and
/// `gen_store_path._neutral_git` leave it.
fn environment(root: &Path) -> Environment {
    let mut env = Environment::of_process();
    env.vars.retain(|(k, _)| {
        let name = to_string(k).unwrap_or_default();
        !["CLAUDE", "BETTERMEMORY_", "GIT_", "XDG_"]
            .iter()
            .any(|p| name.starts_with(p))
            && name != "HOME"
    });
    let at = |rel: &str| root.join(rel).to_str().unwrap().to_owned();
    for (name, value) in [
        ("HOME", at("home")),
        ("XDG_CONFIG_HOME", at("home/.config")),
        ("XDG_STATE_HOME", at("home/.local/state")),
        ("BETTERMEMORY_DIR", at("mem")),
        ("BETTERMEMORY_KEYS_DIR", at("keys")),
        ("BETTERMEMORY_STATE_DIR", at("state")),
        ("GIT_CONFIG_GLOBAL", at("gitconfig-empty")),
        ("GIT_CONFIG_NOSYSTEM", "1".to_owned()),
        ("GIT_TERMINAL_PROMPT", "0".to_owned()),
    ] {
        env.vars.push((cps(name), cps(&value)));
    }
    env
}

/// `[section] key = value` lines of a case's `config`.
pub fn config_text(config: &Value) -> String {
    let mut text = String::new();
    for (section, keys) in config.as_object().unwrap() {
        text.push_str(&format!("[{section}]\n"));
        for (key, value) in keys.as_object().unwrap() {
            text.push_str(&format!("{key} = {value}\n"));
        }
    }
    text
}

/// The tools over a new store in the world, and the lines they logged.
pub struct Opened {
    pub tools: LiveTools,
    pub lines: Arc<Mutex<Vec<String>>>,
    pub heard: Arc<Heard>,
}

pub fn open(world: &World, config: &Value) -> Opened {
    let root = &world.0;
    let (store_path, keys_dir) = (root.join("mem").join("store"), root.join("keys"));
    let mut provider = System {
        engine_version: VERSION.to_owned(),
    };
    drop(create(&store_path, &keys_dir, &mut provider).expect("a new store"));
    let mut guards = Guards::default();
    let mut data = toml::loads(&config_text(config)).expect("the case's settings");
    let config = config_from_data(&mut data, &Source::registry(), &mut Ctx::new(&mut guards))
        .expect("a config");
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = Arc::clone(&lines);
    let log: LogLines = Arc::new(move |logger, line| {
        let line = format!("{logger}: {}", bettermemory_core::json::utf8_text(line));
        kept.lock().unwrap().push(line);
    });
    let mut tools = LiveTools::open(Setup {
        config,
        store_path,
        keys_dir,
        version: VERSION.to_owned(),
        sessions: Arc::new(Arc::new(SessionState::new(&mut SystemEffects))),
        host: Host::new(
            environment(root),
            Some(cps(root.join("state").to_str().unwrap())),
            Arc::clone(&log),
        ),
        lines: log,
    })
    .expect("the tools open");
    let heard = Arc::new(Heard::new());
    tools.hear(Arc::clone(&heard) as _);
    Opened {
        tools,
        lines,
        heard,
    }
}

/// `_location_probe.probe(path)` as the client posts it.
pub fn probed(path: &str) -> PyValue {
    let found = probe(&StdFs, &StdHost, Flavour::Posix, path.as_bytes(), None).expect("a probe");
    let mut items = vec![
        (PyValue::str("v"), PyValue::int(1)),
        (PyValue::str("probe"), PyValue::Bool(true)),
        (
            PyValue::str("cwd"),
            PyValue::Str(cps(std::str::from_utf8(&found.cwd).unwrap())),
        ),
    ];
    match found.answer {
        ProbeAnswer::Present { dev, ino, hostname } => {
            items.push((
                PyValue::str("cwd_object"),
                PyValue::List(vec![
                    PyValue::str(&dev.to_string()),
                    PyValue::str(&ino.to_string()),
                    PyValue::None,
                ]),
            ));
            items.push((
                PyValue::str("hostname"),
                hostname.map_or(PyValue::None, |h| {
                    PyValue::Str(cps(std::str::from_utf8(&h).unwrap()))
                }),
            ));
        }
        ProbeAnswer::Indeterminate { detail } => {
            items.push((PyValue::str("state"), PyValue::str("indeterminate")));
            items.push((PyValue::str("detail"), PyValue::str(&detail)));
        }
    }
    PyValue::Dict(items)
}

/// Sets a key of a dict value.
pub fn set(dict: &mut PyValue, key: &str, value: PyValue) {
    let PyValue::Dict(items) = dict else {
        panic!("a dict")
    };
    match items.iter_mut().find(|(k, _)| *k == PyValue::str(key)) {
        Some(slot) => slot.1 = value,
        None => items.push((PyValue::str(key), value)),
    }
}

fn text(call: &Value, name: &str, root: &str) -> Option<PyStr> {
    call.get(name)
        .and_then(Value::as_str)
        .map(|t| cps(&t.replace("<root>", root)))
}

/// The payload's `posted`, as `daemon._posted` keeps it.
pub fn posted_of(call: &Value, root: &str) -> PyValue {
    let mut posted = PyValue::Dict(Vec::new());
    if let Some(given) = call.get("posted") {
        let mut location = probed(&format!("{root}/{}", given["probe"].as_str().unwrap()));
        if let Some(host) = given.get("hostname").and_then(Value::as_str) {
            set(&mut location, "hostname", PyValue::str(host));
        }
        set(&mut posted, "location", location);
    }
    posted
}

/// One row's call through the body the daemon binds.
pub fn call(opened: &Opened, call: &Value, root: &str) -> Result<HookResult, PyException> {
    let cwd = call
        .get("cwd")
        .and_then(Value::as_str)
        .map(|c| cps(&format!("{root}/{c}")));
    let posted = posted_of(call, root);
    let log = |logger: &str, line: &[u32]| {
        let line = format!("{logger}: {}", bettermemory_core::json::utf8_text(line));
        opened.lines.lock().unwrap().push(line);
    };
    let session_id = text(call, "session_id", root).unwrap();
    match call["fn"].as_str().unwrap() {
        "prompt" => prompt_recall(
            &opened.tools,
            &opened.heard,
            &log,
            &PromptArgs {
                prompt: text(call, "prompt", root).unwrap(),
                session_id,
                harness: text(call, "harness", root),
                prompt_id: text(call, "prompt_id", root),
                transcript_path: text(call, "transcript_path", root),
                cwd,
                posted,
            },
        ),
        "brief" => session_brief(
            &opened.tools,
            &opened.heard,
            &log,
            &BriefArgs {
                session_id,
                source: text(call, "source", root),
                harness: text(call, "harness", root),
                transcript_path: text(call, "transcript_path", root),
                agent_id: None,
                agent_type: None,
                cwd,
                posted,
            },
        ),
        other => panic!("no body {other}"),
    }
}

/// `str(store.path)`, the key the notes are kept under.
pub fn store_key(opened: &Opened) -> PyStr {
    opened
        .tools
        .with_deps(|deps, _| Ok(deps.store.path.to_vec()))
        .unwrap()
}
