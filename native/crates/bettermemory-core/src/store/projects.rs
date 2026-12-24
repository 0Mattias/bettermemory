//! Which project a memory is in, from one paired store to another.
//!
//! A memory's versions say what it says and not where it belongs, and a
//! project has another id in every store. So a message of memories describes
//! the projects they are in, parents first, each with the boundary it is in
//! ([`WALL`]), and says for each memory which of those it is, or that it is for every project ([`describe`]). The store
//! that takes them finds each project among its own, or makes one
//! ([`Arriving`]), by the rules an import has
//! ([`crate::membership::portable`]).
//!
//! Those rules go by what a project shows: its commits, remotes and files.
//! That changes with every commit, and some projects show nothing. So a
//! project also carries the names other devices know it by
//! ([`KNOWN`]): the device's key and a tag for the project there, with those
//! it had on the devices it came through. A store keeps these as it keeps the
//! id in a project's file, and from then on the project is found by them,
//! whatever it shows. What one device says of another's project is kept apart
//! ([`HEARD`]) and counts for less than what the project shows.
//!
//! A home is written once. A memory that has one here keeps it.
//!
//! None of this is signed. It comes from a device on the owner's list, as
//! the memories with it do, and decides where a memory is shown, not what
//! it says.

use std::cell::RefCell;
use std::collections::BTreeMap;

use rusqlite::Connection;
use sha2::{Digest, Sha256};

use super::membership as rows;
use super::tx::Transaction;
use super::write::{WriteError, WriteNotPorted};
use super::writers::RecordWriteError;
use crate::datetime::DateTime;
use crate::erasure::with_field;
use crate::log::LogRow;
use crate::membership::portable::{Around, Source};
use crate::membership::shared_heal::MembershipLog;
use crate::membership::{
    Error, LivenessSeam, Membership, MembershipStore, Options, Query, Written,
};
use crate::membership_records::identity::{ImportedProject, PortableIdentity};
use crate::membership_records::records::{Checkout, View};
use crate::pyvalue::{PyStr, PyValue};
use crate::sync::device::PublicKey;
use crate::unicode::{cps, to_string};

/// What a name begins with that a device gave a project of its own, before the
/// device's key and the project's tag there ([`tag`]). It is kept with the ids
/// of project files, none of which begins so.
const KNOWN: &str = "sync:";

/// The same for a name that another device than its own brought. It is sent
/// on as the name it is.
const HEARD: &str = "heard:";

/// What stands before either where the project is in a boundary on its device
/// whose folder is none here. The one it is here then is not the one it was
/// when it was in none. It is not sent on: nobody could tell the two apart.
const INSIDE: &str = "inside:";

/// Where a described project says the place of the boundary around it, or null
/// where it is in none or is one. A repository in a workspace has no parent,
/// so nothing else says it, and what is on either side of a boundary is never
/// taken for the same project.
const WALL: &str = "wall";

/// Where it says whether the owner split it off another one, as they do with a
/// fork that is to be apart from what it was forked from. The two are never
/// made one by what both show.
const SPLIT: &str = "split";

/// The most projects one message describes. Each one that is new to a store
/// is looked for among all it has.
const MOST_PROJECTS: usize = 100;

/// The most of each thing a project shows, the most names of it, and the most
/// characters of one. Each name is looked for by itself.
const MOST_SHOWN: usize = 64;
const MOST_NAMES: usize = 32;
const MOST_CHARS: usize = 1_000;

/// This machine, as the store's checkouts name it, and which of them are
/// there now. Where a project may be one of this store's and it is not sure,
/// the owner is asked in one that is.
#[derive(Clone, Debug)]
pub struct Here {
    pub machine: PyStr,
    pub liveness: fn(&Checkout, &View) -> PyStr,
}

impl Default for Here {
    /// No machine is known, and no checkout.
    fn default() -> Here {
        Here {
            machine: Vec::new(),
            liveness: |_, _| cps("gone"),
        }
    }
}

/// What came with the memories of one message ([`describe`]).
#[derive(Clone, Copy, Debug)]
pub struct Sent<'a> {
    pub projects: &'a [PyValue],
    pub homes: &'a PyValue,
    /// The other device's name.
    pub from: &'a str,
    pub here: &'a Here,
}

type Failure = Error<WriteError>;

/// A store that is only read.
struct Reading<'a>(&'a Connection);

/// A store inside a transaction that is open.
struct Writing<'a, 't>(RefCell<&'a mut Transaction<'t>>);

