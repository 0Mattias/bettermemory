//! Cases a plausible wrong `index rebuild` fails: a report written or a
//! status 0 where the store could not be written or the rebuild rolled
//! back, a refusal on stdout or without its prefix, a store left open, a
//! rebuild tried on a store `cannot_write` refused, an exception outside
//! the reference's `except` clause taken for a refusal (or the reverse),
//! the report's fingerprints, seconds and empty old fingerprint spelled
//! otherwise, and D1's rows answered as the reference answers them.

mod common;

use std::io;

use bettermemory_core::cli::index_cmd::{
    caught, class_of, rebuild, report_json, report_text, IndexStore, Owner,
};
use bettermemory_core::cli::Exit;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::respell::{IndexRebuild, RespellError};
use bettermemory_core::store::write::{WriteError, WriteNotPorted};
use bettermemory_core::store::StoreVersionError;
use bettermemory_core::unicode::{cps, to_string};
use common::cli_index_cmd::{answer_of, replay, run, Stand};
use common::jsonl;
use common::opened::engine_provider;

fn report(old: Option<&str>, seconds: f64) -> IndexRebuild {
    IndexRebuild {
        reason: "repair".to_owned(),
        old_fingerprint: old.map(cps),
        new_fingerprint: "0123456789abcdef".repeat(4),
        memories: 2,
        respelled: 1,
        seq: 9,
        seconds,
    }
}

fn stand(calls: &common::cli_index_cmd::Calls) -> Stand {
    Stand {
        path: cps("/s/m.sqlite"),
        why: None,
        check_raises: None,
        rebuilt: Some(report(None, 0.5)),
        raises: None,
        close_raises: None,
        calls: calls.clone(),
    }
}

fn text(v: &[u32]) -> String {
    to_string(v).expect("UTF-8")
}

fn ran(store: Stand, as_json: bool) -> (i32, String, String) {
    let o = rebuild(as_json, || {
        Ok(Owner {
            store: Box::new(store),
            provider: Box::new(engine_provider()),
        })
    });
    (o.code, text(&o.stdout), text(&o.stderr))
}

#[test]
fn every_refusal_is_one_prefixed_line_on_stderr_status_1_and_no_rebuild() {
    for why in [
        "it was opened read-only",
        "it was opened without the store's key",
        "this build may only read the store",
    ] {
        let calls = Default::default();
        let mut s = stand(&calls);
        s.why = Some(why);
        let (code, out, err) = ran(s, true);
        assert_eq!(code, 1);
        assert_eq!(out, "");
        assert_eq!(
            err,
            format!("bettermemory index rebuild: the store at /s/m.sqlite cannot be rebuilt here: {why}\n")
        );
        assert_eq!(*calls.borrow(), ["cannot_write", "close"]);
    }
}

#[test]
fn a_rolled_back_rebuild_reports_nothing_and_closes_the_store() {
    for class in [
        "OperationalError",
        "TypeError",
        "ValueError",
        "IntegrityError",
    ] {
        let calls = Default::default();
        let mut s = stand(&calls);
        s.raises = Some((class.to_owned(), "busy".to_owned()));
        let (code, out, err) = ran(s, false);
        assert_eq!((code, out.as_str()), (1, ""));
        assert_eq!(
            err,
            "bettermemory index rebuild: the store at /s/m.sqlite was not rebuilt (busy); nothing changed\n"
        );
        assert_eq!(*calls.borrow(), ["cannot_write", "rebuild:repair", "close"]);
    }
}

#[test]
fn an_exception_outside_the_except_clause_stops_in_one_line() {
    for class in ["OverflowError", "KeyError"] {
        let calls = Default::default();
        let mut s = stand(&calls);
        s.raises = Some((class.to_owned(), "x".to_owned()));
        let (code, out, err) = ran(s, true);
        assert_eq!((code, out.as_str()), (1, ""));
        assert_eq!(
            err,
            format!("bettermemory index rebuild: stopped: {class}\n")
        );
        assert_eq!(calls.borrow().last().map(String::as_str), Some("close"));
    }
    let calls = Default::default();
    let mut s = stand(&calls);
    s.check_raises = Some("DatabaseError".to_owned());
    let (code, _, err) = ran(s, false);
    assert_eq!(code, 1);
    assert_eq!(err, "bettermemory index rebuild: stopped: DatabaseError\n");
    assert_eq!(*calls.borrow(), ["cannot_write", "close"]);
}

