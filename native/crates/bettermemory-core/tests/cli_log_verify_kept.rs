//! `bettermemory log verify` when a writer commits while it runs, against
//! `cli_log_verify_kept_posix.jsonl` (stated difference D1, Linear
//! ENG-320).
//!
//! A closed WAL store is read through a private copy, and the head file is
//! read later, when the check loads the key ring.
//! `cli::log_verify::verify_with` runs its `between` between the two; a
//! case with a writer opens the source store for
//! writing and commits one record through a `WritableStore`, which moves
//! the head past the copy. The reference reports that as a removed tail
//! (`tampered` on stdout, exit 1); this build ends with its one
//! kept-changing line on stderr and exit 1. A quiet store keeps its `ok`
//! report, and a tail removed before the copy still reads `tampered`: a
//! real removal is never told as "nothing was found wrong".
//!
//! Each case rebuilds a case of `store_files.jsonl` under a fresh root, as
//! `golden_cli_log_verify_process` does, and runs the command in this
//! process through `cli::root::product_main` with the root as its home,
//! config, store, keys and state directories (the environment is the
//! process's, so the cases take turns).
//!
//! POSIX only, as the fixture is: the store is selected by the POSIX
//! configuration rules. `cli_log_verify_kept_not_posix` records the gap.

#![cfg(unix)]

mod common;

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use bettermemory_core::argparse::help::DefaultHelp;
use bettermemory_core::cli::log_verify;
use bettermemory_core::cli::root::{self, ProductEnded};
use bettermemory_core::json::utf8_text;
use bettermemory_core::store::open::open_for_writing;
use bettermemory_core::unicode::cps;
use common::opened;
use common::parity::Ledger;
use common::stores::{self, scratch};
use common::written::{self, instant, ulid};
use serde_json::Value;

const FIXTURE: &str = "cli_log_verify_kept_posix.jsonl";
const SIBLING: &str = "cli_log_verify_process_posix.jsonl";
const ROOT: &str = "<root>";
const VERSION: &str = env!("BETTERMEMORY_VERSION");

/// The line `cli::log_verify` writes for `StoreError::KeptChanging`.
const KEPT_CHANGING: &str = "bettermemory: log verify stopped: the store's log could not be \
read: the store kept changing while it was checked; nothing was found wrong; run the check again\n";

/// The variables a case sets; held while it runs.
static ENVIRONMENT: Mutex<()> = Mutex::new(());

#[derive(Debug, PartialEq)]
struct Answer {
    code: i64,
    out: String,
    err: String,
}

impl Answer {
    fn of(row: &Value) -> Answer {
        Answer {
            code: row["code"].as_i64().expect("code"),
            out: row["out"].as_str().expect("out").to_owned(),
            err: row["err"].as_str().expect("err").to_owned(),
        }
    }
}

