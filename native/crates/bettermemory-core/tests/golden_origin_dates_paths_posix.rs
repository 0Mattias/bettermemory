//! `origin_dates_paths_posix.jsonl`: the three pathspec readers and the
//! shallow hold asking the host's git in repositories made here by the
//! steps each row records (linear history with a phantom spec, a deleted
//! file and quoted names, a TREESAME merge and one that edits, a shallow
//! clone over `file://` read with and without a checked whole history,
//! then deepened and unshallowed). The process's remembered histories are
//! one memo across the rows, as the generator's.
#![cfg(unix)]

mod common;

use bettermemory_core::datetime::DateTime;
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
use bettermemory_core::githead::signature::CtxRefs;
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::origin_dates::memo::{Place, ShallowHold};
use bettermemory_core::origin_dates::paths::{self as p, Asks, HostFiles};
use bettermemory_core::origin_dates::OriginGit;
use bettermemory_core::origin_git::{Context, Counts, OriginRunner, RepositoryFiles};
use bettermemory_core::origin_gitfiles::root::{ConfigMemo, NotADirectorySeen};
use bettermemory_core::origin_history::{cuts, TimestampsMemo};
use bettermemory_core::origin_reach::{toplevel_and_head_from_files, RepositoryReads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicI64;
use std::sync::Arc;

/// `gen_origin_gitfiles_attrs.RELEASE`, which the generator pins.
const GIT: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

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
    memo: TimestampsMemo<()>,
}

/// What a query is asked of: the runner, the reads beside git, the
/// files of the cut check and the memo.
type Query<'w> = dyn FnMut(
        &mut OriginRunner<'_>,
        &mut RepositoryReads<'_, StdFs, StdFs, NoRecords, StdFs>,
        &mut HostFiles<'_, StdFs, StdFs, NoRecords, StdFs>,
        &mut TimestampsMemo<()>,
    ) -> Value
    + 'w;

impl World {
    fn put(&self, text: &str) -> String {
        text.replace("<root>", self.root.to_str().unwrap())
    }