#[test]
fn a_close_that_fails_after_a_rebuild_writes_no_report() {
    let calls = Default::default();
    let mut s = stand(&calls);
    s.close_raises = Some("OperationalError".to_owned());
    let (code, out, err) = ran(s, true);
    assert_eq!((code, out.as_str()), (1, ""));
    assert_eq!(
        err,
        "bettermemory index rebuild: stopped: OperationalError\n"
    );
}

#[test]
fn a_repair_that_answers_none_is_no_success() {
    let calls = Default::default();
    let mut s = stand(&calls);
    s.rebuilt = None;
    let (code, out, err) = ran(s, false);
    assert_eq!((code, out.as_str()), (1, ""));
    assert_eq!(err, "bettermemory index rebuild: stopped: AssertionError\n");
}

#[test]
fn the_opens_exit_is_the_commands() {
    let o = rebuild(false, || {
        Err(Exit {
            code: 1,
            stderr: cps("bundle\n"),
        })
    });
    assert_eq!(
        (o.code, text(&o.stdout), text(&o.stderr)),
        (1, String::new(), "bundle\n".to_owned())
    );
}

#[test]
fn the_except_clause_takes_sqlite_type_and_value_errors_only() {
    for c in [
        "Error",
        "DatabaseError",
        "OperationalError",
        "IntegrityError",
        "ProgrammingError",
        "InterfaceError",
        "InternalError",
        "NotSupportedError",
        "DataError",
        "TypeError",
        "ValueError",
        "UnicodeError",
        "UnicodeDecodeError",
        "UnicodeEncodeError",
        "JSONDecodeError",
        // store_versions.StoreVersionError subclasses ValueError.
        "StoreVersionError",
    ] {
        assert!(caught(c), "{c}");
    }
    for c in [
        "OverflowError",
        "KeyError",
        "AssertionError",
        "OSError",
        "MemoryError",
        "RecursionError",
        "NotImplementedError",
        "Warning",
        "",
    ] {
        assert!(!caught(c), "{c}");
    }
    let refused = RespellError::Write(WriteError::Refused {
        class: "IntegrityError",
        text: None,
    });
    assert_eq!(class_of(&refused), "IntegrityError");
    let later = RespellError::Write(WriteError::LaterWriter {
        path: "/s".into(),
        needed: 99,
    });
    assert_eq!(class_of(&later), "OperationalError");
    let raised = RespellError::Raised {
        class: "TypeError",
        text: String::new(),
    };
    assert_eq!(class_of(&raised), "TypeError");
}

/// Every write failure a re-spelling can end in is named by a Python
/// class, never by a native label such as `clock` or `not_ported`.
#[test]
fn every_write_failure_is_named_by_a_python_class() {
    let named = [
        (WriteError::NotAnObject, "TypeError"),
        (
            WriteError::NotPorted(WriteNotPorted::Rekeyed),
            "NotImplementedError",
        ),
        (WriteError::Clock(io::Error::other("no clock")), "OSError"),
        (
            WriteError::Version(StoreVersionError {
                message: "invalid".to_owned(),
                key: Some("min_writer_revision"),
                needed: None,
            }),
            "StoreVersionError",
        ),
        (WriteError::RolledBack("/s".to_owned()), "OperationalError"),
        (
            WriteError::Sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            )),
            "OperationalError",
        ),
    ];
    for (e, want) in named {
        let got = class_of(&RespellError::Write(e));
        assert_eq!(got, want);
    }
}

/// A store whose re-spelling fails with a write this build does not
/// make.
struct Rekeyed;

impl IndexStore for Rekeyed {
    fn path(&self) -> PyStr {
        cps("/s/m.sqlite")
    }
    fn cannot_write(&self) -> Result<Option<&'static str>, rusqlite::Error> {
        Ok(None)
    }
    fn rebuild(
        &mut self,
        _: &mut dyn Provider,
        _: &str,
    ) -> Result<Option<IndexRebuild>, RespellError> {
        Err(RespellError::Write(WriteError::NotPorted(
            WriteNotPorted::Rekeyed,
        )))
    }
    fn close(self: Box<Self>) -> Result<(), rusqlite::Error> {
        Ok(())
    }
}

