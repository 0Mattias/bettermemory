//! `cli/index_cmd.py` whole (unit cli_index_cmd-1): the `index` parser
//! and its `rebuild` (`add_subparser`), the dispatch after the root
//! parser selected it (`run`), and `bettermemory index rebuild`
//! (`_rebuild`, `_refuse`) over `store::respell`.
//!
//! The owner's open (`cli_context(migrate=False)`) is an argument: it
//! answers the store with the provider its re-spelling runs with, or the
//! exit `cli_context` ends the command with. The store is an
//! [`IndexStore`], which the writing store is.

use super::root::Formatted;
use super::Exit;
use crate::argparse::{
    Arg, ArgumentParser, HelpText, Kind, Namespace, NotPorted, Outcome, SpecError,
};
use crate::float_repr;
use crate::fsutil::fsdecode;
use crate::json::{self, DumpOptions};
use crate::pyvalue::{PyStr, PyValue};
use crate::search::num::round_digits;
use crate::store::create::Provider;
use crate::store::open::WritableStore;
use crate::store::respell::{self, IndexRebuild, RespellError, REBUILT_FOR_REPAIR};
use crate::store::upgrade::sqlite_class;
use crate::store::write::WriteError;
use crate::unicode::cps;

const REBUILD_HELP: &str = concat!(
    "Rebuild the store's full-text search index in one write transaction: every ",
    "memory's index text spelled again from its body and scopes by this build's ",
    "tokenizer, the FTS5 table rebuilt from it, and one index_rebuilt log row. No ",
    "record changes. Exit 0 when rebuilt, 1 when the store cannot be written (busy, ",
    "full, or open for reading only).",
);

const JSON_HELP: &str = concat!(
    "Emit {status, path, reason, memories, respelled, old_fingerprint, ",
    "new_fingerprint, seq, seconds} as JSON instead of text.",
);

/// What every line this command writes on stderr starts with (`_refuse`).
const PREFIX: &str = "bettermemory index rebuild: ";

/// `add_subparser(sub)` (30-58) after `sub.add_parser("index", ...)`:
/// the `index_cmd` subparsers and `rebuild` with `--json`.
pub fn add_index_parsers(index: &mut ArgumentParser, width: i64) -> Result<(), SpecError> {
    index.add_subparsers(Some("index_cmd"), width)?;
    let rebuild = index.add_parser("rebuild", Some(REBUILD_HELP), Some(REBUILD_HELP))?;
    rebuild.add_argument(
        &["--json"],
        Arg {
            kind: Some(Kind::StoreTrue),
            help: Some(JSON_HELP.into()),
            ..Arg::default()
        },
    )
}

/// The store `_rebuild` works on: `str(store.path)`, `cannot_write`,
/// `rebuild_index` and `close`. A SQLite error of `cannot_write` or
/// `close` is outside the reference's `except` clause.
pub trait IndexStore {
    fn path(&self) -> PyStr;
    fn cannot_write(&self) -> Result<Option<&'static str>, rusqlite::Error>;
    fn rebuild(
        &mut self,
        provider: &mut dyn Provider,
        reason: &str,
    ) -> Result<Option<IndexRebuild>, RespellError>;
    fn close(self: Box<Self>) -> Result<(), rusqlite::Error>;
}

/// The owner's writing store: never read-only, always holding its key.
impl IndexStore for WritableStore {
    fn path(&self) -> PyStr {
        fsdecode(WritableStore::path(self).as_os_str())
    }
    fn cannot_write(&self) -> Result<Option<&'static str>, rusqlite::Error> {
        respell::cannot_write(self.connection(), false, true)
    }
    fn rebuild(
        &mut self,
        provider: &mut dyn Provider,
        reason: &str,
    ) -> Result<Option<IndexRebuild>, RespellError> {
        respell::rebuild_index(self, provider, reason)
    }
    fn close(self: Box<Self>) -> Result<(), rusqlite::Error> {
        WritableStore::close(*self)
    }
}

/// What the owner's open hands the command.
pub struct Owner {
    pub store: Box<dyn IndexStore>,
    pub provider: Box<dyn Provider>,
}

fn attribute<'a>(args: &'a Namespace, name: &str) -> Option<&'a PyValue> {
    let name = cps(name);
    args.iter().find(|(k, _)| *k == name).map(|(_, v)| v)
}