    fn git(&self, at: &str, args: &[&str], files: bool) -> String {
        let stamp = format!("2001-02-03T04:05:{:02}Z", self.tick);
        let mut command = Command::new("git");
        command
            .current_dir(self.root.join(at))
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (os(k), os(v))))
            .env("GIT_AUTHOR_DATE", &stamp)
            .env("GIT_COMMITTER_DATE", &stamp);
        if files {
            command.env("GIT_ALLOW_PROTOCOL", "file");
        }
        let done = command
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
            op @ ("git" | "filegit") => {
                let args: Vec<&str> = step[2..].iter().map(|a| a.as_str().unwrap()).collect();
                self.git(s(1), &args, op == "filegit");
            }
            "commit" => {
                for (name, text) in step[3].as_object().unwrap() {
                    let Some(text) = text.as_str() else {
                        self.git(s(1), &["rm", "-q", "--", name], false);
                        continue;
                    };
                    let file = self.root.join(s(1)).join(name);
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(file, text).unwrap();
                    self.git(s(1), &["add", "--", name], false);
                }
                self.tick += 1;
                self.git(s(1), &["commit", "-qm", s(2)], false);
                self.git(s(1), &["tag", s(2)], false);
            }
            "write" => std::fs::write(path(1), s(2)).unwrap(),
            "dir" => std::fs::create_dir(path(1)).unwrap(),
            "remember" => {
                let at = path(1).as_os_str().as_bytes().to_vec();
                self.with(&mut |_, reads, files, memo| {
                    let key = toplevel_and_head_from_files(reads, Some(&at))
                        .unwrap()
                        .unwrap();
                    let cut = cuts(files.rule, files.host, files.env, &at, false)
                        .unwrap()
                        .unwrap();
                    assert!(memo.remember(&key, Arc::new(Vec::new()), None, cut));
                    Value::Null
                });
            }
            other => panic!("unknown step {other}"),
        }
        self.tick += 1;
    }

    /// Runs `query` over the readers the generator's run reads through:
    /// discovery through the owner's check, the machine's config in
    /// `<root>/machine`, the host's git; `[answer, totals]`.
    fn with(&mut self, query: &mut Query<'_>) -> Value {
        let root = self.root.to_str().unwrap().to_owned();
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
            euid: std::fs::metadata(&self.root).unwrap().uid(),
            owners: &StdFs,
        };
        let machine = Machine {
            flavour: Flavour::Posix,
            home: Some(self.root.join("home").as_os_str().as_bytes().to_vec()),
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
        let refs = CtxRefs(&ctx);
        let mut shallow = HostFiles {
            rule: &rule,
            host: &host,
            env: &head_env,
            refs: &refs,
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
                env: &self.env,
                global_unanswered: &global,
                first_not_a_directory: &mut seen,
            },
            &mut process,
            &mut files,
            &mut counts,
        );
        let answer = query(&mut runner, &mut reads, &mut shallow, &mut self.memo);
        let totals = json!([
            runner.unanswered_git_calls(),
            runner.failed_git_calls(),
            runner.counts().0,
            runner.counts().1,
            runner.unanswered()
        ]);
        json!([answer, totals])
    }

    fn ask(&mut self, query: &[Value]) -> Value {
        let cwd = query[1]
            .as_str()
            .map(|name| self.root.join(name).as_os_str().as_bytes().to_vec());
        let kind = query[0].as_str().unwrap().to_owned();
        if kind == "hold" {
            let walk = query[2].as_bool().unwrap();
            let at = cwd.unwrap();
            let held = self.with(&mut |_, _, files, _| {
                let held = files.hold(Place::Cwd(&at), walk);
                let cut = cuts(files.rule, files.host, files.env, &at, walk).unwrap();
                let still =
                    cut.map(|cut| files.shallow_held(Place::Cwd(&at), &cut, held.as_ref(), walk));
                let keys = held.map(|h| {
                    h.keys()
                        .map(|k| std::str::from_utf8(k).unwrap().to_owned())
                        .collect::<Vec<_>>()
                });
                json!([keys, still])
            });
            let root = self.root.to_str().unwrap().to_owned();
            return serde_json::from_str(&held.to_string().replace(&root, "<root>")).unwrap();
        }
        let specs: Vec<PyStr> = query[2]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| cps(s.as_str().unwrap()))
            .collect();
        let top = query[3].as_str().map(|t| cps(&self.put(t)));
        let mut answer = |runner: &mut OriginRunner<'_>,
                          reads: &mut RepositoryReads<'_, StdFs, StdFs, NoRecords, StdFs>,
                          files: &mut HostFiles<'_, StdFs, StdFs, NoRecords, StdFs>,
                          memo: &mut TimestampsMemo<()>| {
            let mut a = Asks {
                runner,
                reads,
                files,
                memo,
            };
            let (cwd, top) = (cwd.as_deref(), top.as_deref());
            match kind.as_str() {
                "ts" => json!(p::commit_author_timestamps_touching_pathspecs(
                    &mut a, cwd, &specs, top
                )
                .unwrap()
                .map(|d| d.iter().map(DateTime::isoformat).collect::<Vec<_>>())),
                "pairs" => json!(p::commit_author_sha_pairs_touching_pathspecs(
                    &mut a, cwd, &specs, top
                )
                .unwrap()
                .map(|d| d
                    .iter()
                    .map(|(t, sha)| json!([t.isoformat(), to_string(sha).unwrap()]))
                    .collect::<Vec<_>>())),
                "paths" => json!(p::paths_in_history(&mut a, cwd, &specs, top).unwrap()),
                other => panic!("unknown query {other}"),
            }
        };
        self.with(&mut answer)
    }
}

#[test]
fn every_query_in_local_repositories() {
    let file = "origin_dates_paths_posix.jsonl";
    let rows = common::jsonl(file);
    let scratch = common::origin_history_located::Scratch::new("dates-paths");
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
        root,
        env,
        tick: 0,
        memo: TimestampsMemo::new(),
    };
    let mut ledger = Ledger::new("every_query_in_local_repositories", file);
    let mut queries = 0;
    for row in &rows[1..] {
        for step in row[1].as_array().unwrap() {
            world.step(step.as_array().unwrap());
        }
        let label = row[0].as_str().unwrap();
        for (at, query) in row[2].as_array().unwrap().iter().enumerate() {
            let query = query.as_array().unwrap();
            let (asked, expected) = query.split_at(query.len() - 2);
            queries += 1;
            let got = world.ask(asked);
            ledger.case(format!("{label}/{at}"), || {
                assert_eq!(got, json!(expected), "{label}/{at}: {asked:?}")
            });
        }
    }
    assert_eq!(
        rows[0]["scenarios"].as_u64().unwrap() as usize,
        rows.len() - 1
    );
    ledger.finish(queries);
}
