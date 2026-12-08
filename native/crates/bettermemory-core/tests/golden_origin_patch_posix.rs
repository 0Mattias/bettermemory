//! `origin_patch_posix.jsonl`: `listed`, `too_large` (asked twice, the
//! second answered by the memo) and `local_patch_window` asking the
//! host's git in a full clone made here by the steps the header records
//! (a deletion, a typechange to a link and back, a gitlink and a rename
//! under `--no-renames`), the memos' keys read from the repository's
//! files through `HostKeys`, each query with the five tallies; and the
//! memo's key over the same clone moving with each of the four paths that
//! decide a listing.
#![cfg(unix)]

mod common;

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
use bettermemory_core::origin_dates::OriginGit;
use bettermemory_core::origin_git::{Context, Counts, OriginRunner, RepositoryFiles};
use bettermemory_core::origin_gitfiles::root::{ConfigMemo, NotADirectorySeen};
use bettermemory_core::origin_patch::{
    listed, local_patch_window, memo_key, too_large, Changes, Effects, Held, HostKeys, Memo,
};
use bettermemory_core::origin_reach::RepositoryReads;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use common::origin_history_located::Scratch;
use common::parity::Ledger;
use serde_json::{json, Map, Value};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{symlink, MetadataExt};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicI64;

const FILE: &str = "origin_patch_posix.jsonl";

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
        match s(0) {
            "git" => {
                let args: Vec<&str> = step[2..].iter().map(|a| a.as_str().unwrap()).collect();
                self.git(s(1), &args);
            }
            "commit" => {
                for (name, text) in step[3].as_object().unwrap() {
                    let file = self.root.join(s(1)).join(name);
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(file, text.as_str().unwrap()).unwrap();
                    self.git(s(1), &["add", "--", name]);
                }
                self.tick += 1;
                self.git(s(1), &["commit", "-qm", s(2)]);
                self.git(s(1), &["tag", s(2)]);
            }
            "write" => std::fs::write(self.root.join(s(1)), s(2)).unwrap(),
            "link" => symlink(self.put(s(2)), self.root.join(s(1))).unwrap(),
            other => panic!("unknown step {other}"),
        }
        self.tick += 1;
    }
}

fn texts(values: impl IntoIterator<Item = PyStr>) -> Value {
    json!(values
        .into_iter()
        .map(|v| to_string(&v).unwrap())
        .collect::<Vec<_>>())
}

fn listing(changes: &Changes, held: &Held) -> Value {
    let mut out = Map::new();
    for (sha, found) in changes {
        let found: Vec<Value> = found
            .iter()
            .map(|c| {
                json!([
                    to_string(&c.path).unwrap(),
                    to_string(&c.status).unwrap(),
                    texts(c.blobs.clone())
                ])
            })
            .collect();
        out.insert(to_string(sha).unwrap(), json!(found));
    }
    let sizes: Map<String, Value> = held
        .iter()
        .map(|(blob, size)| (to_string(blob).unwrap(), json!(size.to_string())))
        .collect();
    json!({ "changes": out, "held": sizes })
}

/// `body` over the port's effects in `world`'s clone, with `memo` and
/// the listings git runs counted in `runs`: its answer and the five tallies.
fn with_effects<T>(
    world: &World,
    memo: &Memo,
    runs: &Cell<usize>,
    body: impl FnOnce(&mut Effects<'_, '_>) -> T,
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
    let answer = body(&mut fx);
    let totals = json!([
        runner.unanswered_git_calls(),
        runner.failed_git_calls(),
        runner.counts().0,
        runner.counts().1,
        runner.unanswered()
    ]);
    (answer, totals)
}

/// One query, asked of the port with a memo of its own: `[answer,
/// totals]`. The second `too_large` is answered by `_READ`: git lists
/// nothing (the root, where none is given, is asked again, as the
/// reference asks it), and each table holds one key.
fn ask(world: &World, query: &[Value]) -> Value {
    let memo = Memo::new();
    let runs = Cell::new(0);
    let cwd = world.root.join(query[1].as_str().unwrap());
    let cwd = cwd.as_os_str().as_bytes();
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
    let (answer, totals) =
        with_effects(world, &memo, &runs, |fx| match query[0].as_str().unwrap() {
            "listed" => {
                let found = listed(fx, top.as_deref().unwrap(), &shas, &specs).unwrap();
                found.map_or(Value::Null, |l| listing(&l.0, &l.1))
            }
            "large" => {
                let first = too_large(fx, Some(cwd), &shas, &specs, top.as_deref()).unwrap();
                let asked = runs.get();
                let again = too_large(fx, Some(cwd), &shas, &specs, top.as_deref()).unwrap();
                assert!(asked > 0, "the first too_large asks git");
                assert_eq!(runs.get(), asked, "the second too_large lists nothing");
                assert_eq!(memo.read_keys().len(), 1, "_READ holds the window");
                assert_eq!(memo.memo_keys().len(), 1, "_MEMO holds the window");
                json!([first, again])
            }
            "window" => {
                let found =
                    local_patch_window(fx, Some(cwd), &shas, &specs, top.as_deref()).unwrap();
                found.map_or(Value::Null, |w| {
                    json!({
                        "stream": to_string(&w.stream).unwrap(),
                        "counted": texts(w.counted),
                        "touched": texts(w.touched),
                        "deleted": texts(w.deleted),
                    })
                })
            }
            other => panic!("unknown query {other}"),
        });
    json!([answer, totals])
}

