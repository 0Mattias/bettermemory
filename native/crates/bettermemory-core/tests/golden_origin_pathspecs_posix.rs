//! `origin_pathspecs_posix.jsonl` and `origin_pathspecs_posix_python.jsonl`:
//! `resolve_repo_pathspecs` and `commit_patch_stream` asking the host's
//! git in repositories made here by the steps each row records (a root
//! commit, an edit with two hunks, a deletion and a rename, a binary file,
//! names with a space, a tab, a quote and a non-ASCII letter, links to a
//! folder, dangling, a loop, out of the tree and to the tree, an evil
//! merge, a configuration that sets each pinned key the other way), with
//! the home set per query and the user table scripted as the generator
//! scripts it.
#![cfg(unix)]

mod common;

use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{GitProcess, Spawned};
use bettermemory_core::gitconfig::paths::Machine;
use bettermemory_core::gitconfig::remotes::{self, Inputs, Sources};
use bettermemory_core::gitconfig::stamped::StampedReads;
use bettermemory_core::gitfile_rule::discovery::Rule;
use bettermemory_core::gitfile_rule::follow::{fsencode, NoRecords};
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::{Env as HeadEnv, Host};
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::origin_dates::OriginGit;
use bettermemory_core::origin_git::{Context, Counts, OriginRunner, RepositoryFiles};
use bettermemory_core::origin_gitfiles::root::{ConfigMemo, NotADirectorySeen};
use bettermemory_core::origin_pathspecs::{commit_patch_stream, resolve_repo_pathspecs, PathReads};
use bettermemory_core::origin_reach::RepositoryReads;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify_candidates::scan::{getpwnam_refuses, UserHome};
use common::origin_history_located::Scratch;
use common::parity::Ledger;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicI64;

/// `gen_origin_gitfiles_attrs.RELEASE`, which the generator pins.
const GIT: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

/// `gen_origin_pathspecs._USERS`.
const USERS: [(&str, &str); 2] = [("fixture", "<root>/repo/"), ("tilde", "~fixture")];

fn os(value: &[u32]) -> OsString {
    OsString::from_vec(fsencode(value).unwrap())
}

/// The host's git, its standard input written from a thread of its own.
struct LocalGit;
impl GitProcess for LocalGit {
    fn run(
        &mut self,
        argv: &[PyStr],
        cwd: Option<&[u32]>,
        env: &Env,
        stdin: Option<&[u8]>,
        _timeout: f64,
    ) -> Spawned {
        let child = Command::new(os(&argv[0]))
            .args(argv[1..].iter().map(|arg| os(arg)))
            .current_dir(os(cwd.unwrap()))
            .env_clear()
            .envs(env.iter().map(|(k, v)| (os(k), os(v))))
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Spawned::NotFound(cps(&e.to_string()))
            }
            Err(e) => return Spawned::OsError(cps(&e.to_string())),
        };
        let writer = stdin.map(|data| {
            let mut pipe = child.stdin.take().unwrap();
            let data = data.to_vec();
            std::thread::spawn(move || {
                let _ = pipe.write_all(&data);
            })
        });
        let done = child.wait_with_output().unwrap();
        if let Some(writer) = writer {
            writer.join().unwrap();
        }
        Spawned::Exited {
            returncode: i64::from(done.status.code().unwrap_or(-1)),
            stdout: done.stdout,
            stderr: done.stderr,
        }
    }
}

struct World {
    root: std::path::PathBuf,
    env: Env,
    tick: u32,
    tags: BTreeMap<String, String>,
}

impl World {
    fn put(&self, text: &str) -> String {
        text.replace("<root>", self.root.to_str().unwrap())
    }

