//! `drift_git_posix.jsonl`: the count leg's git over the host
//! (`drift_host::HostCountGit`) asking the host's git in the repositories
//! the header's steps make (a full clone with a deletion, a `--depth 2`
//! clone over `file://`, a folder outside any repository): each of the
//! eight reads `verify.py` binds by import, called through the git a hit
//! is given under its scope, and whole resolutions through
//! `HostResolver` (`verify.resolve_hit_drift`), each with the five
//! tallies of the one shared runner. No read keeps an error here.
#![cfg(unix)]

mod common;

use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::drift_host::{
    HostCountGit, HostParts, HostResolver, HostWalk, PathInputs, RunnerParts, ScopedCountGit,
};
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
use bettermemory_core::origin_dates::memo::Timestamps;
use bettermemory_core::origin_dates::OriginGit;
use bettermemory_core::origin_git::{Counts, RepositoryFiles};
use bettermemory_core::origin_gitfiles::root::{ConfigMemo, NotADirectorySeen};
use bettermemory_core::origin_history::{author_dates, clear_timestamps_memo, Unwalked, Walked};
use bettermemory_core::origin_patch::clear_memo;
use bettermemory_core::origin_reach::RepositoryReads;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::response_drift::{Asked, HitArgs, Resolve};
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify::literal_lines::LiteralReader;
use bettermemory_core::verify::weak::Place;
use bettermemory_core::verify_candidates::scan::UserHome;
use common::origin_history_located::Scratch;
use common::parity::Ledger;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicI64;
use std::sync::Arc;

const FILE: &str = "drift_git_posix.jsonl";

/// `gen_origin_gitfiles_attrs.RELEASE`, which the generator pins.
const GIT: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

type Live<'c, 'u, 'w, 'r> = HostCountGit<'c, 'u, 'w, 'r, StdFs, StdFs, NoRecords, StdFs>;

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

pub struct World {
    pub root: std::path::PathBuf,
    pub env: Env,
    tick: u32,
    pub tags: BTreeMap<String, String>,
}

impl World {
    pub fn put(&self, text: &str) -> String {
        text.replace("<root>", self.root.to_str().unwrap())
    }

    fn git(&self, at: &str, args: &[&str], extra: &[(&str, &str)]) -> String {
        let stamp = format!("2001-02-03T04:05:{:02}Z", self.tick);
        let done = Command::new("git")
            .current_dir(self.root.join(at))
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (os(k), os(v))))
            .env("GIT_AUTHOR_DATE", &stamp)
            .env("GIT_COMMITTER_DATE", &stamp)
            .envs(extra.iter().copied())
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
        match s(0) {
            "git" => {
                let args: Vec<&str> = step[2..].iter().map(|a| a.as_str().unwrap()).collect();
                self.git(s(1), &args, &[]);
            }
            "commit" => {
                for (name, text) in step[3].as_object().unwrap() {
                    let file = self.root.join(s(1)).join(name);
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(file, text.as_str().unwrap()).unwrap();
                    self.git(s(1), &["add", "--", name], &[]);
                }
                self.git(s(1), &["commit", "-qm", s(2)], &[]);
                self.git(s(1), &["tag", s(2)], &[]);
            }
            "rm" => {
                self.git(s(1), &["rm", "-q", s(3)], &[]);
                self.git(s(1), &["commit", "-qm", s(2)], &[]);
                self.git(s(1), &["tag", s(2)], &[]);
            }
            "clone" => {
                let url = format!("file://{}", self.root.join(s(2)).to_str().unwrap());
                let args = ["clone", "-q", "--depth", s(1), &url, s(3)];
                self.git(".", &args, &[("GIT_ALLOW_PROTOCOL", "file")]);
            }
            "dir" => std::fs::create_dir(self.root.join(s(1))).unwrap(),
            other => panic!("unknown step {other}"),
        }
        self.tick += 1;
    }
}

