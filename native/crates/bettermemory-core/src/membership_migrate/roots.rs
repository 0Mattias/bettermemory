//! The gone roots and the mints (`membership_migrate.py` 1121-1368),
//! unit membership_migrate-3a: `_Run._gone_root`, `_mint`,
//! `_legacy_checkout` and `_prior_view`, as another `impl` block over
//! unit 2a's `Run`.
//!
//! `_gone_root` decides a recorded root no probe found live: by an
//! earlier run's decision, a known view, one recorded move, lineage,
//! citation under the same name or a remote, else a minted project with
//! the root's unheld full commits as witnesses and its uncarried remote
//! keys. Every root ends with a legacy checkout but the first three
//! rules. What it reads of the machine is an argument ([`Gone`]): the
//! board and the machine `_live_set` probes through, and the file system
//! `_remote_keys` resolves a local key on.

use std::collections::{BTreeMap, BTreeSet};

use super::helpers::basename;
use super::leaves::{
    commit_sets, held_anywhere, held_counts, move_targets, remote_keys, Decision, Holders, Live,
    Record,
};
use super::probe::{MigrationMachine, ProbeBoard};
use super::run::Run;
use super::{APART, LIVE, RULE_PREFIX};
use crate::capture::paths::norm;
use crate::fsdata::realpath::Unresolved;
use crate::fsdata::{Flavour, Fs};
use crate::membership::reads::full_sha;
use crate::membership::{Error, MembershipStore, Result2};
use crate::membership_lines::Raised;
use crate::membership_records::legacy_asks;
use crate::membership_records::records::{PRIMARY, UNRESOLVED};
use crate::pyvalue::{py_str_limited, PyStr, PyValue};
use crate::session::OrderedMap;
use crate::unicode::cps;

/// What `_gone_root` reads of the machine: the board and the machine
/// `_live_set` probes through, and the file system, its flavour and the
/// working directory `_remote_keys` resolves a local key with.
pub struct Gone<'a, F: ?Sized, E> {
    pub board: &'a ProbeBoard,
    pub machine: &'a dyn MigrationMachine<E>,
    pub fs: &'a F,
    pub flavour: Flavour,
    pub cwd: &'a [u8],
}

fn declined<E>(what: &str) -> Error<E> {
    Error::Raised(Raised {
        class: "NotPorted",
        message: what.into(),
    })
}

fn raised<E>(class: &'static str) -> Error<E> {
    Error::Raised(Raised {
        class,
        message: String::new(),
    })
}

fn s(text: &[u32]) -> PyValue {
    PyValue::Str(text.to_vec())
}

fn opt(text: Option<&[u32]>) -> PyValue {
    text.map_or(PyValue::None, s)
}

