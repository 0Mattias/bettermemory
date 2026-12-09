//! Every row of `history_channel.jsonl` (not gated): a history whose
//! n-th question raises, through `Membership::add_witness`, the views'
//! history readings and `location_answer::answer` over the real
//! `RepositoryHistory`; `reachable_among` (with its `bounded`), `expand`
//! and `independent` of the real `RepositoryHistory` through the
//! `HistoryReader`, `MigrationHistory` and `IndependentReader` impls; and
//! every case of `repository_history_readers.jsonl` asked again through
//! the `HistoryReader` and `AnswerHistory` impls and through
//! `HistoryReader` reached from a `dyn MigrationHistory`. The spelling is
//! `tests/contract/gen_history_channel.py`'s.

mod common;
#[allow(dead_code)]
mod witness;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use bettermemory_core::capture::{Capture, Kind, State};
use bettermemory_core::fsdata::{Flavour, MemFs};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitobjects::files::reader::Fault;
use bettermemory_core::gitobjects::files::ObjectReader;
use bettermemory_core::location_answer::{self as la, AnswerHistory, HistoryRaised};
use bettermemory_core::location_git::Reach;
use bettermemory_core::location_reads::{Board, Clock};
use bettermemory_core::membership::Error;
use bettermemory_core::membership_migrate::MigrationHistory;
use bettermemory_core::membership_records::records::{HistoryReader, IndependentReader};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::repository_history::{Done, GitRun, RepositoryHistory};
use bettermemory_core::repository_history_readers::ReaderDeclined;
use bettermemory_core::unicode::{cps, to_string};
use common::history_channel::{Asked, Raise, Raising, Thrown};
use common::membership_core::{model, tables_of, tables_sha};
use common::membership_rows::{field, lines, list, name, same};
use common::membership_views::Run;
use common::membership_writes::histories;
use common::parity::Ledger;
use common::repository_history_readers::{self as rhr, facts, Declined, NoGit};
use serde_json::{json, Value};

const FILE: &str = "history_channel.jsonl";

fn check(ledger: &mut Ledger, label: &str, got: &PyValue, want: &PyValue, total: &mut usize) {
    *total += 1;
    assert!(
        !ledger.differs_fatally(label, same(got, want)),
        "{label}: got {got:?}, want {want:?}"
    );
}

/// A `witness` row: the sequence replayed over the recording store with
/// the header's histories made anew, and the questions its history was
/// asked.
fn witness(ledger: &mut Ledger, header: &PyValue, row: &PyValue, total: &mut usize) {
    let seq = name(field(row, "seq"));
    let hist = histories(field(header, "histories"));
    let mut m = model(
        field(row, "init"),
        tables_of(field(row, "tables")),
        None,
        false,
    );
    let mut used = None;
    for (i, st) in list(field(row, "steps")).iter().enumerate() {
        let ((o, log, rows), inner) = common::membership_writes::step(&mut m, &hist, st);
        let label = format!("{seq} step {i}");
        check(ledger, &format!("{label} o"), &o, field(st, "o"), total);
        check(
            ledger,
            &format!("{label} log"),
            &log,
            field(st, "log"),
            total,
        );
        check(
            ledger,
            &format!("{label} rows"),
            &rows,
            field(st, "rows"),
            total,
        );
        if let Some(want) = st.get("inner") {
            let want = list(want);
            assert_eq!(inner.len(), want.len(), "{label}: inner steps");
            for (j, (o, log, _)) in inner.iter().enumerate() {
                check(
                    ledger,
                    &format!("{label} inner {j} o"),
                    o,
                    field(&want[j], "o"),
                    total,
                );
                check(
                    ledger,
                    &format!("{label} inner {j} log"),
                    log,
                    field(&want[j], "log"),
                    total,
                );
            }
            used = Some(name(&list(field(&want[0], "a"))[3]));
        } else {
            used = Some(name(&list(field(st, "a"))[3]));
        }
    }
    let after = tables_sha(&m.store().0.borrow());
    check(
        ledger,
        &format!("{seq} after"),
        &PyValue::str(&after),
        field(row, "after"),
        total,
    );
    let asked = PyValue::List(hist[&used.expect("a step")].log.borrow().clone());
    check(ledger, &format!("{seq} q"), &asked, field(row, "q"), total);
}

