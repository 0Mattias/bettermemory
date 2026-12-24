//! The standing reads bound to one store: [`StandingReads`] implements
//! `standing::reads::StandingStore` (`Store.body_of`, `standing_rows`,
//! `digest_unanswered_ids`, `returned_rows`, `standing_candidate_ids`,
//! `get_many`, `tombstone_links`) and `in_force::LinkReader`
//! (`Store.inbound_links`, `standing.held_ids`), and [`StoreMarks`] is
//! `Store.digest_mark` as a `digest_reads::MarkSource`. It implements
//! `rules::RuleStore` (`digest_unanswered_shas`, `memory_ids`, `texts_of`)
//! too.
//!
//! Every method but `tombstone_links` has no error slot. Where the
//! reference raises out of such a read, the binding keeps the first error
//! ([`StandingReads::failed`]), answers empty, and from then on answers
//! every read empty without touching the store or the digest mark, so no
//! digest is brought current after the reference had raised. The caller
//! checks `failed()` before any write or signed event.

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;

use super::errors::{self, BindError};
use crate::digest_reads::{MarkError, MarkSource};
use crate::in_force::{Inbound, LinkReader};
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{Memory, MemoryLink};
use crate::rules::RuleStore;
use crate::standing::{self, ReadError, StandingRow, StandingStore};
use crate::store::digest_mark::DigestMarkError;
use crate::store::open::WritableStore;
use crate::store::record_reads::{self, ReadError as RecordReadError, TextRow};
use crate::store::{index_reads, returned, tombstone_reads};
use crate::unicode;

/// The store's own `digest_mark(build=...)`, with every exception it
/// lets out.
pub trait NativeMark {
    fn digest_mark(&self, build: bool) -> Result<Option<String>, DigestMarkError>;
}

impl NativeMark for WritableStore {
    fn digest_mark(&self, build: bool) -> Result<Option<String>, DigestMarkError> {
        WritableStore::digest_mark(self, build)
    }
}

/// `Store.digest_mark` over a shared borrow of the store, so one borrow
/// gives the binding both its connection and its marks. An exception
/// `MarkError` has no variant for (`DigestMarkError::Raised`) is kept,
/// first one only, and the mark answers None; [`StandingReads`] carries it.
pub struct StoreMarks<'a> {
    store: &'a dyn NativeMark,
    raised: Option<String>,
}

impl<'a> StoreMarks<'a> {
    pub fn new(store: &'a dyn NativeMark) -> StoreMarks<'a> {
        StoreMarks {
            store,
            raised: None,
        }
    }

    /// The class `digest_mark` raised and `MarkError` cannot name, taken.
    pub fn take_raised(&mut self) -> Option<String> {
        self.raised.take()
    }
}

impl MarkSource for StoreMarks<'_> {
    fn digest_mark(&mut self, build: bool) -> Result<Option<String>, MarkError> {
        match self.store.digest_mark(build) {
            Ok(mark) => Ok(mark),
            Err(DigestMarkError::Overflow) => Err(MarkError::Overflow),
            Err(DigestMarkError::Index) => Err(MarkError::Index),
            Err(DigestMarkError::Raised(class)) => {
                self.raised.get_or_insert(class);
                Ok(None)
            }
        }
    }
}

/// Where the binding's digest mark comes from: the writing store's own,
/// one the caller gives (a reopened reader's), or none, under which the
/// two reads that ask for a mark decline.
pub enum Marks<'a> {
    Store(StoreMarks<'a>),
    Given(&'a mut dyn MarkSource),
    Absent,
}

/// One store's standing reads, with the first error the reference would
/// have raised out of them.
pub struct StandingReads<'a> {
    conn: &'a Connection,
    path: &'a str,
    tau_set: bool,
    marks: Marks<'a>,
    failed: Option<BindError>,
    warnings: Vec<String>,
}

impl<'a> StandingReads<'a> {
    /// `path` is the store's path as its warnings name it; `tau_set`
    /// whether the write review is in force (`review.current_tau()`).
    pub fn new(
        conn: &'a Connection,
        path: &'a str,
        tau_set: bool,
        marks: Marks<'a>,
    ) -> StandingReads<'a> {
        StandingReads {
            conn,
            path,
            tau_set,
            marks,
            failed: None,
            warnings: Vec::new(),
        }
    }

    /// The first error carried: the reference's class, or a refusal.
    pub fn failed(&self) -> Option<&BindError> {
        self.failed.as_ref()
    }

    /// The digest warnings `standing_candidate_ids` met, in order.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    fn carry(&mut self, e: BindError) {
        self.failed.get_or_insert(e);
    }

    /// A read's answer, or None with its error carried; None at once
    /// when an error is carried already.
    fn kept<T>(&mut self, read: impl FnOnce(&Connection) -> Result<T, BindError>) -> Option<T> {
        if self.failed.is_some() {
            return None;
        }
        match read(self.conn) {
            Ok(v) => Some(v),
            Err(e) => {
                self.carry(e);
                None
            }
        }
    }

    /// [`Self::kept`] for a read that asks for the digest mark.
    fn marked<T>(
        &mut self,
        read: impl FnOnce(&Connection, &str, &mut dyn MarkSource) -> Result<T, BindError>,
    ) -> Option<T> {
        if self.failed.is_some() {
            return None;
        }
        let (conn, path) = (self.conn, self.path);
        let out = match &mut self.marks {
            Marks::Absent => Err(BindError::NotPorted(
                "a digest mark on a store opened without one".to_owned(),
            )),
            Marks::Given(m) => read(conn, path, &mut **m),
            Marks::Store(m) => {
                let out = read(conn, path, m);
                match m.take_raised() {
                    Some(class) => Err(BindError::Raised { class, text: None }),
                    None => out,
                }
            }
        };
        match out {
            Ok(v) => Some(v),
            Err(e) => {
                self.carry(e);
                None
            }
        }
    }
}

