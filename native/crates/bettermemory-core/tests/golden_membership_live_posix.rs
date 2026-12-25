//! Every case of `membership_live_posix.jsonl` (POSIX only) against
//! `membership::live::Live` over the host's files, written anew in a
//! temporary directory: the root project file of a view (`Machine::file`,
//! the id `filed_elsewhere` asked the binding of), a declared folder's
//! read (`Machine::declared`) and the checkout token's
//! (`Machine::token_read`).
//!
//! `membership_live_not_posix.rs` records that the fixture has no case
//! elsewhere.

#![cfg(unix)]

mod common;

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use bettermemory_core::fsdata::{Flavour, PyErr, StdFs};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitfile_rule::hostpath::text::Process;
use bettermemory_core::location_reads::Board;
use bettermemory_core::membership::caller::Machine;
use bettermemory_core::membership::live::Live;
use bettermemory_core::membership::Error;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::repository_history::{Done, GitRun};
use bettermemory_core::repository_history_readers::ReaderDeclined;
use bettermemory_core::store::create::system_monotonic;
use bettermemory_core::unicode::cps;
use common::membership_rows::{dec, enc, field, lines, list, name, same};
use common::parity::Ledger;

const FILE: &str = "membership_live_posix.jsonl";

/// No case asks git.
struct NoGit;

impl GitRun for NoGit {
    fn run(
        &mut self,
        _: &[String],
        _: &str,
        _: Option<&[u8]>,
        _: f64,
        _: &[(String, String)],
        _: bool,
    ) -> Result<Option<Done>, RunRaised> {
        panic!("no case asks git")
    }
    fn log_nonzero_exit(&mut self, _: &[String], _: &Done, _: &str) {
        panic!("no case asks git")
    }
}

/// No case's path is relative.
struct NoCwd;

impl Process for NoCwd {
    fn getcwd(&self) -> Result<PyStr, PyErr> {
        panic!("no case's path is relative")
    }
}

#[derive(Debug)]
struct Declined;

impl From<ReaderDeclined> for Declined {
    fn from(_: ReaderDeclined) -> Declined {
        Declined
    }
}

fn live(process: &dyn Process) -> Live<'_, StdFs, NoGit> {
    live_with(process, NoGit)
}

fn live_with<G>(process: &dyn Process, run: G) -> Live<'_, StdFs, G> {
    Live {
        fs: StdFs,
        flavour: Flavour::Posix,
        cwd: b"/".to_vec(),
        git: GitFacts {
            release: None,
            reads_compat: None,
        },
        run: RefCell::new(run),
        process,
        darwin: cfg!(target_os = "macos"),
        tokens: Board::new(Arc::new(system_monotonic)),
        folders: Board::new(Arc::new(system_monotonic)),
        pause: Arc::new(|_| {}),
        declined: Cell::new(false),
    }
}

/// `text` with the root for a leading `<R>`.
fn spelled(root: &str, text: &PyValue) -> PyStr {
    let text = dec(text);
    let PyValue::Str(t) = &text else {
        panic!("a text")
    };
    let mark = cps("<R>");
    match t.strip_prefix(mark.as_slice()) {
        Some(rest) => [cps(root).as_slice(), rest].concat(),
        None => t.clone(),
    }
}

/// A spelling with `<R>` for the root it is under.
fn marked(root: &str, spelling: &[u32]) -> PyValue {
    let at = cps(root);
    let under = spelling
        .strip_prefix(at.as_slice())
        .filter(|rest| rest.first().is_none_or(|&c| c == u32::from(b'/')));
    PyValue::Str(match under {
        Some(rest) => [cps("<R>").as_slice(), rest].concat(),
        None => spelling.to_vec(),
    })
}