/// A `views` row: each step's answer, store calls, liveness reads and
/// questions.
fn views(ledger: &mut Ledger, row: &PyValue, total: &mut usize) {
    let mut run = Run::new(tables_of(field(row, "tables")), field(row, "live"));
    for (i, st) in list(field(row, "steps")).iter().enumerate() {
        let (o, log, lv, hc) = common::membership_views::step(&mut run, st);
        let label = format!("views step {i} {:?}", field(st, "op"));
        for (what, got) in [("o", &o), ("log", &log), ("lv", &lv), ("hc", &hc)] {
            check(
                ledger,
                &format!("{label} {what}"),
                got,
                field(st, what),
                total,
            );
        }
    }
}

type Reader<'a> = Raising<ObjectReader<'a, MemFs>>;
type Maker<'a> = Box<dyn FnMut(&str) -> Result<Reader<'a>, Thrown> + 'a>;
type Real<'a> = RepositoryHistory<Reader<'a>, Maker<'a>, NoGit>;

/// `RepositoryHistory(common)` over `fs`, its reader raising as `asked`
/// scripts, each reader call kept in `calls`.
fn raising<'a>(fs: &'a MemFs, asked: Rc<Asked>, calls: Rc<RefCell<Vec<String>>>) -> Real<'a> {
    let make: Maker<'a> = Box::new(move |common: &str| {
        Ok(Raising {
            inner: ObjectReader::new(fs, Flavour::Posix, b"/", facts(), common.as_bytes()),
            asked: Rc::clone(&asked),
            calls: Rc::clone(&calls),
        })
    });
    RepositoryHistory::new("/m/g", make, NoGit::default())
}

/// The history `answer` asks, each top-level question kept as the
/// generator's `History` keeps it.
struct Logged<'a> {
    h: Real<'a>,
    q: Rc<RefCell<Vec<Value>>>,
}

fn texts(ids: &[PyStr]) -> Value {
    json!(ids
        .iter()
        .map(|i| to_string(i).expect("UTF-8"))
        .collect::<Vec<_>>())
}

fn one(id: &[u32]) -> Value {
    json!(to_string(id).expect("UTF-8"))
}

impl Logged<'_> {
    fn note(&self, method: &str, arg: Value) {
        self.q.borrow_mut().push(json!([method, arg]));
    }
}

impl AnswerHistory for Logged<'_> {
    fn holds_objects(
        &mut self,
        ids: &[PyStr],
    ) -> Result<std::collections::BTreeSet<PyStr>, HistoryRaised> {
        self.note("holds_objects", texts(ids));
        AnswerHistory::holds_objects(&mut self.h, ids)
    }
    fn fingerprint(&mut self, commit: &[u32]) -> Result<Option<PyStr>, HistoryRaised> {
        self.note("fingerprint", one(commit));
        AnswerHistory::fingerprint(&mut self.h, commit)
    }
    fn parents(&mut self, commit: &[u32]) -> Result<Vec<PyStr>, HistoryRaised> {
        self.note("parents", one(commit));
        AnswerHistory::parents(&mut self.h, commit)
    }
    fn reachable_among(&mut self, commits: &[PyStr]) -> Result<Reach, HistoryRaised> {
        self.note("reachable_among", texts(commits));
        AnswerHistory::reachable_among(&mut self.h, commits)
    }
    fn blobs(&mut self, commit: &[u32]) -> Result<Vec<PyStr>, HistoryRaised> {
        self.note("blobs", one(commit));
        AnswerHistory::blobs(&mut self.h, commit)
    }
    fn independent(&mut self, _: &[PyStr]) -> Result<Option<Vec<String>>, HistoryRaised> {
        panic!("no question asks git")
    }
}

fn capture(cap: &Value) -> Capture {
    let mut c = Capture::new(cps("/m"), State::Repo);
    c.kind = Some(Kind::Primary);
    c.git_dir = Some(cps("/m/g"));
    c.common_dir = Some(cps("/m/g"));
    c.head = cap["head"].as_str().map(cps);
    c.ref_tips = cap["ref_tips"]
        .as_array()
        .expect("tips")
        .iter()
        .map(|t| cps(t.as_str().expect("a tip")))
        .collect();
    c
}

