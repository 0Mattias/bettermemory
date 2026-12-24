//! The sandbox a fixture over real folders runs in (`_sandbox.world` with
//! `gen_live_tools`'s ``plain``), its git, its environment and the
//! placeholders of `gen_live_tools.Names`.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bettermemory_core::live::host::Environment;
use bettermemory_core::pyre::regex::Regex;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};

/// The generator's `_HOST_KEYS`.
const HOST_KEYS: [&str; 9] = [
    "common_birth",
    "common_device",
    "common_inode",
    "object_birth",
    "object_device",
    "object_inode",
    "hardware",
    "hostname",
    "token",
];

/// The generator's `_KEY`.
pub const KEY: &str = concat!("AKIA", "IOSFODNN7EXAMPLQ");

/// The generator's `Names`.
pub struct Names {
    root: String,
    shapes: [(&'static str, Regex); 10],
    seen: HashMap<&'static str, Vec<PyStr>>,
}

impl Names {
    pub fn new(root: &Path) -> Names {
        let shape = |p: &str| Regex::new_str(p, 0).expect("a shape");
        let after: Vec<String> = HOST_KEYS
            .iter()
            .map(|key| format!("(?<=\"{key}\":)"))
            .collect();
        let host = format!(
            r#"(?:{})(?:"[^"]*"|null)|(?<="id_file":)\[[^\]]*\]|(?<="stamps_json":)\[\[.*?\{{"ticks":(?:true|false)\}}\]"#,
            after.join("|")
        );
        let chars: Vec<String> = ["commit_drift_debt", "cross_repo_drift", "membership"]
            .iter()
            .flat_map(|name| [r#"""#, r#"\\""#].map(|quote| format!("(?<={name}{quote}: )")))
            .collect();
        let chars = format!(r"(?:{})\d+", chars.join("|"));
        Names {
            root: root.to_str().unwrap().to_owned(),
            shapes: [
                ("host", shape(&host)),
                (
                    "ulid",
                    shape("(?<![0-9A-Za-z])[0-9A-HJKMNP-TV-Z]{26}(?![0-9A-Za-z])"),
                ),
                ("session", shape("sess_[0-9a-f]{16}")),
                ("use", shape("use_[0-9a-f]{16}")),
                ("pair", shape("cf-[0-9a-f]{12}")),
                ("digest", shape("(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])")),
                (
                    "stamp",
                    shape(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})"),
                ),
                ("chars", shape(&chars)),
                ("age", shape(r#"(?<="age_seconds":)\d+"#)),
                ("day", shape(r"(?<![\d-])\d{4}-\d{2}-\d{2}(?![\d-])")),
            ],
            seen: HashMap::new(),
        }
    }

    pub fn write(&mut self, text: &str) -> String {
        let mut text = cps(&text.replace(&self.root, "<root>").replace(KEY, "<key>"));
        for (name, shape) in &self.shapes {
            let mut out = PyStr::new();
            let mut at = 0;
            for m in shape.finditer(&text[..], 0, isize::MAX).unwrap() {
                let (a, b) = m.span(0).unwrap();
                let (a, b) = (a as usize, b as usize);
                out.extend_from_slice(&text[at..a]);
                at = b;
                if !matches!(*name, "ulid" | "session" | "pair") {
                    out.extend(cps(&format!("<{name}>")));
                    continue;
                }
                let seen = self.seen.entry(name).or_default();
                let found = &text[a..b];
                let n = seen.iter().position(|s| s == found).unwrap_or_else(|| {
                    seen.push(found.to_vec());
                    seen.len() - 1
                });
                out.extend(cps(&format!("<{name}:{}>", n + 1)));
            }
            out.extend_from_slice(&text[at..]);
            text = out;
        }
        let text = to_string(&text).unwrap();
        assert!(!text.contains('^'), "{text}");
        text.replace('\\', "^")
    }
}

pub fn git(at: &Path, args: &[&str], stamp: &str, config: &Path) {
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
pub fn repo(path: &Path, remote: &str, day: u32, config: &Path) {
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
        let root = std::env::temp_dir().join(format!("bm-live-{case}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        for folder in ["home", "mem", "keys", "state", "plain"] {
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
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The process's environment as the generator's `_sandbox.world` and
/// `gen_store_path._neutral_git` leave it.
pub fn environment(root: &Path) -> Environment {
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