fn read_rows(conn: &Connection, table: &str, query: &Query) -> Result<Vec<PyValue>, WriteError> {
    let within = query.column_in.as_ref();
    let within = within.map(|(column, values)| (column.as_slice(), values.as_slice()));
    let equal = query.where_.as_deref();
    rows::membership_rows(conn, table, equal, within, &query.order_by)
}

fn read_log(
    conn: &Connection,
    kinds: Option<&[&str]>,
    checkout: Option<&[u32]>,
) -> Result<Vec<LogRow>, WriteError> {
    let kinds: Option<Vec<PyValue>> =
        kinds.map(|all| all.iter().map(|kind| PyValue::str(kind)).collect());
    let checkout = checkout.map(|id| PyValue::Str(id.to_vec()));
    rows::membership_log(conn, kinds.as_deref(), 0, checkout.as_ref())
}

fn fields(row: &PyValue) -> &[(PyValue, PyValue)] {
    match row {
        PyValue::Dict(items) => items,
        _ => &[],
    }
}

fn session_of(session: Option<&[u32]>) -> Option<String> {
    session.and_then(to_string)
}

fn read_only<T>() -> Result<T, WriteError> {
    Err(WriteError::NotPorted(WriteNotPorted::Value(
        "a write where a store is only read",
    )))
}

impl MembershipStore for Reading<'_> {
    type Error = WriteError;
    fn in_batch(&self) -> bool {
        true
    }
    fn batch<T>(&self, f: &mut dyn FnMut() -> Result<T, Failure>) -> Result<T, Failure> {
        f()
    }
    fn put_membership(
        &self,
        _: &[u32],
        _: &PyValue,
        _: Option<&[u32]>,
    ) -> Result<Written, WriteError> {
        read_only()
    }
    fn delete_membership(
        &self,
        _: &[u32],
        _: &PyValue,
        _: Option<&[u32]>,
    ) -> Result<Written, WriteError> {
        read_only()
    }
    fn record_membership(
        &self,
        _: &[u32],
        _: &PyValue,
        _: Option<&[u32]>,
    ) -> Result<Written, WriteError> {
        read_only()
    }
    fn membership_rows(&self, table: &str, query: &Query) -> Result<Vec<PyValue>, WriteError> {
        read_rows(self.0, table, query)
    }
    fn next_membership_id(&self, _: &str, _: &str) -> Result<PyStr, WriteError> {
        read_only()
    }
    fn next_membership_number(&self, _: &str, _: &str) -> Result<i64, WriteError> {
        read_only()
    }
}

impl MembershipStore for Writing<'_, '_> {
    type Error = WriteError;
    fn in_batch(&self) -> bool {
        true
    }
    /// The transaction is open: whoever opened it takes back what fails.
    fn batch<T>(&self, f: &mut dyn FnMut() -> Result<T, Failure>) -> Result<T, Failure> {
        f()
    }
    fn put_membership(
        &self,
        kind: &[u32],
        row: &PyValue,
        session: Option<&[u32]>,
    ) -> Result<Written, WriteError> {
        let session = session_of(session);
        let mut tx = self.0.borrow_mut();
        let row = tx.put_membership(kind, fields(row), session.as_deref())?;
        Ok(Written { seq: row.seq })
    }
    fn delete_membership(
        &self,
        kind: &[u32],
        key: &PyValue,
        session: Option<&[u32]>,
    ) -> Result<Written, WriteError> {
        let session = session_of(session);
        let mut tx = self.0.borrow_mut();
        let row = tx.delete_membership(kind, fields(key), session.as_deref())?;
        Ok(Written { seq: row.seq })
    }
    fn record_membership(
        &self,
        kind: &[u32],
        payload: &PyValue,
        session: Option<&[u32]>,
    ) -> Result<Written, WriteError> {
        let session = session_of(session);
        let mut tx = self.0.borrow_mut();
        let row = tx.record_membership(kind, fields(payload), session.as_deref())?;
        Ok(Written { seq: row.seq })
    }
    fn membership_rows(&self, table: &str, query: &Query) -> Result<Vec<PyValue>, WriteError> {
        read_rows(self.0.borrow().connection(), table, query)
    }
    fn next_membership_id(&self, table: &str, prefix: &str) -> Result<PyStr, WriteError> {
        let tx = self.0.borrow();
        rows::next_membership_id(tx.connection(), table, prefix).map(|id| cps(&id))
    }
    fn next_membership_number(&self, table: &str, column: &str) -> Result<i64, WriteError> {
        let tx = self.0.borrow();
        let next = rows::next_membership_number(tx.connection(), table, &cps(column))?;
        i64::try_from(next)
            .map_err(|_| WriteError::NotPorted(WriteNotPorted::Value("an int past 64 bits")))
    }
}

