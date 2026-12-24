//! `_Run.run` (`membership_migrate.py`), unit membership_migrate-2c: the
//! steps of one migration, inside the caller's transaction.

use std::collections::{BTreeSet, HashMap};

use super::helpers::text;
use super::leaves::{Decision, Record};
use super::reads::RunReads;
use super::report::{MigrationReport, MigrationTotals, RootDecision};
use super::rootless::Ground;
use super::roots::{dict, is, opt, s};
use super::run::{bump, Counter, Run};
use super::{LIVE, MIGRATED, RECORD_TABLES};
use crate::capture::paths::norm;
use crate::fsdata::Fs;
use crate::membership::shared_heal::MembershipLog;
use crate::membership::{key_error, Result2};
use crate::pyvalue::{PyStr, PyValue};
use crate::session::OrderedMap;
use crate::unicode::cps;

/// The tables whose growth the report counts.
const COUNTED: [&str; 5] = [
    "projects",
    "checkouts",
    "checkout_views",
    "project_witnesses",
    "proposals",
];

/// `list(dict.fromkeys(items))`.
fn once(items: &[PyStr]) -> Vec<PyStr> {
    let mut seen = BTreeSet::new();
    items.iter().filter(|k| seen.insert(*k)).cloned().collect()
}

fn texts(items: impl IntoIterator<Item = PyStr>) -> PyValue {
    PyValue::List(items.into_iter().map(PyValue::Str).collect())
}

/// A decision as the ``membership_migrated`` row carries it.
fn root_row(d: &Decision) -> PyValue {
    dict(vec![
        ("path", s(&d.path)),
        ("state", s(&d.state)),
        ("project", s(&d.project)),
        ("checkout", opt(d.checkout.as_deref())),
        ("rule", s(&d.rule)),
    ])
}