/// A rekey another process committed after the open: the re-spelling's
/// write is one this build does not make, and the command refuses with
/// its text, where every other uncaught class stops.
#[test]
fn a_write_this_build_does_not_make_is_a_refusal() {
    let o = rebuild(false, || {
        Ok(Owner {
            store: Box::new(Rekeyed),
            provider: Box::new(engine_provider()),
        })
    });
    assert_eq!(
        (o.code, text(&o.stdout), text(&o.stderr)),
        (
            1,
            String::new(),
            concat!(
                "bettermemory index rebuild: the store at /s/m.sqlite was not rebuilt ",
                "(the store was rekeyed since it was opened; the native build does not ",
                "follow); nothing changed\n",
            )
            .to_owned()
        )
    );
}

#[test]
fn the_reports_spell_fingerprints_seconds_and_no_old_fingerprint() {
    let r = report(Some(""), 0.0123456789);
    let t = text(&report_text(&cps("/p"), &r));
    assert!(
        t.contains("tokenizer 0123456789abcdef (meta named none)\n"),
        "{t}"
    );
    assert!(t.ends_with("log row seq 9 (index_rebuilt), 0.012 s under the write lock\n"));
    let j = text(&report_json(&cps("/p"), &r));
    assert!(j.contains("\"old_fingerprint\": \"\",\n"), "{j}");
    assert!(j.contains("\"seconds\": 0.012346\n}"), "{j}");
    assert!(j.starts_with("{\n  \"status\": \"rebuilt\",\n  \"path\": \"/p\",\n"));
    let r = report(Some(&"ü".repeat(20)), f64::NAN);
    let t = text(&report_text(&cps("/p"), &r));
    assert!(
        t.contains(&format!("(meta named {})", "ü".repeat(16))),
        "{t}"
    );
    assert!(t.contains(", nan s under"));
    let j = text(&report_json(&cps("/p\u{e9}"), &r));
    assert!(j.contains("\"path\": \"/p\\u00e9\""), "{j}");
    assert!(j.contains("\"seconds\": NaN"), "{j}");
}

#[test]
fn bare_index_prints_its_help_and_opens_nothing() {
    let got = run(&[cps("index")], || panic!("opened"));
    assert_eq!(got["code"], 2);
    assert!(got["out"]
        .as_str()
        .unwrap()
        .starts_with("usage: bettermemory index [-h] {rebuild} ..."));
    assert_eq!(got["err"], "");
}

#[test]
fn no_stated_difference_answers_as_the_reference() {
    let rows = jsonl("cli_index_cmd.jsonl");
    let mut seen = 0;
    for row in rows.iter().skip(1) {
        let Some(reference) = row.get("reference") else {
            continue;
        };
        seen += 1;
        let got = replay(row);
        let mut answer = answer_of(&got);
        answer.as_object_mut().unwrap().remove("calls");
        assert_ne!(&answer, reference, "{row}");
        assert_eq!(answer["code"], 1);
        assert!(reference["err"].as_str().unwrap().contains("<traceback:"));
    }
    assert!(seen > 0);
}

/// The writing store's `cannot_write` reads `PRAGMA query_only` alone:
/// it is never read-only and always holds its key.
#[cfg(unix)]
#[test]
fn the_writing_store_is_refused_only_when_held_to_reading() {
    use bettermemory_core::cli::index_cmd::IndexStore;
    use bettermemory_core::store::open::open_for_writing;
    use serde_json::json;
    let dir = common::stores::scratch("index_kills");
    let c = dir.0.join("c");
    common::opened::made("intact", &c);
    common::opened::setup(
        &[json!({"bind": "memory.sqlite"})],
        &c,
        &common::stores::store_id(),
    );
    let store = open_for_writing(
        &c.join("memory.sqlite"),
        &c.join("keys"),
        &engine_provider(),
    )
    .expect("open");
    assert_eq!(IndexStore::cannot_write(&store).unwrap(), None);
    store
        .connection()
        .execute_batch("PRAGMA query_only = ON")
        .unwrap();
    assert_eq!(
        IndexStore::cannot_write(&store).unwrap(),
        Some("this build may only read the store")
    );
    assert_eq!(
        IndexStore::path(&store),
        bettermemory_core::fsutil::fsdecode(c.join("memory.sqlite").as_os_str())
    );
    Box::new(store).close().unwrap();
}
