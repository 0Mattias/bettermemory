//! The CLI root (`cli/__init__.py` 73-298): `_build_parser`,
//! `_add_hook_subparser` and `main`'s routing and dispatch. The command
//! modules are trait objects ([`Command`]); the hook client, the shim and
//! the version are arguments.

use std::time::{SystemTime, UNIX_EPOCH};

use super::eval::{self, ClockOverflow, Exited};
use super::index_cmd::{self, Owner};
use super::log_cmd::{self, VerifyArgs};
use super::{Exit, UsageError};
use crate::argparse::{
    Arg, ArgumentParser, HelpText, Kind, Namespace, NotPorted, Outcome, Parsed, SpecError,
};
use crate::datetime::DateTime;
use crate::entry::route_hook_word;
use crate::pyvalue::{repr_str, PyStr, PyValue};
use crate::unicode::cps;

/// The root parser's `description=` (95-99).
pub const DESCRIPTION: &str = "MCP memory for coding agents, checked against your files and \
git history on every read. Run with no arguments to start the MCP server over stdio. Two more \
commands share your memories with your other computers: `bettermemory device --help` and \
`bettermemory sync --help`.";

/// The `help=` of `bettermemory hook` (161-165).
pub const HOOK_HELP: &str = "Run a harness hook through the daemon: session-start, stop or \
prompt. Reads the hook's stdin JSON, prints the daemon's answer, always exits 0.";

mod registry;
pub use registry::{build_product_parser, COMMANDS};

/// The formatter's width when `COLUMNS` is unset and stdout is no
/// terminal: `shutil.get_terminal_size`'s fallback of 80, less 2.
pub const DEFAULT_WIDTH: i64 = 78;

/// One command module: its subparser builder and its handler.
pub trait Command {
    fn name(&self) -> &str;
    /// `add_subparser(sub)`: adds this command's parser to `root`'s
    /// subparsers.
    fn add_subparser(&self, root: &mut ArgumentParser, width: i64) -> Result<(), SpecError>;
    /// `run(args, root_parser=, sub_parser=)` with the parsers its arm
    /// passes; a return is the reference's return (exit 0).
    fn run(
        &self,
        args: &Namespace,
        root: Option<&Formatted<'_>>,
        sub: Option<&Formatted<'_>>,
    ) -> Exit;
}

/// The parsers `main`'s arm for `cmd` passes: (root, sub), or None where
/// no arm matches (`hook` and any other name).
pub fn arm_parsers(cmd: &str) -> Option<(bool, bool)> {
    Some(match cmd {
        "migrate" | "tombstones" => (true, true),
        "rename-scope" | "completion" => (true, false),
        "export" | "episodes" | "log" | "index" | "project" | "memory" | "membership" | "eval"
        | "review" | "outside" | "capture" | "recall" | "backup" | "service" | "security"
        | "stats" | "config" | "key" => (false, true),
        "health" | "init" | "rollback" | "try" | "doctor" | "up" | "down" | "status" | "serve" => {
            (false, false)
        }
        _ => return None,
    })
}

/// `_add_hook_subparser(sub)` (152-177).
pub fn add_hook_subparser(root: &mut ArgumentParser) -> Result<(), SpecError> {
    let p = root.add_parser("hook", Some(HOOK_HELP), None)?;
    let choices = ["session-start", "stop", "prompt"]
        .map(String::from)
        .to_vec();
    p.add_argument(
        &["event"],
        Arg {
            choices: Some(choices),
            ..Arg::default()
        },
    )?;
    for flag in ["--quiet", "--dry-run"] {
        p.add_argument(
            &[flag],
            Arg {
                kind: Some(Kind::StoreTrue),
                ..Arg::default()
            },
        )?;
    }
    for opt in ["--transcript-path", "--session-id", "--prompt"] {
        p.add_argument(
            &[opt],
            Arg {
                default: Some(PyValue::None),
                ..Arg::default()
            },
        )?;
    }
    Ok(())
}

/// The first command registered under `name`.
fn registered<'a>(commands: &[&'a dyn Command], name: &str) -> Option<&'a dyn Command> {
    commands.iter().copied().find(|c| c.name() == name)
}

fn base_parser(version: &str, width: i64) -> Result<ArgumentParser, SpecError> {
    let mut parser = ArgumentParser::new("bettermemory", Some(DESCRIPTION), true);
    let version = Kind::Version(cps(&format!("bettermemory {version}")));
    parser.add_argument(
        &["--version"],
        Arg {
            kind: Some(version),
            ..Arg::default()
        },
    )?;
    parser.add_subparsers(Some("cmd"), width)?;
    Ok(parser)
}

/// `_build_parser()` (73-150) with `__version__` given. A name of
/// [`COMMANDS`] with no [`Command`] registered is skipped; `hook` is
/// always `_add_hook_subparser`'s.
pub fn build_parser(
    version: &str,
    commands: &[&dyn Command],
    width: i64,
) -> Result<ArgumentParser, SpecError> {
    let mut parser = base_parser(version, width)?;
    for name in COMMANDS {
        if name == "hook" {
            add_hook_subparser(&mut parser)?;
        } else if let Some(c) = registered(commands, name) {
            c.add_subparser(&mut parser, width)?;
        }
    }
    Ok(parser)
}

