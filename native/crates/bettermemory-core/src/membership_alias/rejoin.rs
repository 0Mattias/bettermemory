//! `rejoin`, `_held`, `_keys`, `planned`, `_target` and `_alias_clones`
//! (`membership_alias.py` 172-394), unit malias2, with the `_PASSED` and
//! `_HOLDS` memos they keep (`memo`).
//!
//! The location carries no history reader here: `rejoin` takes it as an
//! argument, and `_keys` and `planned` take whether there is one. The
//! memo lock is taken only for the one statement that checks or keeps a
//! key, as the reference's `_kept` and `_keep` take `_LOCK`, so it is
//! never held across a read of the store or a helper that takes it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;

use super::memo::{self, HeldKey, Seen};
use super::AliasLog;
use crate::capture::location::Location;
use crate::membership::vocab::{H, R};
use crate::membership::{column, key_error, str_of, Membership, MembershipStore, Query, Result2};
use crate::membership_lines::{line_alias_held, line_alias_joined};
use crate::membership_records::records::{Checkout, HistoryReader, Proposal, OPEN};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::projects::is_sync_name;
use crate::unicode::{cps, lower};

/// What `_target` answers with Q: the questions holding the join, each
/// with its checkout.
pub type Holding = Vec<(Proposal, Checkout)>;

/// `_keys(loc)`: the alias keys of a sighting the rule reads and the keys
/// its checkout fetches from; no alias key where the sighting has none,
/// fetches from none, is unborn, or has no history reader
/// (`has_history`).
pub fn alias_keys_of(loc: &Location, has_history: bool) -> (BTreeSet<PyStr>, BTreeSet<PyStr>) {
    let aliases: BTreeSet<PyStr> = loc
        .alias_keys
        .intersection(&loc.remote_keys)
        .cloned()
        .collect();
    let fetched: BTreeSet<PyStr> = loc.remote_keys.difference(&aliases).cloned().collect();
    if aliases.is_empty() || fetched.is_empty() || !loc.born() || !has_history {
        return (BTreeSet::new(), fetched);
    }
    (aliases, fetched)
}

/// `loc.root or loc.cwd`.
fn root_or_cwd(loc: &Location) -> &[u32] {
    match loc.root.as_deref() {
        Some(r) if !r.is_empty() => r,
        _ => &loc.cwd,
    }
}

/// A query of `column` in the sorted `keys`.
fn column_in<'a>(column: &str, keys: impl IntoIterator<Item = &'a PyStr>) -> Query {
    let mut sorted: Vec<&PyStr> = keys.into_iter().collect();
    sorted.sort();
    Query {
        where_: None,
        column_in: Some((
            cps(column),
            sorted.into_iter().cloned().map(PyValue::Str).collect(),
        )),
        order_by: Vec::new(),
    }
}

/// A column of a row as `str(row[key])`.
fn text<E>(row: &PyValue, key: &str) -> Result2<PyStr, E> {
    str_of(column(row, key)?)
}

impl<S: MembershipStore> Membership<S> {
    /// `planned(projects, loc, k)`: for the liveness read before a
    /// resolution's transaction, the projects one of `projects` may merge
    /// into (sorted; the reference's set, read as a set by its caller),
    /// and this machine's checkouts of those projects and of `projects`,
    /// not retired and other than `k`, where a question is open, by id.
    /// Nothing where the sighting names no alias key the rule reads.
    pub fn planned(
        &mut self,
        projects: &[PyStr],
        loc: &Location,
        k: Option<&Checkout>,
        has_history: bool,
    ) -> Result2<(Vec<PyStr>, Vec<Checkout>), S::Error> {
        let (aliases, fetched) = alias_keys_of(loc, has_history);
        if aliases.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let mut pids = BTreeSet::new();
        for p in projects {
            pids.insert(self.canon(p)?);
        }
        let mut qs = BTreeSet::new();
        for row in self.read("project_remotes", &column_in("remote_key", &fetched))? {
            let q = self.canon(&text(&row, "project")?)?;
            if !pids.contains(&q) {
                qs.insert(q);
            }
        }
        let wanted: Vec<PyStr> = pids.iter().chain(&qs).cloned().collect();
        let machine = self.machine.clone();
        let held = self.checkouts_by_project(&wanted, Some(&machine))?;
        let mut mine: BTreeMap<PyStr, Checkout> = BTreeMap::new();
        for c in held.into_values().flatten() {
            if !c.retired && k.is_none_or(|k| c.id != k.id) {
                mine.insert(c.id.clone(), c);
            }
        }
        let qs: Vec<PyStr> = qs.into_iter().collect();
        if mine.is_empty() {
            return Ok((qs, Vec::new()));
        }
        let mut query = column_in("checkout", mine.keys());
        query.where_ = Some(vec![(cps("state"), PyValue::str(OPEN))]);
        let mut open = BTreeSet::new();
        for row in self.read("proposals", &query)? {
            open.insert(text(&row, "checkout")?);
        }
        let mut out = Vec::with_capacity(open.len());
        for c in open {
            match mine.get(&c) {
                Some(k) => out.push(k.clone()),
                None => return key_error(&c),
            }
        }
        Ok((qs, out))
    }
}

