//! `bettermemory index` as `gen_cli_index_cmd` runs it: the product's
//! `main` over an argv with the owner's open an argument, and the
//! stand-in store whose answers the generator scripts.

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::argparse::help::DefaultHelp;
use bettermemory_core::argparse::Outcome;
use bettermemory_core::cli::index_cmd::{IndexStore, Owner};
use bettermemory_core::cli::root::{product_main, ProductEnded};
use bettermemory_core::cli::Exit;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::respell::{IndexRebuild, RespellError};
use bettermemory_core::unicode::{cps, to_string};
use rusqlite::ffi;
use serde_json::{json, Map, Value};

use super::opened::engine_provider;
use super::text_field;

pub const WIDTH: i64 = 78;

pub type Calls = Rc<RefCell<Vec<String>>>;

/// The product's `main` over `argv`: status and both streams, as the
/// generator records them (`out`, `err`, or their `_cps` spellings).
pub fn run(argv: &[PyStr], open: impl FnOnce() -> Result<Owner, Exit>) -> Value {
    let ended = product_main(
        argv,
        "0.0.test",
        WIDTH,
        &DefaultHelp,
        |_| panic!("no hook word"),
        || panic!("no shim"),
        |_, _| panic!("not log verify"),
        open,
        || panic!("no clock"),
    )
    .expect("the product parser");
    let Outcome {
        code,
        stdout,
        stderr,
    } = match ended {
        ProductEnded::Parser(o) | ProductEnded::Index(o) => o,
        other => panic!("not an index ending: {other:?}"),
    };
    let mut out = Map::new();
    out.insert("code".into(), json!(code));
    spelled(&mut out, "out", &stdout);
    spelled(&mut out, "err", &stderr);
    Value::Object(out)
}

/// `text_field(name, text)`.
pub fn spelled(map: &mut Map<String, Value>, name: &str, text: &[u32]) {
    match to_string(text) {
        Some(s) => map.insert(name.to_owned(), json!(s)),
        None => map.insert(format!("{name}_cps"), json!(text)),
    };
}

/// The answer keys of a row: its status and streams.
pub fn answer_of(row: &Value) -> Value {
    let mut out = Map::new();
    out.insert("code".into(), row["code"].clone());
    for k in ["out", "err", "out_cps", "err_cps"] {
        if let Some(v) = row.get(k) {
            out.insert(k.into(), v.clone());
        }
    }
    Value::Object(out)
}

pub fn argv(row: &Value) -> Vec<PyStr> {
    row["argv"]
        .as_array()
        .expect("argv")
        .iter()
        .map(|a| cps(a.as_str().expect("an argument")))
        .collect()
}

/// A class name the generator scripts, as a static text.
pub fn class(name: &str) -> &'static str {
    match name {
        "OperationalError" => "OperationalError",
        "DatabaseError" => "DatabaseError",
        "IntegrityError" => "IntegrityError",
        "ProgrammingError" => "ProgrammingError",
        "TypeError" => "TypeError",
        "ValueError" => "ValueError",
        "OverflowError" => "OverflowError",
        "KeyError" => "KeyError",
        other => panic!("a class the stand-in does not script: {other}"),
    }
}

/// A SQLite error `sqlite_class` names `name`.
pub fn sqlite_error(name: &str) -> rusqlite::Error {
    let code = match name {
        "OperationalError" => ffi::SQLITE_BUSY,
        "DatabaseError" => ffi::SQLITE_CORRUPT,
        "IntegrityError" => ffi::SQLITE_CONSTRAINT,
        "ProgrammingError" => return rusqlite::Error::InvalidQuery,
        other => panic!("not a SQLite class here: {other}"),
    };
    rusqlite::Error::SqliteFailure(ffi::Error::new(code), Some("scripted".to_owned()))
}