/// `run(args, sub_parser=)` (61-68). No subcommand prints the `index`
/// parser's help to stdout and exits 2 before any store is opened;
/// `rebuild` runs [`rebuild`]. A namespace the `index` parser did not
/// make is [`NotPorted`].
pub fn run(
    args: &Namespace,
    sub: &Formatted<'_>,
    help: &dyn HelpText,
    open: impl FnOnce() -> Result<Owner, Exit>,
) -> Result<Outcome, NotPorted> {
    match attribute(args, "index_cmd") {
        Some(PyValue::None) => Ok(Outcome {
            code: 2,
            stdout: help.format_help(sub.parser, sub.width).ok_or(NotPorted)?,
            stderr: Vec::new(),
        }),
        Some(PyValue::Str(name)) if *name == cps("rebuild") => match attribute(args, "json") {
            Some(PyValue::Bool(as_json)) => Ok(rebuild(*as_json, open)),
            _ => Err(NotPorted),
        },
        _ => Err(NotPorted),
    }
}

fn ended(code: i32, stdout: PyStr, stderr: PyStr) -> Outcome {
    Outcome {
        code,
        stdout,
        stderr,
    }
}

/// A line on stderr, `_refuse`'s prefix first.
fn said(text: &[u32]) -> PyStr {
    let mut line = cps(PREFIX);
    line.extend_from_slice(text);
    line.push(u32::from('\n'));
    line
}

/// Whether the reference's `except (sqlite3.Error, TypeError,
/// ValueError)` takes an exception of `class` (with the subclasses a
/// re-spelling can raise: `StoreVersionError`, which the writer check
/// raises for an invalid `min_writer_revision`, is a `ValueError`).
pub fn caught(class: &str) -> bool {
    matches!(
        class,
        "Error"
            | "DatabaseError"
            | "OperationalError"
            | "IntegrityError"
            | "ProgrammingError"
            | "InterfaceError"
            | "InternalError"
            | "NotSupportedError"
            | "DataError"
            | "TypeError"
            | "ValueError"
            | "UnicodeError"
            | "UnicodeDecodeError"
            | "UnicodeEncodeError"
            | "JSONDecodeError"
            | "StoreVersionError"
    )
}

/// Stated difference D1: an exception outside the `except` clause ends
/// the command with one line naming its class, status 1, after what it
/// wrote, where the reference prints a traceback.
pub fn stopped(stderr: PyStr, class: &str) -> Outcome {
    let mut stderr = stderr;
    stderr.extend(said(&cps(&format!("stopped: {class}"))));
    ended(1, Vec::new(), stderr)
}

/// `_rebuild(as_json=)` (76-121) over the owner's open.
pub fn rebuild(as_json: bool, open: impl FnOnce() -> Result<Owner, Exit>) -> Outcome {
    let Owner {
        mut store,
        mut provider,
    } = match open() {
        Ok(owner) => owner,
        Err(exit) => return ended(exit.code, Vec::new(), exit.stderr),
    };
    let path = store.path();
    let worked = attempt(store.as_mut(), provider.as_mut(), &path);
    // `finally: store.close()`: a close that raises replaces the ending.
    let (stderr, done) = match worked {
        Worked::Refused(text) => (said(&text), None),
        Worked::Stopped(class) => (Vec::new(), Some(Err(class))),
        Worked::Rebuilt(rebuilt) => (Vec::new(), Some(Ok(rebuilt))),
    };
    if let Err(e) = store.close() {
        return stopped(stderr, sqlite_class(&e));
    }
    match done {
        None => ended(1, Vec::new(), stderr),
        Some(Err(class)) => stopped(stderr, &class),
        Some(Ok(rebuilt)) => {
            let stdout = if as_json {
                report_json(&path, &rebuilt)
            } else {
                report_text(&path, &rebuilt)
            };
            ended(0, stdout, stderr)
        }
    }
}

enum Worked {
    /// `_refuse`'s text, without its prefix.
    Refused(PyStr),
    /// The class of an exception the `except` clause does not take.
    Stopped(String),
    Rebuilt(IndexRebuild),
}

