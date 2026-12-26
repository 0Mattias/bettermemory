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
//! A memory that has a home here keeps it, unless its owner put it into another
//! project since, on whichever device ([`super::homes`]).
//!
//! None of this is signed. It comes from a device on the owner's list, as
//! the memories with it do, and decides where a memory is shown, not what
//! it says.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;

use super::homes::{self, Home};
use super::membership as rows;
use super::tx::Transaction;
use super::write::{WriteError, WriteNotPorted};
use super::writers::RecordWriteError;
use crate::datetime::DateTime;
use crate::erasure::with_field;
use crate::log::LogRow;
use crate::membership::portable::{shows_nothing, tag, Apart, Around, Source, TAG};
use crate::membership::shared_heal::MembershipLog;
use crate::membership::vocab::GLOBAL;
use crate::membership::{
    Error, LivenessSeam, Membership, MembershipStore, Options, Query, Written,
};
use crate::membership_records::identity::{ImportedProject, PortableIdentity};
use crate::membership_records::records::{Checkout, Project, View};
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

/// What stands before the id of a project and that of its file where the
/// project waits here for the file to come ([`waiting_for`]). The file's is
/// sent on as the id it is. What is made in one that waits has no file's.
const WAITS: &str = "waits:";

/// Where a described project says the place of the boundary around it, or null
/// where it is in none or is one. A repository in a workspace has no parent,
/// so nothing else says it, and what is on either side of a boundary is never
/// taken for the same project.
const WALL: &str = "wall";

/// Where it says that the owner told it apart from others that show the same,
/// as they do with a fork and what it was forked from: null, or what tells it
/// from those ([`Apart`]), which are the remotes it shows `alone` and those
/// that stand `beside` it. Two that are apart are never made one by what both
/// show.
const APART: &str = "apart";

/// What stands before the name another device has a project by, and what it
/// said tells that from others ([`APART`]): nothing, or one of those remotes. So
/// the next device hears of it too, whichever of the two this one has a clone of.
const TOLD_APART: &str = "apart:";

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

/// The membership model over the open transaction `tx`.
fn writing<'a, 't>(
    tx: &'a mut Transaction<'t>,
    here: &Here,
    session: Option<&str>,
) -> Result<Membership<Writing<'a, 't>>, RecordWriteError> {
    let now: DateTime = tx.log_now()?;
    Ok(Membership::new(
        Writing(RefCell::new(tx)),
        here.machine.clone(),
        Options {
            liveness: LivenessSeam::Given(Box::new(here.liveness)),
            token_writer: None,
            now: Box::new(move || now),
            session: session.map(cps),
        },
    ))
}

/// Who joined or parted two projects, where the device `from` says it. Its owner
/// did, so undoing it here goes as it does for what was said here.
fn said_by(from: &str) -> PyStr {
    cps(&format!("declaration:import from {from}"))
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
    /// The place of each project that is described, by its id here.
    pub(super) places: BTreeMap<PyStr, usize>,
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
    describe_with(conn, own, (ids, &[]), names_only)
}