impl MembershipLog for Reading<'_> {
    fn membership_log(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
    ) -> Result<Vec<LogRow>, WriteError> {
        read_log(self.0, kinds, checkout)
    }
}

impl MembershipLog for Writing<'_, '_> {
    fn membership_log(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
    ) -> Result<Vec<LogRow>, WriteError> {
        read_log(self.0.borrow().connection(), kinds, checkout)
    }
}

fn failed(e: Failure) -> RecordWriteError {
    match e {
        Error::Store(e) => e.into(),
        Error::Raised(e) => e.into(),
    }
}

/// What [`describe`] says.
pub struct Described {
    /// Parents first.
    pub projects: PyValue,
    /// By the id of a memory the place of its project there, or null where it
    /// is for every project. A memory the store has no home for is not in it.
    pub homes: PyValue,
    /// Are they all there? A message has [`MOST_PROJECTS`] at most.
    pub is_whole: bool,
}

/// The projects of the memories `ids` and which each is in, on the device
/// `own`, as [`Arriving`] reads them. With `names_only` each is described by
/// its own name for it and nothing it shows.
pub fn describe(
    conn: &Connection,
    own: PublicKey,
    ids: &[String],
    names_only: bool,
) -> Result<Described, RecordWriteError> {
    let nobody = Here::default();
    let mut model = Membership::new(
        Reading(conn),
        nobody.machine,
        Options {
            liveness: LivenessSeam::Given(Box::new(nobody.liveness)),
            token_writer: None,
            now: Box::new(|| unreachable!("nothing is written")),
            session: None,
        },
    );
    let ids: Vec<PyStr> = ids.iter().map(|id| cps(id)).collect();
    let out = model.exported_with_walls(&ids).map_err(failed)?;
    let mut projects = Vec::new();
    let is_whole = out.projects.len() <= MOST_PROJECTS;
    let tags = tags(&mut model).map_err(failed)?;
    let split = model.split_off_here().map_err(failed)?;
    let walled = out.projects.into_iter().zip(out.walls);
    for ((id, mut identity), wall) in walled.take(MOST_PROJECTS) {
        // Its own first, then those of the projects merged into it.
        let named = |id: &PyStr| {
            tags.get(id)
                .map(|tag| [named_by(own), tag.clone()].concat())
        };
        let mut known = Vec::from_iter(named(&id));
        let merged = model.members(&id).map_err(failed)?;
        known.extend(merged.iter().filter(|one| **one != id).filter_map(named));
        let (others, files): (Vec<PyStr>, Vec<PyStr>) = identity
            .file_ids
            .into_iter()
            .partition(|id| is_sync_name(id));
        let is_told = |name: &&PyStr| bare(name).len() == name.len();
        known.extend(others.iter().filter(is_told).map(|name| as_known(name)));
        identity.file_ids = files;
        // The rest of an address can be a key to it, or a path here.
        identity.remotes.retain(|one| is_plain(one));
        if names_only {
            known.truncate(1);
            identity.file_ids.clear();
            identity.remotes.clear();
            identity.witnesses.clear();
        }
        known.truncate(MOST_NAMES);
        for list in [&mut known, &mut identity.file_ids, &mut identity.remotes] {
            list.retain(|one| one.len() <= MOST_CHARS);
            list.truncate(MOST_SHOWN);
        }
        identity.name.truncate(MOST_CHARS);
        let known = PyValue::List(known.into_iter().map(PyValue::Str).collect());
        let wall = wall.map_or(PyValue::None, |at| PyValue::int(at as i128));
        let mut said = identity.to_json();
        for (field, value) in [
            ("known", known),
            (WALL, wall),
            (SPLIT, PyValue::Bool(split.contains(&id))),
        ] {
            said = with_field(&said, field, value);
        }
        projects.push(said);
    }
    let homes = out.homes.into_iter().filter(|home| {
        let there = home.project.is_none_or(|at| at < projects.len());
        there && home.kind == cps("memory")
    });
    let homes = homes.map(|home| {
        let at = home.project.map(|at| PyValue::int(at as i128));
        (PyValue::Str(home.record), at.unwrap_or(PyValue::None))
    });
    let homes = PyValue::Dict(homes.collect());
    Ok(Described {
        projects: PyValue::List(projects),
        homes,
        is_whole,
    })
}