/// An `answer` row: what `answer` answered or raised, the questions and
/// the reader's calls.
fn answer(ledger: &mut Ledger, fs: &MemFs, row: &Value, total: &mut usize) {
    let label = format!("answer {} at {}", row["name"], row["raise"]["at"]);
    let spec = witness::load(&Value::String(row["raise"].to_string()));
    let asked = Rc::new(Asked::new(Raise::of(Some(&spec))));
    let calls: Rc<RefCell<Vec<String>>> = Rc::default();
    let q: Rc<RefCell<Vec<Value>>> = Rc::default();
    let mut made = 0;
    let mut history_of = |common: &[u32]| {
        made += 1;
        assert_eq!(common, cps("/m/g").as_slice());
        Logged {
            h: raising(fs, Rc::clone(&asked), Rc::clone(&calls)),
            q: Rc::clone(&q),
        }
    };
    let mut remint = |_: &[u32], _: bool, _: bool, _: Option<_>| -> (Option<String>, String) {
        panic!("no question re-mints")
    };
    let start = Instant::now();
    let clock: Clock = Arc::new(move || start.elapsed().as_secs_f64());
    let board: Board<String, PyStr, String> = Board::new(clock);
    let read: la::ViewRead<String> = Arc::new(|_: &[u32], _: &_| panic!("no view is asked"));
    let question = witness::load(&Value::String(row["question"].to_string()));
    let got = la::answer(
        &question,
        &PyValue::Dict(Vec::new()),
        &capture(&row["cap"]),
        &mut history_of,
        &mut remint,
        &board,
        &read,
    );
    assert_eq!(made, 1, "{label}: one history");
    let o = match got {
        Ok(v) => json!({"r": witness::dumps(&v)}),
        Err(la::AnswerError::History(Error::Raised(r))) => {
            json!({"raise": r.class, "str": r.message})
        }
        Err(other) => panic!("{label}: {other:?}"),
    };
    for (what, got) in [
        ("o", o),
        ("q", Value::Array(q.borrow().clone())),
        ("r", json!(*calls.borrow())),
    ] {
        *total += 1;
        assert!(
            !ledger.differs_fatally(format!("{label} {what}"), got == row[what]),
            "{label} {what}: got {got}, want {}",
            row[what]
        );
    }
}

/// Git as a `reader` row scripts it: each run answers the next scripted
/// answer (`{"rc", "o"}`, or null where git cannot run), its arguments
/// kept.
struct ScriptGit {
    answers: VecDeque<Option<Done>>,
    runs: Rc<RefCell<Vec<Value>>>,
}

impl GitRun for ScriptGit {
    fn run(
        &mut self,
        args: &[String],
        _git_dir: &str,
        _stdin: Option<&[u8]>,
        _timeout: f64,
        _env: &[(String, String)],
        _text: bool,
    ) -> Result<Option<Done>, RunRaised> {
        self.runs.borrow_mut().push(json!(args));
        Ok(self.answers.pop_front().expect("a scripted git answer"))
    }
    fn log_nonzero_exit(&mut self, _args: &[String], _done: &Done, _at: &str) {}
}

type ScriptMaker<'a> = Box<dyn FnMut(&str) -> Result<ObjectReader<'a, MemFs>, Fault> + 'a>;
type Scripted<'a> = RepositoryHistory<ObjectReader<'a, MemFs>, ScriptMaker<'a>, ScriptGit>;

/// A step's ids: a list, or `{"many": n}`, the first `n` ids
/// `format(i, "040x")` from 1.
fn reader_ids(a: &Value) -> Vec<PyStr> {
    match a.get("many").and_then(Value::as_u64) {
        Some(n) => (1..=n).map(|i| cps(&format!("{i:040x}"))).collect(),
        None => ids(a),
    }
}

fn sorted_texts<'a>(set: impl IntoIterator<Item = &'a PyStr>) -> Value {
    json!(set.into_iter().map(spelled).collect::<Vec<_>>())
}