/// The clone the header's steps make in `scratch`, its tags read.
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
        root: root.clone(),
        env,
        tick: 0,
        tags: BTreeMap::new(),
    };
    for step in header["steps"].as_array().unwrap() {
        world.step(step.as_array().unwrap());
    }
    for tag in world.git("repo", &["tag"]).split_whitespace() {
        let sha = world.git("repo", &["rev-parse", tag]).trim().to_owned();
        world.tags.insert(tag.to_owned(), sha);
    }
    world
}

#[test]
fn every_query_in_a_full_clone() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    let scratch = Scratch::new("origin-patch");
    let world = made(&scratch, header);
    assert_eq!(json!(world.tags), header["tags"]);
    let mut ledger = Ledger::new("every_query_in_a_full_clone", FILE);
    let queries = &rows[1..];
    assert_eq!(header["queries"].as_u64().unwrap() as usize, queries.len());
    assert!(!queries.is_empty());
    for (at, query) in queries.iter().enumerate() {
        let query = query.as_array().unwrap();
        let (asked, expected) = query.split_at(query.len() - 2);
        ledger.case(format!("query/{at}"), || {
            assert_eq!(ask(&world, asked), json!(expected), "{at}: {asked:?}");
        });
    }
    ledger.finish(queries.len());
}

/// `_memo_key` over `HostKeys` reads the stamps of `objects/pack`,
/// `objects/info/alternates`, `config` and `shallow` below the common
/// directory, each in its own place: a pack written (as a fetch writes
/// one), the config rewritten, alternates created and then its target
/// rewritten through a link (the stamp follows links), and a shallow file
/// written each move that path's stamp alone; and a listing asked again
/// after the pack is written asks git again, where before it the memo
/// answers.
#[test]
fn the_memo_key_moves_with_each_path_that_decides_a_listing() {
    let rows = common::jsonl(FILE);
    let scratch = Scratch::new("origin-patch-key");
    let world = made(&scratch, &rows[0]);
    let top = cps(&world.put("<root>/repo"));
    let shas = vec![cps(&world.tags["c2"])];
    let specs = vec![cps("a.txt")];
    let memo = Memo::new();
    let runs = Cell::new(0);
    let key = || {
        with_effects(&world, &memo, &runs, |fx| {
            memo_key(fx.keys, &top, &shas, &specs).expect("a key over the clone")
        })
        .0
    };
    let list = || {
        with_effects(&world, &memo, &runs, |fx| {
            listed(fx, &top, &shas, &specs).unwrap().expect("a listing")
        })
        .0
    };
    let first = key();
    assert_eq!(first.0, cps(&world.put("<root>/repo/.git")));
    assert!(first.1[0].is_some() && first.1[2].is_some(), "{first:?}");
    assert_eq!((first.1[1], first.1[3]), (None, None), "{first:?}");

    let listing = list();
    let asked = runs.get();
    assert!(asked > 0);
    assert_eq!(list(), listing);
    assert_eq!(runs.get(), asked, "the memo answers the same key");

    let moved = |before: &[Option<[i128; 5]>; 4], after: &[Option<[i128; 5]>; 4]| {
        (0..4)
            .filter(|&i| before[i] != after[i])
            .collect::<Vec<_>>()
    };
    let git_dir = world.root.join("repo/.git");
    world.git("repo", &["repack", "-a", "-d", "-q"]);
    let packed = key();
    assert_eq!(moved(&first.1, &packed.1), [0], "a pack written");
    let asked = runs.get();
    assert_eq!(list(), listing);
    assert!(runs.get() > asked, "the listing asks git again");

    world.git("repo", &["config", "fixture.key", "rewritten"]);
    let configured = key();
    assert_eq!(moved(&packed.1, &configured.1), [2], "config rewritten");

    let target = world.root.join("alternates-target");
    std::fs::write(&target, "").unwrap();
    symlink(&target, git_dir.join("objects/info/alternates")).unwrap();
    let alternated = key();
    assert_eq!(moved(&configured.1, &alternated.1), [1], "alternates made");
    std::fs::write(&target, world.put("<root>/elsewhere/objects\n")).unwrap();
    let retargeted = key();
    assert_eq!(
        moved(&alternated.1, &retargeted.1),
        [1],
        "the link's target rewritten"
    );

    std::fs::write(git_dir.join("shallow"), format!("{}\n", world.tags["c1"])).unwrap();
    let shallow = key();
    assert_eq!(moved(&retargeted.1, &shallow.1), [3], "shallow written");
}
