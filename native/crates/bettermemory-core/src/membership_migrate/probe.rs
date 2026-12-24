//! The run's probes, its prefetch, its resolutions and the live root
//! (`membership_migrate.py` 804-976 and 1088-1119), unit
//! membership_migrate-2b: `_Run.prefetch`, `_probe_all`, `_probe`,
//! `_read_probe`, `_location`, `_resolve`, `_live_set`, `_live_project`
//! and `_live_root`.
//!
//! What the run reads of the machine and of the ladder are arguments: a
//! [`MigrationMachine`] answers, for a path, an owned read doing
//! `_read_probe`'s work (its `os.stat`, `location.capture` and
//! `os.path.realpath` through [`ProbeReads`], its decision in
//! [`read_probe`]) and the history of a common directory; a
//! [`MigrationLadder`] stands for `Membership.resolve`,
//! `_liveness_plan` and `prefetch_declared` beside `prefetch_liveness`.
//! The probes are bounded on a [`ProbeBoard`] the caller owns.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Mutex;

use super::helpers::text;
use super::leaves::{Decision, Live, Probe, Record};
use super::reads::RunReads;
use super::run::Run;
use super::{GONE, LIVE, PROBE_BUDGET, PROBE_WORKERS, REPLACED, UNREACHABLE};
use crate::capture::location::{to_location, Location};
use crate::capture::paths::norm;
use crate::capture::{Capture, Kind, State};
use crate::gitfile_rule::probe::{path_gone, Raised as StatError};
use crate::location_reads::{bounded_read, Board, Read};
use crate::membership::{key_error, Error, Membership, MembershipStore, Result2};
use crate::membership_lines::Raised;
use crate::membership_records::records::{
    Checkout, HistoryReader, IndependentReader, View, LINKED, PRIMARY,
};
use crate::pyvalue::PyStr;
use crate::store::caller::Resolution;
use crate::unicode::cps;

/// `location.RepositoryHistory` as the run asks it: the ladder's reader,
/// which can ask git, and `expand`.
pub trait MigrationHistory<E>: IndependentReader<E> {
    /// `expand(ids)`: `{id: full id}` of the ids the repository holds, as
    /// pairs in the reference's dict order, or the reader's raise.
    fn expand(&self, ids: &[PyStr]) -> Result2<Vec<(PyStr, PyStr)>, E>;
}