fn attempt(store: &mut dyn IndexStore, provider: &mut dyn Provider, path: &[u32]) -> Worked {
    let at = |rest: &str| {
        let mut text = cps("the store at ");
        text.extend_from_slice(path);
        text.extend(cps(rest));
        text
    };
    match store.cannot_write() {
        Err(e) => return Worked::Stopped(sqlite_class(&e).to_owned()),
        Ok(Some(why)) => return Worked::Refused(at(&format!(" cannot be rebuilt here: {why}"))),
        Ok(None) => {}
    }
    match store.rebuild(provider, REBUILT_FOR_REPAIR) {
        Ok(Some(rebuilt)) => Worked::Rebuilt(rebuilt),
        // `assert rebuilt is not None`: a repair always rebuilds.
        Ok(None) => Worked::Stopped("AssertionError".to_owned()),
        // A write this build does not make (the store was rekeyed by
        // another process after the open): the reference follows and
        // rebuilds; this build refuses with the gap's text, the store as
        // it was.
        Err(e @ RespellError::Write(WriteError::NotPorted(_))) => {
            Worked::Refused(at(&format!(" was not rebuilt ({e}); nothing changed")))
        }
        Err(e) => {
            let class = class_of(&e);
            if caught(&class) {
                Worked::Refused(at(&format!(" was not rebuilt ({e}); nothing changed")))
            } else {
                Worked::Stopped(class)
            }
        }
    }
}

/// The class of the exception the reference raises where the
/// re-spelling fails as `e`: a refusal's own class, the writer check's
/// `sqlite3.OperationalError`, a callback's exception, the clock's
/// `OSError`, a payload that is not a mapping's `TypeError`, a write this
/// build does not make as `NotImplementedError`, else
/// [`RespellError::class`]. Every answer is a Python class name.
pub fn class_of(e: &RespellError) -> String {
    match e {
        RespellError::Write(WriteError::Refused { class, .. }) => (*class).to_owned(),
        RespellError::Write(WriteError::LaterWriter { .. }) => "OperationalError".to_owned(),
        RespellError::Write(WriteError::Callback(c)) => c.exception.class.clone(),
        RespellError::Write(WriteError::Clock(_)) => "OSError".to_owned(),
        RespellError::Write(WriteError::NotAnObject) => "TypeError".to_owned(),
        RespellError::Write(WriteError::NotPorted(_)) => "NotImplementedError".to_owned(),
        _ => e.class().to_owned(),
    }
}

/// `round(rebuilt.seconds, 6)`.
fn seconds(rebuilt: &IndexRebuild) -> f64 {
    round_digits(rebuilt.seconds, 6)
}

/// `json.dumps(report, indent=2) + "\n"`.
pub fn report_json(path: &[u32], rebuilt: &IndexRebuild) -> PyStr {
    let count = |n: u64| PyValue::int(i128::from(n));
    let pair = |k: &str, v: PyValue| (PyValue::str(k), v);
    let report = PyValue::Dict(vec![
        pair("status", PyValue::str("rebuilt")),
        pair("path", PyValue::Str(path.to_vec())),
        pair("reason", PyValue::str(&rebuilt.reason)),
        pair("memories", count(rebuilt.memories)),
        pair("respelled", count(rebuilt.respelled)),
        pair(
            "old_fingerprint",
            rebuilt
                .old_fingerprint
                .clone()
                .map_or(PyValue::None, PyValue::Str),
        ),
        pair("new_fingerprint", PyValue::str(&rebuilt.new_fingerprint)),
        pair("seq", PyValue::int(i128::from(rebuilt.seq))),
        pair("seconds", PyValue::Float(seconds(rebuilt))),
    ]);
    let options = DumpOptions {
        item_separator: ",",
        indent: Some(2),
        ..DumpOptions::DEFAULT
    };
    // Every value is text, an int, None or a float: nothing raises.
    let mut out = json::dumps(&report, options).unwrap_or_default();
    out.push(u32::from('\n'));
    out
}

/// The five lines of the text report: the fingerprints cut to 16 code
/// points (`none` for no old one, or an empty one), seconds as `%.3f`.
pub fn report_text(path: &[u32], rebuilt: &IndexRebuild) -> PyStr {
    let old: PyStr = match rebuilt.old_fingerprint.as_deref() {
        Some(old) if !old.is_empty() => old.iter().copied().take(16).collect(),
        _ => cps("none"),
    };
    let new: String = rebuilt.new_fingerprint.chars().take(16).collect();
    let secs = float_repr::format_fixed(rebuilt.seconds, 3).unwrap_or_default();
    let mut out = cps("bettermemory index rebuild: rebuilt\n  store ");
    out.extend_from_slice(path);
    out.extend(cps(&format!(
        "\n  {} memories, {} of them re-spelled from their bodies; the FTS5 index rebuilt \
         from them\n  tokenizer {new} (meta named ",
        rebuilt.memories, rebuilt.respelled
    )));
    out.extend(old);
    out.extend(cps(&format!(
        ")\n  log row seq {} (index_rebuilt), {secs} s under the write lock\n",
        rebuilt.seq
    )));
    out
}