/// What every name begins with by which the device `key` is known to have a
/// project.
fn named_by(key: PublicKey) -> PyStr {
    cps(&format!("{KNOWN}{}:", key.to_hex()))
}

/// Is `remote` a host and a path and nothing else? Only a number can follow
/// the host. What stands before an `@`, or after a `?`, a `#` or a `;`, can be
/// a password or a token, and what has a `:` elsewhere can be a command.
fn is_plain(remote: &[u32]) -> bool {
    let remote = to_string(remote).unwrap_or_default();
    let (host, path) = remote.split_once('/').unwrap_or((&remote, ""));
    let (host, port) = host.split_once(':').unwrap_or((host, ""));
    let is_fine = |c: char| c.is_alphanumeric() || "-._~%+/".contains(c);
    !host.is_empty()
        && !host.starts_with('.')
        && port.chars().all(|c| c.is_ascii_digit())
        && host.chars().chain(path.chars()).all(is_fine)
}

/// Is `file_id` no file's, but a name that came with a memory?
pub(crate) fn is_sync_name(file_id: &[u32]) -> bool {
    [KNOWN, HEARD, INSIDE]
        .iter()
        .any(|begins| file_id.starts_with(&cps(begins)))
}

/// `name` without what says that it is one from inside of a boundary.
fn bare(name: &[u32]) -> &[u32] {
    name.strip_prefix(cps(INSIDE).as_slice()).unwrap_or(name)
}

/// A name as it is sent, whoever brought it here.
fn as_known(name: &[u32]) -> PyStr {
    match name.strip_prefix(cps(HEARD).as_slice()) {
        Some(rest) => [cps(KNOWN).as_slice(), rest].concat(),
        None => name.to_vec(),
    }
}

/// `name` as it is kept where another device than its own brought it.
fn as_heard(name: &[u32]) -> PyStr {
    let rest = name.strip_prefix(cps(KNOWN).as_slice()).unwrap_or(name);
    [cps(HEARD).as_slice(), rest].concat()
}

/// What tells one project of this store from any other it had or will have.
/// The id alone does not: a store put back from a backup gives the next
/// project one that another project had.
fn tag(id: &[u32], minted: &[u32]) -> PyStr {
    let mut hash = Sha256::new();
    hash.update("bettermemory project\0");
    for part in [id, minted] {
        for one in part {
            hash.update(one.to_be_bytes());
        }
        hash.update([0xff; 4]);
    }
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    cps(&hex[..TAG])
}

/// The length of a [`tag`].
const TAG: usize = 32;

/// The tag of each project of the store, by its id.
fn tags<S: MembershipStore>(
    model: &mut Membership<S>,
) -> Result<BTreeMap<PyStr, PyStr>, Error<S::Error>> {
    let all = model.all_projects()?;
    let ids = all.ids().to_vec();
    let of = |id: PyStr| all.get(&id).map(|p| (id.clone(), tag(&id, &p.minted)));
    Ok(ids.into_iter().filter_map(of).collect())
}

/// The projects of a message, and those of them that were found here.
pub(super) struct Arriving<'a> {
    own: PublicKey,
    other: Option<PublicKey>,
    sent: Option<Sent<'a>>,
    /// By their place in the message, and last the unknown one.
    found: Vec<Option<ImportedProject>>,
    /// The projects made here, by their [`tag`].
    made: Option<BTreeMap<PyStr, PyStr>>,
}

/// One described project, read and not looked for yet.
struct Read {
    identity: PortableIdentity,
    known: Vec<PyStr>,
    parent: Option<usize>,
    wall: Option<usize>,
    is_split: bool,
}

fn strings(value: Option<&PyValue>) -> Option<Vec<PyStr>> {
    let Some(PyValue::List(items)) = value else {
        return None;
    };
    let text = |item: &PyValue| match item {
        PyValue::Str(text) => Some(text.clone()),
        _ => None,
    };
    items.iter().map(text).collect()
}

/// Is `name` a device's key with a tag, or with none for what comes from it
/// in no project ([`Arriving::unknown`])?
fn is_whole(name: &[u32]) -> bool {
    let hex = |part: &[u32], most: usize| {
        let is_digit = |c: &u32| matches!(char::from_u32(*c), Some('0'..='9' | 'a'..='f'));
        part.len() == most && part.iter().all(is_digit)
    };
    let rest = name.strip_prefix(cps(KNOWN).as_slice());
    rest.and_then(|rest| rest.split_at_checked(64))
        .is_some_and(|(key, rest)| {
            let tag = rest.strip_prefix(&[u32::from(':')]);
            hex(key, 64) && tag.is_some_and(|tag| tag.is_empty() || hex(tag, TAG))
        })
}