fn record(conn: &Connection) -> impl Fn(RecordReadError) -> BindError + '_ {
    move |e| errors::record(e, conn, None)
}

/// A standing row as `StandingStore` holds it: a scope that is not a
/// `str` is declined (the reference hands it on to the admission).
fn row(read: record_reads::StandingRowRead) -> Result<StandingRow, BindError> {
    let scopes = read
        .scopes
        .iter()
        .map(|scope| match scope {
            PyValue::Str(s) => Ok(s.clone()),
            _ => Err(BindError::NotPorted("a scope that is not a str".to_owned())),
        })
        .collect::<Result<Vec<PyStr>, _>>()?;
    Ok(StandingRow {
        id: read.id,
        category: read.category,
        updated: read.updated,
        scopes,
        recorded: read.recorded.as_deref().map(unicode::cps),
        log_mac: read.log_mac,
        probability: read.probability,
        body_sha256: read.body_sha256,
    })
}

impl StandingStore for StandingReads<'_> {
    fn body_of(&mut self, id: &str) -> Option<PyStr> {
        self.kept(|c| record_reads::body_of(c, id).map_err(record(c)))
            .flatten()
            .map(|body| unicode::cps(&body))
    }

    fn standing_rows(&mut self, ids: Option<&[String]>) -> Vec<StandingRow> {
        self.kept(|c| {
            record_reads::standing_rows(c, ids)
                .map_err(record(c))?
                .into_iter()
                .map(row)
                .collect()
        })
        .unwrap_or_default()
    }

    fn digest_unanswered_ids(&mut self) -> Option<Vec<String>> {
        self.marked(|c, _, m| {
            crate::digest_reads::digest_unanswered_ids(c, m).map_err(errors::digest)
        })
        .unwrap_or(Some(Vec::new()))
    }

    /// The marked ids once each, in the order of the reference's dict.
    fn returned_rows(&mut self, ids: Option<&[String]>) -> Vec<String> {
        let rows = self
            .kept(|c| returned::returned_rows(c, ids).map_err(errors::returned))
            .unwrap_or_default();
        let mut seen = HashSet::new();
        rows.into_iter()
            .map(|(id, _, _)| id)
            .filter(|id| seen.insert(id.clone()))
            .collect()
    }

    fn standing_candidate_ids(&mut self, tau: Option<f64>) -> Option<Vec<String>> {
        let answer = self.marked(|c, path, m| {
            record_reads::standing_candidate_ids(c, path, m, tau)
                .map_err(|e| errors::candidate(e, c))
        });
        match answer {
            Some(answer) => {
                self.warnings.extend(answer.warning);
                answer.rows
            }
            None => Some(Vec::new()),
        }
    }

    fn get_many(&mut self, ids: &[String]) -> Vec<Memory> {
        self.kept(|c| record_reads::get_many(c, ids).map_err(record(c)))
            .unwrap_or_default()
    }

    /// No tombstone is the ordinary `NotFound`, never carried.
    fn tombstone_links(&mut self, id: &str) -> Result<Vec<MemoryLink>, ReadError> {
        let mut missing = false;
        let links = self.kept(|c| match tombstone_reads::tombstone_links(c, id) {
            Err(RecordReadError::Raised {
                class: "NotFoundError",
                ..
            }) => {
                missing = true;
                Ok(Vec::new())
            }
            other => other.map_err(record(c)),
        });
        if missing {
            return Err(ReadError::NotFound(id.to_owned()));
        }
        Ok(links.unwrap_or_default())
    }
}

impl RuleStore for StandingReads<'_> {
    fn digest_unanswered_shas(&mut self) -> Option<Vec<(String, String)>> {
        self.marked(|c, _, m| {
            crate::digest_reads::digest_unanswered_shas(c, m).map_err(errors::digest)
        })
        .unwrap_or(Some(Vec::new()))
    }

    fn memory_ids(&mut self) -> Vec<String> {
        self.kept(|c| record_reads::memory_ids(c).map_err(record(c)))
            .unwrap_or_default()
    }

    fn texts_of(&mut self, ids: &[String]) -> Vec<TextRow> {
        self.kept(|c| record_reads::texts_of(c, ids).map_err(record(c)))
            .unwrap_or_default()
    }
}

impl LinkReader for StandingReads<'_> {
    fn inbound_links(
        &mut self,
        targets: &[String],
        types: &[&str],
    ) -> HashMap<String, Vec<Inbound>> {
        let types: Vec<String> = types.iter().map(|t| (*t).to_owned()).collect();
        self.kept(|c| index_reads::inbound_links(c, targets, &types).map_err(record(c)))
            .unwrap_or_default()
    }

    fn held_ids(&mut self, ids: &[String]) -> HashSet<String> {
        if self.failed.is_some() {
            return HashSet::new();
        }
        let tau_set = self.tau_set;
        match standing::held_ids(self, Some(ids), tau_set) {
            Ok(held) if self.failed.is_none() => held,
            Ok(_) => HashSet::new(),
            Err(e) => {
                self.carry(errors::standing(e));
                HashSet::new()
            }
        }
    }
}