/// One `reader` step: `reachable_among` through `HistoryReader` and
/// through `HistoryReader` reached from a `dyn MigrationHistory` (the two
/// must agree), `expand` through `MigrationHistory`, `independent`
/// through `IndependentReader`.
fn reader_row_step(h: &Scripted<'_>, method: &str, a: &Value) -> Value {
    let got = match method {
        "reachable_among" => {
            let asked = reader_ids(a);
            let direct = HistoryReader::<Declined>::reachable_among(h, &asked);
            let m: &dyn MigrationHistory<Declined> = h;
            let upcast = HistoryReader::reachable_among(m, &asked);
            assert_eq!(direct, upcast, "reachable_among through either impl");
            direct.map(|(relations, bounded)| {
                let pairs: BTreeSet<(PyStr, PyStr)> = relations
                    .iter()
                    .flat_map(|(c, of)| of.iter().map(move |f| (c.clone(), f.clone())))
                    .collect();
                json!({
                    "keys": sorted_texts(relations.keys()),
                    "pairs": pairs
                        .iter()
                        .map(|(c, f)| json!([spelled(c), spelled(f)]))
                        .collect::<Vec<_>>(),
                    "bounded": bounded.map_or(Value::Null, Value::Bool),
                })
            })
        }
        "expand" => {
            let m: &dyn MigrationHistory<Declined> = h;
            m.expand(&ids(a)).map(|found| {
                json!(found
                    .iter()
                    .map(|(g, f)| json!([spelled(g), spelled(f)]))
                    .collect::<Vec<_>>())
            })
        }
        "independent" => IndependentReader::<Declined>::independent(h, &ids(a))
            .map(|named| named.as_ref().map_or(Value::Null, sorted_texts)),
        other => panic!("a step {other}"),
    };
    got.unwrap_or_else(rhr::error)
}

/// A `reader` row: each step's answer over the row's repository, and the
/// arguments git was handed.
fn reader_row(ledger: &mut Ledger, row: &Value, total: &mut usize) {
    let label = format!("reader {}", row["name"]);
    let fs = common::gitobjects_reader::mem_tree(row, b"/m");
    let steps = row["s"].as_array().expect("steps");
    let answers = steps
        .iter()
        .filter_map(|s| s.get(2))
        .map(|g| {
            (!g.is_null()).then(|| Done {
                returncode: g["rc"].as_i64().expect("rc"),
                stdout: g["o"].as_str().expect("o").as_bytes().to_vec(),
                stderr: Vec::new(),
            })
        })
        .collect();
    let runs: Rc<RefCell<Vec<Value>>> = Rc::default();
    let git = ScriptGit {
        answers,
        runs: Rc::clone(&runs),
    };
    let fs_ref = &fs;
    let make: ScriptMaker<'_> = Box::new(move |common: &str| {
        Ok(ObjectReader::new(
            fs_ref,
            Flavour::Posix,
            b"/",
            facts(),
            common.as_bytes(),
        ))
    });
    let h: Scripted<'_> = RepositoryHistory::new("/m/g", make, git);
    let got: Vec<Value> = steps
        .iter()
        .map(|s| reader_row_step(&h, s[0].as_str().expect("a method"), &s[1]))
        .collect();
    for (what, got) in [("a", Value::Array(got)), ("g", json!(*runs.borrow()))] {
        *total += 1;
        assert!(
            !ledger.differs_fatally(format!("{label} {what}"), got == row[what]),
            "{label} {what}: got {got}, want {}",
            row[what]
        );
    }
}

#[test]
fn history_channel_every_row() {
    let all = lines(FILE);
    let rows = common::jsonl(FILE);
    let mut ledger = Ledger::new("history_channel_every_row", FILE);
    let header = &all[0];
    let fs = common::gitobjects_reader::mem_tree(&rows[0], b"/m");
    let mut total = 0;
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for (l, row) in all.iter().zip(&rows).skip(1) {
        let kind = row["k"].as_str().expect("a kind");
        match kind {
            "witness" => witness(&mut ledger, header, l, &mut total),
            "views" => views(&mut ledger, l, &mut total),
            "answer" => answer(&mut ledger, &fs, row, &mut total),
            "reader" => reader_row(&mut ledger, row, &mut total),
            other => panic!("a kind {other}"),
        }
        *kinds.entry(kind.to_owned()).or_default() += 1;
    }
    assert_eq!(
        kinds.values().sum::<usize>() as u64,
        rows[0]["cases"].as_u64().expect("cases")
    );
    assert_eq!(kinds.len(), 4, "every kind: {kinds:?}");
    let raised = rows
        .iter()
        .filter(|r| r["k"] == "answer" && r["o"].get("raise").is_some())
        .count();
    assert!(raised > 10, "the sweep raises in every question");
    ledger.finish(total);
}

