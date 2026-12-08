//! `origin_patch.jsonl`: `too_large`, `local_patch_window` and `listed`
//! over git, the root and the memos' key reads scripted as the generator
//! scripts them, each scenario's steps run over one memo of the row's
//! cap, every call compared in order, and the memos' keys compared after
//! the last step.

mod common;

use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{GitProcess, Spawned};
use bettermemory_core::gitconfig::legacy::Stamp;
use bettermemory_core::gitfile_rule::discovery::Reading;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::githead::discovery::Found;
use bettermemory_core::githead::GitDir;
use bettermemory_core::gitsystem::ask::{Env, PINS};
use bettermemory_core::gitsystem::record::surrogateescape;
use bettermemory_core::origin_git::{self, Context, Counts, Files, OriginRunner};
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_gitfiles::Raised;
use bettermemory_core::origin_history::{Cut, Guard, Key, AS_STORED_CONFIG, DEVNULL};
use bettermemory_core::origin_patch::{
    listed, local_patch_window, too_large, Effects, Error, KeyReads, Memo, MAX_PATCH_STREAM_BYTES,
    MEMO_CAP,
};
use bettermemory_core::origin_reach::{self, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use common::parity::Ledger;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::AtomicI64;

const FILE: &str = "origin_patch.jsonl";
const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

type Log = Rc<RefCell<Vec<Value>>>;

/// Text as a row holds it: a string, or its code points where it holds
/// a surrogate.
fn t(text: &[u32]) -> Value {
    match to_string(text) {
        Some(s) => json!(s),
        None => json!(text),
    }
}

/// The scripted git: `rev-parse --show-toplevel` answers the step's
/// `found`; every other call the next answer.
struct Proc {
    replies: VecDeque<Value>,
    found: Value,
    log: Log,
}

impl GitProcess for Proc {
    fn run(
        &mut self,
        argv: &[PyStr],
        _: Option<&[u32]>,
        _: &Env,
        stdin: Option<&[u8]>,
        timeout: f64,
    ) -> Spawned {
        let skip = 1 + PINS.len() + AS_STORED_CONFIG.len();
        let devnull = format!("-O{DEVNULL}");
        let words: Vec<Value> = argv[skip..]
            .iter()
            .map(|a| {
                let word = to_string(a).unwrap();
                json!(if word == devnull {
                    "-O<devnull>".to_owned()
                } else {
                    word
                })
            })
            .collect();
        let exited = |code: i64, out: &str| Spawned::Exited {
            returncode: code,
            stdout: out.as_bytes().to_vec(),
            stderr: b"fatal: scripted\n".to_vec(),
        };
        if words == [json!("rev-parse"), json!("--show-toplevel")] {
            self.log.borrow_mut().push(json!(["top"]));
            return match self.found.as_str() {
                Some(found) => exited(0, &format!("{found}\n")),
                None => exited(128, ""),
            };
        }
        let text = t(&surrogateescape(stdin.unwrap_or_default()));
        self.log
            .borrow_mut()
            .push(json!(["g", words, text, timeout, true]));
        match self.replies.pop_front().expect("a scripted reply").as_str() {
            Some(out) => exited(0, out),
            None => exited(128, ""),
        }
    }
}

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

/// The reads `repo_toplevel` makes beside git: the root resolves to
/// itself.
struct Root;
impl Reads for Root {
    fn flavour(&self) -> Flavour {
        Flavour::Posix
    }
    fn find_gitdir(&mut self, _: &[u8]) -> Option<Found> {
        unreachable!()
    }
    fn head_sha(&mut self, _: &GitDir) -> Option<String> {
        unreachable!()
    }
    fn config_moves_worktree(&mut self, _: &GitDir) -> Result<bool, origin_reach::Error> {
        unreachable!()
    }
    fn machine_config_dies(&mut self, _: &[u8]) -> Result<bool, origin_reach::Error> {
        unreachable!()
    }
    fn spelled_as_git(&mut self, _: &[u8]) -> Result<Option<Vec<u8>>, origin_reach::Error> {
        unreachable!()
    }
    fn resolve(&mut self, path: &[u8]) -> Result<Vec<u8>, Unresolved> {
        Ok(path.to_vec())
    }
    fn cuts(&mut self, _: &[u8]) -> Result<Option<Cut>, origin_reach::Error> {
        unreachable!()
    }
}

fn stamp_of(n: &Value) -> Option<Stamp> {
    n.as_i64().map(|n| [i128::from(n), 0, 0, 0, 0])
}

fn guard_of(n: i64) -> Guard {
    let mut stamps = [None; 5];
    stamps[0] = Some([i128::from(n), 0, 0, 0, 0]);
    (stamps, [None, None, None, None])
}

/// The key reads a step's `keys` script.
struct Keys {
    leaves: Value,
    log: Log,
}

impl KeyReads for Keys {
    fn memo_parts(&mut self, _: &[u32]) -> Option<(PyStr, [Option<Stamp>; 4])> {
        self.log.borrow_mut().push(json!(["memo"]));
        let memo = self.leaves["memo"].as_object()?;
        let stamps = memo["stamps"].as_array().unwrap();
        if stamps.iter().any(Value::is_string) {
            return None;
        }
        let mut out = [None; 4];
        for (slot, value) in out.iter_mut().zip(stamps) {
            *slot = stamp_of(value);
        }
        Some((cps(memo["dir"].as_str().unwrap()), out))
    }
    fn located_key(&mut self, _: &[u32]) -> Option<Key> {
        self.log.borrow_mut().push(json!(["located"]));
        let pair = self.leaves["located"].as_array()?;
        Some((
            cps(pair[0].as_str().unwrap()),
            cps(pair[1].as_str().unwrap()),
        ))
    }
    fn history_guard(&mut self, root: &[u32]) -> Option<Guard> {
        self.log.borrow_mut().push(json!(["guard", t(root)]));
        self.leaves["guard"].as_i64().map(guard_of)
    }
}

fn raised(error: Error) -> Value {
    let class = match error {
        Error::BlobNotAscii
        | Error::Reach(origin_reach::Error::Unquote(Raised::UnicodeEncodeError)) => {
            "UnicodeEncodeError"
        }
        Error::SizeNotInt | Error::Reach(origin_reach::Error::Unquote(Raised::ValueError)) => {
            "ValueError"
        }
        other => panic!("not a raise of the reference: {other:?}"),
    };
    json!({ "raise": class })
}

fn texts(values: &[PyStr]) -> Value {
    json!(values.iter().map(|v| t(v)).collect::<Vec<_>>())
}

/// One step over `memo`: `(answer, calls)`.
fn ask(step: &Value, header: &Value, memo: &Memo) -> (Value, Value) {
    let log: Log = Rc::default();
    let replies = step["g"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| match g.get("ref") {
            Some(name) => header["texts"][name.as_str().unwrap()].clone(),
            None => g.clone(),
        })
        .collect();
    let mut proc = Proc {
        replies,
        found: step["found"].clone(),
        log: log.clone(),
    };
    let mut keys = Keys {
        leaves: step["keys"].clone(),
        log: log.clone(),
    };
    let (scope, global, env) = (Scope::default(), AtomicI64::new(0), Env::new());
    let (mut seen, mut counts, mut files) = (NotADirectorySeen::new(), Counts::default(), Agree);
    let mut runner = OriginRunner::new(
        Context {
            flavour: Flavour::Posix,
            scope: &scope,
            clock: &|| 0.,
            env: &env,
            global_unanswered: &global,
            first_not_a_directory: &mut seen,
        },
        &mut proc,
        &mut files,
        &mut counts,
    );
    let mut root = Root;
    let mut fx = Effects {
        runner: &mut runner,
        git_reads: &mut root,
        keys: &mut keys,
        memo,
    };
    let shas: Vec<PyStr> = step["shas"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|pair| {
            let sha = cps(pair[0].as_str().unwrap());
            std::iter::repeat_n(sha, pair[1].as_u64().unwrap() as usize)
        })
        .collect();
    let specs: Vec<PyStr> = step["specs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| cps(s.as_str().unwrap()))
        .collect();
    let cwd = step["cwd"].as_str().map(|c| c.as_bytes().to_vec());
    let top = step["top"].as_str().map(cps);
    let answer = match step["f"].as_str().unwrap() {
        "large" => match too_large(&mut fx, cwd.as_deref(), &shas, &specs, top.as_deref()) {
            Ok(over) => json!(over),
            Err(e) => raised(e),
        },
        "window" => {
            match local_patch_window(&mut fx, cwd.as_deref(), &shas, &specs, top.as_deref()) {
                Ok(None) => Value::Null,
                Ok(Some(w)) => json!({
                    "stream": t(&w.stream),
                    "counted": texts(&w.counted.into_iter().collect::<Vec<_>>()),
                    "touched": texts(&w.touched.into_iter().collect::<Vec<_>>()),
                    "deleted": texts(&w.deleted.into_iter().collect::<Vec<_>>()),
                }),
                Err(e) => raised(e),
            }
        }
        "listed" => match listed(&mut fx, top.as_deref().unwrap(), &shas, &specs) {
            Ok(None) => Value::Null,
            Ok(Some(found)) => listing(&found.0, &found.1),
            Err(e) => raised(e),
        },
        other => panic!("unknown step {other}"),
    };
    drop(runner);
    assert!(proc.replies.is_empty(), "every reply read");
    let calls = json!(*log.borrow());
    (answer, calls)
}

/// `_listing`: the changes per commit and the sizes held, as decimal text.
pub fn listing(
    changes: &bettermemory_core::origin_patch::Changes,
    held: &bettermemory_core::origin_patch::Held,
) -> Value {
    let mut out = Map::new();
    for (sha, found) in changes {
        let found: Vec<Value> = found
            .iter()
            .map(|c| json!([t(&c.path), t(&c.status), texts(&c.blobs)]))
            .collect();
        out.insert(to_string(sha).unwrap(), json!(found));
    }
    let sizes: Map<String, Value> = held
        .iter()
        .map(|(blob, size)| (to_string(blob).unwrap(), json!(size.to_string())))
        .collect();
    json!({ "changes": out, "held": sizes })
}

fn memo_keys(memo: &Memo) -> Value {
    let stamps = |s: &[Option<Stamp>; 4]| {
        json!(s.iter().map(|s| s.map(|s| s[0] as i64)).collect::<Vec<_>>())
    };
    json!(memo
        .memo_keys()
        .iter()
        .map(|(dir, s, shas, specs)| json!([t(dir), stamps(s), texts(shas), texts(specs)]))
        .collect::<Vec<_>>())
}

fn read_keys(memo: &Memo) -> Value {
    json!(memo
        .read_keys()
        .iter()
        .map(|((root, head), guard, shas, specs)| {
            json!([
                [t(root), t(head)],
                guard.0[0].unwrap()[0] as i64,
                texts(shas),
                texts(specs)
            ])
        })
        .collect::<Vec<_>>())
}

fn digest(value: &Value) -> String {
    common::hex(&Sha256::digest(
        serde_json::to_string(value).unwrap().as_bytes(),
    ))
}

fn summary(keys: &Value) -> Value {
    let keys = keys.as_array().unwrap();
    json!({
        "count": keys.len(),
        "first": keys[0],
        "last": keys[keys.len() - 1],
        "digest": digest(&json!(keys)),
    })
}

/// `gen_origin_patch.cap_step(n)`.
fn cap_step(header: &Value, n: usize) -> Value {
    json!({
        "f": "large", "cwd": "w", "shas": [[A, 1]], "specs": [format!("p{n}")],
        "top": "top", "found": null,
        "keys": {
            "memo": {"dir": format!("c{n}"), "stamps": [n, null, null, null]},
            "located": ["R", "H"], "guard": n,
        },
        "g": [header["texts"]["WINDOW"], header["texts"]["HELD"]],
    })
}

#[test]
fn every_step_of_every_scenario() {
    let rows = common::jsonl(FILE);
    let header = &rows[0];
    assert_eq!(header["max"], json!(MAX_PATCH_STREAM_BYTES as u64));
    assert_eq!(header["cap"], json!(MEMO_CAP));
    assert_eq!(header["rows"].as_u64().unwrap() as usize, rows.len() - 1);
    let mut ledger = Ledger::new("every_step_of_every_scenario", FILE);
    let mut cases = 0;
    for row in &rows[1..] {
        let label = row["label"].as_str().unwrap();
        let cap = row["cap"].as_u64().map_or(MEMO_CAP, |c| c as usize);
        let memo = Memo::with_cap(cap);
        if let Some(sweep) = row.get("sweep") {
            cases += 1;
            ledger.case(format!("{label}/sweep"), || {
                let count = sweep["count"].as_u64().unwrap() as usize;
                let done: Vec<Value> = (0..count)
                    .map(|n| {
                        let (r, c) = ask(&cap_step(header, n), header, &memo);
                        json!([r, c])
                    })
                    .collect();
                assert_eq!(digest(&json!(done)), sweep["digest"].as_str().unwrap());
            });
        }
        for (at, step) in row["steps"].as_array().unwrap().iter().enumerate() {
            cases += 1;
            ledger.case(format!("{label}/{at}"), || {
                let (answer, calls) = ask(step, header, &memo);
                assert_eq!(answer, step["r"], "{label}/{at}: answer");
                assert_eq!(calls, step["c"], "{label}/{at}: calls");
            });
        }
        cases += 1;
        ledger.case(format!("{label}/keys"), || {
            let (memo_now, read_now) = (memo_keys(&memo), read_keys(&memo));
            if row.get("sweep").is_some() {
                assert_eq!(summary(&memo_now), row["memo"], "{label}: memo");
                assert_eq!(summary(&read_now), row["read"], "{label}: read");
            } else {
                assert_eq!(memo_now, row["memo"], "{label}: memo");
                assert_eq!(read_now, row["read"], "{label}: read");
            }
        });
    }
    assert!(cases > 0);
    ledger.finish(cases);
}