    fn git(&self, at: &str, args: &[&str]) -> String {
        let stamp = format!("2001-02-03T04:05:{:02}Z", self.tick);
        let done = Command::new("git")
            .current_dir(self.root.join(at))
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (os(k), os(v))))
            .env("GIT_AUTHOR_DATE", &stamp)
            .env("GIT_COMMITTER_DATE", &stamp)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args.iter().map(|a| self.put(a)))
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
        String::from_utf8(done.stdout).unwrap()
    }

    fn step(&mut self, step: &[Value]) {
        let s = |i: usize| step[i].as_str().unwrap();
        let path = |i: usize| self.root.join(s(i));
        match s(0) {
            "git" => {
                let args: Vec<&str> = step[2..].iter().map(|a| a.as_str().unwrap()).collect();
                self.git(s(1), &args);
            }
            "commit" => {
                for (name, text) in step[3].as_object().unwrap() {
                    let Some(text) = text.as_str() else {
                        self.git(s(1), &["rm", "-q", "--", name]);
                        continue;
                    };
                    let file = self.root.join(s(1)).join(name);
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(file, text).unwrap();
                    self.git(s(1), &["add", "--", name]);
                }
                self.tick += 1;
                self.git(s(1), &["commit", "-qm", s(2)]);
                self.git(s(1), &["tag", s(2)]);
            }
            "write" => std::fs::write(path(1), s(2)).unwrap(),
            "link" => symlink(self.put(s(2)), path(1)).unwrap(),
            "exec" => {
                std::fs::set_permissions(path(1), std::fs::Permissions::from_mode(0o755)).unwrap()
            }
            "dir" => std::fs::create_dir(path(1)).unwrap(),
            other => panic!("unknown step {other}"),
        }
        self.tick += 1;
    }

    fn place(&self, cwd: &Value) -> Option<Vec<u8>> {
        cwd.as_str()
            .map(|name| self.root.join(name).as_os_str().as_bytes().to_vec())
    }

    fn text(&self, value: &[u32]) -> String {
        to_string(value)
            .unwrap()
            .replace(self.root.to_str().unwrap(), "<root>")
    }

    /// A claimed path as a row holds it: text, or `{"path_cps": [...]}`
    /// (`text_field`) where it holds a surrogate (no such path names the
    /// root).
    fn path(&self, value: &Value) -> PyStr {
        match value.as_str() {
            Some(text) => cps(&self.put(text)),
            None => common::text_field(value, "path"),
        }
    }

    /// A pathspec as the generator's `_carried` writes it.
    fn carried(&self, value: &[u32]) -> Value {
        if value.iter().any(|c| (0xD800..=0xDFFF).contains(c)) {
            json!({ "path_cps": value })
        } else {
            json!(self.text(value))
        }
    }
}

/// One query of a row, asked of the port: `[answer, totals]`.
fn ask(world: &World, query: &[Value]) -> Value {
    let root = world.root.to_str().unwrap();
    let ctx = Ctx {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: root.as_bytes(),
    };
    let rule = Rule {
        ctx: &ctx,
        answers: &StdFs,
        records: &NoRecords,
        env: None,
        git: &GIT,
    };
    let host = Host {
        euid: std::fs::metadata(&world.root).unwrap().uid(),
        owners: &StdFs,
    };
    let machine = Machine {
        flavour: Flavour::Posix,
        home: Some(world.root.join("home").as_os_str().as_bytes().to_vec()),
        profile: None,
        user_home: &|_| None,
    };
    let inputs = Inputs {
        machine: &machine,
        env: remotes::Env {
            git_config_nosystem: Some(b"1".to_vec()),
            git_config_global: Some(format!("{root}/machine").into_bytes()),
            ..Default::default()
        },
        sources: Sources::default(),
        git: GIT,
        cwd: root.as_bytes().into(),
        asked_branch: None,
    };
    let head_env = HeadEnv::default();
    let (mut runner_memo, mut reads_memo) = (ConfigMemo::new(), ConfigMemo::new());
    let mut stamped = StampedReads::new();
    let mut clock = || 0.;
    let darwin = cfg!(target_os = "macos");
    let mut files = RepositoryFiles {
        rule: &rule,
        config_memo: &mut runner_memo,
        head_env: &head_env,
        darwin,
    };
    let mut reads = RepositoryReads {
        rule: &rule,
        host: &host,
        env: &head_env,
        config_memo: &mut reads_memo,
        machine_reads: &mut stamped,
        inputs: &inputs,
        clock: &mut clock,
        darwin,
    };
    let mut process = LocalGit;
    let mut seen = NotADirectorySeen::new();
    let mut counts = Counts::default();
    let (scope, global) = (Scope::default(), AtomicI64::new(0));
    let mut runner = OriginRunner::new(
        Context {
            flavour: Flavour::Posix,
            scope: &scope,
            clock: &|| 0.,
            env: &world.env,
            global_unanswered: &global,
            first_not_a_directory: &mut seen,
        },
        &mut process,
        &mut files,
        &mut counts,
    );
    let cwd = world.place(&query[1]);
    let answer = match query[0].as_str().unwrap() {
        "specs" => {
            let given: Vec<Option<PyStr>> = query[2]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| (p.is_string() || p.get("path_cps").is_some()).then(|| world.path(p)))
                .collect();
            let top = query[3].as_str().map(|t| cps(&world.put(t)));
            let home = query[4].as_str().map(|h| cps(&world.put(h)));
            let users: Vec<(PyStr, PyStr)> = USERS
                .iter()
                .map(|(name, home)| (cps(name), cps(&world.put(home))))
                .collect();
            let mut lookup = |name: &[u32]| {
                if getpwnam_refuses(name) {
                    return UserHome::Refused;
                }
                match users.iter().find(|(n, _)| n == name) {
                    Some((_, home)) => UserHome::Found(home.clone()),
                    None => UserHome::Unknown,
                }
            };
            let path_host = PathHost {
                nt: false,
                cwd: Ok(cps(root)),
            };
            let mut path_reads = PathReads {
                fs: &StdFs,
                host: &path_host,
                home: home.as_deref(),
                lookup: &mut lookup,
            };
            let found = resolve_repo_pathspecs(
                &mut runner,
                &mut reads,
                &mut path_reads,
                cwd.as_deref(),
                given.iter().map(Option::as_deref),
                top.as_deref(),
            )
            .unwrap();
            json!(found.map(|specs| specs.iter().map(|s| world.carried(s)).collect::<Vec<_>>()))
        }
        "stream" => {
            let mut shas = Vec::new();
            for pair in query[2].as_array().unwrap() {
                let name = pair[0].as_str().unwrap();
                let sha = world.tags.get(name).map_or(name, String::as_str);
                shas.extend(std::iter::repeat_n(
                    cps(sha),
                    pair[1].as_u64().unwrap() as usize,
                ));
            }
            let specs: Vec<PyStr> = query[3]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| cps(s.as_str().unwrap()))
                .collect();
            let top = query[4].as_str().map(|t| cps(&world.put(t)));
            let stream = commit_patch_stream(
                &mut runner,
                &mut reads,
                cwd.as_deref(),
                &shas,
                &specs,
                top.as_deref(),
            )
            .unwrap();
            json!(stream.map(|s| world.text(&s)))
        }
        other => panic!("unknown query {other}"),
    };
    let totals = json!([
        runner.unanswered_git_calls(),
        runner.failed_git_calls(),
        runner.counts().0,
        runner.counts().1,
        runner.unanswered()
    ]);
    json!([answer, totals])
}