fn dict(pairs: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        pairs
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

fn is(value: &[u32], word: &str) -> bool {
    value.iter().copied().eq(word.chars().map(u32::from))
}

/// `_id_order`: an id's order, by length first.
fn id_order(id: &[u32]) -> (usize, &[u32]) {
    (id.len(), id)
}

/// `_remote_keys(recs, root)` over the machine's file system.
pub(super) fn keys_of<F: Fs + ?Sized, E>(
    at: &Gone<'_, F, E>,
    recs: &[Record],
    root: &[u32],
) -> Result2<BTreeSet<PyStr>, E> {
    remote_keys(at.fs, at.flavour, at.cwd, recs, root).map_err(|e| match e {
        Unresolved::Raised(e) => raised(e.name()),
        Unresolved::NotPorted => declined("a local remote key under the Windows flavour"),
    })
}

/// The decision an earlier run's `earlier` gives again, its project already
/// canonical: its checkout and rule; a root live then is a recorded view of
/// its checkout now.
pub(super) fn earlier_decision<E>(
    root: &[u32],
    state: &[u32],
    project: PyStr,
    earlier: &PyValue,
) -> Result2<Decision, E> {
    let rule = if earlier.get("state") == Some(&PyValue::str(LIVE)) {
        cps("view")
    } else {
        py_str_limited(earlier.get("rule").unwrap_or(&PyValue::None))
            .map_err(|e| raised(e.name()))?
    };
    let checkout = match earlier.get("checkout") {
        Some(PyValue::Str(k)) => Some(k.clone()),
        _ => None,
    };
    Ok(Decision::new(
        root.to_vec(),
        state.to_vec(),
        project,
        checkout,
        rule,
    ))
}

impl<S: MembershipStore> Run<S> {
    /// `_gone_root(root, recs, state, prior, moves)`: `decided[root]`
    /// set by the first rule that holds, the rows of a re-home, a mint and
    /// a legacy checkout written on the way.
    #[allow(clippy::too_many_lines)]
    pub fn gone_root<F: Fs + ?Sized>(
        &mut self,
        at: &Gone<'_, F, S::Error>,
        root: &[u32],
        recs: &[Record],
        state: &[u32],
        prior: &OrderedMap<PyStr, PyValue>,
        moves: &OrderedMap<(PyStr, PyStr), i64>,
    ) -> Result2<(), S::Error> {
        let first = recs.iter().map(|r| &r.first).min().unwrap_or(&self.stamp);
        let last = recs.iter().map(|r| &r.last).max().unwrap_or(&self.stamp);
        let (first, last) = (first.clone(), last.clone());
        let decide = |run: &mut Self, d: Decision| {
            run.decided.insert(root.to_vec(), d);
        };
        if let Some(earlier) = prior.get(&root.to_vec()) {
            if let Some(PyValue::Str(project)) = earlier.get("project") {
                let project = self.canon(project)?;
                let d = earlier_decision(root, state, project, earlier)?;
                decide(self, d);
                return Ok(());
            }
        }
        if let Some(seen) = self.known_view(root)? {
            let project = self.canon(&seen.project)?;
            let d = Decision::new(
                root.to_vec(),
                state.to_vec(),
                project,
                Some(seen.id),
                cps("view"),
            );
            decide(self, d);
            return Ok(());
        }
        let live: Vec<Live<S::Error>> = self
            .live_set(at.board, at.machine)?
            .iter()
            .map(|(_, x)| x.clone())
            .collect();
        let mut live_paths = OrderedMap::default();
        for x in &live {
            live_paths.insert(norm(&x.path), x.checkout.clone());
        }
        let targets = move_targets(root, moves, &self.decided, &live_paths);
        if targets.len() == 1 {
            let (kid, moved) = targets.iter().next().expect("one target");
            let (kid, moved) = (kid.clone(), *moved);
            self.prior_view(&kid, root, &first, &last, moved)?;
            let project = self.model.checkout(&kid)?.project;
            let project = self.canon(&project)?;
            let d = Decision::new(
                root.to_vec(),
                state.to_vec(),
                project,
                Some(kid),
                cps("rehome"),
            );
            decide(self, d);
            return Ok(());
        }
        let d = self.placed(at, root, recs, state, false)?;
        decide(self, d);
        Ok(())
    }

    /// `_placed(root, recs, state, beneath=beneath)`: the decision of a root
    /// that no earlier decision, view or move places: lineage, citation under
    /// the same name or the address of the repository, its main remote's
    /// alone, else the project left at that address or one minted for it,
    /// with the legacy checkout every one of these ends in.
    #[allow(clippy::too_many_lines)]
    pub(super) fn placed<F: Fs + ?Sized>(
        &mut self,
        at: &Gone<'_, F, S::Error>,
        root: &[u32],
        recs: &[Record],
        state: &[u32],
        beneath: bool,
    ) -> Result2<Decision, S::Error> {
        let first = recs.iter().map(|r| &r.first).min().unwrap_or(&self.stamp);
        let last = recs.iter().map(|r| &r.last).max().unwrap_or(&self.stamp);
        let (first, last) = (first.clone(), last.clone());
        let live: Vec<Live<S::Error>> = self
            .live_set(at.board, at.machine)?
            .iter()
            .map(|(_, x)| x.clone())
            .collect();
        let (strong, weak) = commit_sets(recs);
        let keys = keys_of(at, recs, root)?;
        let remotes = self.remotes()?;
        let mut mains: BTreeMap<PyStr, BTreeSet<PyStr>> = BTreeMap::new();
        for x in &live {
            let project = self.live_project(x)?;
            mains
                .entry(project)
                .or_default()
                .extend(x.main.iter().cloned());
        }
        let at_address =
            |p: &PyStr| -> bool { mains.get(p).is_some_and(|ks| !ks.is_disjoint(&keys)) };
        let by_strong = self.holders(&live, &strong)?;
        let by_weak = self.holders(&live, &weak)?;
        let compatible = |found: &Holders| -> Vec<PyStr> {
            let mut out: Vec<PyStr> = found
                .keys()
                .filter(|p| {
                    keys.is_empty()
                        || remotes.get(p).is_none_or(BTreeSet::is_empty)
                        || at_address(p)
                })
                .cloned()
                .collect();
            out.sort();
            out
        };
        let (comp_s, comp_w) = (compatible(&by_strong), compatible(&by_weak));
        let mut same_name = BTreeSet::new();
        let name = basename(root);
        for x in &live {
            if basename(&x.path) == name {
                same_name.insert(self.live_project(x)?);
            }
        }
        let held = held_counts(&by_strong, &by_weak);
        let mut chosen = None;
        let mut rule = cps("none");
        if comp_s.len() == 1 {
            (chosen, rule) = (Some(comp_s[0].clone()), cps("lineage"));
        } else if comp_s.is_empty() && comp_w.len() == 1 && same_name.contains(&comp_w[0]) {
            (chosen, rule) = (Some(comp_w[0].clone()), cps("lineage_cited+same_name"));
        } else if comp_s.is_empty() && !keys.is_empty() {
            // The recorded commits no live repository holds say nothing
            // against its address: a branch squashed on merge and deleted
            // takes its own with it, and the worktree's records name them.
            // Nor do those a fork holds.
            let mut carriers: Vec<PyStr> =
                mains.keys().filter(|p| at_address(p)).cloned().collect();
            if carriers.is_empty() {
                carriers = self.away_at(&live, &keys)?;
            }
            if let [only] = &carriers[..] {
                if comp_w.iter().all(|p| p == only) {
                    (chosen, rule) = (Some(only.clone()), cps("remote"));
                }
            }
        }
        let mut asks = false;
        let mut apart = false;
        let mut near: OrderedMap<PyStr, Vec<PyStr>> = OrderedMap::default();
        let chosen = match chosen {
            Some(p) => p,
            None => {
                rule = cps(if comp_s.len() > 1 {
                    "ambiguous"
                } else {
                    "none"
                });
                near = self.near(&live, &keys, &remotes)?;
                // A repository of another address that holds a HEAD they
                // were checked at, or names their address beside its own, is
                // told.
                apart = is(&rule, "none") && !(near.is_empty() && by_strong.is_empty());
                // Whether the overlap decides anything
                // (`membership_records.legacy_asks`).
                asks = legacy_asks(
                    &rule,
                    comp_w.iter().any(|p| same_name.contains(p)),
                    !(comp_s.is_empty() && comp_w.is_empty()),
                    apart,
                );
                let left = if is(&rule, "none") {
                    self.left(&keys)?
                } else {
                    None
                };
                let pid = match left {
                    // 8.x read the folders of one repository as one project.
                    Some(pid) => {
                        rule = cps("remote_no_live_checkout");
                        pid
                    }
                    None => {
                        let provisional = is(&rule, "ambiguous").then(|| cps("ambiguous_lineage"));
                        self.mint(&name, "migration_no_live_checkout", provisional)?
                    }
                };
                let anywhere = held_anywhere(&by_strong, &by_weak);
                // A witness row carries a full id only (B19).
                let source = cps("migration:verified_head");
                for sha in strong.difference(&anywhere) {
                    if full_sha(sha) {
                        self.model.add_witness(&pid, sha, &source, None)?;
                    }
                }
                let carried = remotes.get(&pid);
                for key in keys
                    .iter()
                    .filter(|k| carried.is_none_or(|ks| !ks.contains(*k)))
                {
                    let row = dict(vec![("project", s(&pid)), ("remote_key", s(key))]);
                    self.put("project_remote", &row)?;
                }
                if !is(&rule, "ambiguous") {
                    self.leave(&pid, &keys);
                }
                pid
            }
        };
        let kid = self.legacy_checkout(&chosen, root, &rule, &keys, &first, &last, beneath)?;
        let mut d = Decision::new(root.to_vec(), state.to_vec(), chosen, Some(kid), rule);
        d.recorded = (strong.len() + weak.len()) as i64;
        if APART.iter().any(|rule| is(&d.rule, rule)) {
            d.held = held;
        }
        (d.asks, d.near, d.apart) = (asks, near, apart);
        Ok(d)
    }

    /// `_away()`, read once: the checkouts no probe finds of each project that
    /// has none live, with the remotes each had.
    fn read_away(&mut self, live: &[Live<S::Error>]) -> Result2<(), S::Error> {
        if self.away.is_some() {
            return Ok(());
        }
        let mut here = BTreeSet::new();
        for x in live {
            here.insert(self.live_project(x)?);
        }
        let mut away: OrderedMap<PyStr, Vec<(PyStr, BTreeSet<PyStr>)>> = OrderedMap::default();
        for k in self.model.checkouts(None)? {
            let project = self.canon(&k.project)?;
            if !k.legacy && !is(&k.kind, UNRESOLVED) && !here.contains(&project) {
                away.get_or_insert_default(project)
                    .push((k.id, k.remotes.into_iter().collect()));
            }
        }
        self.away = Some(away);
        Ok(())
    }

    /// `_away_at(keys)`: the projects of `_away` at one of the addresses
    /// `keys`: one of their checkouts names it and no other remote.
    fn away_at(
        &mut self,
        live: &[Live<S::Error>],
        keys: &BTreeSet<PyStr>,
    ) -> Result2<Vec<PyStr>, S::Error> {
        self.read_away(live)?;
        let away = self.away.as_ref().expect("read above");
        let mut out: Vec<PyStr> = away
            .iter()
            .filter(|(_, ks)| ks.iter().any(|(_, r)| !r.is_empty() && r.is_subset(keys)))
            .map(|(p, _)| p.clone())
            .collect();
        out.sort();
        Ok(out)
    }

    /// `_near(keys, remotes)`: the checkouts that name one of `keys`, with
    /// what they name: the live ones, one whose project named it before and
    /// one whose folder is away.
    fn near(
        &mut self,
        live: &[Live<S::Error>],
        keys: &BTreeSet<PyStr>,
        remotes: &OrderedMap<PyStr, BTreeSet<PyStr>>,
    ) -> Result2<OrderedMap<PyStr, Vec<PyStr>>, S::Error> {
        let mut out = OrderedMap::default();
        if keys.is_empty() {
            return Ok(out);
        }
        let shared = |had: &BTreeSet<PyStr>| keys.intersection(had).cloned().collect::<Vec<_>>();
        for x in live {
            let mut named = shared(&x.remotes);
            if named.is_empty() {
                let project = self.live_project(x)?;
                named = remotes.get(&project).map(&shared).unwrap_or_default();
            }
            if !named.is_empty() {
                out.insert(x.checkout.clone(), named);
            }
        }
        self.read_away(live)?;
        for (_, ks) in self.away.as_ref().expect("read above").iter() {
            for (k, had) in ks {
                let named = shared(had);
                if !named.is_empty() {
                    out.insert(k.clone(), named);
                }
            }
        }
        Ok(out)
    }

    /// `_left(keys)`: the project left at one of `keys`, the one minted first
    /// of several, an ambiguous one passed over: an earlier run's, read once,
    /// or this run's (`_leave`).
    fn left(&mut self, keys: &BTreeSet<PyStr>) -> Result2<Option<PyStr>, S::Error> {
        if self.left.is_none() {
            self.left = Some(BTreeMap::new());
            for (p, named) in self.model.left_addresses(None)? {
                if self.model.project(&p)?.provisional.is_none() {
                    self.leave(&p, &named);
                }
            }
        }
        let left = self.left.as_ref().expect("read above");
        let at = keys.iter().filter_map(|key| left.get(key));
        Ok(at.min_by_key(|p| id_order(p)).cloned())
    }

    /// `_leave(project, keys)`: `project` has no live checkout and is at the
    /// addresses `keys`.
    fn leave(&mut self, project: &[u32], keys: &BTreeSet<PyStr>) {
        let Some(left) = &mut self.left else { return };
        for key in keys {
            let at = left.entry(key.clone()).or_insert_with(|| project.to_vec());
            if id_order(project) < id_order(at) {
                *at = project.to_vec();
            }
        }
    }

    /// `holders(commits)`: `{project: {live checkout: the commits it
    /// holds}}` over the live checkouts with a history, in their order;
    /// nothing is asked for no commits.
    fn holders(
        &mut self,
        live: &[Live<S::Error>],
        commits: &BTreeSet<PyStr>,
    ) -> Result2<Holders, S::Error> {
        let mut out = Holders::default();
        if commits.is_empty() {
            return Ok(out);
        }
        let asked: Vec<PyStr> = commits.iter().cloned().collect();
        for x in live {
            let Some(history) = &x.history else { continue };
            let got = history.holds(&asked)?;
            if !got.is_empty() {
                let project = self.live_project(x)?;
                out.get_or_insert_default(project)
                    .insert(x.checkout.clone(), got);
            }
        }
        Ok(out)
    }

    /// `_mint(name, reason=, provisional=)`: a new project row with the
    /// run's stamp and its `project_minted` event; its id.
    pub fn mint(
        &mut self,
        name: &[u32],
        reason: &str,
        provisional: Option<PyStr>,
    ) -> Result2<PyStr, S::Error> {
        let pid = self
            .model
            .store()
            .next_membership_id("projects", "P")
            .map_err(Error::Store)?;
        let provisional = opt(provisional.as_deref());
        let row = dict(vec![
            ("id", s(&pid)),
            ("name", s(name)),
            ("merged_into", PyValue::None),
            ("provisional", provisional.clone()),
            ("parent", PyValue::None),
            ("tenant", PyValue::None),
            ("folder", PyValue::int(0)),
            ("boundary", PyValue::int(0)),
            ("minted", s(&self.stamp)),
        ]);
        self.put("project", &row)?;
        self.event(
            "project_minted",
            vec![
                ("project", s(&pid)),
                ("name", s(name)),
                ("reason", PyValue::str(reason)),
                ("provisional", provisional),
                ("parent", PyValue::None),
                ("tenant", PyValue::None),
            ],
        )?;
        Ok(pid)
    }

    /// `_legacy_checkout(project, path, rule, remotes, first, last)`: a
    /// primary checkout no capture saw, its one view the recorded root
    /// (`seen_order` the next number, or with `beneath` one below the views
    /// the path has on this machine), registered under `migration:`+rule;
    /// its id.
    #[allow(clippy::too_many_arguments)]
    pub fn legacy_checkout(
        &mut self,
        project: &[u32],
        path: &[u32],
        rule: &[u32],
        remotes: &BTreeSet<PyStr>,
        first: &[u32],
        last: &[u32],
        beneath: bool,
    ) -> Result2<PyStr, S::Error> {
        let kid = self
            .model
            .store()
            .next_membership_id("checkouts", "K")
            .map_err(Error::Store)?;
        let machine = s(&self.machine);
        let row = dict(vec![
            ("id", s(&kid)),
            ("project", s(project)),
            ("machine", machine.clone()),
            ("kind", PyValue::str(PRIMARY)),
            ("object_device", PyValue::None),
            ("object_inode", PyValue::None),
            ("object_birth", PyValue::None),
            ("common_device", PyValue::None),
            ("common_inode", PyValue::None),
            ("common_birth", PyValue::None),
            ("git_dir", PyValue::None),
            ("token", PyValue::None),
            ("token_status", PyValue::str("n/a")),
            ("stamps_json", PyValue::List(Vec::new())),
            ("last_head", PyValue::None),
            ("branch", PyValue::None),
            (
                "remotes_json",
                PyValue::List(remotes.iter().map(|k| s(k)).collect()),
            ),
            ("manifest_json", PyValue::None),
            ("legacy", PyValue::int(1)),
            ("retired", PyValue::int(0)),
            ("registered", s(&self.stamp)),
            ("unresolved_json", PyValue::None),
        ]);
        self.put("checkout", &row)?;
        let least = if beneath {
            self.least_order_at(path)?
        } else {
            None
        };
        let order = match least {
            Some(order) => order
                .checked_sub(1)
                .ok_or_else(|| declined("an int past 64 bits"))?,
            None => self
                .model
                .store()
                .next_membership_number("checkout_views", "seen_order")
                .map_err(Error::Store)?,
        };
        let view = dict(vec![
            ("checkout", s(&kid)),
            ("machine", machine.clone()),
            ("path", s(path)),
            ("first_seen", s(first)),
            ("last_seen", s(last)),
            ("seen_order", PyValue::int(i128::from(order))),
        ]);
        self.put("checkout_view", &view)?;
        let mut full = cps(RULE_PREFIX);
        full.extend_from_slice(rule);
        self.event(
            "checkout_registered",
            vec![
                ("checkout", s(&kid)),
                ("project", s(project)),
                ("path", s(path)),
                ("machine", machine),
                ("checkout_kind", PyValue::str(PRIMARY)),
                ("rule", PyValue::Str(full)),
                ("token", PyValue::str("n/a")),
                ("legacy", PyValue::Bool(true)),
            ],
        )?;
        Ok(kid)
    }

    /// `_prior_view(checkout, path, first, last, moved)`: `path` as a view
    /// of `checkout` ordered before every view it has (1 where it has
    /// none), with its `checkout_view_added` event; nothing where a view
    /// on this machine already normalizes to `path`. An order below
    /// `i64::MIN` is declined, as unit 2a declines a count past `i64`.
    pub fn prior_view(
        &mut self,
        checkout: &[u32],
        path: &[u32],
        first: &[u32],
        last: &[u32],
        moved: i128,
    ) -> Result2<(), S::Error> {
        let k = self.model.checkout(checkout)?;
        if k.views
            .iter()
            .any(|v| v.machine == self.machine && norm(&v.path) == path)
        {
            return Ok(());
        }
        let order = k.views.iter().map(|v| v.order).min().unwrap_or(1);
        let order = order
            .checked_sub(1)
            .ok_or_else(|| declined("an int past 64 bits"))?;
        let machine = s(&self.machine);
        let view = dict(vec![
            ("checkout", s(checkout)),
            ("machine", machine.clone()),
            ("path", s(path)),
            ("first_seen", s(first)),
            ("last_seen", s(last)),
            ("seen_order", PyValue::int(i128::from(order))),
        ]);
        self.put("checkout_view", &view)?;
        self.event(
            "checkout_view_added",
            vec![
                ("checkout", s(checkout)),
                ("path", s(path)),
                ("machine", machine),
                ("evidence", PyValue::str("recorded re-home in the log")),
                ("moved_records", PyValue::int(moved)),
            ],
        )
    }
}