/// The project at `at`, as `sent`.
fn read(sent: &[PyValue], at: usize) -> Result<Read, String> {
    let row = sent.get(at).ok_or("its project is not described")?;
    let identity = PortableIdentity::from_json(row)
        .map_err(|why| to_string(&why).unwrap_or_else(|| "its project cannot be read".into()))?;
    let known = strings(row.get("known")).ok_or("its project has no name to know it by")?;
    if known.is_empty() || !known.iter().all(|name| is_whole(name)) {
        return Err("its project has no name to know it by".to_owned());
    }
    if known.len() > MOST_NAMES {
        return Err("its project shows too much".to_owned());
    }
    if identity.file_ids.iter().any(|one| is_sync_name(one)) {
        return Err("its project calls another store's name a file".to_owned());
    }
    let lists = [&known, &identity.file_ids, &identity.remotes];
    let long = |one: &PyStr| one.len() > MOST_CHARS;
    if lists
        .iter()
        .any(|list| list.len() > MOST_SHOWN || list.iter().any(long))
        || long(&identity.name)
    {
        return Err("its project shows too much".to_owned());
    }
    let parent = match &identity.parent {
        None => None,
        // Parents come first, so no chain of them goes round.
        Some(parent) => Some(
            parent
                .parse()
                .ok()
                .filter(|parent| *parent < at)
                .ok_or("its project comes before the one it is in")?,
        ),
    };
    let wall = match row.get(WALL) {
        Some(PyValue::None) => None,
        // The same for these.
        Some(PyValue::Int(wall)) => Some(
            wall.parse()
                .ok()
                .filter(|wall| *wall < at)
                .ok_or("its project comes before the boundary it is in")?,
        ),
        _ => return Err("its project does not say what boundary it is in".to_owned()),
    };
    let Some(PyValue::Bool(is_split)) = row.get(SPLIT) else {
        return Err("its project does not say if it was split off".to_owned());
    };
    Ok(Read {
        identity,
        known,
        parent,
        wall,
        is_split: *is_split,
    })
}