/// `subparsers[name]`: the parser `add_parser` made for `name`.
pub fn subparser<'a>(root: &'a ArgumentParser, name: &[u32]) -> Option<&'a ArgumentParser> {
    let sub = root.subparsers.as_ref()?;
    sub.parsers.iter().find(|(n, _)| n == name).map(|(_, p)| p)
}

/// How `main` ended.
#[derive(Debug, PartialEq)]
pub enum Ended {
    /// `route_hook_word` exited with `hook_main`'s code.
    Hook(i32),
    /// The parser exited: help, version, a parse error or the unknown
    /// subcommand error.
    Parser(Outcome),
    /// No subcommand: the shim ran.
    Shim(Exit),
    /// The arm of `cmd` ran its command.
    Ran { cmd: PyStr, exit: Exit },
}

/// What the reference raises before any command runs.
#[derive(Debug, PartialEq)]
pub enum Fault {
    /// `add_argument`, `add_subparsers` or `add_parser` raised.
    Spec(SpecError),
    NotPorted,
}

impl From<SpecError> for Fault {
    fn from(e: SpecError) -> Self {
        Fault::Spec(e)
    }
}

impl From<NotPorted> for Fault {
    fn from(_: NotPorted) -> Self {
        Fault::NotPorted
    }
}

/// `main()` (178-298) over `argv` (`sys.argv[1:]`).
pub fn main(
    argv: &[PyStr],
    version: &str,
    commands: &[&dyn Command],
    width: i64,
    help: &dyn HelpText,
    hook_main: impl FnOnce(&[PyStr]) -> i32,
    shim: impl FnOnce() -> Exit,
) -> Result<Ended, Fault> {
    if let Some(code) = route_hook_word(argv, hook_main) {
        return Ok(Ended::Hook(code));
    }
    let parser = build_parser(version, commands, width)?;
    let args = match parser.parse_args(argv, width, help)? {
        Parsed::Namespace(ns) => ns,
        Parsed::Exit(o) => return Ok(Ended::Parser(o)),
    };
    let cmd = match args.iter().find(|(k, _)| *k == cps("cmd")).map(|(_, v)| v) {
        Some(PyValue::None) => return Ok(Ended::Shim(shim())),
        Some(PyValue::Str(c)) => c.clone(),
        _ => return Err(Fault::NotPorted),
    };
    let arm = COMMANDS.iter().find(|n| cps(n) == cmd).and_then(|&n| {
        let (r, s) = arm_parsers(n)?;
        Some((registered(commands, n)?, r, s))
    });
    if let Some((command, r, s)) = arm {
        let sub = if s { subparser(&parser, &cmd) } else { None };
        let root = Formatted {
            parser: &parser,
            width,
        };
        let sub = sub.map(|parser| Formatted { parser, width });
        let exit = command.run(&args, r.then_some(&root), sub.as_ref());
        return Ok(Ended::Ran { cmd, exit });
    }
    let mut message = cps("unknown subcommand: ");
    message.extend(repr_str(&cmd));
    Ok(Ended::Parser(parser.error(&message, width)))
}

/// How the product process ended.
#[derive(Debug, PartialEq)]
pub enum ProductEnded {
    /// `route_hook_word` exited with `hook_main`'s code.
    Hook(i32),
    /// The parser exited: help, version, a parse error or the unknown
    /// subcommand error.
    Parser(Outcome),
    /// No subcommand: the shim ran.
    Shim(Exit),
    /// `log_cmd.run` ended: what it wrote to each stream and its status.
    Log(Outcome),
    /// `index_cmd.run` ended: what it wrote to each stream and its status.
    Index(Outcome),
    /// `eval` stopped on an exception the reference lets escape
    /// ([`Exited::Stopped`]): status 1, one line on stderr.
    Eval(Outcome),
}

/// `datetime.now(timezone.utc)` of a reading `at` of the system clock,
/// read as CPython reads a POSIX clock: the reading as a `timespec`
/// ([`timespec_of`]) through [`utc_of_timespec`].
pub fn utc_at(at: SystemTime) -> Result<DateTime, ClockOverflow> {
    let (sec, nsec) = timespec_of(at);
    utc_of_timespec(sec, nsec)
}

/// A reading of the system clock as `clock_gettime` gives it: whole
/// seconds from the epoch, floored, and 0 to 999,999,999 nanoseconds.
pub fn timespec_of(at: SystemTime) -> (i128, u32) {
    match at.duration_since(UNIX_EPOCH) {
        Ok(d) => (i128::from(d.as_secs()), d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            let back = i128::from(d.as_secs());
            match d.subsec_nanos() {
                0 => (-back, 0),
                n => (-back - 1, 1_000_000_000 - n),
            }
        }
    }
}

