//! `verify_spelling_layout_posix.jsonl`: `spelled` and `literal_floor`
//! asking the host's git in a repository made here by the steps the
//! header records (a tree holding a name in both its composed and
//! decomposed forms, written with plumbing, and literal claim files whose
//! binding moves to two lines and back), the root, the listing's memo key
//! and the discovery refusal read through the ported readers, each query
//! with the failures counted.
#![cfg(unix)]

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{GitProcess, Spawned};
use bettermemory_core::gitconfig::paths::Machine;
use bettermemory_core::gitconfig::remotes::{self, Inputs, Sources};
use bettermemory_core::gitconfig::stamped::StampedReads;
use bettermemory_core::gitfile_rule::discovery::{discovery_refusal, Rule};
use bettermemory_core::gitfile_rule::follow::{fsencode, NoRecords};
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::{Env as HeadEnv, Host};
use bettermemory_core::githead::signature::CtxRefs;
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::origin_git::{Context, Counts, OriginRunner, RepositoryFiles};
use bettermemory_core::origin_gitfiles::root::{ConfigMemo, NotADirectorySeen};
use bettermemory_core::origin_patch::{Effects, HostKeys, Memo};
use bettermemory_core::origin_reach::{self, Reads, RepositoryReads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify::weak::{Place, Spelling};
use bettermemory_core::verify_layout::literal_floor;
use bettermemory_core::verify_spelling::{literal_pathspecs, spelled, PairsReader, SpellGit};
use common::origin_history_located::Scratch;
use common::parity::Ledger;
use common::verify_spelling_layout::{claims_of, floor_answer, spelled_answer, text_list};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicI64;

const FILE: &str = "verify_spelling_layout_posix.jsonl";

/// `gen_origin_gitfiles_attrs.RELEASE`, which the generator pins.
const GIT: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

fn os(value: &[u32]) -> OsString {
    OsString::from_vec(fsencode(value).unwrap())
}

/// The host's git, its standard input written from a thread of its own;
/// each listing it runs (`log --raw` or `cat-file --batch-check`, not the
/// root's `rev-parse`) is counted.
struct LocalGit<'c>(&'c Cell<usize>);
impl GitProcess for LocalGit<'_> {
    fn run(
        &mut self,
        argv: &[PyStr],
        cwd: Option<&[u32]>,
        env: &Env,
        stdin: Option<&[u8]>,
        _timeout: f64,
    ) -> Spawned {
        if argv
            .iter()
            .any(|a| *a == cps("--raw") || *a == cps("--batch-check"))
        {
            self.0.set(self.0.get() + 1);
        }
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
    names: BTreeMap<String, String>,
}

impl World {
    fn put(&self, text: &str) -> String {
        let mut out = text.replace("<root>", self.root.to_str().unwrap());
        for (name, value) in &self.names {
            out = out.replace(&format!("<{name}>"), value);
        }
        out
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
        let words = |from: usize| -> Vec<&str> {
            step[from..].iter().map(|a| a.as_str().unwrap()).collect()
        };
        match s(0) {
            "git" => {
                self.git(s(1), &words(2));
            }
            "set" => {
                let value = self.git(s(2), &words(3)).trim().to_owned();
                self.names.insert(s(1).to_owned(), value);
            }
            "file" => std::fs::write(self.root.join(s(1)), s(2)).unwrap(),
            other => panic!("unknown step {other}"),
        }
        self.tick += 1;
    }
}