impl<'a> Arriving<'a> {
    /// For the store of the device `own`, from `other`.
    pub(super) fn of(
        own: PublicKey,
        other: Option<PublicKey>,
        sent: Option<Sent<'a>>,
    ) -> Arriving<'a> {
        Arriving {
            own,
            other,
            found: vec![None; sent.map_or(0, |sent| sent.projects.len().min(MOST_PROJECTS)) + 1],
            sent,
            made: None,
        }
    }

    /// Give the memory `id`, which was taken in `tx`, the home that came with
    /// it, where it has none here. Why it is not in the project it came from,
    /// if one is said and it is not.
    ///
    /// Where the other device names no project that can be read, a memory that
    /// `is_new` here goes to one of its own ([`Arriving::unknown`]). With no
    /// home it would be taken for one from before there were projects, and be
    /// shown in all of them.
    pub(super) fn home(
        &mut self,
        tx: &mut Transaction<'_>,
        id: &str,
        is_new: bool,
        session: Option<&str>,
    ) -> Result<Option<String>, RecordWriteError> {
        let Some(sent) = self.sent else {
            return Ok(None);
        };
        let at = match sent.homes.get(id) {
            None => Err(None),
            Some(PyValue::None) => Ok(None),
            Some(PyValue::Int(at)) => Ok(Some(at.parse::<usize>().unwrap_or(usize::MAX))),
            Some(_) => Err(Some("its project is not described".to_owned())),
        };
        // All it needs is read before anything is written.
        let to_find = at.and_then(|at| Ok((at, self.to_find(sent.projects, at).map_err(Some)?)));
        let (at, mut chain, why) = match to_find {
            Ok((at, chain)) => (at, chain, None),
            Err(why) if !is_new => return Ok(why),
            Err(why) => {
                let unknown = self.found.len() - 1;
                let one = self.unknown(sent.from);
                let chain = self.found[unknown].is_none().then_some((unknown, one));
                (Some(unknown), chain.into_iter().collect(), why)
            }
        };
        let now: DateTime = tx.log_now()?;
        let mut model = Membership::new(
            Writing(RefCell::new(tx)),
            sent.here.machine.clone(),
            Options {
                liveness: LivenessSeam::Given(Box::new(sent.here.liveness)),
                token_writer: None,
                now: Box::new(move || now),
                session: session.map(cps),
            },
        );
        let name = cps(sent.from);
        let from = Source {
            source: &name,
            store: None,
        };
        if self.made.is_none() && !chain.is_empty() {
            let tags = tags(&mut model).map_err(failed)?;
            self.made = Some(tags.into_iter().map(|(id, tag)| (tag, id)).collect());
        }
        let whose = Whose {
            here: named_by(self.own),
            there: self.other.map(named_by),
            made: self.made.as_ref(),
        };
        while let Some((at, one)) = chain.pop() {
            let id = |at: Option<usize>| Some(self.found[at?].as_ref()?.project.clone());
            let (parent, wall) = (id(one.parent), id(one.wall));
            let around = Around {
                parent: parent.as_deref(),
                wall: wall.as_deref(),
                is_split: one.is_split,
                skips_gone: true,
            };
            let is_none_here = is_none_here(&mut model, around).map_err(failed)?;
            let around = Around {
                is_split: around.is_split || is_none_here,
                ..around
            };
            let found = find(&mut model, &one, &whose, from, around).map_err(failed)?;
            self.found[at] = Some(found);
        }
        let project = at.and_then(|at| self.found[at].as_ref());
        model
            .import_home(&cps(id), &cps("memory"), project, from)
            .map_err(failed)?;
        Ok(why)
    }

    /// The project at `at` and all it is in that were not looked for yet, the
    /// last one first to be.
    fn to_find(&self, sent: &[PyValue], at: Option<usize>) -> Result<Vec<(usize, Read)>, String> {
        let mut chain = BTreeMap::new();
        let mut next = Vec::from_iter(at);
        while let Some(at) = next.pop() {
            if at >= self.found.len() - 1 {
                return Err("its project is not described".to_owned());
            }
            if self.found[at].is_some() || chain.contains_key(&at) {
                continue;
            }
            let one = read(sent, at)?;
            next.extend(one.parent.into_iter().chain(one.wall));
            chain.insert(at, one);
        }
        // What a project is in stands before it.
        Ok(chain.into_iter().rev().collect())
    }

    /// The project here for what comes from the other device with none.
    fn unknown(&self, from: &str) -> Read {
        Read {
            identity: PortableIdentity::named(cps(&format!("unknown, from {from}"))),
            known: vec![match self.other {
                Some(other) => named_by(other),
                None => cps(KNOWN),
            }],
            parent: None,
            wall: None,
            is_split: false,
        }
    }
}

/// Whose name a name is.
struct Whose<'a> {
    /// What this device's own begin with, and those of the one that sends.
    here: PyStr,
    there: Option<PyStr>,
    made: Option<&'a BTreeMap<PyStr, PyStr>>,
}

impl Whose<'_> {
    /// Is `name` one that the device that sends gave a project of its own?
    /// What it says that others call it is hearsay.
    fn is_theirs(&self, name: &[u32]) -> bool {
        let there = self.there.as_ref();
        there.is_some_and(|there| name.starts_with(there))
    }

    /// `name` as it is kept.
    fn kept(&self, name: &[u32]) -> PyStr {
        match self.is_theirs(name) {
            true => name.to_vec(),
            false => as_heard(name),
        }
    }

    /// The project that was made here under `name`. A name of this device's
    /// that no project has is from before a backup was put back, and is kept
    /// as any other.
    fn made(&self, name: &[u32]) -> Option<&PyStr> {
        self.made?.get(name.strip_prefix(self.here.as_slice())?)
    }
}

/// Does `identity` show nothing that another project could show as well?
fn shows_nothing(identity: &PortableIdentity) -> bool {
    identity.file_ids.is_empty() && identity.witnesses.is_empty() && identity.remotes.is_empty()
}

/// Is the project `is` only known here by what the device that sends said of
/// it? Then all that is in it came as that device had it, and what it says of
/// it now is all there is to say.
fn is_theirs_alone<S: MembershipLog>(
    model: &mut Membership<S>,
    is: &PyStr,
    whose: &Whose<'_>,
) -> Result<bool, Error<S::Error>> {
    let mut names = model.portable_identity(is, None)?.file_ids;
    // What it said that others call it does not count: they did not.
    names.retain(|name| bare(name).starts_with(&cps(KNOWN)));
    let is_alone = !names.is_empty() && names.iter().all(|name| whose.is_theirs(bare(name)));
    Ok(is_alone && model.is_only_imported(is)?)
}

