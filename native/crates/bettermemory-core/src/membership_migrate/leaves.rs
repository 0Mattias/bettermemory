//! The migration run's leaves (`membership_migrate_leaves.py`): the
//! record, decision, live-checkout and probe shapes `_Run` holds, the
//! five counting functions it reads them through, `_told_apart` and
//! `_by_repository`.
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
use crate::capture::{Capture, Stamp};
use crate::datetime::DateTime;
use crate::fsdata::realpath::Unresolved;
use crate::fsdata::{Flavour, Fs};
use crate::location::leaves::local_key;
use crate::membership::reads::full_sha;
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
    /// The live checkouts of other projects that name the records' address
    /// too, each with the remotes it names.
    pub near: OrderedMap<PyStr, Vec<PyStr>>,
    /// Whether one is to be told that they are kept apart from it.
    pub apart: bool,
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
            near: OrderedMap::default(),
            apart: false,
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
    /// The keys of its main remote and of every remote it has now.
    pub main: BTreeSet<PyStr>,
    pub remotes: BTreeSet<PyStr>,
}

impl<E> Live<E> {
    /// `_live_at(checkout, path, history, cap)`.
    pub fn at(
        checkout: PyStr,
        path: PyStr,
        history: Option<Rc<dyn MigrationHistory<E>>>,
        cap: &Capture,
    ) -> Live<E> {
        let remotes: BTreeSet<PyStr> = cap.remote_keys.iter().cloned().collect();
        let main = remotes
            .iter()
            .filter(|k| !cap.other_keys.contains(k))
            .cloned()
            .collect();
        Live {
            checkout,
            path,
            history,
            main,
            remotes,
        }
    }
}

