//! An exchange with another device over SSH, from both ends: what the
//! commands call, and what a daemon can.
//!
//! [`call`] starts `ssh` ([`crate::sync::ssh`]) and is done when it has
//! ended. [`answer`] is what runs on the other device, on whatever stream it
//! was started with. Both give an exchange the time limits it has not
//! itself ([`crate::sync::timed`]), and neither holds the store while it
//! waits for the other device ([`Lend`]).

use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use super::brake::MOST_FORGOTTEN;
use super::create::{Provider, System};
use super::exchange::{self, Allowed, Broken, Lend, Report, Stopped};
use super::forget::Forgotten;
use super::met;
use super::open::{open_for_writing, OpenError, WritableStore};
use super::paired;
use super::prune::Pruned;
use super::reads;
use super::received::Limits;
use super::writers::{RecordWriteError, Relink};
use crate::config::{fixed_of, Fixed};
use crate::membership_records::records::OPEN;
use crate::sync::device::{self, PublicKey};
use crate::sync::devices::Devices;
use crate::sync::ssh::{Closed, Link, Ssh, Target, COMMAND, PLAIN};
use crate::sync::timed::{Patience, TimeUp, Timed};
use crate::sync::wire::WireError;

/// How long this end waits for another program to be done with the store.
/// Shorter than the other device waits for this one ([`Patience`]).
const STORE_WAIT: f64 = 30.0;

/// The limits of what is taken from another device: those of a memory
/// written here, and what others may forget in a day.
pub fn limits() -> Limits {
    let of = |key| match fixed_of("behavior", key) {
        Some(Fixed::Int(n)) => n,
        _ => 0,
    };
    Limits {
        max_content_bytes: of("max_content_bytes"),
        max_scopes: of("max_scopes_per_write"),
        max_forgotten: MOST_FORGOTTEN,
    }
}

/// A store opened for an exchange alone.
pub struct Opened {
    store: WritableStore,
    provider: System,
}

impl Opened {
    /// Open the store at `path`. It is neither made nor given a new key:
    /// where one of the two is not found, a program that was started with
    /// another environment than the owner's is the likely reason.
    pub fn at(path: &Path, keys_dir: &Path, version: &str) -> Result<Opened, OpenError> {
        let provider = System {
            engine_version: version.to_owned(),
        };
        let mut store = open_for_writing(path, keys_dir, &provider)?;
        if reads::set_busy_timeout(store.connection(), STORE_WAIT).is_ok() {
            store.busy_timeout_seconds = STORE_WAIT;
        }
        Ok(Opened { store, provider })
    }
}

impl Opened {
    /// Where its keys are, and what it is called there.
    pub fn place(&self) -> (PathBuf, String) {
        let of = &self.store;
        (of.keys_dir().to_owned(), of.store_id().to_owned())
    }

    /// The devices it is paired with, and its own key where it has one.
    pub fn devices(&self) -> Result<(Option<Devices>, Option<PublicKey>), String> {
        let (keys, id) = self.place();
        let own = device::load(&keys, &id)
            .map_err(|e| format!("the store's device key cannot be read: {e}"))?;
        let devices = paired::devices(self.store.connection()).map_err(|e| e.to_string())?;
        Ok((devices, own.map(|key| key.public())))
    }
}

impl Opened {
    /// What is known of the last sync with the device `key`.
    pub fn met(&self, key: PublicKey) -> Result<met::Met, String> {
        met::with(self.store.connection(), key).map_err(|e| e.to_string())
    }

    /// How many questions about projects wait for the owner.
    pub fn open_questions(&self) -> rusqlite::Result<usize> {
        let sql = "SELECT count(*) FROM proposals WHERE state = ?";
        let conn = self.store.connection();
        let n: i64 = conn.query_row(sql, [OPEN], |row| row.get(0))?;
        Ok(usize::try_from(n).unwrap_or(0))
    }

    /// Is this device on a list with another one, which hears of a forget?
    pub fn has_others(&self) -> bool {
        let Ok((Some(devices), Some(own))) = self.devices() else {
            return false;
        };
        devices.named(own).is_some() && devices.listed().count() > 1
    }

    /// Is nothing that was forgotten left in the store's files?
    pub fn is_cleared(&self) -> bool {
        !self.store.has_residue().unwrap_or(true)
    }

    /// Forget `ids` here and on every other device
    /// ([`WritableStore::forget`]), or with `missing_ok` also those the store
    /// never held.
    pub fn forget(
        &mut self,
        ids: &[String],
        missing_ok: bool,
        session: Option<&str>,
    ) -> Result<Forgotten, RecordWriteError> {
        let (store, provider, reads) = (&mut self.store, &mut self.provider, Relink::default());
        let done = match missing_ok {
            true => store.forget_missing_ok(provider, ids, reads, session),
            false => store.forget(provider, ids, reads, session),
        };
        done.map(|(forgotten, _)| forgotten)
    }