/// Each step of a readers case through `HistoryReader` (`blobs` too),
/// `AnswerHistory` (with the declined store error) and `HistoryReader`
/// reached from a `dyn MigrationHistory`: each answers as the
/// `TallyHistory` impl did, which the readers file pins. `expand`, the
/// one question of `MigrationHistory` itself, is asked by the `reader`
/// rows of `history_channel.jsonl`.
fn via(case: &Value, how: &str) -> Vec<Value> {
    let fs = common::gitobjects_reader::mem_tree(case, b"/m");
    let mut h = rhr::history(&fs, Flavour::Posix, &rhr::common_of(case));
    let mut out = Vec::new();
    for s in case["s"].as_array().unwrap() {
        let (method, a) = (s[0].as_str().unwrap(), &s[1]);
        let got = match how {
            "reader" => reader_step(&h, method, a),
            "migration" => {
                let m: &dyn MigrationHistory<Declined> = &h;
                reader_step(m, method, a)
            }
            _ => answer_step(&mut h, method, a),
        };
        out.push(got);
    }
    out
}

fn spelled(s: &PyStr) -> Value {
    json!(s
        .iter()
        .map(|&c| char::from_u32(c).unwrap())
        .collect::<String>())
}

fn ids(a: &Value) -> Vec<PyStr> {
    a.as_array().unwrap().iter().map(rhr::arg).collect()
}

fn reader_step(h: &dyn HistoryReader<Declined>, method: &str, a: &Value) -> Value {
    let got = match method {
        "holds" => h
            .holds(&ids(a))
            .map(|s| json!(s.iter().map(spelled).collect::<Vec<_>>())),
        "holds_objects" => h
            .holds_objects(&ids(a))
            .map(|s| json!(s.iter().map(spelled).collect::<Vec<_>>())),
        "fingerprint" => h
            .fingerprint(&rhr::arg(a))
            .map(|f| f.as_ref().map_or(Value::Null, spelled)),
        "parents" => h
            .parents(&rhr::arg(a))
            .map(|p| json!(p.iter().map(spelled).collect::<Vec<_>>())),
        "blobs" => h
            .blobs(&rhr::arg(a))
            .map(|p| json!(p.iter().map(spelled).collect::<Vec<_>>())),
        other => panic!("a step {other}"),
    };
    got.unwrap_or_else(rhr::error)
}

fn declined(e: Error<ReaderDeclined>) -> Value {
    rhr::error(match e {
        Error::Raised(r) => Error::Raised(r),
        Error::Store(ReaderDeclined) => Error::Store(Declined),
    })
}

fn answer_step(h: &mut rhr::History<'_>, method: &str, a: &Value) -> Value {
    let got = match method {
        "holds" => HistoryReader::<ReaderDeclined>::holds(&*h, &ids(a))
            .map(|s| json!(s.iter().map(spelled).collect::<Vec<_>>())),
        "holds_objects" => AnswerHistory::holds_objects(h, &ids(a))
            .map(|s| json!(s.iter().map(spelled).collect::<Vec<_>>())),
        "fingerprint" => AnswerHistory::fingerprint(h, &rhr::arg(a))
            .map(|f| f.as_ref().map_or(Value::Null, spelled)),
        "parents" => AnswerHistory::parents(h, &rhr::arg(a))
            .map(|p| json!(p.iter().map(spelled).collect::<Vec<_>>())),
        "blobs" => AnswerHistory::blobs(h, &rhr::arg(a))
            .map(|p| json!(p.iter().map(spelled).collect::<Vec<_>>())),
        other => panic!("a step {other}"),
    };
    got.unwrap_or_else(declined)
}

#[test]
fn readers_cases_through_every_impl() {
    let name = "repository_history_readers.jsonl";
    let rows = common::jsonl(name);
    let mut ledger = Ledger::new("readers_cases_through_every_impl", name);
    let mut total = 0;
    for case in rows.iter().skip(1) {
        let want = &case["a"];
        for how in ["reader", "answer", "migration"] {
            let got = Value::Array(via(case, how));
            total += 1;
            assert!(
                !ledger.differs_fatally(format!("{} {how}", case["name"]), &got == want),
                "{} {how}: got {got}, want {want}",
                case["name"]
            );
        }
    }
    assert_eq!(total, (rows.len() - 1) * 3);
    assert!(total > 0);
    ledger.finish(total);
}