impl<E> Clone for Live<E> {
    fn clone(&self) -> Self {
        Live {
            checkout: self.checkout.clone(),
            path: self.path.clone(),
            history: self.history.clone(),
            main: self.main.clone(),
            remotes: self.remotes.clone(),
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

/// `_FIRST_GIT_NS`: git's first commit, 2005-04-07, in ns.
const FIRST_GIT_NS: i128 = 1_112_832_000 * NS;
const NS: i128 = 1_000_000_000;
/// `_LAST_SECOND`: the last second a year of four digits has.
const LAST_SECOND: i128 = 253_402_300_799;
/// `_TELLING`: the shortest abbreviation git writes of itself.
const TELLING: usize = 7;

/// `_same_name(key, other)`: whether two remote keys are one, or name the
/// same owner and name at two hosts. A path of this machine names itself
/// alone.
pub fn same_name(key: &[u32], other: &[u32]) -> bool {
    let local = cps("local:");
    if key == other || key.starts_with(&local) || other.starts_with(&local) {
        return key == other;
    }
    let slash = u32::from('/');
    let tail = |k: &[u32]| {
        k.iter()
            .position(|&c| c == slash)
            .map_or(Vec::new(), |i| k[i + 1..].to_vec())
    };
    let own = tail(key);
    own.contains(&slash) && own == tail(other)
}

/// `_made_at(births, stamps)`: when a git directory was made, to the second,
/// as the start of a record's time: the earliest of its creation times and
/// the write times of the files `git init` wrote. A time from before git
/// existed tells nothing, and None is the answer where no time does.
pub fn made_at(births: &[Option<&PyStr>], stamps: &[Stamp]) -> Option<PyStr> {
    let births = births
        .iter()
        .flatten()
        .map(|text| text.iter().filter_map(|&c| char::from_u32(c)).collect());
    let made = births
        .chain(stamps.iter().map(|stamp| stamp.numbers[1].clone()))
        .filter_map(|text: String| text.parse::<i128>().ok())
        .filter(|&ns| ns >= FIRST_GIT_NS)
        .map(|ns| ns / NS)
        .min()
        .filter(|&second| second <= LAST_SECOND)?;
    let micros = i64::try_from(made * 1_000_000).ok()?;
    let made = DateTime::from_unix_micros_utc(micros).ok()?;
    made.strftime("%Y-%m-%dT%H:%M:%S").ok().map(|t| cps(&t))
}

/// `_evidence_of(rec)`: the commits a record names that say which repository
/// wrote it, those abbreviated further than git does left out.
pub fn evidence_of(rec: &Record) -> impl Iterator<Item = &PyStr> {
    rec.strong
        .iter()
        .chain(&rec.weak)
        .filter(|sha| sha.len() >= TELLING)
}

/// What `_told_apart` knows of the repository at a root now.
pub struct Here<'a> {
    pub remotes: &'a [PyStr],
    /// The recorded commits it holds.
    pub held: &'a BTreeSet<PyStr>,
    /// Whether its history is all there: not a shallow clone's.
    pub whole: bool,
    /// When it was made ([`made_at`]).
    pub made: Option<PyStr>,
    /// When its folder was: later for a linked worktree.
    pub placed: Option<PyStr>,
}

/// `_told_apart(recs, keys, remotes, held, whole=, made=, placed=)`: the
/// records of a root in two, those the repository there now can have written
/// and those another wrote before it stood there, each in the order given.
///
/// A record is the repository's by a commit it holds, or by a key that is, or
/// has the name of, one of its remotes or of a record with such a commit. The
/// records of any other key go together: another's where one of them is older
/// than the repository, or older than its folder with a full verified HEAD a
/// whole history lacks. One without a key is another's by such a HEAD where
/// it is older than the repository. One that tells nothing is the
/// repository's where it is no older, and else goes with the next older one
/// that tells, or with the last. With none another's, every record stays.
pub fn told_apart(
    recs: &[Record],
    keys: &[Option<PyStr>],
    here: &Here<'_>,
) -> (Vec<Record>, Vec<Record>) {
    let holds = |rec: &Record| evidence_of(rec).any(|c| here.held.contains(c));
    let before = |rec: &Record, at: &Option<PyStr>| at.as_ref().is_none_or(|t| rec.first < *t);
    let older = |rec: &Record| before(rec, &here.made);
    let lacks = |rec: &Record| here.whole && rec.strong.iter().any(|c| full_sha(c));
    let among = |key: &PyStr, of: &BTreeSet<&PyStr>| of.iter().any(|other| same_name(key, other));
    let mut known: BTreeSet<&PyStr> = here.remotes.iter().collect();
    known.extend(
        recs.iter()
            .zip(keys)
            .filter(|(rec, _)| holds(rec))
            .filter_map(|(_, key)| key.as_ref()),
    );
    let others: BTreeSet<&PyStr> = recs
        .iter()
        .zip(keys)
        .filter(|(rec, _)| older(rec) || (lacks(rec) && before(rec, &here.placed)))
        .filter_map(|(_, key)| key.as_ref())
        .filter(|key| !among(key, &known))
        .collect();
    let mut told: Vec<Option<bool>> = recs
        .iter()
        .zip(keys)
        .map(|(rec, key)| match key {
            _ if holds(rec) => Some(true),
            Some(key) => Some(!among(key, &others)),
            None if older(rec) => lacks(rec).then_some(false),
            None => Some(true),
        })
        .collect();
    if !told.contains(&Some(false)) {
        return (recs.to_vec(), Vec::new());
    }
    let mut order = newest_first(recs);
    order.retain(|&i| older(&recs[i]));
    let mut last = order.iter().find_map(|&i| told[i]);
    for i in order {
        last = told[i].or(last);
        told[i] = last;
    }
    let own = |want: bool| {
        recs.iter()
            .zip(&told)
            .filter(|(_, own)| own.unwrap_or(true) == want)
            .map(|(rec, _)| rec.clone())
            .collect()
    };
    (own(true), own(false))
}

/// `_newest_first(recs)`: the records' places, the one written last first.
fn newest_first(recs: &[Record]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..recs.len()).collect();
    order.sort_by(|&a, &b| (&recs[b].first, &recs[b].id).cmp(&(&recs[a].first, &recs[a].id)));
    order
}

/// `_by_repository(recs, keys)`: the records told apart at one root by the
/// repository each names, the one that wrote last first: by key, two keys of
/// one name or sharing a commit being one. A record without a key goes with
/// the next that has one, or with the last.
pub fn by_repository(recs: &[Record], keys: &[Option<PyStr>]) -> Vec<Vec<Record>> {
    #[derive(Default)]
    struct Group<'a> {
        names: Vec<&'a PyStr>,
        commits: BTreeSet<&'a PyStr>,
        members: Vec<usize>,
    }
    let order = newest_first(recs);
    let mut groups: Vec<Group<'_>> = Vec::new();
    for &i in order.iter().rev() {
        let Some(key) = &keys[i] else { continue };
        let mut own = Group {
            names: vec![key],
            commits: evidence_of(&recs[i]).collect(),
            members: vec![i],
        };
        let mut apart = Vec::new();
        for group in groups {
            let one = !own.commits.is_disjoint(&group.commits)
                || own
                    .names
                    .iter()
                    .any(|a| group.names.iter().any(|b| same_name(a, b)));
            if one {
                own.names.extend(group.names);
                own.commits.extend(group.commits);
                own.members.extend(group.members);
            } else {
                apart.push(group);
            }
        }
        apart.push(own);
        groups = apart;
    }
    if groups.is_empty() {
        return vec![recs.to_vec()];
    }
    let mut of: Vec<Option<usize>> = vec![None; recs.len()];
    for (n, group) in groups.iter().enumerate() {
        for &i in &group.members {
            of[i] = Some(n);
        }
    }
    let mut last = order.iter().find_map(|&i| of[i]);
    for i in order {
        last = of[i].or(last);
        of[i] = last;
    }
    let mut out: Vec<Vec<Record>> = vec![Vec::new(); groups.len()];
    for (rec, n) in recs.iter().zip(&of) {
        out[n.expect("a record's group")].push(rec.clone());
    }
    let newest = |group: &[Record]| group.iter().map(|r| (r.first.clone(), r.id.clone())).max();
    out.sort_by_cached_key(|group| std::cmp::Reverse(newest(group)));
    out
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
