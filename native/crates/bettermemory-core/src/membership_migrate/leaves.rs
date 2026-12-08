//! The migration run's leaves (`membership_migrate.py` 518-619): the
//! record, decision, live-checkout and probe shapes `_Run` holds, and the
//! five counting functions it reads them through.
//!
//! A Python dict here is a [`OrderedMap`] (insertion order kept, an
//! assignment to a present key kept in place), a `Counter` the same over
//! its `(from, to)` pairs, and a set a `BTreeSet`: no caller iterates one
//! of these sets unsorted where its order reaches a row.

use std::collections::BTreeSet;
use std::rc::Rc;

use super::helpers::text;
use super::probe::MigrationHistory;
use super::LIVE;
use crate::capture::remote::{remote_key, RemoteKey};
use crate::capture::Capture;
use crate::fsdata::realpath::Unresolved;
use crate::fsdata::{Flavour, Fs};
use crate::location::leaves::local_key;
use crate::pyvalue::{PyStr, PyValue};
use crate::session::OrderedMap;
use crate::unicode::cps;

/// `_Record`: one record without a home, its origin read by `_origin`,
/// and the commits its verifications recorded (`strong`: a verified head;
/// `weak`: a cited commit).
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub id: PyStr,
    pub kind: PyStr,
    pub table: PyStr,
    pub origin: Option<Vec<(PyValue, PyValue)>>,
    pub first: PyStr,
    pub last: PyStr,
    pub strong: BTreeSet<PyStr>,
    pub weak: BTreeSet<PyStr>,
}

impl Record {
    /// `_Record(id, kind, table, origin, first, last)`: both commit sets
    /// empty.
    pub fn new(
        id: PyStr,
        kind: PyStr,
        table: PyStr,
        origin: Option<Vec<(PyValue, PyValue)>>,
        first: PyStr,
        last: PyStr,
    ) -> Record {
        Record {
            id,
            kind,
            table,
            origin,
            first,
            last,
            strong: BTreeSet::new(),
            weak: BTreeSet::new(),
        }
    }
}

/// `_Decision`: what the run decided for one recorded root.
#[derive(Clone, Debug)]
pub struct Decision {
    pub path: PyStr,
    pub state: PyStr,
    pub project: PyStr,
    pub checkout: Option<PyStr>,
    pub rule: PyStr,
    pub recorded: i64,
    /// The commits each live checkout holds, by checkout, in the order
    /// `_held_counts` met them.
    pub held: OrderedMap<PyStr, i64>,
    /// Whether the overlap is worth a question.
    pub asks: bool,
}

impl Decision {
    /// `_Decision(path, state, project, checkout, rule)`: `recorded` 0,
    /// `held` empty, `asks` False.
    pub fn new(
        path: PyStr,
        state: PyStr,
        project: PyStr,
        checkout: Option<PyStr>,
        rule: PyStr,
    ) -> Decision {
        Decision {
            path,
            state,
            project,
            checkout,
            rule,
            recorded: 0,
            held: OrderedMap::default(),
            asks: false,
        }
    }
}

/// `_Live`: a live checkout, its path and the reader of its history
/// (None where it has none), which the run also expands through
/// ([`MigrationHistory`]).
pub struct Live<E> {
    pub checkout: PyStr,
    pub path: PyStr,
    pub history: Option<Rc<dyn MigrationHistory<E>>>,
}

impl<E> Clone for Live<E> {
    fn clone(&self) -> Self {
        Live {
            checkout: self.checkout.clone(),
            path: self.path.clone(),
            history: self.history.clone(),
        }
    }
}

/// `_Probe`: what a probe found at a recorded root, and the capture it
/// made there.
#[derive(Clone, Debug, PartialEq)]
pub struct Probe {
    pub state: PyStr,
    pub capture: Option<Capture>,
}

impl Probe {
    /// `_Probe(state)`: no capture.
    pub fn new(state: PyStr) -> Probe {
        Probe {
            state,
            capture: None,
        }
    }
}

/// The holder maps `_Run` builds: `{project: {live checkout: the commits
/// it holds}}`.
pub type Holders = OrderedMap<PyStr, OrderedMap<PyStr, BTreeSet<PyStr>>>;

