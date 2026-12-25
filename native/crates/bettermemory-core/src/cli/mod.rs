//! The command line (`cli/`), its first unit: the shared leaves of
//! `cli/_common.py` ([`common`]), the root parser and `main`'s
//! dispatch of `cli/__init__.py` ([`root`]), `bettermemory index`
//! ([`index_cmd`]), and `bettermemory eval`'s parser and plan ([`eval`]).
//! `bettermemory sync` ([`sync_cmd`]) and `device` ([`device_cmd`]) are
//! native only.

use crate::pyvalue::PyStr;

pub mod common;
pub mod device_cmd;
pub mod eval;
mod forget_cmd;
pub mod index_cmd;
pub mod log_args;
pub mod log_cmd;
pub mod log_report;
#[cfg(unix)]
pub mod log_verify;
pub mod membership_health;
pub mod root;
pub mod sync_cmd;

/// `SystemExit(code)` with what the command wrote to stderr before it:
/// the one way the CLI's ported code ends a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: i32,
    pub stderr: PyStr,
}

/// What `_refuse` needs of an `argparse.ArgumentParser`: its `prog` and
/// `error` (the usage line and the message on stderr, exit 2).
pub trait UsageError {
    fn prog(&self) -> &PyStr;
    fn error(&self, message: &PyStr) -> Exit;
}