    /// [`WritableStore::forget_read_at`]
    pub fn forget_read_at(
        &mut self,
        id: &str,
        at: &str,
        session: Option<&str>,
    ) -> Result<Forgotten, RecordWriteError> {
        let (store, provider) = (&mut self.store, &mut self.provider);
        store.forget_read_at(provider, id, at, Relink::default(), session)
    }

    /// [`WritableStore::prune_everywhere`] of what was removed more than
    /// `days` ago.
    pub fn prune(
        &mut self,
        days: u32,
        is_only_asked: bool,
        session: Option<&str>,
    ) -> Result<Pruned, RecordWriteError> {
        let older_than_us = i128::from(days) * 86_400_000_000;
        self.store
            .prune_everywhere(&mut self.provider, older_than_us, is_only_asked, session)
    }
}

impl Lend for Opened {
    fn lend<T>(&mut self, work: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> T) -> T {
        work(&mut self.store, &mut self.provider)
    }
}

/// Why a call did not come to its end.
#[derive(Debug)]
pub enum Why {
    /// `ssh` was not started on this device.
    NoSsh(io::Error),
    /// `ssh` did not get through, and what it said.
    Unreached(String),
    /// It got through, or ended for a reason of its own, and nothing that
    /// answers a sync was there. What was said instead.
    NoAnswer(String),
    /// It got through, and no bettermemory was found there.
    NoProgram(String),
    /// It got through, and bettermemory was found there and did not start: the
    /// ssh server of Windows 11 follows no link that a user made, and uv makes
    /// one to each Python it brings.
    NoPython(String),
    /// The other device was waited for as long as it may be, and what `ssh`
    /// said meanwhile.
    TimeUp(TimeUp, String),
    /// The exchange itself, and what `ssh` said where it was the line.
    Ended(Stopped, String),
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let said = match self {
            Why::NoSsh(e) if e.kind() == io::ErrorKind::NotFound => {
                return f.write_str("ssh was not found on this device");
            }
            Why::NoSsh(e) => return write!(f, "ssh could not be started: {e}"),
            Why::Unreached(said) => {
                f.write_str("the other device was not reached")?;
                said
            }
            Why::NoAnswer(said) => {
                f.write_str("the other device did not answer")?;
                said
            }
            Why::NoProgram(said) => {
                f.write_str(
                    "ssh got through, but found no bettermemory on the other device. Install it \
                     there for good, for example with `uv tool install bettermemory`. If it is \
                     installed, `bettermemory device join` there shows the line for \
                     ~/.ssh/authorized_keys that says where it is",
                )?;
                said
            }
            Why::NoPython(said) => {
                f.write_str(
                    "ssh got through, but bettermemory did not start on the other device. The \
                     ssh server of Windows 11 starts no program through a link, and uv puts one \
                     before its Python. Install it there with the whole version of Python, for \
                     example with `uv tool install --reinstall --python 3.13.14 bettermemory`",
                )?;
                said
            }
            Why::TimeUp(limit, said) => {
                write!(f, "{limit}")?;
                said
            }
            Why::Ended(why, said) => {
                write!(f, "{why}")?;
                said
            }
        };
        if said.is_empty() {
            Ok(())
        } else {
            write!(f, ". ssh said: {said}")
        }
    }
}

/// A call that did not come to its end, and what it had done here.
#[derive(Debug)]
pub struct Failed {
    pub why: Why,
    pub report: Report,
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.why.fmt(f)
    }
}

impl std::error::Error for Failed {}

impl From<Why> for Box<Failed> {
    fn from(why: Why) -> Self {
        let report = Report::default();
        Box::new(Failed { why, report })
    }
}

/// Is the store paired? Nobody is called for one that is not.
fn is_paired(store: &mut impl Lend) -> Result<(), Stopped> {
    match store.lend(|store, _| paired::devices(store.connection())) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(Stopped::Refused(
            "this device is not paired with another".into(),
        )),
        Err(e) => Err(e.into()),
    }
}