fn build(root: &str, tree: &PyValue) {
    for entry in list(tree) {
        let entry = list(entry);
        let path = name(&entry[0]).replace("<R>", root);
        let path = Path::new(&path);
        fs::create_dir_all(path.parent().expect("under the root")).expect("the parent");
        match name(&entry[1]).as_str() {
            "dir" => fs::create_dir_all(path).expect("a folder"),
            "file" => fs::write(path, name(&entry[2])).expect("a file"),
            "padded" => fs::write(path, name(&entry[2]) + &"#".repeat(64 * 1024)).expect("a file"),
            "link" => std::os::unix::fs::symlink(name(&entry[2]), path).expect("a link"),
            other => panic!("unknown entry {other}"),
        }
    }
}

fn file_case(root: &str, case: &PyValue) -> (PyValue, PyValue) {
    build(root, field(case, "tree"));
    let process = NoCwd;
    let machine = live(&process);
    let got = Machine::<Declined>::file(&machine, &spelled(root, field(case, "view")));
    assert!(!machine.declined.get(), "every case's read is ported");
    let asked = match got.expect("no case's read raises") {
        Some(id) => vec![PyValue::Str(id)],
        None => Vec::new(),
    };
    (PyValue::List(asked), field(case, "asked").clone())
}

fn view_case(root: &str, case: &PyValue) -> (PyValue, PyValue) {
    build(root, field(case, "tree"));
    let process = NoCwd;
    let machine = live(&process);
    let batch = Machine::<Declined>::declared(&machine);
    let got = batch(&[spelled(root, field(case, "folder"))]).expect("the batch runs");
    assert!(!machine.declined.get());
    assert_eq!(got.len(), 1);
    let got = match &got[0] {
        Some(spelling) => enc(&marked(root, spelling)),
        None => PyValue::None,
    };
    let want = match field(case, "o") {
        o if o.get("raised").is_some() => PyValue::None,
        spelling => spelling.clone(),
    };
    (got, want)
}

fn damaged_case(root: &str, case: &PyValue) -> (PyValue, PyValue) {
    build(root, field(case, "tree"));
    let process = NoCwd;
    let machine = live(&process);
    let got = Machine::<Declined>::is_damaged(
        &machine,
        &spelled(root, field(case, "entry")),
        *field(case, "repository") == PyValue::Bool(true),
    );
    assert!(!machine.declined.get(), "every case's read is ported");
    (PyValue::Bool(got), field(case, "o").clone())
}

fn token_case(root: &str, case: &PyValue) -> (PyValue, PyValue) {
    let git_dir = Path::new(root).join(".git");
    if case.get("git_dir") != Some(&PyValue::Bool(false)) {
        fs::create_dir_all(git_dir.join("info")).expect("a git directory");
    }
    let path = git_dir.join("info").join("bettermemory");
    match field(case, "file") {
        PyValue::None => {}
        f if name(f) == "dir" => fs::create_dir_all(&path).expect("a directory"),
        f => fs::write(&path, name(f)).expect("a token file"),
    }
    let process = NoCwd;
    let machine = live(&process);
    let got = Machine::<Declined>::token_read(&machine, &cps(git_dir.to_str().expect("UTF-8")))
        .expect("no case's read raises");
    (
        got.map_or(PyValue::None, PyValue::Str),
        field(case, "o").clone(),
    )
}

