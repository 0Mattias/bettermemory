//! What the tests of `repository_history_readers` share with
//! `tests/contract/gen_repository_history_readers.py`: a case's tree in
//! memory, a `RepositoryHistory` over the real object reader with git
//! unavailable, and each step asked through `TallyHistory`.

#![allow(dead_code)]

use bettermemory_core::fsdata::{Flavour, MemFs};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitobjects::files::reader::Fault;
use bettermemory_core::gitobjects::files::ObjectReader;
use bettermemory_core::membership::history::TallyHistory;
use bettermemory_core::membership::Error;
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::repository_history::{Done, GitRun, RepositoryHistory};
use bettermemory_core::repository_history_readers::{ReaderDeclined, TallyRaised};
use bettermemory_core::unicode::cps;
use serde_json::{json, Value};

use super::cps_of;

/// The caller's error type in these tests: the reader declined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declined;

impl From<ReaderDeclined> for Declined {
    fn from(_: ReaderDeclined) -> Declined {
        Declined
    }
}

/// The scripted reader of `tests/common/repository_history.rs` raises a
/// class name; through the tally it is that class with an empty text.
impl TallyRaised<Declined> for String {
    fn into_tally(self) -> Error<Declined> {
        let class = match self.as_str() {
            "ValueError" => "ValueError",
            "OSError" => "OSError",
            other => panic!("a scripted raise {other}"),
        };
        Error::Raised(Raised {
            class,
            message: String::new(),
        })
    }
}

/// Git made unavailable: every run answers None, and each is counted
/// and recorded as the generator records it, `[args, stdin]`.
#[derive(Default)]
pub struct NoGit {
    pub runs: usize,
    pub calls: Vec<Value>,
}

impl GitRun for NoGit {
    fn run(
        &mut self,
        args: &[String],
        _git_dir: &str,
        stdin: Option<&[u8]>,
        _timeout: f64,
        _env: &[(String, String)],
        _text: bool,
    ) -> Result<Option<Done>, RunRaised> {
        self.runs += 1;
        let stdin = stdin.map(|s| String::from_utf8(s.to_vec()).expect("ASCII ids"));
        self.calls.push(json!([args, stdin]));
        Ok(None)
    }
    fn log_nonzero_exit(&mut self, _args: &[String], _done: &Done, _at: &str) {
        panic!("git never ran, so it never exited");
    }
}

pub fn facts() -> GitFacts {
    GitFacts {
        release: Some((2, 54)),
        reads_compat: Some(true),
    }
}

pub type Maker<'a> = Box<dyn FnMut(&str) -> Result<ObjectReader<'a, MemFs>, Fault> + 'a>;
pub type History<'a> = RepositoryHistory<ObjectReader<'a, MemFs>, Maker<'a>, NoGit>;

/// `RepositoryHistory(common)` whose reader is made over `fs` in
/// `flavour`, as the caller's factory makes it.
pub fn history<'a>(fs: &'a MemFs, flavour: Flavour, common: &str) -> History<'a> {
    let make: Maker<'a> = Box::new(move |common: &str| {
        Ok(ObjectReader::new(
            fs,
            flavour,
            b"/",
            facts(),
            common.as_bytes(),
        ))
    });
    RepositoryHistory::new(common, make, NoGit::default())
}

/// An argument as the generator writes it: text, or `{"cps": [...]}`.
pub fn arg(v: &Value) -> PyStr {
    match v {
        Value::String(s) => cps(s),
        other => cps_of(&other["cps"]),
    }
}

fn spelled(s: &PyStr) -> Value {
    let text: String = s.iter().map(|&c| char::from_u32(c).unwrap()).collect();
    json!(text)
}

/// An error as the generator spells a raise; a decline as `{"declined":
/// true}`, which the reference never answers.
pub fn error(e: Error<Declined>) -> Value {
    match e {
        Error::Raised(r) => json!({"raise": r.class, "message": r.message}),
        Error::Store(Declined) => json!({"declined": true}),
    }
}

/// One step asked through `TallyHistory`.
pub fn answer(h: &dyn TallyHistory<Declined>, method: &str, a: &Value) -> Value {
    let got = match method {
        "holds" | "holds_objects" => {
            let ids: Vec<PyStr> = a.as_array().unwrap().iter().map(arg).collect();
            let set = if method == "holds" {
                h.holds(&ids)
            } else {
                h.holds_objects(&ids)
            };
            set.map(|s| Value::Array(s.iter().map(spelled).collect()))
        }
        "fingerprint" => h
            .fingerprint(&arg(a))
            .map(|f| f.as_ref().map_or(Value::Null, spelled)),
        "parents" => h
            .parents(&arg(a))
            .map(|p| Value::Array(p.iter().map(spelled).collect())),
        other => panic!("a step {other}"),
    };
    got.unwrap_or_else(error)
}

/// One step asked of the history itself: `blobs`, which no tally
/// question asks, reads `commit`, `tree` and `header` at their defaults.
pub fn blobs(h: &History<'_>, a: &Value) -> Value {
    let commit = arg(a);
    let text: String = commit
        .iter()
        .map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    match h.blobs(&text) {
        Ok(found) => json!(found),
        Err(fault) => error(TallyRaised::<Declined>::into_tally(fault)),
    }
}

/// The common directory of a case: `/m/<c>`, `c` being `g` unless the
/// case names another.
pub fn common_of(case: &Value) -> String {
    format!(
        "/m/{}",
        case.get("c").and_then(Value::as_str).unwrap_or("g")
    )
}

/// Every step of a case over its tree in memory at `/m`, with the git
/// calls made, each `[args, stdin]`.
pub fn run(case: &Value) -> (Vec<Value>, Vec<Value>) {
    let fs = super::gitobjects_reader::mem_tree(case, b"/m");
    let h = history(&fs, Flavour::Posix, &common_of(case));
    let answers = case["s"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| match s[0].as_str().unwrap() {
            "blobs" => blobs(&h, &s[1]),
            method => answer(&h, method, &s[1]),
        })
        .collect();
    (answers, h.with_run(|g| std::mem::take(&mut g.calls)))
}