/// A history the run holds and hands to the ladder and the witnesses.
pub type History<E> = Rc<dyn MigrationHistory<E>>;
/// A location found live, and the history beside it (the port's
/// `Location` carries none).
pub type Found<E> = (Location, Option<History<E>>);
/// The views a liveness prefetch reads.
pub type Plan = Vec<(Checkout, View)>;
/// `lambda: self._read_probe(path, at_root=at_root)`, owned and sendable.
pub type ProbeRead = Box<dyn FnOnce() -> Result<Probe, Raised> + Send>;
/// The board the probes are bounded on, `what` being
/// `("migration_probe", at_root)`.
pub type ProbeBoard = Board<(&'static str, bool), Probe, Raised>;

/// What the run reads of the machine.
pub trait MigrationMachine<E> {
    /// The read of `_read_probe(path, at_root=at_root)`, made when called.
    fn probe_read(&self, path: &[u32], at_root: bool) -> ProbeRead;
    /// `location.RepositoryHistory(common_dir)`; None where no reader is
    /// built, which the run reads as no history.
    fn history(&self, common_dir: &[u32]) -> Option<History<E>>;
}

/// The three reads `_read_probe` makes.
pub trait ProbeReads {
    /// `os.stat(path)`: the OSError or ValueError it raised.
    fn stat(&self, path: &[u32]) -> Result<(), StatError>;
    /// `location.capture(path, write_token=False, use_cache=False,
    /// budget=FETCH_BUDGET, record_tree=False)`.
    fn capture(&self, path: &[u32]) -> Result<Capture, Raised>;
    /// `os.path.realpath(path)`.
    fn realpath(&self, path: &[u32]) -> Result<PyStr, Raised>;
}

/// The ladder the run resolves through (`membership_resolve`).
pub trait MigrationLadder<S: MembershipStore> {
    /// `Membership.resolve(loc, strict=strict)`, the location read with
    /// `history`.
    fn resolve(
        &mut self,
        model: &mut Membership<S>,
        loc: &Location,
        history: Option<&dyn MigrationHistory<S::Error>>,
        strict: bool,
    ) -> Result2<Resolution, S::Error>;
    /// `Membership._liveness_plan(loc)`.
    fn liveness_plan(
        &mut self,
        model: &mut Membership<S>,
        loc: &Location,
        history: Option<&dyn MigrationHistory<S::Error>>,
    ) -> Result2<Plan, S::Error>;
    /// `prefetch_declared(found, beside=lambda: prefetch_liveness(plan))`.
    fn prefetch(
        &mut self,
        model: &mut Membership<S>,
        found: &[Found<S::Error>],
        plan: &[(Checkout, View)],
    ) -> Result2<(), S::Error>;
}

fn probe_of(state: &str, capture: Option<Capture>) -> Probe {
    Probe {
        state: cps(state),
        capture,
    }
}

/// `_read_probe(path, at_root=at_root)`: GONE where `os.stat` raised an
/// error `path_gone` reads as nothing there, UNREACHABLE for another
/// error, an indeterminate or evicted capture; LIVE for a repository or
/// a folder project with a root, at its root (`realpath(path) == root`)
/// where `at_root`; REPLACED otherwise. What the capture or the realpath
/// raised passes out.
pub fn read_probe(reads: &dyn ProbeReads, path: &[u32], at_root: bool) -> Result<Probe, Raised> {
    if let Err(e) = reads.stat(path) {
        return Ok(probe_of(
            if path_gone(e) { GONE } else { UNREACHABLE },
            None,
        ));
    }
    let cap = reads.capture(path)?;
    if cap.state == State::Indeterminate || cap.evicted {
        return Ok(probe_of(UNREACHABLE, Some(cap)));
    }
    if cap.state == State::Repo || cap.kind == Some(Kind::Folder) {
        let Some(root) = &cap.root else {
            return Ok(probe_of(REPLACED, Some(cap)));
        };
        if !at_root || reads.realpath(path)? == *root {
            return Ok(probe_of(LIVE, Some(cap)));
        }
    }
    Ok(probe_of(REPLACED, Some(cap)))
}

/// The board's key for a path: its text, a backslash doubled and a code
/// point that is no character (a lone surrogate) spelled `\x{..}`, so
/// two paths share a key only when they are the same.
fn board_key(path: &[u32]) -> String {
    let mut out = String::with_capacity(path.len());
    for &c in path {
        match char::from_u32(c) {
            Some('\\') => out.push_str("\\\\"),
            Some(ch) => out.push(ch),
            None => out.push_str(&format!("\\x{{{c:x}}}")),
        }
    }
    out
}

/// `location.bounded_read(key, ("migration_probe", at_root), read,
/// _PROBE_BUDGET)`, a read that did not answer read as UNREACHABLE.
fn bounded(
    board: &ProbeBoard,
    key: &[u32],
    at_root: bool,
    read: ProbeRead,
) -> Result<Probe, Raised> {
    let what = ("migration_probe", at_root);
    Ok(
        match bounded_read(board, &board_key(key), what, read, PROBE_BUDGET)? {
            Read::Value(p) => p,
            Read::Unanswered | Read::NotRead => Probe::new(cps(UNREACHABLE)),
        },
    )
}

fn is(value: &[u32], word: &str) -> bool {
    value.iter().copied().eq(word.chars().map(u32::from))
}

/// The checkouts `prefetch` and `_live_set` read: this machine's primary
/// and linked checkouts that are not legacy.
fn mine(k: &Checkout, machine: &[u32]) -> bool {
    k.machine == machine && (is(&k.kind, PRIMARY) || is(&k.kind, LINKED)) && !k.legacy
}

impl<S: MembershipStore> Run<S> {
    /// `_probe(path, at_root=at_root)`: the probe kept under
    /// `(_norm(path), at_root)`, else the read of `path` as given, bounded
    /// on `board` and kept. What the read raised passes out, and nothing
    /// is kept.
    pub fn probe(
        &mut self,
        board: &ProbeBoard,
        machine: &dyn MigrationMachine<S::Error>,
        path: &[u32],
        at_root: bool,
    ) -> Result2<Probe, S::Error> {
        let key = (norm(path), at_root);
        if let Some(hit) = self.probed.get(&key) {
            return Ok(hit.clone());
        }
        let hit = bounded(board, &key.0, at_root, machine.probe_read(path, at_root))
            .map_err(Error::Raised)?;
        self.probed.insert(key, hit.clone());
        Ok(hit)
    }

    /// `_probe_all(jobs)`: `_probe` of each normalized `(path, at_root)`
    /// not probed yet, once each in the order first met, on up to
    /// `_PROBE_WORKERS` threads. Every read runs; each that answered is
    /// kept, and the first error in job order passes out after all of
    /// them, as `ThreadPoolExecutor.map` raises it.
    pub fn probe_all(
        &mut self,
        board: &ProbeBoard,
        machine: &dyn MigrationMachine<S::Error>,
        jobs: &[(PyStr, bool)],
    ) -> Result2<(), S::Error> {
        let mut seen = HashSet::new();
        let mut todo = Vec::new();
        for (path, at_root) in jobs {
            let key = (norm(path), *at_root);
            if self.probed.get(&key).is_none() && seen.insert(key.clone()) {
                todo.push(key);
            }
        }
        if todo.is_empty() {
            return Ok(());
        }
        let queue: Mutex<VecDeque<(usize, ProbeRead)>> = Mutex::new(
            todo.iter()
                .enumerate()
                .map(|(i, (p, at_root))| (i, machine.probe_read(p, *at_root)))
                .collect(),
        );
        let results: Mutex<Vec<Option<Result<Probe, Raised>>>> =
            Mutex::new((0..todo.len()).map(|_| None).collect());
        std::thread::scope(|scope| {
            for _ in 0..PROBE_WORKERS.min(todo.len()) {
                let (queue, results, todo) = (&queue, &results, &todo);
                let board = board.clone();
                scope.spawn(move || loop {
                    let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                    let Some((i, read)) = next else { break };
                    let got = bounded(&board, &todo[i].0, todo[i].1, read);
                    results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(got);
                });
            }
        });
        let results = results.into_inner().unwrap_or_else(|e| e.into_inner());
        let mut first = None;
        for (key, got) in todo.into_iter().zip(results) {
            match got.expect("every job is read") {
                Ok(p) => self.probed.insert(key, p),
                Err(e) => {
                    first.get_or_insert(e);
                }
            }
        }
        first.map_or(Ok(()), |e| Err(Error::Raised(e)))
    }

    /// `_location(cap)`: the location of `cap` on this machine and the
    /// history of a repository's common directory beside it; a token the
    /// probe skipped by policy reads `n/a` where the run writes tokens.
    pub fn location(
        &self,
        machine: &dyn MigrationMachine<S::Error>,
        cap: &Capture,
    ) -> Found<S::Error> {
        let history = match &cap.common_dir {
            Some(d) if cap.state == State::Repo && !d.is_empty() => machine.history(d),
            _ => None,
        };
        let mut loc = to_location(cap, &self.machine, None);
        if is(&loc.token_status, "skipped:policy") && self.write_token {
            loc.token_status = cps("n/a");
        }
        (loc, history)
    }

    /// `_resolve(cap)`: the ladder's resolution of `cap`'s location, None
    /// where it names no checkout or no project; a checkout the ladder
    /// asks to remint is added to `remint`.
    pub fn resolve(
        &mut self,
        ladder: &mut dyn MigrationLadder<S>,
        machine: &dyn MigrationMachine<S::Error>,
        cap: &Capture,
    ) -> Result2<Option<Resolution>, S::Error> {
        let (loc, history) = self.location(machine, cap);
        let res = ladder.resolve(&mut self.model, &loc, history.as_deref(), self.strict)?;
        let (Some(checkout), Some(_)) = (&res.checkout, &res.project) else {
            return Ok(None);
        };
        if res.remint_token {
            self.remint.push(checkout.clone());
        }
        Ok(Some(res))
    }

    /// `_live_set()`: once per run, each of this machine's primary and
    /// linked checkouts that are not legacy and not live yet, in the
    /// model's order, whose live view probes LIVE with a capture, with
    /// the history of its common directory.
    pub fn live_set(
        &mut self,
        board: &ProbeBoard,
        machine: &dyn MigrationMachine<S::Error>,
    ) -> Result2<&crate::session::OrderedMap<PyStr, Live<S::Error>>, S::Error> {
        if self.live_complete {
            return Ok(&self.live);
        }
        self.live_complete = true;
        for k in self.model.checkouts(None)? {
            if self.live.get(&k.id).is_some() || !mine(&k, &self.machine) {
                continue;
            }
            let Some(path) = self.model.live_view(&k) else {
                continue;
            };
            let probe = self.probe(board, machine, &path, true)?;
            let (true, Some(cap)) = (is(&probe.state, LIVE), probe.capture) else {
                continue;
            };
            let history = match &cap.common_dir {
                Some(d) if !d.is_empty() => machine.history(d),
                _ => None,
            };
            self.live.insert(
                k.id.clone(),
                Live {
                    checkout: k.id,
                    path,
                    history,
                },
            );
        }
        Ok(&self.live)
    }

    /// `_live_project(live)`: the canonical project of its checkout.
    pub fn live_project(&mut self, live: &Live<S::Error>) -> Result2<PyStr, S::Error> {
        let project = self.model.checkout(&live.checkout)?.project;
        self.canon(&project)
    }

    /// `_live_root(root, recs, probe)` over the probe kept under
    /// `(_norm(root), True)` (KeyError where none is): with no capture or
    /// no resolution that probe is marked UNREACHABLE in place; else the
    /// root is decided LIVE by the ladder's rule, a repository's checkout
    /// is set live at its root (in place where it is live already), and
    /// the records' commits the history expands become witnesses of the
    /// project.
    pub fn live_root(
        &mut self,
        ladder: &mut dyn MigrationLadder<S>,
        machine: &dyn MigrationMachine<S::Error>,
        root: &[u32],
        recs: &[Record],
    ) -> Result2<(), S::Error> {
        let key = (norm(root), true);
        let Some(probe) = self.probed.get(&key).cloned() else {
            return key_error(root);
        };
        let res = match &probe.capture {
            Some(cap) => self.resolve(ladder, machine, cap)?,
            None => None,
        };
        let (Some(cap), Some(res)) = (probe.capture.as_ref(), res) else {
            // The reference marks the shared probe: the one kept.
            self.probed
                .insert(key, probe_of(UNREACHABLE, probe.capture));
            return Ok(());
        };
        let (Some(project), Some(checkout)) = (res.project, res.checkout) else {
            return Ok(());
        };
        let history = match &cap.common_dir {
            Some(d) if cap.state == State::Repo && !d.is_empty() => machine.history(d),
            _ => None,
        };
        let mut rule = cps("live:");
        rule.extend_from_slice(&res.rule);
        let mut decision = Decision::new(
            root.to_vec(),
            cps(LIVE),
            project.clone(),
            Some(checkout.clone()),
            rule,
        );
        if cap.state == State::Repo {
            let path = match &cap.root {
                Some(r) if !r.is_empty() => r.clone(),
                _ => root.to_vec(),
            };
            let live = Live {
                checkout: checkout.clone(),
                path,
                history: history.clone(),
            };
            self.live.insert(checkout, live);
        }
        let mut recorded = BTreeSet::new();
        for rec in recs {
            recorded.extend(rec.strong.iter().chain(&rec.weak).cloned());
        }
        decision.recorded = recorded.len() as i64;
        self.decided.insert(root.to_vec(), decision);
        let Some(history) = history.filter(|_| !recorded.is_empty()) else {
            return Ok(());
        };
        let ids: Vec<PyStr> = recorded.into_iter().collect();
        let held: BTreeSet<PyStr> = history
            .expand(&ids)?
            .into_iter()
            .map(|(_, full)| full)
            .collect();
        let project = self.canon(&project)?;
        let source = cps("migration:recorded_commit");
        for sha in held {
            let reader: &dyn HistoryReader<S::Error> = &*history;
            self.model
                .add_witness(&project, &sha, &source, Some(reader))?;
        }
        Ok(())
    }
}

impl<S: MembershipStore + RunReads> Run<S> {
    /// `prefetch()`: the probe of every recorded root (at its root) and of
    /// every rootless record's cwd, each set read in code-point order;
    /// the ladder's liveness plan of each found live with a capture, with
    /// this machine's checkouts' views; the ladder's prefetch; then the
    /// probe of each of those checkouts' live views. Any error ends it
    /// where it is met, the probes made so far kept.
    pub fn prefetch(
        &mut self,
        board: &ProbeBoard,
        machine: &dyn MigrationMachine<S::Error>,
        ladder: &mut dyn MigrationLadder<S>,
    ) {
        let _ = self.prefetch_steps(board, machine, ladder);
    }

    fn prefetch_steps(
        &mut self,
        board: &ProbeBoard,
        machine: &dyn MigrationMachine<S::Error>,
        ladder: &mut dyn MigrationLadder<S>,
    ) -> Result2<(), S::Error> {
        let (root_key, cwd_key) = (cps("worktree_root"), cps("cwd"));
        let mut roots = BTreeSet::new();
        let mut cwds = BTreeSet::new();
        for rec in self.unhomed()? {
            let origin = rec.origin.as_deref();
            match text(origin, &root_key) {
                Some(root) => {
                    roots.insert(norm(&root));
                }
                None => {
                    if let Some(cwd) = text(origin, &cwd_key) {
                        cwds.insert(norm(&cwd));
                    }
                }
            }
        }
        let jobs: Vec<(PyStr, bool)> = roots
            .into_iter()
            .map(|r| (r, true))
            .chain(cwds.into_iter().map(|c| (c, false)))
            .collect();
        self.probe_all(board, machine, &jobs)?;
        let mut plan = Vec::new();
        let mut found: Vec<Found<S::Error>> = Vec::new();
        for key in &jobs {
            let Some(probe) = self.probed.get(key) else {
                continue;
            };
            let (true, Some(cap)) = (is(&probe.state, LIVE), &probe.capture) else {
                continue;
            };
            let (loc, history) = self.location(machine, cap);
            plan.extend(ladder.liveness_plan(&mut self.model, &loc, history.as_deref())?);
            found.push((loc, history));
        }
        let here: Vec<Checkout> = self
            .model
            .checkouts(None)?
            .into_iter()
            .filter(|k| mine(k, &self.machine))
            .collect();
        for k in &here {
            for v in k.views_on(&self.machine) {
                plan.push((k.clone(), v.clone()));
            }
        }
        ladder.prefetch(&mut self.model, &found, &plan)?;
        let live: Vec<(PyStr, bool)> = here
            .iter()
            .filter_map(|k| self.model.live_view(k))
            .map(|p| (p, true))
            .collect();
        self.probe_all(board, machine, &live)
    }
}