fn replay(file: &str, test: &str, tag: &str) {
    let rows = common::jsonl(file);
    let scratch = Scratch::new(tag);
    let root = scratch.0.clone();
    let path = std::env::var("PATH").unwrap();
    let home = root.join("home");
    let env: Env = [
        ("PATH", path.as_str()),
        ("HOME", home.to_str().unwrap()),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("LC_ALL", "C"),
        ("GIT_AUTHOR_NAME", "Fixture"),
        ("GIT_AUTHOR_EMAIL", "fixture@example.invalid"),
        ("GIT_COMMITTER_NAME", "Fixture"),
        ("GIT_COMMITTER_EMAIL", "fixture@example.invalid"),
    ]
    .map(|(k, v)| (cps(k), cps(v)))
    .to_vec();
    let mut world = World {
        root: root.clone(),
        env,
        tick: 0,
        tags: BTreeMap::new(),
    };
    let mut ledger = Ledger::new(test, file);
    let mut queries = 0;
    for row in &rows[1..] {
        for step in row[1].as_array().unwrap() {
            world.step(step.as_array().unwrap());
        }
        if root.join("repo/.git").is_dir() {
            for tag in world.git("repo", &["tag"]).split_whitespace() {
                let sha = world.git("repo", &["rev-parse", tag]).trim().to_owned();
                world.tags.insert(tag.to_owned(), sha);
            }
        }
        let label = row[0].as_str().unwrap();
        for (at, query) in row[2].as_array().unwrap().iter().enumerate() {
            let query = query.as_array().unwrap();
            let (asked, expected) = query.split_at(query.len() - 2);
            queries += 1;
            ledger.case(format!("{label}/{at}"), || {
                assert_eq!(
                    ask(&world, asked),
                    json!(expected),
                    "{label}/{at}: {asked:?}"
                )
            });
        }
    }
    assert_eq!(json!(world.tags), rows[0]["tags"]);
    assert_eq!(
        rows[0]["scenarios"].as_u64().unwrap() as usize,
        rows.len() - 1
    );
    ledger.finish(queries);
}

#[test]
fn every_query_in_local_repositories() {
    replay(
        "origin_pathspecs_posix.jsonl",
        "every_query_in_local_repositories",
        "pathspecs",
    );
}

#[test]
fn the_paths_whose_answer_follows_the_release() {
    replay(
        "origin_pathspecs_posix_python.jsonl",
        "the_paths_whose_answer_follows_the_release",
        "pathspecs-python",
    );
}