/// The same, and the projects `also`.
///
/// Each project is described by itself. Which of them are one here is said of
/// the projects ([`super::joined`]) and not of a memory: so where they are not
/// one any more, each device knows which memory is in which.
pub(super) fn describe_with(
    conn: &Connection,
    own: PublicKey,
    (ids, also): (&[String], &[PyStr]),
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
    let out = model.exported_each(&ids, also).map_err(failed)?;
    let mut projects = Vec::new();
    let is_whole = out.projects.len() <= MOST_PROJECTS;
    let tags = tags(&mut model).map_err(failed)?;
    let described = out.projects.iter().take(MOST_PROJECTS);
    let described: Vec<PyStr> = described.map(|(id, _)| id.clone()).collect();
    let apart = model.apart_here(&described).map_err(failed)?;
    let places = described.iter().cloned().zip(0..).collect();
    let walled = out.projects.into_iter().zip(out.walls);
    for ((id, mut identity), wall) in walled.take(MOST_PROJECTS) {
        // The name that this device gives it first.
        let tag = tags.get(&id);
        let named = tag.map(|tag| [named_by(own), tag.clone()].concat());
        let mut known = Vec::from_iter(named);
        let (others, files): (Vec<PyStr>, Vec<PyStr>) = identity
            .file_ids
            .into_iter()
            .partition(|id| is_sync_name(id));
        identity.file_ids = files;
        let others = others.into_iter();
        let others = others.filter(|name| !name.starts_with(&cps(TOLD_APART)));
        for name in others {
            // The next device can have the file already.
            match awaited(&name) {
                Some([]) => {}
                Some(file) => identity.file_ids.push(file.to_vec()),
                None => known.push(as_known(&name)),
            }
        }
        // The rest of an address can be a key to it, or a path here.
        identity.remotes.retain(|one| is_plain(one));
        // Nor does a project show what it is told apart by not showing.
        if let Some(apart) = apart.get(&id) {
            identity.remotes.retain(|one| !apart.beside.contains(one));
        }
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
            (
                APART,
                apart
                    .get(&id)
                    .map_or(PyValue::None, |of| told(of, names_only)),
            ),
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
        places,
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
    let (host, port) = host.split_once(':').unwrap_or((host, "0"));
    let is_fine = |c: char| c.is_alphanumeric() || "-._~%+/".contains(c);
    !host.is_empty()
        && !host.starts_with('.')
        && !port.is_empty()
        && port.chars().all(|c| c.is_ascii_digit())
        && host.chars().chain(path.chars()).all(is_fine)
}

/// Is `file_id` no file's, but a name that came with a memory?
pub(crate) fn is_sync_name(file_id: &[u32]) -> bool {
    [KNOWN, HEARD, WAITS, TOLD_APART]
        .iter()
        .any(|begins| file_id.starts_with(&cps(begins)))
}

/// Does the name say something to a sync only? What waits, and what is apart,
/// is so on this device.
pub(crate) fn is_for_sync_only(name: &[u32]) -> bool {
    [WAITS, TOLD_APART]
        .iter()
        .any(|begins| name.starts_with(&cps(begins)))
}

/// The name by which the project `id` waits for `file`.
pub(crate) fn waits_as(id: &[u32], file: &[u32]) -> PyStr {
    [&cps(WAITS), id, &cps(":"), file].concat()
}

/// What begins the names that keep what a device said tells its project `name`
/// from others.
fn apart_of(name: &[u32]) -> PyStr {
    [&cps(TOLD_APART), name, &cps(" ")].concat()
}

/// The names that keep that its project `name` is `apart` from others.
fn apart_as(name: &[u32], apart: &Apart) -> Vec<PyStr> {
    let begins = apart_of(name);
    let said = |field: &str, remote: &[u32]| [&begins, &cps(field), remote].concat();
    let mut names = vec![begins.clone()];
    names.extend(apart.alone.iter().map(|one| said("alone ", one)));
    names.extend(apart.beside.iter().map(|one| said("beside ", one)));
    names
}

/// Keep what `one` says tells it from others, in place of what the same device
/// said before.
fn keep_apart<S: MembershipLog>(
    model: &mut Membership<S>,
    is: &PyStr,
    (one, whose): (&Read, &Whose<'_>),
    from: Source<'_>,
) -> Result<(), Error<S::Error>> {
    // One that shows nothing says nothing of it either.
    let theirs = || one.known.iter().filter(|name| whose.is_theirs(name));
    let Some(first) = theirs().next().filter(|_| !shows_nothing(&one.identity)) else {
        return Ok(());
    };
    let apart = one.apart.iter();
    let now: BTreeSet<PyStr> = apart.flat_map(|of| apart_as(first, of)).collect();
    let mut before = BTreeSet::new();
    for name in theirs() {
        for (name, bound) in model.names_from(&apart_of(name))? {
            if now.contains(&name) && model.canon(&bound)? == model.canon(is)? {
                before.insert(name);
                continue;
            }
            let key = PyValue::Dict(vec![(PyValue::str("file_id"), PyValue::Str(name))]);
            model.delete("project_file", &key)?;
        }
    }
    let evidence = [&cps("import from "), from.source].concat();
    for name in now.difference(&before) {
        model.bind_name(name, is, &evidence, [None; 2])?;
    }
    Ok(())
}

/// What other devices said tells each project here from others
/// ([`Read::apart`]).
pub(crate) fn told_elsewhere<S: MembershipLog>(
    model: &mut Membership<S>,
) -> Result<BTreeMap<PyStr, Apart>, Error<S::Error>> {
    let mut told: BTreeMap<PyStr, Apart> = BTreeMap::new();
    for (name, bound) in model.names_from(&cps(TOLD_APART))? {
        let Some(id) = model.canonical(Some(&bound))? else {
            continue;
        };
        let apart = told.entry(id).or_default();
        let mut said = name.splitn(3, |one| *one == u32::from(' ')).skip(1);
        let field = to_string(said.next().unwrap_or_default());
        let list = match field.as_deref() {
            Some("alone") => &mut apart.alone,
            Some("beside") => &mut apart.beside,
            _ => continue,
        };
        if let Some(remote) = said.next().filter(|one| !list.iter().any(|of| of == one)) {
            list.push(remote.to_vec());
        }
    }
    // The owner joined two of them: what told those apart tells nothing now.
    told.retain(|_, apart| {
        let (alone, beside) = (apart.alone.clone(), apart.beside.clone());
        apart.alone.retain(|one| !beside.contains(one));
        apart.beside.retain(|one| !alone.contains(one));
        let is_joined = apart.alone.len() < alone.len();
        !(is_joined && apart.alone.is_empty() && apart.beside.is_empty())
    });
    Ok(told)
}

/// The id of the file that `name` says a project waits for.
fn awaited(name: &[u32]) -> Option<&[u32]> {
    let rest = name.strip_prefix(cps(WAITS).as_slice())?;
    let at = rest.iter().position(|one| *one == u32::from(':'))?;
    Some(&rest[at + 1..])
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

/// The tag of each project of the store, by its id.
fn tags<S: MembershipStore>(
    model: &mut Membership<S>,
) -> Result<BTreeMap<PyStr, PyStr>, Error<S::Error>> {
    let all = model.all_projects()?;
    let ids = all.ids().to_vec();
    let of = |id: PyStr| all.get(&id).map(|p| (id.clone(), tag(&id, &p.minted)));
    Ok(ids.into_iter().filter_map(of).collect())
}

/// The names that a word on a project calls it by, or None where they are none.
pub(super) fn names(sent: &PyValue) -> Option<Vec<PyStr>> {
    let names = strings(Some(sent))?;
    let is_fine = (1..=MOST_NAMES).contains(&names.len());
    (is_fine && names.iter().all(|name| is_whole(name))).then_some(names)
}

/// The names that each project here is known by, by itself and not by what is
/// merged into it.
pub(super) struct Names {
    here: PyStr,
    tags: BTreeMap<PyStr, PyStr>,
    bound: BTreeMap<PyStr, PyStr>,
}

impl Names {
    pub(super) fn of(tx: &mut Transaction<'_>, own: PublicKey) -> Result<Names, RecordWriteError> {
        let mut model = writing(tx, &Here::default(), None)?;
        let tags = tags(&mut model).map_err(failed)?;
        let mut bound = model.names_from(&cps(KNOWN)).map_err(failed)?;
        bound.extend(model.names_from(&cps(HEARD)).map_err(failed)?);
        Ok(Names {
            here: named_by(own),
            tags,
            bound: bound.into_iter().collect(),
        })
    }

    /// The project that the first of `names` that is one here is of.
    pub(super) fn find(&self, names: &[PyStr]) -> Option<PyStr> {
        names.iter().find_map(|name| {
            if let Some(tag) = name.strip_prefix(self.here.as_slice()) {
                let mut made = self.tags.iter();
                return made.find(|(_, of)| *of == tag).map(|(id, _)| id.clone());
            }
            let bound = self.bound.get(name);
            bound.or_else(|| self.bound.get(&as_heard(name))).cloned()
        })
    }

    /// Has another device a name for the project `id`?
    pub(super) fn is_known(&self, id: &PyStr) -> bool {
        self.bound.values().any(|of| of == id)
    }

    /// The names of the project `id`, this device's own first.
    pub(super) fn of_project(&self, id: &PyStr) -> Vec<PyStr> {
        let tag = self.tags.get(id);
        let own = tag.map(|tag| [self.here.as_slice(), tag].concat());
        let mut all = Vec::from_iter(own);
        for (name, _) in self.bound.iter().filter(|(_, of)| *of == id) {
            let name = as_known(name);
            if is_whole(&name) && !all.contains(&name) {
                all.push(name);
            }
        }
        all.truncate(MOST_NAMES);
        all
    }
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
    apart: Option<Apart>,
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

/// `apart` as it is told. What cannot be told in full says that nothing tells
/// the two apart, so the owner is asked.
fn told(apart: &Apart, names_only: bool) -> PyValue {
    let (alone, beside) = (&apart.alone, &apart.beside);
    let all = || alone.iter().chain(beside);
    let is_whole = !names_only
        && alone.len().max(beside.len()) <= MOST_SHOWN
        && all().all(|one| one.len() <= MOST_CHARS && is_plain(one));
    let list = |remotes: &[PyStr]| {
        let told = remotes.iter().filter(|_| is_whole).cloned();
        PyValue::List(told.map(PyValue::Str).collect())
    };
    let fields = [("alone", list(alone)), ("beside", list(beside))];
    PyValue::Dict(fields.map(|(name, list)| (PyValue::str(name), list)).into())
}

/// What `told` says.
fn read_apart(told: &PyValue) -> Result<Apart, String> {
    let list = |name: &str| {
        let list = strings(told.get(name))
            .ok_or("its project does not say what tells it from the others")?;
        match list.len() > MOST_SHOWN || list.iter().any(|one| one.len() > MOST_CHARS) {
            true => Err("its project shows too much".to_owned()),
            false => Ok(list),
        }
    };
    Ok(Apart {
        alone: list("alone")?,
        beside: list("beside")?,
    })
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
    let is_wall = |at: usize| sent[at].get("boundary") == Some(&PyValue::Bool(true));
    if wall.is_some_and(|wall| !is_wall(wall)) {
        return Err("its project is in one that is no boundary".to_owned());
    }
    let apart = match row.get(APART) {
        Some(PyValue::None) => None,
        Some(of) => Some(read_apart(of)?),
        None => return Err("its project does not say if it is apart from others".to_owned()),
    };
    Ok(Read {
        identity,
        known,
        parent,
        wall,
        apart,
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
    /// it, where it has none here, or where `word` says that it was moved there
    /// after all that this store knows of. Why it is not in the project it came
    /// from, if one is said and it is not.
    ///
    /// Where the other device names no project that can be read, a memory that
    /// `is_new` here goes to one of its own ([`Arriving::unknown`]). With no
    /// home it would be taken for one from before there were projects, and be
    /// shown in all of them.
    pub(super) fn home(
        &mut self,
        tx: &mut Transaction<'_>,
        (id, is_new, word): (&str, bool, Option<&Home>),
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
        let is_as_said = |at: &Option<usize>| word.is_none_or(|w| w.is_everywhere == at.is_none());
        let at = match at {
            Ok(at) if is_as_said(&at) => Ok(at),
            Err(why) if word.is_none() => Err(why),
            _ => Err(Some(
                "its project is not the one it was moved to".to_owned(),
            )),
        };
        // All it needs is read before anything is written.
        let to_find = at.and_then(|at| Ok((at, self.to_find(sent.projects, at).map_err(Some)?)));
        let (at, chain, why) = match to_find {
            Ok((at, chain)) => (at, chain, None),
            Err(why) if !is_new => return Ok(why),
            Err(why) => {
                let unknown = self.found.len() - 1;
                let one = self.unknown(sent.from);
                let chain = self.found[unknown].is_none().then_some((unknown, one));
                (Some(unknown), chain.into_iter().collect(), why)
            }
        };
        self.look_for(tx, sent, (chain, true), session)?;
        let project = at.and_then(|at| self.found[at].as_ref());
        let name = cps(sent.from);
        let from = Source {
            source: &name,
            store: None,
        };
        let mut model = writing(tx, sent.here, session)?;
        model
            .import_home_in(&cps(id), &cps("memory"), project, from)
            .map_err(failed)?;
        drop(model);
        if let Some(word) = word.filter(|_| why.is_none()) {
            let known = homes::word(tx.connection(), id)?;
            if word.said.is_after(known.as_ref().map(|known| &known.said)) {
                let project = project.map_or_else(|| cps(GLOBAL), |one| one.project.clone());
                let project = to_string(&project).unwrap_or_default();
                homes::settle(tx, id, (&project, word), sent.from, session)?;
            }
        }
        Ok(why)
    }

    /// Find here the projects of `chain`, the last one first, and make those that
    /// are none, unless none is to be made.
    fn look_for(
        &mut self,
        tx: &mut Transaction<'_>,
        sent: Sent<'_>,
        (mut chain, makes): (Vec<(usize, Read)>, bool),
        session: Option<&str>,
    ) -> Result<(), RecordWriteError> {
        if chain.is_empty() {
            return Ok(());
        }
        let name = cps(sent.from);
        let from = Source {
            source: &name,
            store: None,
        };
        let mut model = writing(tx, sent.here, session)?;
        if self.made.is_none() {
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
                is_split: false,
                apart: one.apart.as_ref(),
                tags: &[],
                skips_gone: true,
                is_asked: false,
                has_come: false,
            };
            let found = find(&mut model, (&one, makes), &whose, from, around).map_err(failed)?;
            if found.is_none() {
                break;
            }
            self.found[at] = found;
        }
        Ok(())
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

    /// The project here that the one at `at` in the message is, or is made if it
    /// `makes` one. None where there is none, or it cannot be read.
    pub(super) fn described(
        &mut self,
        tx: &mut Transaction<'_>,
        (at, makes): (usize, bool),
        session: Option<&str>,
    ) -> Result<Option<PyStr>, RecordWriteError> {
        let Some(sent) = self.sent else {
            return Ok(None);
        };
        let Ok(chain) = self.to_find(sent.projects, Some(at)) else {
            return Ok(None);
        };
        self.look_for(tx, sent, (chain, makes), session)?;
        Ok(self.found[at].as_ref().map(|found| found.project.clone()))
    }

    fn model<'b, 't>(
        &self,
        tx: &'b mut Transaction<'t>,
        session: Option<&str>,
    ) -> Result<Membership<Writing<'b, 't>>, RecordWriteError> {
        let here = self
            .sent
            .map_or_else(Here::default, |sent| sent.here.clone());
        writing(tx, &here, session)
    }

    /// The project `id` has the name `name` from now on.
    pub(super) fn rename(
        &self,
        tx: &mut Transaction<'_>,
        id: &PyStr,
        name: &PyStr,
        session: Option<&str>,
    ) -> Result<(), RecordWriteError> {
        let mut model = self.model(tx, session)?;
        let known = model.project(id).map_err(failed)?;
        if known.name == *name {
            return Ok(());
        }
        let renamed = Project {
            name: name.clone(),
            ..known
        };
        model.put_project(renamed).map_err(failed)
    }

    /// The project `id` is one with `other` from now on, and with no other that
    /// it was one with before. Where `other` was made one with `id` instead, it
    /// is turned round: the one has the name of `other`. Was the row of that
    /// written for it?
    pub(super) fn join(
        &self,
        tx: &mut Transaction<'_>,
        (id, other): (&PyStr, &PyStr),
        (from, session): (&str, Option<&str>),
    ) -> Result<bool, RecordWriteError> {
        let by = said_by(from);
        let mut model = self.model(tx, session)?;
        let into = model.project(other).map_err(failed)?.merged_into;
        let is_turned = into.as_ref() == Some(id);
        if is_turned {
            model.unmerge(other, &by).map_err(failed)?;
        }
        if model.canon(id).map_err(failed)? == model.canon(other).map_err(failed)? {
            return Ok(is_turned);
        }
        if model.project(id).map_err(failed)?.merged_into.is_some() {
            model.unmerge(id, &by).map_err(failed)?;
        }
        model.merge(id, other, &by).map_err(failed)?;
        Ok(is_turned)
    }

    /// The project `id` is not one with `other` any more. Where both were made
    /// one before this device heard of either, there is nothing to part. Was the
    /// row of `other` written for it?
    pub(super) fn part(
        &self,
        tx: &mut Transaction<'_>,
        (id, other): (&PyStr, &PyStr),
        (from, session): (&str, Option<&str>),
    ) -> Result<bool, RecordWriteError> {
        let by = said_by(from);
        let mut model = self.model(tx, session)?;
        if id == other || model.canon(id).map_err(failed)? != model.canon(other).map_err(failed)? {
            return Ok(false);
        }
        for one in [id, other] {
            if model.project(one).map_err(failed)?.merged_into.is_some() {
                model.unmerge(one, &by).map_err(failed)?;
                return Ok(one == other);
            }
        }
        Ok(false)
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
            apart: None,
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
    names.retain(|name| name.starts_with(&cps(KNOWN)));
    let is_alone = !names.is_empty() && names.iter().all(|name| whose.is_theirs(name));
    Ok(is_alone && model.is_only_imported(is)?)
}

/// May what `one` says be in the project `is`? Not across a boundary, unless
/// the project can come into that, or become it ([`keep_up`]). One that is a
/// boundary there is not the same as one that is none here: what is behind it
/// would be found from everywhere.
fn is_beside<S: MembershipLog>(
    model: &mut Membership<S>,
    is: &PyStr,
    (one, whose): (&Read, &Whose<'_>),
    around: Around<'_>,
) -> Result<bool, Error<S::Error>> {
    let known = model.project(is)?;
    if known.boundary {
        return Ok(true);
    }
    if !one.identity.boundary {
        let tenant = model.tenant_in(around)?;
        if known.tenant == tenant || known.tenant.is_some() {
            return Ok(known.tenant == tenant);
        }
    }
    is_theirs_alone(model, is, whose)
}

/// The project here that `name` says, where it may be what `one` says. That is
/// also one that the owner joined it with, whatever is around that. Did they?
fn named<S: MembershipLog>(
    model: &mut Membership<S>,
    name: &PyStr,
    said: (&Read, &Whose<'_>),
    around: Around<'_>,
) -> Result<Option<(PyStr, bool)>, Error<S::Error>> {
    match model.file_bound_to(name)? {
        Some(bound) => as_bound(model, &bound, said, around),
        None => Ok(None),
    }
}

/// The same for the project that a name was bound to.
fn as_bound<S: MembershipLog>(
    model: &mut Membership<S>,
    bound: &PyStr,
    said: (&Read, &Whose<'_>),
    around: Around<'_>,
) -> Result<Option<(PyStr, bool)>, Error<S::Error>> {
    let id = model.canon(bound)?;
    let was = model.project(bound)?;
    let was_beside = match said.0.identity.boundary {
        true => was.boundary,
        false => model.canonical(was.tenant.as_deref())? == model.tenant_in(around)?,
    };
    let is_joined = id != *bound && was_beside;
    let is_it = is_joined || is_beside(model, &id, said, around)?;
    let id = if is_joined { bound.clone() } else { id };
    Ok(is_it.then_some((id, is_joined)))
}

/// The one of the projects that are one here that shows the most of what
/// `identity` does.
fn member_of<S: MembershipLog>(
    model: &mut Membership<S>,
    id: &PyStr,
    identity: &PortableIdentity,
) -> Result<PyStr, Error<S::Error>> {
    let mut found = (0, id.clone());
    let members = model.members(id)?;
    if members.len() < 2 {
        return Ok(found.1);
    }
    let others = members.into_iter().filter(|one| one != id);
    for one in std::iter::once(id.clone()).chain(others) {
        let here = model.own_identity(&one, None)?;
        let shared =
            |some: &[PyStr], all: &[PyStr]| some.iter().filter(|x| all.contains(x)).count();
        let shows = shared(&here.witnesses, &identity.witnesses)
            + shared(&here.remotes, &identity.remotes)
            + shared(&here.file_ids, &identity.file_ids);
        if shows > found.0 {
            found = (shows, one);
        }
    }
    Ok(found.1)
}

/// Does the device that sends tell the project `is` from what `one` says? It
/// has it by a name that is none of its names for `one`.
fn is_another<S: MembershipLog>(
    model: &mut Membership<S>,
    is: &PyStr,
    (one, whose): (&Read, &Whose<'_>),
) -> Result<bool, Error<S::Error>> {
    let names = model.portable_identity(is, None)?.file_ids;
    let mut names = names.iter();
    Ok(names.any(|name| whose.is_theirs(name) && !one.known.contains(name)))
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
    if shows_more && around.apart.is_none() && model.joined(&one.identity, around)?.1.is_empty() {
        model.now_shows(is, &one.identity, from)?;
    }
    Ok(())
}

/// Does the project `id` here show some of what `one` does, whatever boundary
/// it is in?
fn shows_some<S: MembershipLog>(
    model: &mut Membership<S>,
    id: &[u32],
    one: &PortableIdentity,
) -> Result<bool, Error<S::Error>> {
    let here = model.portable_identity(id, None)?;
    let shares = |some: &[PyStr], all: &[PyStr]| some.iter().any(|one| all.contains(one));
    Ok(shares(&here.witnesses, &one.witnesses)
        || shares(&here.remotes, &one.remotes)
        || shares(&here.file_ids, &one.file_ids))
}

/// Do both show some of the same, or does neither show a commit?
fn are_alike(one: &PortableIdentity, other: &PortableIdentity) -> bool {
    let shares = |some: &[PyStr], all: &[PyStr]| some.iter().any(|one| all.contains(one));
    let is_quiet = one.witnesses.is_empty() && other.witnesses.is_empty();
    is_quiet || shares(&one.witnesses, &other.witnesses) || shares(&one.remotes, &other.remotes)
}

/// The project that was made here for `one`, whoever told of it, beside a
/// boundary that is the same and was none, or in one ([`WAITS`]). It has the same file,
/// and one that shows something else than it does can have that by a copy.
fn waiting_for<S: MembershipLog>(
    model: &mut Membership<S>,
    said: (&Read, &Whose<'_>),
    around: Around<'_>,
) -> Result<Option<PyStr>, Error<S::Error>> {
    let one = &said.0.identity;
    if one.file_ids.is_empty() {
        return Ok(None);
    }
    for (name, bound) in model.names_from(&cps(WAITS))? {
        if !awaited(&name).is_some_and(|file| one.file_ids.iter().any(|one| one == file)) {
            continue;
        }
        if let Some((id, _)) = as_bound(model, &bound, said, around)? {
            if are_alike(one, &model.portable_identity(&id, None)?) {
                return Ok(Some(id));
            }
        }
    }
    Ok(None)
}

/// Did what the project `is` waited for come? That is the file of the boundary,
/// to a project that it made one, or that the owner joined the boundary around
/// `is` with one here. Not where somebody is in `is`, or the owner said that it
/// is another one.
fn has_come<S: MembershipLog>(
    model: &mut Membership<S>,
    is: &PyStr,
) -> Result<bool, Error<S::Error>> {
    let Some(files) = model.awaited_by(is)? else {
        return Ok(false);
    };
    let known = model.project(is)?;
    let mut is_there = false;
    if known.boundary {
        for file in files {
            if let Some(id) = model.file_binding_read(&file)? {
                is_there |= id != *is && model.project(&id)?.boundary;
            }
        }
    } else if let Some(wall) = model.canonical(known.tenant.as_deref())? {
        is_there = model.awaited_by(&wall)?.is_none();
    }
    Ok(is_there && model.is_only_imported(is)? && !model.was_kept_apart(is)?)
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
/// None where it is none of them and this makes none. None of them is one across
/// a boundary ([`is_beside`]). One that only the
/// device that sends spoke of is brought up to what it says ([`keep_up`]).
fn find<S: MembershipLog>(
    model: &mut Membership<S>,
    (one, makes): (&Read, bool),
    whose: &Whose<'_>,
    from: Source<'_>,
    around: Around<'_>,
) -> Result<Option<ImportedProject>, Error<S::Error>> {
    let by_name = |project| ImportedProject {
        project,
        rule: cps("import:F"),
        ..ImportedProject::default()
    };
    let said = (one, whose);
    let tenant = model.tenant_in(around)?;
    let is_in = |model: &mut Membership<S>, id: &PyStr| -> Result<bool, Error<S::Error>> {
        Ok(one.identity.boundary || model.project(id)?.tenant == tenant)
    };
    let mut found = None;
    // Would it only now come to where it is said to be?
    let mut comes_in = false;
    for name in one.known.iter().filter(|name| whose.is_theirs(name)) {
        if found.is_none() {
            if let Some((id, is_joined)) = named(model, name, said, around)? {
                comes_in = !is_joined && !is_in(model, &id)?;
                found = Some(by_name(id));
            }
        }
    }
    if found.is_none() {
        found = waiting_for(model, said, around)?.map(by_name);
    }
    // What it waited for is it from now on. What came before is where it is, and
    // the two are joined by the owner only.
    let mut has_waited = false;
    if let Some(waits) = found.as_ref().filter(|_| !comes_in) {
        has_waited = has_come(model, &waits.project)?;
        comes_in = has_waited;
    }
    let mut is_asked = false;
    if found.is_none() || comes_in {
        // One that is there already is it before one that comes in.
        let coming = found;
        let looked = Around {
            has_come: has_waited,
            ..around
        };
        let (joined, alike) = model.joined(&one.identity, looked)?;
        found = match joined {
            Some(joined) if is_beside(model, &joined.project, said, around)? => Some(joined),
            _ => None,
        };
        let into = found.as_ref().map(|joined| joined.project.clone());
        // The device that sends has that one beside this, and says they are two.
        if let (Some(joined), Some(_)) = (&found, &one.apart) {
            if is_another(model, &joined.project, said)? {
                found = None;
            }
        }
        // Or it has another one of here as this.
        for name in &one.known {
            let (Some(joined), Some(id)) = (&found, whose.made(name)) else {
                continue;
            };
            let id = model.canon(id)?;
            if id != joined.project && alike.contains(&id) {
                found = None;
            }
        }
        if let (Some(joined), Some(into)) = (&mut found, into) {
            joined.project = member_of(model, &into, &one.identity)?;
        }
        // Something else can have a copy of the file it waited for.
        if let Some(come) = found.as_ref().filter(|_| has_waited) {
            let here = model.portable_identity(&come.project, None)?;
            found = found.filter(|_| are_alike(&one.identity, &here));
        }
        // Is it a boundary there and none here? Then it waits for the file that
        // says so to come here. The owner can say it before.
        for id in alike.iter().filter(|_| found.is_none()) {
            is_asked |= !is_beside(model, id, said, around)?;
        }
        let is_free = shows_nothing(&one.identity);
        for name in &one.known {
            // What others call it is no reason to leave what waited.
            if found.is_some() || has_waited {
                break;
            }
            let is_said = match whose.made(name) {
                Some(id) => {
                    // A folder here, and a repository since on the other.
                    let into = model.canon(id)?;
                    let is_beside = is_beside(model, &into, said, around)?;
                    if is_beside && nothing_shown_by(model, &into)? {
                        found = Some(by_name(id.clone()));
                        continue;
                    }
                    is_beside.then(|| (id.clone(), false))
                }
                None => match named(model, name, said, around)? {
                    Some(id) => Some(id),
                    None => named(model, &as_heard(name), said, around)?,
                },
            };
            if let Some((id, is_joined)) = is_said {
                let into = model.canon(&id)?;
                let is_shown = is_joined && shows_some(model, &into, &one.identity)?;
                if !(is_free || is_shown || alike.contains(&into)) {
                    continue;
                }
                let is_so = !comes_in || is_in(model, &into)?;
                found = is_so.then(|| by_name(id));
            }
        }
        // Nor does one come in beside a clone here that could be it. Then the
        // owner is asked, as they are where nothing came before.
        let mut has_clone = false;
        for id in alike.iter().filter(|_| comes_in && !has_waited) {
            has_clone |= !model.is_only_imported(id)? && !is_another(model, id, said)?;
        }
        if found.is_none() && !has_clone {
            found = coming;
            comes_in = false;
        }
    }
    let is_passed_over = comes_in;
    if let Some(found) = &found {
        // Another one can be merged into it, or it into that.
        if model.canon(&found.project)? == found.project {
            keep_up(model, &found.project, said, from, around)?;
        }
    }
    let names = one.known.iter().filter(|name| whose.made(name).is_none());
    let names: Vec<PyStr> = names.map(|name| whose.kept(name)).collect();
    let found = match found {
        Some(found) => found,
        None if !makes => return Ok(None),
        None => {
            // With them no two projects look the same. A name that is bound
            // already would say which one it is, unless that one is across a
            // boundary.
            let mut identity = one.identity.clone();
            for name in &names {
                if whose.is_theirs(name) || model.file_binding_read(name)?.is_none() {
                    identity.file_ids.push(name.clone());
                }
            }
            // In one that waits all of it does, as the files are the ones of what
            // is in the clone here.
            let is_in_one = match &tenant {
                Some(wall) => {
                    let wall = model.canon(wall)?;
                    model.awaited_by(&wall)?.is_some()
                }
                None => false,
            };
            let is_asked = is_asked || is_in_one;
            let made =
                model.import_identity_around(&identity, from, Around { is_asked, ..around })?;
            let mut awaited = Vec::new();
            if is_asked {
                awaited.extend(one.identity.file_ids.iter().cloned());
            }
            if is_asked && awaited.is_empty() {
                awaited.push(PyStr::new());
            }
            for file in awaited {
                let name = waits_as(&made.project, &file);
                let evidence = [&cps("import from "), from.source].concat();
                model.bind_file(&name, &made.project, &evidence, false, None, None)?;
            }
            made
        }
    };
    for name in names {
        let bound = model.file_bound_to(&name)?;
        // One across a boundary is not what it names by now, and neither is one
        // that did not come in. One that was merged on the other device, and
        // is a project here still, is.
        let has_moved = match &bound {
            Some(bound) if whose.is_theirs(&name) && *bound != found.project => {
                is_passed_over || named(model, &name, said, around)?.is_none()
            }
            _ => false,
        };
        if bound.is_none() || has_moved {
            let evidence = [&cps("import from "), from.source].concat();
            model.bind_name(&name, &found.project, &evidence, [None; 2])?;
        }
    }
    keep_apart(model, &found.project, said, from)?;
    Ok(Some(found))
}