/// Puts each variable back as it was when dropped.
struct Saved(Vec<(&'static str, Option<OsString>)>);

impl Drop for Saved {
    fn drop(&mut self) {
        for (name, value) in self.0.drain(..) {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

fn set_environment(root: &Path) -> Saved {
    let store = root.join("store");
    let values: [(&'static str, OsString); 7] = [
        ("HOME", root.join("me").into()),
        ("XDG_CONFIG_HOME", root.join("xdg").into()),
        ("BETTERMEMORY_DIR", store.clone().into()),
        ("BETTERMEMORY_KEYS_DIR", store.join("keys").into()),
        ("BETTERMEMORY_STATE_DIR", root.join("state").into()),
        ("NO_COLOR", "1".into()),
        ("COLUMNS", "80".into()),
    ];
    let saved = Saved(
        values
            .iter()
            .map(|(name, _)| (*name, std::env::var_os(name)))
            .collect(),
    );
    for (name, value) in values {
        std::env::set_var(name, value);
    }
    saved
}

/// One record committed to the store at `store` through a writer, as the
/// generator's child commits one through `Store.put_memory`.
fn commit_one(store: &Path) {
    let mut writer = open_for_writing(
        &store.join("memory.sqlite"),
        &store.join("keys"),
        &opened::engine_provider(),
    )
    .expect("a writer opens the store");
    let payload = written::memory_payload(
        &ulid(1, "01HZ"),
        "a record written after the copy was taken",
        &["global"],
        &[],
    );
    let mut clock = written::clock(&[instant("2001-02-03T04:05:06.000001Z")]);
    writer
        .mutate("memory_put", &payload, Some("w"), &mut clock)
        .expect("the write commits");
    writer.close().expect("the writer closes");
}

/// `log verify` over the case `store_case` of `store_files.jsonl` edited
/// by `ops`, with a writer committing one record in `between` when
/// `writer` says so.
fn run(store_case: &str, ops: &[Value], writer: bool) -> Answer {
    let _turn = ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner());
    let (_, cases) = stores::cases();
    let case = cases
        .iter()
        .find(|c| c["case"] == store_case)
        .unwrap_or_else(|| panic!("no store case {store_case}"));
    let dir = scratch(store_case);
    let root = dir.0.clone();
    for part in ["me", "xdg", "state"] {
        fs::create_dir_all(root.join(part)).expect("root part");
    }
    let store = root.join("store");
    stores::materialize(case, &store);
    stores::apply(ops, &store);
    let saved = set_environment(&root);
    let mut commits = 0;
    let mut between = || {
        if writer && commits == 0 {
            commits += 1;
            commit_one(&store);
        }
    };
    let ended = root::product_main(
        &[cps("log"), cps("verify")],
        VERSION,
        78,
        &DefaultHelp,
        |_| 2,
        || unreachable!("no shim"),
        |args, parser| log_verify::verify_with(&args, parser, VERSION, &mut between),
        || unreachable!("no index"),
        || unreachable!("no clock"),
    );
    drop(saved);
    assert_eq!(commits, usize::from(writer), "the writer ran as asked");
    let outcome = match ended {
        Ok(ProductEnded::Log(outcome)) => outcome,
        other => panic!("{store_case}: {other:?}"),
    };
    let root_text = root.to_str().expect("an ASCII scratch root");
    let scrubbed = |text: &[u32]| utf8_text(text).replace(root_text, ROOT);
    Answer {
        code: i64::from(outcome.code),
        out: scrubbed(&outcome.stdout),
        err: scrubbed(&outcome.stderr),
    }
}

/// A row's call: its store case, its edits and whether a writer commits.
fn run_row(r: &Value) -> Answer {
    let store = r["store"].as_str().expect("store");
    let ops = r
        .get("ops")
        .map_or_else(Vec::new, |ops| ops.as_array().expect("ops").clone());
    let writer = r["writer"].as_bool().expect("writer");
    run(store, &ops, writer)
}

fn row<'a>(rows: &'a [Value], case: &str) -> &'a Value {
    rows.iter()
        .find(|r| r["case"] == case)
        .unwrap_or_else(|| panic!("no case {case}"))
}

#[test]
fn cli_log_verify_kept_every_case() {
    let rows = common::jsonl(FIXTURE);
    let header = &rows[0];
    let stated = header["stated_differences"]
        .as_object()
        .expect("stated_differences");
    let mut ledger = Ledger::new("cli_log_verify_kept_every_case", FIXTURE);
    ledger.case("header", || {
        assert_eq!(header["fixture"], "cli_log_verify_kept_posix");
        assert_eq!(header["cases"].as_u64(), Some(rows.len() as u64 - 1));
        assert_eq!(header["argv"], serde_json::json!(["log", "verify"]));
    });
    let mut differing = 0;
    for r in &rows[1..] {
        if let Some(id) = r.get("difference") {
            let id = id.as_str().expect("an id");
            assert!(stated.contains_key(id), "{id} is not in the header");
            assert!(r.get("reference").is_some(), "{id} without the reference");
            differing += 1;
        } else {
            assert!(r.get("reference").is_none(), "a reference without an id");
        }
        let name = r["case"].as_str().expect("case");
        ledger.case(name, || assert_eq!(run_row(r), Answer::of(r), "{name}"));
    }
    assert!(
        stated.is_empty() || differing > 0,
        "the header names a difference no row carries"
    );
    ledger.finish(rows.len());
}

/// Kills: on every row that carries the reference's answer this build's
/// answer is not it, and the reference's is the tampered report the
/// difference replaces.
#[test]
fn no_answer_is_the_reference_where_a_difference_is_stated() {
    let rows = common::jsonl(FIXTURE);
    let mut seen = 0;
    for r in rows[1..].iter().filter(|r| r.get("reference").is_some()) {
        let reference = Answer::of(&r["reference"]);
        assert!(
            reference
                .out
                .starts_with("bettermemory log verify: tampered\n"),
            "{reference:?}"
        );
        assert!(reference.out.contains(", head tail_deleted at seq "));
        assert_ne!(run_row(r), reference);
        seen += 1;
    }
    assert!(seen > 0, "no row carries the reference's answer");
}

/// D1: a write lands between the copy and the head read. Status 1,
/// nothing on stdout, the one line on stderr, byte for byte.
#[test]
fn a_write_after_the_copy_ends_kept_changing_and_never_tampered() {
    let got = run("intact", &[], true);
    assert_eq!(got.code, 1);
    assert_eq!(got.out, "");
    assert_eq!(got.err, KEPT_CHANGING);
    let rows = common::jsonl(FIXTURE);
    let r = row(&rows, "write_after_the_copy");
    assert_eq!(r["difference"], "D1");
    assert_eq!(Answer::of(r), got);
}

/// The seam with nothing in it changes no report: the quiet store's `ok`
/// report is the one the process fixture holds for the same store.
#[test]
fn a_copy_nobody_wrote_keeps_its_ok_report() {
    let got = run("intact", &[], false);
    assert_eq!(got.code, 0);
    assert!(
        got.out.starts_with("bettermemory log verify: ok\n"),
        "{got:?}"
    );
    let sibling = common::jsonl(SIBLING);
    assert_eq!(Answer::of(row(&sibling, "intact")), got);
    let rows = common::jsonl(FIXTURE);
    assert_eq!(Answer::of(row(&rows, "quiet")), got);
}

/// A tail removed from a closed store before the copy is a real removal:
/// the report reads `tampered`, as the reference's does, and never the
/// kept-changing line.
#[test]
fn a_tail_removed_before_the_copy_still_reads_tampered() {
    let got = run("truncated_tail", &[], false);
    assert_eq!(got.code, 1);
    assert!(
        got.out.starts_with("bettermemory log verify: tampered\n"),
        "{got:?}"
    );
    assert!(!got.err.contains("kept changing"), "{got:?}");
    let sibling = common::jsonl(SIBLING);
    assert_eq!(Answer::of(row(&sibling, "truncated_tail")), got);
    let rows = common::jsonl(FIXTURE);
    assert_eq!(Answer::of(row(&rows, "tail_removed_before_the_copy")), got);
}

/// A head file naming a row past the log, written before the copy, with
/// nobody writing the store: the fold is clean and the only complaint is
/// the head, as in D1, but the source is what was copied, so the report
/// reads `tampered` as the reference's does. A build that ended every
/// head-ahead copy with the kept-changing line would hide this.
#[test]
fn a_head_ahead_of_a_copy_nobody_wrote_still_reads_tampered() {
    let rows = common::jsonl(FIXTURE);
    let r = row(&rows, "head_ahead_before_the_copy");
    let got = run_row(r);
    assert_eq!(got.code, 1);
    assert!(
        got.out.starts_with("bettermemory log verify: tampered\n"),
        "{got:?}"
    );
    assert!(
        got.out.contains(", head tail_deleted at seq 9\n"),
        "{got:?}"
    );
    assert!(got.out.contains("\n  fold ok\n"), "{got:?}");
    assert!(!got.err.contains("kept changing"), "{got:?}");
    assert_eq!(Answer::of(r), got);
}