fn is_live(state: &[u32]) -> bool {
    state.iter().copied().eq(LIVE.chars().map(u32::from))
}

/// `_move_targets(root, moves, decided, live_paths)`: the records moved
/// from `root` counted to each live checkout, in the order the moves first
/// reach it. A move from another root is not counted; a move into a root
/// decided LIVE with a checkout counts to that checkout, any other into a
/// live path to that path's checkout. A count of zero still makes an
/// entry, as `targets[k] += 0` does. Sums are `i128`, so no sum of `i64`
/// counts overflows.
pub fn move_targets(
    root: &[u32],
    moves: &OrderedMap<(PyStr, PyStr), i64>,
    decided: &OrderedMap<PyStr, Decision>,
    live_paths: &OrderedMap<PyStr, PyStr>,
) -> OrderedMap<PyStr, i128> {
    let mut targets: OrderedMap<PyStr, i128> = OrderedMap::default();
    for ((a, b), &n) in moves.iter() {
        if a.as_slice() != root {
            continue;
        }
        let kid = match decided.get_borrowed(b.as_slice()) {
            Some(d) if is_live(&d.state) && d.checkout.is_some() => d.checkout.clone(),
            _ => live_paths.get_borrowed(b.as_slice()).cloned(),
        };
        if let Some(kid) = kid {
            *targets.get_or_insert_default(kid) += i128::from(n);
        }
    }
    targets
}

/// `_commit_sets(recs)`: the union of the records' strong commits, and the
/// union of their weak ones less every strong one.
pub fn commit_sets(recs: &[Record]) -> (BTreeSet<PyStr>, BTreeSet<PyStr>) {
    let mut strong = BTreeSet::new();
    let mut weak = BTreeSet::new();
    for rec in recs {
        strong.extend(rec.strong.iter().cloned());
        weak.extend(rec.weak.iter().cloned());
    }
    weak.retain(|c| !strong.contains(c));
    (strong, weak)
}

/// `_remote_keys(recs, root)`: `location.remote_key` of each record's
/// `repo` text (`_text`), a relative local path taken from `root`, every
/// key that is not empty. A local key is resolved through `realpath` on
/// `fs` (`cwd` for a relative root), as `local_key` reads it; the Windows
/// flavour declines there (`Unresolved::NotPorted`), and a path no
/// `os.fsencode` takes raises ValueError, both passed out at the first
/// record that meets them.
pub fn remote_keys<F: Fs + ?Sized>(
    fs: &F,
    flavour: Flavour,
    cwd: &[u8],
    recs: &[Record],
    root: &[u32],
) -> Result<BTreeSet<PyStr>, Unresolved> {
    let repo = cps("repo");
    let mut keys = BTreeSet::new();
    for rec in recs {
        let url = text(rec.origin.as_deref(), &repo);
        let key = match remote_key(url.as_deref()) {
            None => None,
            Some(RemoteKey::Hosted(k)) => Some(k),
            Some(local) => local_key(fs, flavour, cwd, &local, Some(root))?,
        };
        if let Some(k) = key.filter(|k| !k.is_empty()) {
            keys.insert(k);
        }
    }
    Ok(keys)
}

/// `_held_counts(by_strong, by_weak)`: the size of every holder set added
/// to its checkout, `by_strong` first, each map's projects and checkouts
/// in their order; a checkout is placed where it is first met, an empty
/// set included.
pub fn held_counts(by_strong: &Holders, by_weak: &Holders) -> OrderedMap<PyStr, i64> {
    let mut held: OrderedMap<PyStr, i64> = OrderedMap::default();
    for found in [by_strong, by_weak] {
        for (_, per) in found.iter() {
            for (kid, got) in per.iter() {
                *held.get_or_insert_default(kid.clone()) += got.len() as i64;
            }
        }
    }
    held
}

/// `_held_anywhere(by_strong, by_weak)`: every commit some live checkout
/// holds in either map.
pub fn held_anywhere(by_strong: &Holders, by_weak: &Holders) -> BTreeSet<PyStr> {
    let mut out = BTreeSet::new();
    for found in [by_strong, by_weak] {
        for (_, per) in found.iter() {
            for (_, got) in per.iter() {
                out.extend(got.iter().cloned());
            }
        }
    }
    out
}