/// The scripted store of a `cli_index_cmd.jsonl` row.
pub struct Stand {
    pub path: PyStr,
    pub why: Option<&'static str>,
    pub check_raises: Option<String>,
    pub rebuilt: Option<IndexRebuild>,
    pub raises: Option<(String, String)>,
    pub close_raises: Option<String>,
    pub calls: Calls,
}

impl IndexStore for Stand {
    fn path(&self) -> PyStr {
        self.path.clone()
    }
    fn cannot_write(&self) -> Result<Option<&'static str>, rusqlite::Error> {
        self.calls.borrow_mut().push("cannot_write".into());
        match &self.check_raises {
            Some(c) => Err(sqlite_error(c)),
            None => Ok(self.why),
        }
    }
    fn rebuild(
        &mut self,
        _: &mut dyn Provider,
        reason: &str,
    ) -> Result<Option<IndexRebuild>, RespellError> {
        self.calls.borrow_mut().push(format!("rebuild:{reason}"));
        match &self.raises {
            Some((c, text)) => Err(RespellError::Raised {
                class: class(c),
                text: text.clone(),
            }),
            None => Ok(self.rebuilt.clone()),
        }
    }
    fn close(self: Box<Self>) -> Result<(), rusqlite::Error> {
        self.calls.borrow_mut().push("close".into());
        match &self.close_raises {
            Some(c) => Err(sqlite_error(c)),
            None => Ok(()),
        }
    }
}

fn leak(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

fn float(v: &Value) -> f64 {
    match v {
        Value::String(s) => match s.as_str() {
            "nan" => f64::NAN,
            "inf" => f64::INFINITY,
            "-inf" => f64::NEG_INFINITY,
            other => panic!("a float's repr: {other}"),
        },
        other => other.as_f64().expect("a float"),
    }
}

/// The row's scripted `IndexRebuild`.
pub fn rebuilt(v: &Value) -> IndexRebuild {
    IndexRebuild {
        reason: v["reason"].as_str().expect("reason").to_owned(),
        old_fingerprint: v["old_fingerprint"].as_str().map(cps),
        new_fingerprint: v["new_fingerprint"].as_str().expect("new").to_owned(),
        memories: v["memories"].as_u64().expect("memories"),
        respelled: v["respelled"].as_u64().expect("respelled"),
        seq: v["seq"].as_i64().expect("seq"),
        seconds: float(&v["seconds"]),
    }
}

fn pair(v: Option<&Value>) -> Option<(String, String)> {
    let v = v?.as_array()?;
    Some((v[0].as_str()?.to_owned(), v[1].as_str()?.to_owned()))
}

/// The row's stand-in store and the calls it logs.
pub fn stand(row: &Value) -> (Stand, Calls) {
    let calls: Calls = Rc::default();
    let s = Stand {
        path: text_field(row, "path"),
        why: row.get("why").and_then(Value::as_str).map(leak),
        check_raises: pair(row.get("check_raises")).map(|p| p.0),
        rebuilt: row.get("rebuilt").map(rebuilt),
        raises: pair(row.get("raises")),
        close_raises: pair(row.get("close_raises")).map(|p| p.0),
        calls: calls.clone(),
    };
    (s, calls)
}

/// One `cli_index_cmd.jsonl` row run on the stand-in: the answer keys
/// and the calls, as the row spells them.
pub fn replay(row: &Value) -> Value {
    let (store, calls) = stand(row);
    let opened = calls.clone();
    let exits = row.get("exits").cloned();
    let got = run(&argv(row), move || {
        opened.borrow_mut().push("open".into());
        if let Some(e) = exits {
            return Err(Exit {
                code: e["code"].as_i64().expect("code") as i32,
                stderr: cps(e["err"].as_str().expect("err")),
            });
        }
        Ok(Owner {
            store: Box::new(store),
            provider: Box::new(engine_provider()),
        })
    });
    let mut got = got.as_object().expect("an object").clone();
    got.insert("calls".into(), json!(*calls.borrow()));
    Value::Object(got)
}
