//! The scripted effects `gen_verify_spelling_layout` gives a `spelled` or
//! `floor` row, and the readers of its other kinds: git through a scripted
//! process (`rev-parse --show-toplevel` answers the row's `found`, `cat-file
//! --batch` its `blob`, every other call the next of `g`), the pairs reader
//! and the discovery refusal through closures, every call logged in order.

use bettermemory_core::claims::{Claim, Kind};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::{Flavour, OsError, PyErr};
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
use bettermemory_core::origin_history::{Cut, Guard, Key, AS_STORED_CONFIG, DEVNULL};
use bettermemory_core::origin_patch::{self, Effects, KeyReads, Memo};
use bettermemory_core::origin_reach::{self, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify::weak::{LiteralFloor, Place};
use bettermemory_core::verify_layout::{literal_floor, LayoutError};
use bettermemory_core::verify_spelling::{
    literal_pathspecs, spelled, PairsReader, SpellGit, Spelled,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::AtomicI64;

pub type Log = Rc<RefCell<Vec<Value>>>;

/// Text as a row holds it: a string, or its code points where it holds a
/// surrogate.
pub fn t(text: &[u32]) -> Value {
    match to_string(text) {
        Some(s) => json!(s),
        None => json!(text),
    }
}

pub fn texts<'a>(values: impl IntoIterator<Item = &'a PyStr>) -> Value {
    json!(values.into_iter().map(|v| t(v)).collect::<Vec<_>>())
}

/// A row's text: a string or a code point list.
pub fn text(value: &Value) -> PyStr {
    match value.as_str() {
        Some(s) => cps(s),
        None => super::cps_of(value),
    }
}

pub fn text_list(value: &Value) -> Vec<PyStr> {
    value.as_array().unwrap().iter().map(text).collect()
}

/// A source or a batch's bytes: UTF-8 text, or `{"hex": ...}`.
pub fn bytes_of(value: &Value) -> Vec<u8> {
    match value.as_str() {
        Some(s) => s.as_bytes().to_vec(),
        None => {
            let hex = value["hex"].as_str().unwrap();
            (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect()
        }
    }
}

/// The scripted git.
pub struct Proc {
    pub replies: VecDeque<Value>,
    pub found: Value,
    pub blob: Value,
    pub log: Log,
}

impl GitProcess for Proc {
    fn run(
        &mut self,
        argv: &[PyStr],
        cwd: Option<&[u32]>,
        env: &Env,
        stdin: Option<&[u8]>,
        timeout: f64,
    ) -> Spawned {
        let skip = 1 + PINS.len() + AS_STORED_CONFIG.len();
        let devnull = format!("-O{DEVNULL}");
        let words: Vec<Value> = argv[skip..]
            .iter()
            .map(|a| match to_string(a) {
                Some(word) if word == devnull => json!("-O<devnull>"),
                _ => t(a),
            })
            .collect();
        let cwd = t(cwd.unwrap());
        let exited = |code: i64, out: Vec<u8>| Spawned::Exited {
            returncode: code,
            stdout: out,
            stderr: b"fatal: scripted\n".to_vec(),
        };
        if words == [json!("rev-parse"), json!("--show-toplevel")] {
            self.log.borrow_mut().push(json!(["top", cwd]));
            return match self.found.as_str() {
                Some(found) => exited(0, format!("{found}\n").into_bytes()),
                None => exited(128, Vec::new()),
            };
        }
        let stdin = stdin.unwrap_or_default();
        if words == [json!("cat-file"), json!("--batch")] {
            let mut pinned = serde_json::Map::new();
            for (key, value) in env {
                let key = to_string(key).unwrap();
                if key == "GIT_GRAFT_FILE" || key == "GIT_NO_REPLACE_OBJECTS" {
                    let value = to_string(value).unwrap();
                    let value = if value == DEVNULL {
                        "<devnull>".into()
                    } else {
                        value
                    };
                    pinned.insert(key, json!(value));
                }
            }
            let stdin = String::from_utf8(stdin.to_vec()).unwrap();
            self.log
                .borrow_mut()
                .push(json!(["run", cwd, words, stdin, timeout, pinned]));
            return match self.blob.get("rc") {
                None => Spawned::NotFound(cps("scripted")),
                Some(rc) => exited(rc.as_i64().unwrap(), bytes_of(&self.blob["out"])),
            };
        }
        let stdin = t(&surrogateescape(stdin));
        self.log
            .borrow_mut()
            .push(json!(["g", cwd, words, stdin, timeout, true]));
        match self.replies.pop_front().expect("a scripted reply").as_str() {
            Some(out) => exited(0, out.as_bytes().to_vec()),
            None => exited(128, Vec::new()),
        }
    }
}

pub struct Agree;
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
pub struct Root;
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

/// No memo key: no repository is read at the root.
pub struct NoKeys;
impl KeyReads for NoKeys {
    fn memo_parts(&mut self, _: &[u32]) -> Option<(PyStr, [Option<Stamp>; 4])> {
        None
    }
    fn located_key(&mut self, _: &[u32]) -> Option<Key> {
        unreachable!()
    }
    fn history_guard(&mut self, _: &[u32]) -> Option<Guard> {
        unreachable!()
    }
}

/// The pairs reader's scripted answers.
pub struct Pairs {
    pub replies: VecDeque<Value>,
    pub log: Log,
}

impl PairsReader for Pairs {
    fn pairs(
        &mut self,
        _: &mut OriginRunner<'_>,
        _: &mut dyn Reads,
        cwd: &[u32],
        pathspecs: &[PyStr],
        toplevel: Option<&[u32]>,
    ) -> Result<Option<Vec<(DateTime, PyStr)>>, origin_reach::Error> {
        self.log.borrow_mut().push(json!([
            "pairs",
            t(cwd),
            texts(pathspecs),
            toplevel.map_or(Value::Null, t)
        ]));
        let reply = self.replies.pop_front().expect("a scripted pairs answer");
        Ok(reply.as_array().map(|pairs| {
            pairs
                .iter()
                .map(|p| {
                    let when = DateTime::from_isoformat(&cps(p[0].as_str().unwrap())).unwrap();
                    (when, cps(p[1].as_str().unwrap()))
                })
                .collect()
        }))
    }
}

/// What the scripted discovery refusal answers for `how`.
pub fn refusal(how: &Value) -> Result<bool, Failure> {
    match how.as_str() {
        None => Ok(false),
        Some("refused") => Ok(true),
        Some("ValueError") => Err(Failure::Value),
        Some("PermissionError") => Err(Failure::Os(OsError {
            class: PyErr::Permission,
            errno: Some("EACCES"),
            winerror: None,
        })),
        Some(other) => panic!("unknown refusal {other}"),
    }
}

pub fn spelled_answer(found: &Spelled) -> Value {
    json!({
        "chosen": found
            .chosen
            .iter()
            .map(|(spec, forms)| json!([t(spec), texts(forms)]))
            .collect::<Vec<_>>(),
        "declined": found.declined,
    })
}

pub fn floor_answer(found: Option<LiteralFloor>) -> Value {
    match found {
        None => Value::Null,
        Some(f) => json!({
            "paths": texts(&f.paths),
            "commits": texts(&f.commits),
            "listed": texts(&f.listed),
        }),
    }
}

/// The class a raise of the reference has, from what the port lets out.
pub fn layout_raised(error: LayoutError) -> Value {
    let class = match error {
        LayoutError::Discovery(Failure::Value) => "ValueError",
        LayoutError::Discovery(Failure::Os(e)) => e.class.name(),
        LayoutError::MemoryError => "MemoryError",
        LayoutError::Patch(origin_patch::Error::Reach(origin_reach::Error::Git(
            origin_git::Error::UnicodeEncode,
        ))) => "UnicodeEncodeError",
        other => panic!("not a raise of the reference: {other:?}"),
    };
    json!({ "raise": class })
}

pub fn claims_of(value: &Value) -> Vec<Claim> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|c| Claim {
            kind: match c[0].as_str().unwrap() {
                "literal" => Kind::Literal,
                "symbol" => Kind::Symbol,
                "path" => Kind::Path,
                "absent" => Kind::Absent,
                other => panic!("unknown kind {other}"),
            },
            rel_path: text(&c[1]),
            name: text(&c[2]),
            value: Vec::new(),
        })
        .collect()
}