/// The repositories the header's steps make in `scratch`, their tags read.
pub fn made(scratch: &Scratch, header: &Value) -> World {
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
    for step in header["steps"].as_array().unwrap() {
        world.step(step.as_array().unwrap());
    }
    for tag in world.git("repo", &["tag"], &[]).split_whitespace() {
        let sha = world
            .git("repo", &["rev-parse", tag], &[])
            .trim()
            .to_owned();
        world.tags.insert(tag.to_owned(), sha);
    }
    world
}

fn texts<'a>(values: impl IntoIterator<Item = &'a PyStr>) -> Value {
    json!(values
        .into_iter()
        .map(|v| to_string(v).unwrap())
        .collect::<Vec<_>>())
}

fn date(value: &DateTime) -> Value {
    json!(value.isoformat())
}

/// `body` over the host's count git and walk in `world`, both over one
/// shared runner whose environment holds `GIT_LITERAL_PATHSPECS` where
/// `literal`; every memo cleared before and after. Answers the body's
/// answer and the five tallies after it.
pub fn with_host(
    world: &World,
    literal: bool,
    body: impl FnOnce(&Live<'_, '_, '_, '_>, HostWalk<'_, '_>) -> Value,
) -> (Value, Value) {
    clear_memo();
    clear_timestamps_memo();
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
    let mut env = world.env.clone();
    if literal {
        env.push((cps("GIT_LITERAL_PATHSPECS"), cps("1")));
    }
    let mut process = LocalGit;
    let mut seen = NotADirectorySeen::new();
    let mut counts = Counts::default();
    let global = AtomicI64::new(0);
    let parts = RunnerParts {
        flavour: Flavour::Posix,
        clock: &|| 0.,
        env: &env,
        global_unanswered: &global,
        first_not_a_directory: &mut seen,
        process: &mut process,
        files: &mut files,
        counts: &mut counts,
    };
    let walk = HostWalk::new(parts, &mut reads);
    let shared = walk.shared().clone();
    let path_host = PathHost {
        nt: false,
        cwd: Ok(cps(root)),
    };
    let home = cps(&world.put("<root>/home"));
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let git = HostCountGit::new(
        &shared,
        HostParts {
            rule: &rule,
            host: &host,
            env: &head_env,
            history: &history,
            refs: &refs,
        },
        PathInputs {
            host: &path_host,
            home: Some(&home),
            lookup: &mut lookup,
        },
    );
    let answer = body(&git, walk);
    assert!(!git.kept(), "no read keeps an error here");
    let totals = shared.borrow_mut().run(&Scope::default(), |runner, _| {
        json!([
            runner.unanswered_git_calls(),
            runner.failed_git_calls(),
            runner.counts().0,
            runner.counts().1,
            runner.unanswered()
        ])
    });
    clear_memo();
    clear_timestamps_memo();
    (answer, totals)
}