/// Exchange with the device that `ssh` finds at `target`. `ssh` has ended
/// when this returns.
pub fn call(
    store: &mut impl Lend,
    ssh: &Ssh,
    target: &Target,
    limits: Limits,
    allowed: &Allowed,
) -> Result<Report, Box<Failed>> {
    is_paired(store).map_err(|why| Why::Ended(why, String::new()))?;
    let done = talked(ssh, target, |link| {
        exchange::call(store, link, limits, allowed).map_err(|broken| {
            let Broken { why, report } = *broken;
            Box::new((why, report))
        })
    });
    // Where `ssh` is not to be had nothing is known of the other device.
    let done = match done.map_err(|ended| *ended) {
        Err((why @ Why::NoSsh(_), _)) => return Err(why.into()),
        Err((why, report)) => Err(Box::new(Failed { why, report })),
        Ok(report) => Ok(report),
    };
    let _ = store.lend(|store, provider| note(store, provider, target, &done));
    done
}

/// Have `ssh` call `target`, and `talk` over the line. `ssh` has ended when
/// this returns.
///
/// Nobody can say beforehand what the other device is, and one with Windows
/// does not know [`COMMAND`]. So where that came to nothing, and nothing there
/// said that it is bettermemory, [`PLAIN`] is asked for as well. Nothing of
/// it is kept: which one a device knows changes when its owner changes it.
pub(super) fn talked<T, R: Default>(
    ssh: &Ssh,
    target: &Target,
    mut talk: impl FnMut(&mut Link) -> Result<T, Box<(Stopped, R)>>,
) -> Result<T, Box<(Why, R)>> {
    let mut once = |command| {
        let mut link = match ssh.call(target, command) {
            Ok(link) => link,
            Err(e) => {
                let ended = (Why::NoSsh(e), R::default());
                return Err(Box::new((ended, Closed::default())));
            }
        };
        let ended = talk(&mut link);
        let closed = link.end();
        ended.map_err(|ended| {
            let (why, rest) = *ended;
            Box::new(((why_of(why, closed.clone()), rest), closed))
        })
    };
    let ((why, rest), first) = match once(COMMAND) {
        Ok(done) => return Ok(done),
        Err(failed) => *failed,
    };
    if !matches!(why, Why::NoAnswer(_) | Why::NoProgram(_)) || !first.is_worth_another() {
        return Err(Box::new((why, rest)));
    }
    once(PLAIN).map_err(|failed| {
        let (ended, second) = *failed;
        // What is wrong is not that this one is missing, where the first one
        // was there and said something.
        let is_missing = !second.heard && second.is_missing();
        if is_missing && !first.is_missing() && !first.said.is_empty() {
            Box::new((why, rest))
        } else {
            Box::new(ended)
        }
    })
}

/// Keep where the other device was found, and why it was not. What became of
/// the exchange does not hang on it.
fn note(
    store: &WritableStore,
    provider: &mut dyn Provider,
    target: &Target,
    done: &Result<Report, Box<Failed>>,
) -> Result<(), RecordWriteError> {
    let conn = store.connection();
    let Some(devices) = paired::devices(conn)? else {
        return Ok(());
    };
    let target = target.to_string();
    let with = match done {
        Ok(report) => &report.with,
        Err(failed) => &failed.report.with,
    };
    if let Some(device) = devices.listed().find(|device| device.name == *with) {
        met::found(conn, device.key, &target)?;
    }
    if let (Err(failed), Ok(now)) = (done, provider.wall_now()) {
        let why = failed.why.to_string();
        met::failed(conn, &devices, &target, &now.isoformat_utc(), &why)?;
    }
    Ok(())
}

/// What the `bettermemory.exe` that uv puts on the PATH says where it does not
/// get to its Python.
const TRAMPOLINE: &str = "uv trampoline failed to spawn Python";

/// What `stopped` comes from, going by how `ssh` ended.
fn why_of(stopped: Stopped, closed: Closed) -> Why {
    let Stopped::Wire(WireError::Lost(e)) = &stopped else {
        // The two talked: what `ssh` has to say is not about this.
        return Why::Ended(stopped, String::new());
    };
    match TimeUp::of(e) {
        Some(limit) => Why::TimeUp(limit, closed.said),
        None if closed.heard => Why::Ended(stopped, closed.said),
        None if closed.code == Some(255) => Why::Unreached(closed.said),
        None if closed.is_missing() => Why::NoProgram(closed.said),
        None if closed.said.contains(TRAMPOLINE) => Why::NoPython(closed.said),
        None => Why::NoAnswer(closed.said),
    }
}

/// Answer the device that [`call`]s at the other end of `from` and `to`.
pub fn answer(
    store: &mut impl Lend,
    from: impl Read + Send + 'static,
    to: impl Write + Send + 'static,
    patience: Patience,
    limits: Limits,
) -> Result<Report, Box<Broken>> {
    let mut line = Timed::over(from, to, patience).map_err(|e| {
        let why = Stopped::Wire(WireError::Lost(e));
        let report = Report::default();
        Box::new(Broken { why, report })
    })?;
    exchange::answer(store, &mut line, limits)
}
