//! What the tests of the history readers' error channel share with
//! `tests/contract/gen_history_channel.py`: a scripted raise at a
//! history's n-th question, and an object reader whose n-th call raises.

#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use bettermemory_core::gitobjects::files::reader::Fault;
use bettermemory_core::gitobjects::{Commit, TreeEntry};
use bettermemory_core::membership::{Error, Result2};
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::repository_history::Objects;
use bettermemory_core::repository_history_readers::{fault_error, ReaderDeclined, TallyRaised};
use bettermemory_core::unicode::to_string;

/// The generator's classes, as the `'static` names `Raised` carries.
pub fn class_of(name: &str) -> &'static str {
    match name {
        "ValueError" => "ValueError",
        "OSError" => "OSError",
        "KeyError" => "KeyError",
        other => panic!("a scripted class {other}"),
    }
}

/// `{"at", "class", "arg", "str"}`: the `at`-th question raises `class`
/// whose `str()` is `str`.
#[derive(Clone, Debug)]
pub struct Raise {
    pub at: usize,
    pub class: &'static str,
    pub message: String,
}

fn text_of(v: Option<&PyValue>) -> String {
    match v {
        Some(PyValue::Str(t)) => to_string(t).expect("UTF-8"),
        other => panic!("a text: {other:?}"),
    }
}

impl Raise {
    /// The spec, or None for `null` or no spec.
    pub fn of(spec: Option<&PyValue>) -> Option<Raise> {
        let spec = spec.filter(|s| **s != PyValue::None)?;
        let at = match spec.get("at") {
            Some(PyValue::Int(n)) => n.parse().expect("an index"),
            other => panic!("at {other:?}"),
        };
        Some(Raise {
            at,
            class: class_of(&text_of(spec.get("class"))),
            message: text_of(spec.get("str")),
        })
    }

    pub fn raised(&self) -> Raised {
        Raised {
            class: self.class,
            message: self.message.clone(),
        }
    }
}

/// One history's count of questions and the raise it scripts.
#[derive(Clone, Debug, Default)]
pub struct Asked {
    pub raise: Option<Raise>,
    pub n: Cell<usize>,
}

impl Asked {
    pub fn new(raise: Option<Raise>) -> Asked {
        Asked {
            raise,
            n: Cell::new(0),
        }
    }

    /// Counts one question; the scripted one raises.
    pub fn ask<E>(&self) -> Result2<(), E> {
        self.n.set(self.n.get() + 1);
        match &self.raise {
            Some(r) if r.at == self.n.get() => Err(Error::Raised(r.raised())),
            _ => Ok(()),
        }
    }
}

/// What a [`Raising`] reader raises: the scripted raise, or the real
/// reader's own fault.
#[derive(Debug)]
pub enum Thrown {
    Scripted(Raised),
    Fault(Fault),
}

impl<E: From<ReaderDeclined>> TallyRaised<E> for Thrown {
    fn into_tally(self) -> Error<E> {
        match self {
            Thrown::Scripted(r) => Error::Raised(r),
            Thrown::Fault(f) => fault_error(f),
        }
    }
}

/// An object reader whose `at`-th call raises, each call's name kept, as
/// the generator's `_Reader` counts attribute reads.
pub struct Raising<O> {
    pub inner: O,
    pub asked: Rc<Asked>,
    pub calls: Rc<RefCell<Vec<String>>>,
}

impl<O: Objects<Raised = Fault>> Raising<O> {
    fn call(&mut self, name: &str) -> Result<(), Thrown> {
        self.calls.borrow_mut().push(name.to_owned());
        self.asked.ask::<()>().map_err(|e| match e {
            Error::Raised(r) => Thrown::Scripted(r),
            Error::Store(()) => unreachable!("a scripted raise is no store error"),
        })
    }
}

impl<O: Objects<Raised = Fault>> Objects for Raising<O> {
    type Raised = Thrown;

    fn complete(&mut self) -> Result<bool, Thrown> {
        self.call("complete")?;
        self.inner.complete().map_err(Thrown::Fault)
    }
    fn name_length(&mut self) -> Result<Option<usize>, Thrown> {
        self.call("name_length")?;
        self.inner.name_length().map_err(Thrown::Fault)
    }
    fn has_many(&mut self, shas: &[String]) -> Result<HashSet<String>, Thrown> {
        self.call("has_many")?;
        self.inner.has_many(shas).map_err(Thrown::Fault)
    }
    fn resolve(&mut self, prefix: &str) -> Result<Option<String>, Thrown> {
        self.call("resolve")?;
        self.inner.resolve(prefix).map_err(Thrown::Fault)
    }
    fn read(&mut self, sha: &str) -> Result<Option<(String, Vec<u8>)>, Thrown> {
        self.call("read")?;
        self.inner.read(sha).map_err(Thrown::Fault)
    }
    fn commit(&mut self, sha: &str) -> Result<Option<Commit>, Thrown> {
        self.call("commit")?;
        self.inner.commit(sha).map_err(Thrown::Fault)
    }
    fn tree(&mut self, sha: &str) -> Result<Option<Vec<TreeEntry>>, Thrown> {
        self.call("tree")?;
        self.inner.tree(sha).map_err(Thrown::Fault)
    }
    fn header(&mut self, sha: &str) -> Result<Option<(String, u64)>, Thrown> {
        self.call("header")?;
        self.inner.header(sha).map_err(Thrown::Fault)
    }
}