fn ask(world: &World, row: &Value) -> Value {
    let kind = row["k"].as_str().unwrap();
    let cwd = cps(&world
        .root
        .join(row["cwd"].as_str().unwrap())
        .to_string_lossy());
    let top = row["top"].as_str().map(|t| cps(&world.put(t)));
    let mut shas = Vec::new();
    for pair in row["shas"].as_array().unwrap() {
        let name = pair[0].as_str().unwrap();
        let sha = world.tags.get(name).map_or(name, String::as_str);
        shas.extend(std::iter::repeat_n(
            cps(sha),
            pair[1].as_u64().unwrap() as usize,
        ));
    }
    let specs: Vec<PyStr> = row["specs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| cps(&world.put(s.as_str().unwrap())))
        .collect();
    let at = Place {
        cwd: &cwd,
        toplevel: top.as_deref(),
    };
    let literal = row["literal"].as_bool().unwrap_or(false);
    let (answer, totals) = with_host(world, literal, |git, walk| {
        let scope = Scope::default();
        if kind == "hit" {
            return hit(world, row, git, walk, at, &specs);
        }
        let g = git.under(&scope);
        let answer = match kind {
            "toplevel" => json!(g.repo_toplevel(&cwd).map(|t| to_string(&t).unwrap())),
            "specs" => json!(g.resolve_repo_pathspecs(at, &specs).map(|s| texts(&s))),
            "dates" => json!(g
                .commit_author_timestamps_touching_pathspecs(at, &specs)
                .map(|d| d.iter().map(date).collect::<Vec<_>>())),
            "pairs" => json!(g
                .commit_author_sha_pairs_touching_pathspecs(at, &specs)
                .map(|p| p
                    .iter()
                    .map(|(d, sha)| json!([date(d), to_string(sha).unwrap()]))
                    .collect::<Vec<_>>())),
            "history" => json!(g.paths_in_history(at, &specs)),
            "large" => json!(g.too_large(at, &shas, &specs)),
            "stream" => json!(g
                .commit_patch_stream(at, &shas, &specs)
                .map(|s| to_string(&s).unwrap())),
            "window" => json!(g.local_patch_window(at, &shas, &specs).map(|w| json!({
                "stream": to_string(&w.stream).unwrap(),
                "counted": texts(&w.counted),
                "touched": texts(&w.touched),
                "deleted": texts(&w.deleted),
            }))),
            other => panic!("unknown kind {other}"),
        };
        assert!(!g.deadline(), "no deadline under the unbound scope");
        answer
    });
    json!({"r": answer, "t": totals})
}

/// `verify.resolve_hit_drift` through `HostResolver`, the pass's whole
/// history the row's dates.
fn hit(
    world: &World,
    row: &Value,
    git: &Live<'_, '_, '_, '_>,
    walk: HostWalk<'_, '_>,
    at: Place<'_>,
    anchors: &[PyStr],
) -> Value {
    let lit = LiteralReader::default();
    let literal = |names: &[PyStr]| git.literal_pathspecs(names);
    let mut unwalked = Unwalked::new();
    let mut resolver = HostResolver {
        git,
        literal_pathspecs: &literal,
        lit: &lit,
        unwalked: &mut unwalked,
        walk,
    };
    let head = row["head"].as_str().map(|h| cps(&world.tags[h]));
    let located = at.toplevel.zip(head).map(|(t, h)| (t.to_vec(), h));
    let since = DateTime::from_isoformat(&cps(row["since"].as_str().unwrap())).unwrap();
    let seconds: Vec<i128> = row["dates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| i128::from(d.as_i64().unwrap()))
        .collect();
    let scope = Scope::default();
    let args = HitArgs {
        asked: Asked::Hit,
        cwd: at.cwd,
        located: located.as_ref(),
        anchors,
        claims: &[],
        since: &since,
        verified_head: None,
        scope: &scope,
    };
    let mut timestamps =
        || -> Result<Timestamps, ()> { Ok(Timestamps::Dates(Arc::new(author_dates(&seconds)))) };
    let resolved = Resolve::<()>::resolve(&mut resolver, args, &mut Walked::new(), &mut timestamps);
    match resolved.expect("the resolution answers") {
        None => Value::Null,
        Some(Err(why)) => json!(["unread", why.value()]),
        Some(Ok(r)) => json!([r.count, r.basis, r.claims_checked, texts(&r.claims_drifted)]),
    }
}

#[test]
fn every_read_and_hit_over_the_host() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    let scratch = Scratch::new("drift-git");
    let world = made(&scratch, header);
    assert_eq!(json!(world.tags), header["tags"]);
    let body = &rows[1..];
    let hits = body.iter().filter(|r| r["k"] == "hit").count();
    assert_eq!(header["hits"].as_u64().unwrap() as usize, hits);
    assert_eq!(
        header["queries"].as_u64().unwrap() as usize,
        body.len() - hits
    );
    assert!(hits > 0 && body.len() > hits);
    let mut ledger = Ledger::new("every_read_and_hit_over_the_host", FILE);
    for (n, row) in body.iter().enumerate() {
        ledger.case(format!("{}/{n}", row["k"].as_str().unwrap()), || {
            let got = ask(&world, row);
            let root = world.root.to_str().unwrap();
            let carried: Value =
                serde_json::from_str(&got["r"].to_string().replace(root, "<root>")).unwrap();
            assert_eq!(carried, row["r"], "{n}: {row}");
            assert_eq!(got["t"], row["t"], "{n}: tallies of {row}");
        });
    }
    ledger.finish(body.len());
}