/// May what `one` says be in the project `is`, by a name? Not across a
/// boundary, unless the project can come into that ([`keep_up`]).
fn is_beside<S: MembershipLog>(
    model: &mut Membership<S>,
    is: &PyStr,
    (one, whose): (&Read, &Whose<'_>),
    around: Around<'_>,
) -> Result<bool, Error<S::Error>> {
    let known = model.project(is)?;
    if one.identity.boundary || known.boundary || known.tenant == model.tenant_in(around)? {
        return Ok(true);
    }
    Ok(known.tenant.is_none() && is_theirs_alone(model, is, whose)?)
}

/// Is the folder that is a boundary there, by what `around` says, none here?
/// Then nobody can tell which side of it a project here is on.
fn is_none_here<S: MembershipLog>(
    model: &mut Membership<S>,
    around: Around<'_>,
) -> Result<bool, Error<S::Error>> {
    let Some(wall) = around.wall else {
        return Ok(false);
    };
    let wall = model.canon(wall)?;
    Ok(!model.project(&wall)?.boundary)
}

/// The project here that the first of `names` that is one says.
fn named<S: MembershipLog>(
    model: &mut Membership<S>,
    names: &[PyStr],
) -> Result<Option<PyStr>, Error<S::Error>> {
    for name in names {
        if let Some(id) = model.file_binding_read(name)? {
            return Ok(Some(model.canon(&id)?));
        }
    }
    Ok(None)
}

/// Does the device that sends tell the project `is` from what `one` says? It
/// has it by a name that is none of its names for `one`.
fn is_another<S: MembershipLog>(
    model: &mut Membership<S>,
    is: &PyStr,
    (one, whose): (&Read, &Whose<'_>),
) -> Result<bool, Error<S::Error>> {
    let names = model.portable_identity(is, None)?.file_ids;
    let mut names = names.iter().map(|name| bare(name).to_vec());
    Ok(names.any(|name| whose.is_theirs(&name) && !one.known.contains(&name)))
}

/// Let the project `is` stand and show what `one` does by now, where only the
/// device that sends spoke of it.
fn keep_up<S: MembershipLog>(
    model: &mut Membership<S>,
    is: &PyStr,
    (one, whose): (&Read, &Whose<'_>),
    from: Source<'_>,
    around: Around<'_>,
) -> Result<(), Error<S::Error>> {
    let known = model.project(is)?;
    let was_outside = match one.identity.boundary {
        true => !known.boundary,
        false => known.tenant.is_none() && model.tenant_in(around)?.is_some(),
    };
    let shows_more = !shows_nothing(&one.identity) && nothing_shown_by(model, is)?;
    if !(was_outside || shows_more) || !is_theirs_alone(model, is, whose)? {
        return Ok(());
    }
    if was_outside {
        let mut outside = Vec::new();
        if one.identity.boundary {
            for inner in model.all_projects()?.ids().to_vec() {
                let is_inner = inner != *is && model.canon(&inner)? == inner;
                if is_inner
                    && model.chain_of(Some(&inner))?.contains(is)
                    && !is_theirs_alone(model, &inner, whose)?
                {
                    outside.push(inner);
                }
            }
        }
        model.now_inside(is, one.identity.boundary, &outside, around)?;
    }
    // Where another one here shows it, the owner is to join the two.
    if shows_more && !around.is_split && model.joined(&one.identity, around)?.1.is_empty() {
        model.now_shows(is, &one.identity, from)?;
    }
    Ok(())
}

/// Does the project `id` show nothing here but the names that came for it?
fn nothing_shown_by<S: MembershipLog>(
    model: &mut Membership<S>,
    id: &[u32],
) -> Result<bool, Error<S::Error>> {
    let mut here = model.portable_identity(id, None)?;
    here.file_ids.retain(|file| !is_sync_name(file));
    Ok(shows_nothing(&here))
}

/// The project here that `one` is, which is known by all its names then:
///
/// 1. the one that the device that sends said it is before;
/// 2. one that shows the same beyond doubt, where no other project of that
///    device does;
/// 3. one that it says another device, or this one, calls so, or that another
///    device said is one of its own. Where `one` shows anything, that project
///    has to show some of it: whoever is on the list can say such a thing of
///    any two projects.
/// 4. what an import makes of it.
///
/// None of them is one across a boundary ([`is_beside`]). One that only the
/// device that sends spoke of is brought up to what it says ([`keep_up`]).
fn find<S: MembershipLog>(
    model: &mut Membership<S>,
    one: &Read,
    whose: &Whose<'_>,
    from: Source<'_>,
    around: Around<'_>,
) -> Result<ImportedProject, Error<S::Error>> {
    let by_name = |project| ImportedProject {
        project,
        rule: cps("import:F"),
        ..ImportedProject::default()
    };
    let said = (one, whose);
    let inside = |name: &[u32]| [cps(INSIDE).as_slice(), name].concat();
    let is_none_here = is_none_here(model, around)? && !one.identity.boundary;
    let tenant = model.tenant_in(around)?;
    let mut found = None;
    // Would it only now come to where it is said to be?
    let mut comes_in = false;
    for name in one.known.iter().filter(|name| whose.is_theirs(name)) {
        let mut names = [name.clone(), inside(name)];
        if is_none_here || tenant.is_some() {
            names.reverse();
        }
        for name in &names {
            let known_as = named(model, std::slice::from_ref(name))?;
            let Some(id) = known_as.filter(|_| found.is_none()) else {
                continue;
            };
            // By this name it is the one it was before the boundary.
            let is_earlier = is_none_here && bare(name).len() == name.len();
            if is_beside(model, &id, said, around)?
                && (!is_earlier || is_theirs_alone(model, &id, whose)?)
            {
                let is_in = one.identity.boundary || model.project(&id)?.tenant == tenant;
                comes_in = is_earlier || !is_in;
                found = Some(by_name(id));
            }
        }
    }
    if found.is_none() || comes_in {
        // One that is there already is it before one that comes in.
        let coming = found;
        let (joined, alike) = model.joined(&one.identity, around)?;
        found = joined;
        let is_free = shows_nothing(&one.identity);
        for name in &one.known {
            if found.is_some() {
                break;
            }
            let is_said = match whose.made(name) {
                // One of this device is not in a boundary that is none here.
                Some(_) if is_none_here => None,
                Some(id) => {
                    // A folder here, and a repository since on the other.
                    let id = model.canon(id)?;
                    if nothing_shown_by(model, &id)? && is_beside(model, &id, said, around)? {
                        found = Some(by_name(id));
                        continue;
                    }
                    Some(id)
                }
                None => {
                    let mut names = [name.clone(), as_heard(name)];
                    if is_none_here {
                        names = names.map(|name| inside(&name));
                    }
                    named(model, &names)?
                }
            };
            if let Some(id) = is_said.filter(|id| is_free || alike.contains(id)) {
                let is_in = !comes_in || model.project(&id)?.tenant == tenant;
                let is_so = is_in && is_beside(model, &id, said, around)?;
                found = is_so.then(|| by_name(id));
            }
        }
        // Nor does one come in beside a clone here that could be it. Then the
        // owner is asked, as they are where nothing came before.
        let mut is_asked = false;
        for id in alike.iter().filter(|_| comes_in && !is_none_here) {
            is_asked |= !model.is_only_imported(id)? && !is_another(model, id, said)?;
        }
        if found.is_none() && !is_asked {
            found = coming;
            comes_in = false;
        }
    }
    let is_passed_over = comes_in;
    if let Some(found) = &found {
        keep_up(model, &found.project, said, from, around)?;
    }
    let names = one.known.iter().filter(|name| whose.made(name).is_none());
    let names: Vec<PyStr> = names
        .map(|name| match is_none_here {
            true => inside(&whose.kept(name)),
            false => whose.kept(name),
        })
        .collect();
    let found = match found {
        Some(found) => found,
        None => {
            // With them no two projects look the same. A name that is bound
            // already would say which one it is, unless that one is across a
            // boundary.
            let mut identity = one.identity.clone();
            for name in &names {
                if whose.is_theirs(bare(name)) || model.file_binding_read(name)?.is_none() {
                    identity.file_ids.push(name.clone());
                }
            }
            model.import_identity_around(&identity, from, around)?
        }
    };
    for name in names {
        let bound = named(model, std::slice::from_ref(&name))?;
        // One across a boundary is not what it names by now, and neither is one
        // that did not come in. One that was merged on the other device, and
        // is a project here still, is.
        let has_moved = match &bound {
            Some(bound) if whose.is_theirs(bare(&name)) && *bound != found.project => {
                is_passed_over || !is_beside(model, bound, said, around)?
            }
            _ => false,
        };
        if bound.is_none() || has_moved {
            let evidence = [&cps("import from "), from.source].concat();
            model.bind_file(&name, &found.project, &evidence, false, None, None)?;
        }
    }
    Ok(found)
}
