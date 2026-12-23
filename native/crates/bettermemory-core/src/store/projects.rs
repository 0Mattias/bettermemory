//! Which project a memory is in, from one paired store to another.
//!
//! A memory's versions say what it says and not where it belongs, and a
//! project has another id in every store. So a message of memories describes
//! the projects they are in, parents first, and says for each memory which
//! of those it is, or that it is for every project ([`describe`]). The store
//! that takes them finds each project among its own, or makes one
//! ([`Arriving`]), by the rules an import has
//! ([`crate::membership::portable`]).
//!
//! Those rules go by what a project shows: its commits, remotes and files.
//! That changes with every commit, and some projects show nothing. So a
//! project also carries the names other devices know it by
//! ([`KNOWN`]): the device's key and the id it has there, with those it had
//! on the devices it came through. A store keeps these as it keeps the id in a
//! project's file, and from then on the project is found by them, whatever
//! it shows.
//!
//! A home is written once. A memory that has one here keeps it.
//!
//! None of this is signed. It comes from a device on the owner's list, as
//! the memories with it do, and decides where a memory is shown, not what
//! it says.

use std::cell::RefCell;

use rusqlite::Connection;

use super::membership as rows;

use super::tx::Transaction;
use super::write::{WriteError, WriteNotPorted};
use super::writers::RecordWriteError;
use crate::datetime::DateTime;
use crate::erasure::with_field;
use crate::log::LogRow;
use crate::membership::portable::Source;
use crate::membership::shared_heal::MembershipLog;
use crate::membership::{
    Error, LivenessSeam, Membership, MembershipStore, Options, Query, Written,
};
use crate::membership_records::identity::{ImportedProject, PortableIdentity};
use crate::membership_records::records::{Checkout, View};
use crate::pyvalue::{PyStr, PyValue};
use crate::sync::device::PublicKey;
use crate::unicode::{cps, to_string};

/// What a name begins with that a store knows a project by, before the
/// device's key and the project's id there. It is kept with the ids of project
/// files, none of which begins so.
const KNOWN: &str = "sync:";

/// The most projects one message describes. Its memories are 500 at most.
const MOST_PROJECTS: usize = 1_000;

/// The most of each thing a project shows, and the most characters of one.
const MOST_SHOWN: usize = 64;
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

impl MembershipLog for Writing<'_, '_> {
    fn membership_log(
        &self,
        kinds: Option<&[&str]>,
        checkout: Option<&[u32]>,
    ) -> Result<Vec<LogRow>, WriteError> {
        let kinds: Option<Vec<PyValue>> =
            kinds.map(|all| all.iter().map(|kind| PyValue::str(kind)).collect());
        let checkout = checkout.map(|id| PyValue::Str(id.to_vec()));
        let tx = self.0.borrow();
        rows::membership_log(tx.connection(), kinds.as_deref(), 0, checkout.as_ref())
    }
}

fn failed(e: Failure) -> RecordWriteError {
    match e {
        Error::Store(e) => e.into(),
        Error::Raised(e) => e.into(),
    }
}

/// The projects of the memories `ids` and which each is in, on the device
/// `own`, as [`Arriving`] reads them: `projects`, parents first, and `homes`, by the
/// id of a memory the place of its project there, or null where it is for
/// every project. A memory the store has no home for is not in it.
pub fn describe(
    conn: &Connection,
    own: PublicKey,
    ids: &[String],
) -> Result<(PyValue, PyValue), RecordWriteError> {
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
    let out = model.exported(Some(&ids)).map_err(failed)?;
    let mut projects = Vec::new();
    for (id, mut identity) in out.projects.into_iter().take(MOST_PROJECTS) {
        // Its own first, then those of the projects merged into it.
        let named = |id: &PyStr| [named_by(own), id.clone()].concat();
        let mut known = vec![named(&id)];
        let merged = model.members(&id).map_err(failed)?;
        known.extend(merged.iter().filter(|one| **one != id).map(named));
        let (others, files): (Vec<PyStr>, Vec<PyStr>) = identity
            .file_ids
            .into_iter()
            .partition(|id| id.starts_with(&cps(KNOWN)));
        known.extend(others);
        identity.file_ids = files;
        for list in [&mut known, &mut identity.file_ids, &mut identity.remotes] {
            list.retain(|one| one.len() <= MOST_CHARS);
            list.truncate(MOST_SHOWN);
        }
        identity.name.truncate(MOST_CHARS);
        let known = PyValue::List(known.into_iter().map(PyValue::Str).collect());
        projects.push(with_field(&identity.to_json(), "known", known));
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
    Ok((PyValue::List(projects), homes))
}

/// What every name begins with by which the device `key` is known to have a
/// project.
fn named_by(key: PublicKey) -> PyStr {
    cps(&format!("{KNOWN}{}:", key.to_hex()))
}

/// The projects of a message, and those of them that were found here.
pub(super) struct Arriving<'a> {
    own: PublicKey,
    other: Option<PublicKey>,
    sent: Option<Sent<'a>>,
    /// By their place in the message, and last the unknown one.
    found: Vec<Option<ImportedProject>>,
}

