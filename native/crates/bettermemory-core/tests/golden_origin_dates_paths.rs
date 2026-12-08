//! Every row of `origin_dates_paths.jsonl` against `origin_dates::paths`:
//! the three pathspec readers, `hold_shallow`, `shallow_held`,
//! `checked_cut`, `touching_records` and `dated_sha`, over the real
//! `OriginRunner` whose processes answer the row's script, and scripted
//! files. Every row checks the answer, the calls in order (processes and
//! file reads in one list) and the runner's five tallies.

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{GitProcess, Spawned};
use bettermemory_core::gitfile_rule::discovery::Reading;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::githead::discovery::Found;
use bettermemory_core::githead::GitDir;
use bettermemory_core::gitsystem::ask::{Env, PINS};
use bettermemory_core::gitsystem::record::surrogateescape;
use bettermemory_core::origin_dates::paths::{self as p, Asks, ShallowFiles};
use bettermemory_core::origin_dates::OriginGit;
use bettermemory_core::origin_git::{self, Context, Counts, Files, OriginRunner};
use bettermemory_core::origin_gitfiles::facts::{Held, HoldFault};
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_history::{Cut, Key, TimestampsMemo, AS_STORED_CONFIG, DEVNULL};
use bettermemory_core::origin_reach::{Error, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use common::origin_dates::{cut, spell, text};
use common::{assert_count, jsonl};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::AtomicI64;
use std::sync::Arc;

#[derive(Default)]
struct State {
    queues: std::collections::BTreeMap<String, VecDeque<Value>>,
    calls: Vec<Value>,
}

#[derive(Clone)]
struct Script(Rc<RefCell<State>>);

impl Script {
    fn new(row: &Value) -> Script {
        let mut state = State::default();
        for kind in ["git", "shallow", "cuts", "hold", "dirs", "files", "located"] {
            let queue = row
                .get(kind)
                .and_then(Value::as_array)
                .map(|a| a.iter().cloned().collect())
                .unwrap_or_default();
            state.queues.insert(kind.into(), queue);
        }
        Script(Rc::new(RefCell::new(state)))
    }
    fn next(&self, kind: &str) -> Value {
        let mut s = self.0.borrow_mut();
        s.queues.get_mut(kind).unwrap().pop_front().expect(kind)
    }
    fn call(&self, call: Value) {
        self.0.borrow_mut().calls.push(call);
    }
    fn spent(&self) -> bool {
        self.0.borrow().queues.values().all(VecDeque::is_empty)
    }
}

fn bytes_text(b: &[u8]) -> Value {
    spell(&surrogateescape(b))
}

fn pair(v: &Value) -> Option<(PyStr, PyStr)> {
    v.as_array().map(|p| (text(&p[0]), text(&p[1])))
}

impl GitProcess for Script {
    fn run(
        &mut self,
        argv: &[PyStr],
        cwd: Option<&[u32]>,
        _: &Env,
        stdin: Option<&[u8]>,
        timeout: f64,
    ) -> Spawned {
        let skip = 1 + PINS.len() + AS_STORED_CONFIG.len();
        // The null device is spelled `-O<devnull>`, as the generator spells it.
        let null = cps(&format!("-O{DEVNULL}"));
        let words: Vec<Value> = argv[skip..]
            .iter()
            .map(|a| match a {
                a if *a == null => json!("-O<devnull>"),
                a => spell(a),
            })
            .collect();
        self.call(json!([
            "git",
            words,
            stdin.map(bytes_text),
            timeout,
            cwd.map(spell)
        ]));
        match self.next("git") {
            Value::String(s) if s == "T" => Spawned::TimedOut,
            Value::String(s) if s == "M" => Spawned::NotFound(text(&json!("no executable"))),
            reply => Spawned::Exited {
                returncode: reply[0].as_i64().unwrap(),
                stdout: bettermemory_core::gitfile_rule::follow::fsencode(&text(&reply[1]))
                    .unwrap(),
                stderr: Vec::new(),
            },
        }
    }
}

/// Membership refuses nothing and agrees with every root.
struct Agree;
impl Files for Agree {
    fn reading(&mut self, _: &[u8]) -> Result<Option<Reading>, origin_git::Error> {
        Ok(None)
    }
    fn stat_dir(&self, _: &[u8]) -> Result<bool, Failure> {
        Ok(true)
    }
    fn refused_root(&mut self, _: &[u8]) -> Result<(Option<Vec<u8>>, bool), origin_git::Error> {
        unreachable!()
    }
    fn agrees(&mut self, _: &[u8], _: &[u8]) -> Result<bool, origin_git::Error> {
        Ok(true)
    }
    fn resolve(&mut self, _: &[u8]) -> Result<Vec<u8>, Unresolved> {
        unreachable!()
    }
}

/// `toplevel_and_head_from_files` answering the row's pairs; a root
/// resolves to itself.
struct ScriptReads(Script, Option<(PyStr, PyStr)>);
impl Reads for ScriptReads {
    fn flavour(&self) -> Flavour {
        Flavour::Posix
    }
    fn find_gitdir(&mut self, cwd: &[u8]) -> Option<Found> {
        self.0.call(json!(["files", bytes_text(cwd)]));
        self.1 = pair(&self.0.next("files"));
        let (root, _) = self.1.as_ref()?;
        Some(Found {
            gd: GitDir {
                gitdir: b"G".to_vec(),
                commondir: b"G".to_vec(),
            },
            worktree_root: bettermemory_core::gitfile_rule::follow::fsencode(root).unwrap(),
        })
    }
    fn head_sha(&mut self, _: &GitDir) -> Option<String> {
        self.1.as_ref().map(|(_, head)| to_string(head).unwrap())
    }
    fn config_moves_worktree(&mut self, _: &GitDir) -> Result<bool, Error> {
        Ok(false)
    }
    fn machine_config_dies(&mut self, _: &[u8]) -> Result<bool, Error> {
        Ok(false)
    }
    fn spelled_as_git(&mut self, root: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        Ok(Some(root.to_vec()))
    }
    fn resolve(&mut self, path: &[u8]) -> Result<Vec<u8>, Unresolved> {
        Ok(path.to_vec())
    }
    fn cuts(&mut self, _: &[u8]) -> Result<Option<Cut>, Error> {
        unreachable!()
    }
}

impl ShallowFiles for Script {
    fn shallow_file(&mut self, start: &[u8], walk: bool) -> Result<Option<Vec<u8>>, Failure> {
        self.call(json!(["shallow", bytes_text(start), walk]));
        Ok(self.next("shallow").as_str().map(|s| s.as_bytes().to_vec()))
    }
    fn cuts_in(&mut self, path: &[u8]) -> Result<Option<Cut>, Failure> {
        self.call(json!(["cuts_in", bytes_text(path)]));
        match self.next("cuts") {
            Value::String(v) if v == "V" => Err(Failure::Value),
            Value::Null => Ok(None),
            list => Ok(Some(cut(&list))),
        }
    }
    fn hold_directory(&mut self, path: &[u8], held: &mut Held) -> Result<(), HoldFault> {
        self.call(json!(["hold", bytes_text(path)]));
        match self.next("hold").as_str().unwrap() {
            "ok" => {
                held.insert(path.to_vec(), (1, 2));
                Ok(())
            }
            _ => Err(HoldFault::NotPorted),
        }
    }
    fn directories_held(&mut self, held: &Held) -> bool {
        let keys: Vec<Value> = held.keys().map(|k| bytes_text(k)).collect();
        self.call(json!(["dirs", keys]));
        self.next("dirs").as_bool().unwrap()
    }
    fn located_key(&mut self, cwd: &[u8]) -> Option<Key> {
        self.call(json!(["located", bytes_text(cwd)]));
        pair(&self.next("located"))
    }
}

fn dates(d: &[DateTime]) -> Value {
    json!(d.iter().map(DateTime::isoformat).collect::<Vec<_>>())
}

fn raised<T>(r: Result<T, Error>, ok: impl FnOnce(T) -> Value) -> Value {
    match r {
        Ok(v) => ok(v),
        Err(Error::Files(Failure::Value)) => json!({"raised": "ValueError"}),
        Err(other) => panic!("unexpected {other:?}"),
    }
}

fn held_value(h: &Held) -> Value {
    let map: serde_json::Map<String, Value> = h
        .iter()
        .map(|(k, (m, c))| (String::from_utf8(k.clone()).unwrap(), json!([m, c])))
        .collect();
    Value::Object(map)
}

fn optional(v: &Value) -> Option<PyStr> {
    (!v.is_null()).then(|| text(v))
}

fn run(row: &Value) -> Value {
    let script = Script::new(row);
    let mut memo: TimestampsMemo<()> = TimestampsMemo::new();
    for entry in row
        .get("memo")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let key = (text(&entry[0]), text(&entry[1]));
        assert!(memo.remember(&key, Arc::new(Vec::new()), None, cut(&entry[2])));
    }
    let mut process = script.clone();
    let mut agree = Agree;
    let mut counts = Counts::default();
    let mut seen = NotADirectorySeen::new();
    let (scope, global, env) = (Scope::default(), AtomicI64::new(0), Env::new());
    let mut runner = OriginRunner::new(
        Context {
            flavour: Flavour::Posix,
            scope: &scope,
            clock: &|| 0.,
            env: &env,
            global_unanswered: &global,
            first_not_a_directory: &mut seen,
        },
        &mut process,
        &mut agree,
        &mut counts,
    );
    let mut reads = ScriptReads(script.clone(), None);
    let mut files = script.clone();
    let f = row["f"].as_str().unwrap();
    let answer = match f {
        "ts" | "pairs" | "paths" => {
            let specs: Vec<PyStr> = row["specs"].as_array().unwrap().iter().map(text).collect();
            let cwd = row["cwd"].as_str().map(|c| c.as_bytes().to_vec());
            let top = optional(&row["top"]);
            let mut a = Asks {
                runner: &mut runner,
                reads: &mut reads,
                files: &mut files,
                memo: &memo,
            };
            let (cwd, top) = (cwd.as_deref(), top.as_deref());
            match f {
                "ts" => raised(
                    p::commit_author_timestamps_touching_pathspecs(&mut a, cwd, &specs, top),
                    |d| json!(d.map(|d| dates(&d))),
                ),
                "pairs" => raised(
                    p::commit_author_sha_pairs_touching_pathspecs(&mut a, cwd, &specs, top),
                    |d| {
                        json!(d.map(|d| d
                            .iter()
                            .map(|(t, sha)| json!([t.isoformat(), spell(sha)]))
                            .collect::<Vec<_>>()))
                    },
                ),
                _ => raised(p::paths_in_history(&mut a, cwd, &specs, top), |b| json!(b)),
            }
        }
        "hold" => {
            let walk = row["walk"].as_bool().unwrap();
            json!(p::hold_shallow(&mut files, b"R", walk).map(|h| held_value(&h)))
        }
        "held" => {
            let walk = row["walk"].as_bool().unwrap();
            let given: Option<Held> = row["given"].as_array().map(|keys| {
                keys.iter()
                    .map(|k| (k.as_str().unwrap().as_bytes().to_vec(), (1, 2)))
                    .collect()
            });
            match p::shallow_held(&mut files, b"R", &cut(&row["cut"]), given.as_ref(), walk) {
                Ok(b) => json!(b),
                Err(Failure::Value) => json!({"raised": "ValueError"}),
                Err(other) => panic!("unexpected {other:?}"),
            }
        }
        "checked" => raised(p::checked_cut(&mut reads, &mut files, &memo, b"T"), |c| {
            json!(c.map(|c| c.iter().map(|s| spell(s)).collect::<Vec<_>>()))
        }),
        "records" => json!(p::touching_records(&mut runner, &text(&row["raw"])).map(|t| spell(&t))),
        "dated" => {
            json!(p::dated_sha(&text(&row["line"]))
                .map(|(t, sha)| json!([t.isoformat(), spell(&sha)])))
        }
        other => panic!("unknown row {other}"),
    };
    let totals = json!([
        runner.unanswered_git_calls(),
        runner.failed_git_calls(),
        runner.counts().0,
        runner.counts().1,
        runner.unanswered()
    ]);
    drop(runner);
    assert!(script.spent(), "{}: answers left", row["case"]);
    let calls = script.0.borrow().calls.clone();
    json!({"r": answer, "c": calls, "t": totals})
}

#[test]
fn every_row() {
    let rows = jsonl("origin_dates_paths.jsonl");
    let mut checked = 0;
    for row in &rows {
        let got = run(row);
        let label = format!("{} / {}", row["f"], row["case"]);
        assert_eq!(got["r"], row["r"], "{label}: answer");
        assert_eq!(got["c"], row["c"], "{label}: calls");
        assert_eq!(got["t"], row["t"], "{label}: tallies");
        checked += 1;
    }
    assert_count("origin_dates_paths.jsonl", checked, rows.len());
}