/// `datetime.now(timezone.utc)` of the `timespec` reading (`sec`,
/// `nsec`): `pytime_fromtimespec` makes it a `PyTime_t` count of
/// nanoseconds, `sec` times 10^9 and then plus `nsec`, each step checked
/// against i64, and a step that overflows is the OverflowError
/// `PyTime_Time` raises ([`ClockOverflow`]); `datetime_best_possible`
/// floors the count to microseconds (`_PyTime_ROUND_FLOOR`). The readings
/// held run from 1677-09-21T00:12:44Z to 2262-04-11T23:47:16.854775807Z,
/// inside the years a datetime holds.
pub fn utc_of_timespec(sec: i128, nsec: u32) -> Result<DateTime, ClockOverflow> {
    let ns = i64::try_from(sec)
        .ok()
        .and_then(|s| s.checked_mul(1_000_000_000))
        .and_then(|t| t.checked_add(i64::from(nsec)))
        .ok_or(ClockOverflow)?;
    DateTime::from_unix_micros_utc(ns.div_euclid(1_000)).map_err(|_| ClockOverflow)
}

/// `main()` (178-298) over `argv` with the product's own parser
/// ([`build_product_parser`]): every command is listed, and the ones
/// whose parser is ported run. `verify` is `_cli_log_verify`;
/// `index_open` is the owner's open `index rebuild` runs on
/// (`cli_context(migrate=False)`); `now` is the clock `eval` reads
/// (`datetime.now(timezone.utc)`), after its flag checks.
///
/// A hook word first in `argv` goes to `hook_main` before any parser is
/// built. `hook` reached through the parser (after a `--`) has no arm in
/// the reference's `main` and ends in its unknown-subcommand error.
#[allow(clippy::too_many_arguments)]
pub fn product_main(
    argv: &[PyStr],
    version: &str,
    width: i64,
    help: &dyn HelpText,
    hook_main: impl FnOnce(&[PyStr]) -> i32,
    shim: impl FnOnce() -> Exit,
    verify: impl FnOnce(VerifyArgs, &Formatted<'_>) -> Outcome,
    index_open: impl FnOnce() -> Result<Owner, Exit>,
    now: impl FnOnce() -> Result<DateTime, ClockOverflow>,
) -> Result<ProductEnded, Fault> {
    if let Some(code) = route_hook_word(argv, hook_main) {
        return Ok(ProductEnded::Hook(code));
    }
    let parser = build_product_parser(version, width)?;
    let args = match parser.parse_args(argv, width, help)? {
        Parsed::Namespace(ns) => ns,
        Parsed::Exit(o) => return Ok(ProductEnded::Parser(o)),
    };
    let cmd = match args.iter().find(|(k, _)| *k == cps("cmd")).map(|(_, v)| v) {
        Some(PyValue::None) => return Ok(ProductEnded::Shim(shim())),
        Some(PyValue::Str(c)) => c.clone(),
        _ => return Err(Fault::NotPorted),
    };
    if cmd == cps("log") {
        let sub = subparser(&parser, &cmd).ok_or(Fault::NotPorted)?;
        let sub = Formatted { parser: sub, width };
        return Ok(ProductEnded::Log(log_cmd::run(&args, &sub, help, verify)?));
    }
    if cmd == cps("index") {
        let sub = subparser(&parser, &cmd).ok_or(Fault::NotPorted)?;
        let sub = Formatted { parser: sub, width };
        let ended = index_cmd::run(&args, &sub, help, index_open)?;
        return Ok(ProductEnded::Index(ended));
    }
    if cmd == cps("eval") {
        let sub = subparser(&parser, &cmd).ok_or(Fault::NotPorted)?;
        let sub = Formatted { parser: sub, width };
        // A plan runs its mode, which is unit cli_eval-1b's.
        return match eval::run(&args, &sub, now)? {
            Err(Exited::Refused(refused)) => Ok(ProductEnded::Parser(refused)),
            Err(Exited::Stopped(stopped)) => Ok(ProductEnded::Eval(stopped)),
            Ok(_) => Err(Fault::NotPorted),
        };
    }
    if cmd == cps("hook") {
        let mut message = cps("unknown subcommand: ");
        message.extend(repr_str(&cmd));
        return Ok(ProductEnded::Parser(parser.error(&message, width)));
    }
    Err(Fault::NotPorted)
}

/// A parser as `main` hands it to a command: its formatter at the width
/// `main` was given, which is what the reference's `parser.error` reads
/// from `COLUMNS` when the command refuses.
#[derive(Clone, Copy)]
pub struct Formatted<'a> {
    pub parser: &'a ArgumentParser,
    pub width: i64,
}

impl UsageError for Formatted<'_> {
    fn prog(&self) -> &PyStr {
        &self.parser.prog
    }
    fn error(&self, message: &PyStr) -> Exit {
        let o = ArgumentParser::error(self.parser, message, self.width);
        Exit {
            code: o.code,
            stderr: o.stderr,
        }
    }
}

/// `_refuse`'s view of a parser, its formatter at [`DEFAULT_WIDTH`].
impl UsageError for ArgumentParser {
    fn prog(&self) -> &PyStr {
        &self.prog
    }
    fn error(&self, message: &PyStr) -> Exit {
        let o = ArgumentParser::error(self, message, DEFAULT_WIDTH);
        Exit {
            code: o.code,
            stderr: o.stderr,
        }
    }
}