impl<S: AliasLog> Membership<S> {
    /// `rejoin(k, loc, tenant)`: merge the project of the known checkout
    /// `k`, sighted at `loc`, into the project its fetched remotes name,
    /// under the alias rule; the line that says so, the lines of the
    /// questions that hold the join, or nothing.
    pub fn rejoin(
        &mut self,
        k: &Checkout,
        loc: &Location,
        history: Option<&dyn HistoryReader<S::Error>>,
        tenant: Option<&[u32]>,
    ) -> Result2<Vec<PyStr>, S::Error> {
        let (aliases, fetched) = alias_keys_of(loc, history.is_some());
        if aliases.is_empty() {
            return Ok(Vec::new());
        }
        let pid = self.canon(&k.project)?;
        let seen: Seen = (
            self.store.store_id(),
            k.id.clone(),
            pid.clone(),
            tenant.map(<[u32]>::to_vec),
            loc.head.clone(),
            loc.remote_keys.iter().cloned().collect(),
            aliases.iter().cloned().collect(),
        );
        if memo::kept(&memo::lock().passed, &seen) {
            return Ok(Vec::new());
        }
        let Some((q, holding)) = self.alias_target(k, &pid, &fetched, &aliases, tenant)? else {
            memo::keep(&mut memo::lock().passed, seen);
            return Ok(Vec::new());
        };
        let (s0, s1, s2, s3, s4, s5, s6) = seen.clone();
        let both: HeldKey = (s0, s1, s2, s3, s4, s5, s6, q.clone());
        if !memo::kept(&memo::lock().holds, &both) {
            let mut witnesses = Vec::new();
            for row in self.witness_rows(Some(&q))? {
                witnesses.push(lower(&text(&row, "commit_id")?));
            }
            if Self::holds(history, &witnesses)?.is_empty() {
                memo::keep(&mut memo::lock().passed, seen);
                return Ok(Vec::new());
            }
            if !holding.is_empty() {
                memo::keep(&mut memo::lock().holds, both);
            }
        }
        let p = self.project(&pid)?;
        if !holding.is_empty() {
            // Not kept as passed: the sighting after an answer joins.
            return self.alias_held(k, loc, &p.name, &pid, &q, &holding);
        }
        let join = |keys: &BTreeSet<PyStr>| {
            let sep = cps(", ");
            let mut out = Vec::new();
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.extend_from_slice(&sep);
                }
                out.extend_from_slice(key);
            }
            out
        };
        let mut evidence = cps("evidence:H+R, the alias ");
        evidence.extend(join(&aliases));
        evidence.extend(cps(" fetched from "));
        evidence.extend(join(&fetched));
        self.merge_in(&pid, &q, &evidence)?;
        let target = self.project(&q)?.name;
        Ok(vec![line_alias_joined(
            root_or_cwd(loc),
            &target,
            &q,
            &p.name,
            &pid,
            &[cps(H), cps(R)],
        )])
    }

    /// `_held(k, loc, name, pid, q, holding)`: the line of each question
    /// holding the join, other than one on `k`, restated for the folder
    /// its checkout was last seen at (or its id). The restatement is
    /// given `at`, so it reads no project file: the file reader answers
    /// none and is never asked.
    pub fn alias_held(
        &mut self,
        k: &Checkout,
        loc: &Location,
        name: &[u32],
        pid: &[u32],
        q: &[u32],
        holding: &[(Proposal, Checkout)],
    ) -> Result2<Vec<PyStr>, S::Error> {
        let target = self.project(q)?.name;
        let no_file = |_: &[u32]| -> Result<Option<PyStr>, io::Error> { Ok(None) };
        let mut lines = Vec::new();
        for (pr, c) in holding {
            if c.id == k.id {
                continue;
            }
            let path = c.newest_view().map(|v| v.path.clone());
            let machine = (c.machine != self.machine).then(|| c.machine.clone());
            let at = match &path {
                Some(p) if !p.is_empty() => p.clone(),
                _ => c.id.clone(),
            };
            let shown = self.restatement(pr, Some(&at), &no_file)?;
            lines.push(line_alias_held(
                root_or_cwd(loc),
                name,
                pid,
                &target,
                q,
                &pr.id,
                &c.id,
                machine.as_deref(),
                path.as_deref(),
                &shown,
            ));
        }
        Ok(lines)
    }

    /// `_target(k, pid, fetched, aliases, tenant)`: Q, the one settled
    /// project the rule merges `pid` into, with the questions that hold
    /// the join; None where a condition of the rule other than H fails.
    pub fn alias_target(
        &mut self,
        k: &Checkout,
        pid: &[u32],
        fetched: &BTreeSet<PyStr>,
        aliases: &BTreeSet<PyStr>,
        tenant: Option<&[u32]>,
    ) -> Result2<Option<(PyStr, Holding)>, S::Error> {
        if !self.settled(pid, tenant)? {
            return Ok(None);
        }
        let mut holders: Vec<(PyStr, BTreeSet<PyStr>)> = Vec::new();
        let mut at: HashMap<PyStr, usize> = HashMap::new();
        for row in self.read("project_remotes", &column_in("remote_key", fetched))? {
            let q = self.canon(&text(&row, "project")?)?;
            if q.as_slice() != pid && self.project(&q)?.provisional.is_none() {
                let key = text(&row, "remote_key")?;
                match at.get(&q) {
                    Some(&i) => {
                        holders[i].1.insert(key);
                    }
                    None => {
                        at.insert(q.clone(), holders.len());
                        holders.push((q, BTreeSet::from([key])));
                    }
                }
            }
        }
        let named: Vec<&PyStr> = holders
            .iter()
            .filter(|(_, keys)| fetched.is_subset(keys))
            .map(|(q, _)| q)
            .collect();
        if named.len() != 1 {
            return Ok(None);
        }
        let q = named[0].clone();
        if !self.settled(&q, tenant)? {
            return Ok(None);
        }
        let held = self.checkouts_by_project(&[pid.to_vec(), q.clone()], None)?;
        let full: Vec<Checkout> = held
            .get(&q)
            .into_iter()
            .flatten()
            .filter(|c| c.remotes.iter().cloned().collect::<BTreeSet<_>>() == *fetched)
            .cloned()
            .collect();
        if full.is_empty() {
            return Ok(None);
        }
        let aliases_v: Vec<PyStr> = aliases.iter().cloned().collect();
        let fetched_v: Vec<PyStr> = fetched.iter().cloned().collect();
        if !self.minted_on(pid, &aliases_v, &fetched_v)? {
            return Ok(None);
        }
        let mut members: BTreeSet<PyStr> = self.members(pid)?.into_iter().collect();
        members.extend(self.members(&q)?);
        for r in self.read("project_files", &column_in("project", &members))? {
            if !is_sync_name(&str_of(column(&r, "file_id")?)?) {
                return Ok(None);
            }
        }
        let clones = self.alias_clones(k, pid, &held, aliases)?;
        if self.declared(pid, &q, &clones, &full)? {
            return Ok(None);
        }
        let mut by_id: HashMap<PyStr, Checkout> = HashMap::new();
        for c in held.into_values().flatten() {
            by_id.insert(c.id.clone(), c);
        }
        by_id.insert(k.id.clone(), k.clone());
        let mut holding = Vec::new();
        for pr in self.open_proposals(None)? {
            let Some(c) = pr.checkout.as_ref().and_then(|id| by_id.get(id)) else {
                continue;
            };
            let c = c.clone();
            if c.id == k.id || !self.unseen(&c)? {
                holding.push((pr, c));
            }
        }
        Ok(Some((q, holding)))
    }

    /// `_alias_clones(k, pid, held, aliases)`: the sighted checkout `k`,
    /// then each of P's checkouts in `held` other than `k`, retired ones
    /// included, that names a key P was minted on or an alias key.
    pub fn alias_clones(
        &mut self,
        k: &Checkout,
        pid: &[u32],
        held: &BTreeMap<PyStr, Vec<Checkout>>,
        aliases: &BTreeSet<PyStr>,
    ) -> Result2<Vec<Checkout>, S::Error> {
        let mut keys = self.first_remotes(pid)?.unwrap_or_default();
        keys.extend(aliases.iter().cloned());
        let mut out = vec![k.clone()];
        for c in held.get(pid).into_iter().flatten() {
            if c.id != k.id && c.remotes.iter().any(|r| keys.contains(r)) {
                out.push(c.clone());
            }
        }
        Ok(out)
    }
}