pub fn spell_of(value: &Value) -> Spelled {
    let chosen: BTreeMap<PyStr, Vec<PyStr>> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| (text(&pair[0]), text_list(&pair[1])))
        .collect();
    Spelled {
        chosen,
        declined: false,
    }
}

/// What a `spelled` or `floor` row asks of the port: `(answer, calls,
/// failed)`. Every scripted reply is read.
pub fn run_row(row: &Value) -> (Value, Value, i64) {
    let log: Log = Rc::default();
    let mut proc = Proc {
        replies: row["g"].as_array().unwrap().iter().cloned().collect(),
        found: row["found"].clone(),
        blob: row.get("blob").cloned().unwrap_or(Value::Null),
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
    let cwd = text(&row["cwd"]);
    let top = (!row["top"].is_null()).then(|| text(&row["top"]));
    let answer = if row["k"] == "spelled" {
        let env_value = row["env"].as_str().map(cps);
        let literal = |names: &[PyStr]| literal_pathspecs(names, env_value.as_deref());
        let mut pairs = Pairs {
            replies: row["pairs"].as_array().unwrap().iter().cloned().collect(),
            log: log.clone(),
        };
        let mut git = SpellGit {
            runner: &mut runner,
            reads: &mut root,
            literal: &literal,
            pairs: &mut pairs,
        };
        let anchor = (!row["anchor"].is_null()).then(|| text(&row["anchor"]));
        let since = row["since"]
            .as_str()
            .map(|s| DateTime::from_isoformat(&cps(s)).unwrap());
        let found = spelled(
            &mut git,
            &cwd,
            &text_list(&row["specs"]),
            top.as_deref(),
            anchor.as_deref(),
            since.as_ref(),
        );
        assert!(pairs.replies.is_empty(), "every pairs answer read");
        match found {
            Ok(found) => spelled_answer(&found),
            Err(origin_reach::Error::Git(origin_git::Error::UnicodeEncode)) => {
                json!({"raise": "UnicodeEncodeError"})
            }
            Err(other) => panic!("not a raise of the reference: {other:?}"),
        }
    } else {
        let memo = Memo::new();
        let mut keys = NoKeys;
        let mut fx = Effects {
            runner: &mut runner,
            git_reads: &mut root,
            keys: &mut keys,
            memo: &memo,
        };
        let refusal_log = log.clone();
        let how = row["refusal"].clone();
        let mut refused = |root: &[u32]| {
            refusal_log.borrow_mut().push(json!(["refusal", t(root)]));
            refusal(&how)
        };
        let spell = spell_of(&row["spell"]);
        let found = literal_floor(
            &mut fx,
            &mut refused,
            Place {
                cwd: &cwd,
                toplevel: top.as_deref(),
            },
            &text_list(&row["shas"]),
            &text_list(&row["specs"]),
            &text_list(&row["pathspecs"]),
            &claims_of(&row["claims"]),
            &spell,
        );
        match found {
            Ok(found) => floor_answer(found),
            Err(e) => layout_raised(e),
        }
    };
    let failed = runner.failed_git_calls();
    drop(runner);
    assert!(proc.replies.is_empty(), "every git reply read");
    let calls = json!(*log.borrow());
    (answer, calls, failed)
}
