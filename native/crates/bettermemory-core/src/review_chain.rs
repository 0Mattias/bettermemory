//! `review.find_chain` (`review.py` 1178-1333): what the log says about
//! the chain a review_id belongs to, read newest first over the store's
//! rows (`Store.iter_events_backward`), as `Chain`.
//!
//! The rows reach the walk through a visitor ([`Backward`]), so the
//! store's read is the caller's; the walk stops at `_CHAIN_SCAN_ROWS`
//! rows or a little before the root was minted (`_CHAIN_SLACK`).

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use crate::datetime::{parse_event_ts, ulid_time, DateError, DateTime};
use crate::pyvalue::{PyStr, PyValue};
use crate::records::is_valid_ulid;
use crate::review::{ACTION_STANDING, REVIEW_ISSUED};
use crate::unicode::cps;

/// `review._CHAIN_SLACK`, in microseconds.
pub const CHAIN_SLACK_US: i128 = 5_000_000;
/// `review._CHAIN_SCAN_ROWS`.
pub const CHAIN_SCAN_ROWS: usize = 20_000;

/// `review.Chain`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chain {
    pub root: PyStr,
    pub shown: BTreeSet<PyStr>,
    pub found: bool,
    pub decided: bool,
    pub roster: BTreeSet<PyStr>,
    pub door: Option<PyStr>,
    pub record: Option<PyStr>,
    pub subject: Option<PyStr>,
    pub standing_refused: bool,
}

impl Chain {
    /// `Chain.open`: the log holds the chain and no write answered it.
    pub fn open(&self) -> bool {
        self.found && !self.decided
    }
}

/// `store.iter_events_backward()`: each row newest first to `visit`, none
/// after it breaks; the raise that stopped the walk, if any.
pub type Backward<'b, E> = dyn FnMut(&mut dyn FnMut(PyValue) -> ControlFlow<()>) -> Option<E> + 'b;

/// What `find_chain` raises: the store's read, or `ulid_time`'s
/// ValueError past year 9999 and `ts - _CHAIN_SLACK` before year 1.
#[derive(Clone, Debug, PartialEq)]
pub enum ChainError<E> {
    Read(E),
    Date(DateError),
}

static NONE: PyValue = PyValue::None;

fn field<'a>(event: &'a PyValue, name: &str) -> &'a PyValue {
    event.get(name).unwrap_or(&NONE)
}

fn is(value: &PyValue, text: &str) -> bool {
    matches!(value, PyValue::Str(s) if *s == cps(text))
}

fn str_of(value: &PyValue) -> Option<&PyStr> {
    match value {
        PyValue::Str(s) => Some(s),
        _ => None,
    }
}

/// An instant for ordering: every stamp here is aware.
fn at(dt: &DateTime) -> i128 {
    dt.instant_us().unwrap_or_else(|| dt.wall_micros())
}

fn strs(value: &PyValue, into: &mut BTreeSet<PyStr>) {
    if let PyValue::List(items) = value {
        into.extend(items.iter().filter_map(str_of).cloned());
    }
}

/// `find_chain(store, review_id)`.
pub fn find_chain<E>(
    backward: &mut Backward<'_, E>,
    review_id: &[u32],
) -> Result<Chain, ChainError<E>> {
    let mut rows: Vec<PyValue> = Vec::new();
    let mut written: BTreeSet<PyStr> = BTreeSet::new();
    let mut refused: BTreeSet<PyStr> = BTreeSet::new();
    let mut cutoff = ulid_time(review_id).map_err(ChainError::Date)?;
    let mut root = review_id.to_vec();
    let mut found = false;
    let mut failed: Option<ChainError<E>> = None;
    let mut count = 0usize;
    let read = backward(&mut |event: PyValue| {
        if count >= CHAIN_SCAN_ROWS {
            return ControlFlow::Break(());
        }
        count += 1;
        let ts = str_of(field(&event, "ts")).and_then(|t| parse_event_ts(t));
        if let (Some(c), Some(ts)) = (&cutoff, &ts) {
            match c.minus_micros(CHAIN_SLACK_US) {
                Ok(floor) if at(ts) < at(&floor) => return ControlFlow::Break(()),
                Ok(_) => {}
                Err(e) => {
                    failed = Some(ChainError::Date(e));
                    return ControlFlow::Break(());
                }
            }
        }
        let kind = field(&event, "kind");
        if is(kind, "write") || is(kind, "update") {
            let sent = str_of(field(&event, "review_id"));
            if is(kind, "write") && is(field(&event, "status"), ACTION_STANDING) {
                refused.extend(sent.cloned());
                return ControlFlow::Continue(());
            }
            written.extend(sent.cloned());
            return ControlFlow::Continue(());
        }
        if !is(kind, REVIEW_ISSUED) {
            return ControlFlow::Continue(());
        }
        if !found && str_of(field(&event, "review_id")).is_some_and(|r| r == review_id) {
            found = true;
            if let Some(parent) = str_of(field(&event, "parent_review_id")) {
                if is_valid_ulid(parent) {
                    root = parent.clone();
                    match ulid_time(parent) {
                        Ok(Some(t)) if cutoff.as_ref().is_none_or(|c| at(&t) < at(c)) => {
                            cutoff = Some(t);
                        }
                        Ok(_) => {}
                        Err(e) => {
                            failed = Some(ChainError::Date(e));
                            rows.push(event);
                            return ControlFlow::Break(());
                        }
                    }
                }
            }
        }
        rows.push(event);
        ControlFlow::Continue(())
    });
    if let Some(e) = failed {
        return Err(e);
    }
    if let Some(e) = read {
        return Err(ChainError::Read(e));
    }
    let mut chain = Chain {
        root: root.clone(),
        found,
        ..Chain::default()
    };
    let mut ids: BTreeSet<PyStr> = BTreeSet::from([root.clone()]);
    for event in &rows {
        let of_root = |name: &str| str_of(field(event, name)).is_some_and(|v| *v == root);
        if !(of_root("review_id") || of_root("parent_review_id")) {
            continue;
        }
        ids.extend(str_of(field(event, "review_id")).cloned());
        strs(field(event, "related"), &mut chain.shown);
        strs(field(event, "roster"), &mut chain.roster);
        if let Some(door) = str_of(field(event, "door")) {
            chain.door = Some(door.clone());
        }
        if let Some(record) = str_of(field(event, "record")) {
            chain.record = Some(record.clone());
        }
        if chain.subject.is_none() {
            chain.subject = str_of(field(event, "subject")).cloned();
        }
    }
    let answered = ids.iter().any(|i| written.contains(i));
    chain.decided = answered;
    chain.standing_refused = ids.iter().any(|i| refused.contains(i)) && !answered;
    Ok(chain)
}