impl<S: MembershipLog + RunReads> Run<S> {
    /// `run(dry_run=dry_run)`: every record without a home homed. The roots
    /// are taken by their record count, the most first; the live ones
    /// decided before the others, their records told from those another
    /// repository wrote at the path, which are placed with the gone roots';
    /// then the records with no root, the questions, and the one
    /// ``membership_migrated`` row that ends the run.
    #[allow(clippy::too_many_lines)]
    pub fn run<F: Fs + ?Sized>(
        &mut self,
        on: &mut Ground<'_, F, S>,
        dry_run: bool,
    ) -> Result2<MigrationReport, S::Error> {
        let mut records = self.unhomed()?;
        if records.is_empty() {
            return Ok(self.nothing(dry_run));
        }
        let mut before = OrderedMap::default();
        for (table, _) in RECORD_TABLES {
            before.insert(cps(table), self.digest(table)?);
        }
        let mut counts = Counter::default();
        for table in COUNTED {
            counts.insert(cps(table), self.count(table)?);
        }
        let seq = self.last_seq()?;
        let identity = self.identity.clone();
        self.model.record_machine(&identity)?;
        self.evidence(&mut records)?;
        let mut by_root: OrderedMap<PyStr, Vec<Record>> = OrderedMap::default();
        let mut rootless = Vec::new();
        for rec in records {
            match text(rec.origin.as_deref(), &cps("worktree_root")) {
                Some(root) => by_root.get_or_insert_default(norm(&root)).push(rec),
                None => rootless.push(rec),
            }
        }
        let mut by_root: Vec<(PyStr, Vec<Record>)> = by_root
            .iter()
            .map(|(root, recs)| (root.clone(), recs.clone()))
            .collect();
        by_root.sort_by(|(r, a), (t, b)| b.len().cmp(&a.len()).then_with(|| r.cmp(t)));
        for (r, _) in &by_root {
            self.probe(on.gone.board, on.gone.machine, r, true)?;
        }
        let mut apart: HashMap<PyStr, Vec<Record>> = HashMap::new();
        let mut besides: HashMap<PyStr, PyStr> = HashMap::new();
        for (r, recs) in &by_root {
            if !is(&self.state_at(r)?, LIVE) {
                continue;
            }
            let (here, others) = self.split_live(&on.gone, r, recs)?;
            if !here.is_empty() {
                self.live_root(on.ladder, on.gone.machine, r, &here)?;
                let Some(d) = self.decided.get(r) else {
                    continue;
                };
                besides.insert(r.clone(), d.project.clone());
            } else if self.known_view(r)?.is_some() {
                // A repository seen here before may be the one here now; one
                // never seen is left to the session that first opens it.
                if let Some(project) = self.project_now(on, r)? {
                    besides.insert(r.clone(), project);
                }
            }
            if !others.is_empty() {
                apart.insert(r.clone(), others);
            }
        }
        let decisions = self.decisions()?;
        let mut prior = OrderedMap::default();
        for (path, d) in &decisions {
            prior.insert(path.clone(), d.clone());
        }
        let moves = self.moves()?;
        let mut moved: HashMap<PyStr, (PyStr, usize)> = HashMap::new();
        for (r, recs) in &by_root {
            let others = apart.get(r).map_or(&[][..], Vec::as_slice);
            for group in self.groups(&on.gone, r, others)? {
                let beside = besides.get(r).map(Vec::as_slice);
                let d = self.apart_root(&on.gone, r, &group, beside, &decisions)?;
                if self.decided.get(r).is_none() {
                    self.decided.insert(r.clone(), d);
                    continue;
                }
                let ends = self.apart.get_or_insert_default(r.clone());
                ends.push((d, Counter::default()));
                let end = ends.len() - 1;
                moved.extend(group.into_iter().map(|rec| (rec.id, (r.clone(), end))));
            }
            if self.decided.get(r).is_none() {
                let state = self.state_at(r)?;
                self.gone_root(&on.gone, r, recs, &state, &prior, &moves)?;
            }
        }
        for (r, recs) in &by_root {
            for rec in recs {
                let Some(d) = self.decided.get(r) else {
                    return key_error(r);
                };
                let end = moved.get(&rec.id);
                let told = end.and_then(|(at, i)| self.apart.get(at).and_then(|e| e.get(*i)));
                let d = told.map_or(d, |(d, _)| d).clone();
                self.home(rec, &d.project, d.checkout.as_deref(), &d.rule)?;
                let n = match end {
                    Some((at, i)) => &mut self.apart.get_or_insert_default(at.clone())[*i].1,
                    None => self.per_root.get_or_insert_default(r.clone()),
                };
                bump(n, &rec.table)?;
            }
        }
        for rec in &rootless {
            self.rootless_record(on, rec, &prior)?;
        }
        let roots: BTreeSet<PyStr> = by_root.iter().map(|(r, _)| r.clone()).collect();
        self.legacy_questions(on.file, &roots)?;
        let totals = self.totals(&before, &counts, seq)?;
        // The records told apart first, the oldest at the head: a later run
        // reads the last decision of a root as what is there.
        let mut ends: Vec<(Decision, Counter)> = Vec::new();
        for (r, _) in &by_root {
            if let Some(apart) = self.apart.get(r) {
                ends.extend(apart.iter().rev().cloned());
            }
            let Some(d) = self.decided.get(r).cloned() else {
                return key_error(r);
            };
            ends.push((d, self.per_root.get_or_insert_default(r.clone()).clone()));
        }
        let roots = ends
            .iter()
            .map(|(d, n)| self.report_of(d, n))
            .collect::<Result2<Vec<RootDecision>, S::Error>>()?;
        let remint = once(&self.remint);
        let counted = MigrationTotals {
            log_rows: totals.log_rows + 1,
            ..totals
        };
        self.event(
            MIGRATED,
            vec![
                ("machine", s(&self.machine)),
                ("dry_run", PyValue::Bool(dry_run)),
                ("counts", counted.to_dict()),
                (
                    "roots",
                    PyValue::List(ends.iter().map(|(d, _)| root_row(d)).collect()),
                ),
                ("rootless", PyValue::int(self.rootless.len() as i128)),
                (
                    "proposals",
                    texts(self.questions.iter().map(|q| q.proposal.clone())),
                ),
                ("remint", texts(remint.clone())),
            ],
        )?;
        let mut homes_by_rule: Vec<(PyStr, i64)> = self
            .homes_by_rule
            .iter()
            .map(|(rule, n)| (rule.clone(), *n))
            .collect();
        homes_by_rule.sort();
        Ok(MigrationReport {
            dry_run,
            kept: cps(if dry_run {
                "one transaction, rolled back; nothing was kept"
            } else {
                "committed in one transaction"
            }),
            machine: self.machine.clone(),
            roots,
            rootless: self.rootless.clone(),
            proposals: self.questions.clone(),
            totals: MigrationTotals {
                log_rows: self.last_seq()? - seq,
                ..totals
            },
            homes_by_rule,
            remint,
        })
    }

    /// The report of a store with every record homed.
    pub(super) fn nothing(&self, dry_run: bool) -> MigrationReport {
        MigrationReport {
            dry_run,
            kept: cps("nothing to home"),
            machine: self.machine.clone(),
            ..MigrationReport::default()
        }
    }

    /// `probes[root].state`, as `_live_root` may have marked it.
    fn state_at(&self, root: &[u32]) -> Result2<PyStr, S::Error> {
        match self.probed.get(&(root.to_vec(), true)) {
            Some(probe) => Ok(probe.state.clone()),
            None => key_error(root),
        }
    }

    /// `_project_now(probe)` of the root's probe: the project of the
    /// repository found there.
    fn project_now<F: Fs + ?Sized>(
        &mut self,
        on: &mut Ground<'_, F, S>,
        root: &[u32],
    ) -> Result2<Option<PyStr>, S::Error> {
        let probe = self.probed.get(&(root.to_vec(), true));
        let Some(cap) = probe.and_then(|p| p.capture.clone()) else {
            return Ok(None);
        };
        match self.resolve(on.ladder, on.gone.machine, &cap)? {
            Some(res) => res.project.map(|p| self.canon(&p)).transpose(),
            None => Ok(None),
        }
    }
}