#[test]
fn membership_live_posix_every_case() {
    let all = lines(FILE);
    let cases = &all[1..];
    assert_eq!(list(field(&all[0], "cases")).len(), cases.len());
    let top = std::env::temp_dir().join(format!("bm-live-{}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    fs::create_dir_all(&top).expect("a scratch folder");
    let top = fs::canonicalize(&top).expect("its real path");
    let mut ledger = Ledger::new("membership_live_posix_every_case", FILE);
    let mut kinds = [0usize; 4];
    for (i, case) in cases.iter().enumerate() {
        let f = name(field(case, "f"));
        let root = top.join(format!("c{i}"));
        fs::create_dir_all(&root).expect("the case's root");
        let root = root.to_str().expect("a UTF-8 path");
        let (got, want) = match f.as_str() {
            "file" => {
                kinds[0] += 1;
                file_case(root, case)
            }
            "view" => {
                kinds[1] += 1;
                view_case(root, case)
            }
            "token_read" => {
                kinds[2] += 1;
                token_case(root, case)
            }
            "damaged" => {
                kinds[3] += 1;
                damaged_case(root, case)
            }
            other => panic!("unknown case kind {other}"),
        };
        let label = format!("case {i} {f}");
        assert!(
            !ledger.differs_fatally(&label, same(&got, &want)),
            "{label}: got {got:?}, want {want:?}"
        );
    }
    let _ = fs::remove_dir_all(&top);
    assert!(kinds.iter().all(|&n| n >= 10), "{kinds:?}");
    ledger.finish(cases.len());
}

/// A git that answers each call with the next of `answers`, and keeps
/// where it was asked and what it was told to log.
struct Told {
    answers: Vec<Done>,
    asked: Vec<(String, Vec<String>)>,
    logged: Vec<String>,
}

impl GitRun for Told {
    fn run(
        &mut self,
        args: &[String],
        git_dir: &str,
        _: Option<&[u8]>,
        _: f64,
        _: &[(String, String)],
        _: bool,
    ) -> Result<Option<Done>, RunRaised> {
        self.asked.push((git_dir.to_owned(), args.to_vec()));
        Ok(Some(self.answers.remove(0)))
    }
    fn log_nonzero_exit(&mut self, _: &[String], _: &Done, at: &str) {
        self.logged.push(at.to_owned());
    }
}

/// The history reader asks git through the machine's runner, one call
/// at a time, and a second reader is lent the same runner.
#[test]
fn the_history_asks_git_through_the_lent_runner() {
    let (a, b) = ("a".repeat(40), "b".repeat(40));
    let done = |returncode: i64| Done {
        returncode,
        stdout: format!("{b}\n").into_bytes(),
        stderr: Vec::new(),
    };
    let process = NoCwd;
    let machine = live_with(
        &process,
        Told {
            answers: vec![done(0), done(1)],
            asked: Vec::new(),
            logged: Vec::new(),
        },
    );
    let ids = [cps(&a), cps(&b)];
    let first = Machine::<Declined>::history(&machine, &cps("/w/r/.git"));
    let got = first.independent(&ids).expect("git answers");
    assert_eq!(got, Some([cps(&b)].into_iter().collect()));
    let second = Machine::<Declined>::history(&machine, &cps("/w/s/.git"));
    assert_eq!(second.independent(&ids).expect("git ran"), None);
    drop((first, second));
    let run = machine.run.borrow();
    let at: Vec<&str> = run.asked.iter().map(|(d, _)| d.as_str()).collect();
    assert_eq!(at, ["/w/r/.git", "/w/s/.git"]);
    assert!(run
        .asked
        .iter()
        .all(|(_, args)| args.ends_with(&[a.clone(), b.clone()])));
    assert_eq!(run.logged, ["/w/s/.git"]);
}

/// A common directory no `str` of this build spells: every question of
/// its reader declines.
#[test]
fn an_unspelled_common_directory_declines() {
    let process = NoCwd;
    let machine = live(&process);
    let reader = Machine::<Declined>::history(&machine, &[u32::from(b'/'), 0xD800]);
    let ids = [cps(&"a".repeat(40)), cps(&"b".repeat(40))];
    assert!(matches!(reader.holds(&ids), Err(Error::Store(Declined))));
    assert!(matches!(
        reader.holds_objects(&ids),
        Err(Error::Store(Declined))
    ));
    assert!(matches!(
        reader.fingerprint(&ids[0]),
        Err(Error::Store(Declined))
    ));
    assert!(matches!(
        reader.parents(&ids[0]),
        Err(Error::Store(Declined))
    ));
    assert!(matches!(
        reader.reachable_among(&ids),
        Err(Error::Store(Declined))
    ));
    assert!(matches!(reader.blobs(&ids[0]), Err(Error::Store(Declined))));
    assert!(matches!(
        reader.independent(&ids),
        Err(Error::Store(Declined))
    ));
}