/// One described project, read and not looked for yet.
struct Read {
    identity: PortableIdentity,
    known: Vec<PyStr>,
    parent: Option<usize>,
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

/// The project at `at`, as `sent`.
fn read(sent: &[PyValue], at: usize) -> Result<Read, String> {
    let row = sent.get(at).ok_or("its project is not described")?;
    let identity = PortableIdentity::from_json(row)
        .map_err(|why| to_string(&why).unwrap_or_else(|| "its project cannot be read".into()))?;
    let known = strings(row.get("known")).ok_or("its project has no name to know it by")?;
    let begins = cps(KNOWN);
    // One that ends with the device's key is of no project.
    let is_name = |one: &PyStr| one.starts_with(&begins) && one.last() != Some(&u32::from(b':'));
    if known.is_empty() || !known.iter().all(is_name) {
        return Err("its project has no name to know it by".to_owned());
    }
    if identity.file_ids.iter().any(|one| one.starts_with(&begins)) {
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
    Ok(Read {
        identity,
        known,
        parent,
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
        while let Some((at, one)) = chain.pop() {
            let parent = one.parent.and_then(|at| self.found[at].as_ref());
            let parent = parent.map(|parent| parent.project.clone());
            let found =
                find(&mut model, &one, self.own, from, parent.as_deref()).map_err(failed)?;
            self.found[at] = Some(found);
        }
        let project = at.and_then(|at| self.found[at].as_ref());
        model
            .import_home(&cps(id), &cps("memory"), project, from)
            .map_err(failed)?;
        Ok(why)
    }

    /// The projects from `at` up that were not looked for yet, the last one
    /// first to be.
    fn to_find(&self, sent: &[PyValue], at: Option<usize>) -> Result<Vec<(usize, Read)>, String> {
        let mut chain = Vec::new();
        let mut next = at;
        while let Some(at) = next {
            if at >= self.found.len() - 1 {
                return Err("its project is not described".to_owned());
            }
            if self.found[at].is_some() {
                break;
            }
            let one = read(sent, at)?;
            next = one.parent;
            chain.push((at, one));
        }
        Ok(chain)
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
        }
    }
}

/// The project here that `one` is: one that is known by a name of its own
/// already, or what an import makes of it. It is known by all of them then.
fn find<S: MembershipLog>(
    model: &mut Membership<S>,
    one: &Read,
    own: PublicKey,
    from: Source<'_>,
    parent: Option<&[u32]>,
) -> Result<ImportedProject, Error<S::Error>> {
    let mut found = None;
    let here = named_by(own);
    for name in &one.known {
        let project = match name.strip_prefix(here.as_slice()) {
            // It was made here, and comes back.
            Some(id) if model.all_projects()?.get(id).is_some() => Some(model.canon(id)?),
            Some(_) => None,
            None => model.file_binding_read(name)?,
        };
        if let Some(project) = project {
            found = Some(ImportedProject {
                project,
                rule: cps("import:F"),
                ..ImportedProject::default()
            });
            break;
        }
    }
    let found = match found {
        Some(found) => found,
        None => {
            // With them no two projects look the same.
            let mut identity = one.identity.clone();
            identity.file_ids.extend(one.known.iter().cloned());
            model.import_identity(&identity, from, parent)?
        }
    };
    for name in &one.known {
        if !name.starts_with(&here) && model.file_binding_read(name)?.is_none() {
            let evidence = [&cps("import from "), from.source].concat();
            model.bind_file(name, &found.project, &evidence, false, None, None)?;
        }
    }
    Ok(found)
}