/// `body` over the port's effects in `world`'s repository, with `memo`
/// and the listings git runs counted in `runs`: its answer and the
/// failures counted.
fn with_effects<T>(
    world: &World,
    memo: &Memo,
    runs: &Cell<usize>,
    body: impl FnOnce(&mut Effects<'_, '_>, &Rule<'_, StdFs, StdFs, NoRecords>) -> T,
) -> (T, Value) {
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
    let refs = CtxRefs(&ctx);
    let history = [None, None, None, None];
    let mut keys = HostKeys {
        rule: &rule,
        host: &host,
        env: &head_env,
        history: &history,
        refs: &refs,
    };
    let mut process = LocalGit(runs);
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
    let mut fx = Effects {
        runner: &mut runner,
        git_reads: &mut reads,
        keys: &mut keys,
        memo,
    };
    let answer = body(&mut fx, &rule);
    (answer, json!(runner.failed_git_calls()))
}

/// No query here reads dates: the reachable basis and HEAD's tree alone.
struct NoPairs;
impl PairsReader for NoPairs {
    fn pairs(
        &mut self,
        _: &mut OriginRunner<'_>,
        _: &mut dyn Reads,
        _: &[u32],
        _: &[PyStr],
        _: Option<&[u32]>,
    ) -> Result<Option<Vec<(DateTime, PyStr)>>, origin_reach::Error> {
        unreachable!("no query reads dates")
    }
}

/// One query, asked of the port with a memo of its own: `[answer,
/// failed]`.
fn ask(world: &World, query: &[Value]) -> Value {
    let memo = Memo::new();
    let runs = Cell::new(0);
    let repo = cps(world.root.join("repo").to_str().unwrap());
    let literal = |names: &[PyStr]| literal_pathspecs(names, None);
    let (answer, failed) = with_effects(world, &memo, &runs, |fx, rule| {
        let mut pairs = NoPairs;
        let commit = |tag: &Value| tag.as_str().map(|tag| cps(&world.names[tag]));
        if query[0] == "spelled" {
            let mut git = SpellGit {
                runner: &mut *fx.runner,
                reads: &mut *fx.git_reads,
                literal: &literal,
                pairs: &mut pairs,
            };
            let anchor = commit(&query[2]);
            let found = spelled(
                &mut git,
                &repo,
                &text_list(&query[1]),
                Some(&repo),
                anchor.as_deref(),
                None,
            );
            return spelled_answer(&found.unwrap());
        }
        let shas: Vec<PyStr> = query[1]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| commit(s).unwrap())
            .collect();
        let specs = text_list(&query[2]);
        let spell = {
            let mut git = SpellGit {
                runner: &mut *fx.runner,
                reads: &mut *fx.git_reads,
                literal: &literal,
                pairs: &mut pairs,
            };
            spelled(&mut git, &repo, &specs, Some(&repo), Some(&shas[0]), None).unwrap()
        };
        let pathspecs = literal_pathspecs(&spell.names(&specs), None);
        let mut refused = |root: &[u32]| {
            let root = fsencode(root).unwrap();
            discovery_refusal(rule, &root).map(|why| why.is_some())
        };
        let found = literal_floor(
            fx,
            &mut refused,
            Place {
                cwd: &repo,
                toplevel: None,
            },
            &shas,
            &specs,
            &pathspecs,
            &claims_of(&query[3]),
            &spell,
        );
        floor_answer(found.unwrap())
    });
    json!([answer, failed])
}

/// The repository the header's steps make in `scratch`.
fn made(scratch: &Scratch, header: &Value) -> World {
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
        names: BTreeMap::new(),
    };
    for step in header["steps"].as_array().unwrap() {
        world.step(step.as_array().unwrap());
    }
    world
}

#[test]
fn every_query_in_a_local_repository() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    let scratch = Scratch::new("spelling-layout");
    let world = made(&scratch, header);
    for (tag, sha) in header["commits"].as_object().unwrap() {
        assert_eq!(json!(world.names[tag]), *sha, "commit {tag}");
    }
    let mut ledger = Ledger::new("every_query_in_a_local_repository", FILE);
    let queries = &rows[1..];
    assert_eq!(header["queries"].as_u64().unwrap() as usize, queries.len());
    assert!(!queries.is_empty());
    for (at, query) in queries.iter().enumerate() {
        let query = query.as_array().unwrap();
        ledger.case(format!("query/{at}"), || {
            let asked = query[0].as_array().unwrap();
            assert_eq!(ask(&world, asked), json!(query[1..]), "{at}: {asked:?}");
        });
    }
    ledger.finish(queries.len());
}
