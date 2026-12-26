//! `_asked_late` and `_settled_by_hand` (`membership_resolve.py`): the
//! first-sight question of a repository opened before it was connected.
use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::rc::Rc;

use super::observe::{root_or_cwd, signature_items};
use super::tally::tally_in_order;
use crate::capture::location::Location;
use crate::membership::ladder::payload_of;
use crate::membership::proposals::{Line, Opening};
use crate::membership::shared_heal::{log_each, MembershipLog};
use crate::membership::sight::{words, SightReads};
use crate::membership::vocab::{HISTORY, R};
use crate::membership::{column, str_of, Membership, Query, Result2};
use crate::membership_lines::{line_first_sight, Candidate};
use crate::membership_records::records::{Checkout, Project, CONNECTED_LATER, FIRST_SIGHT};
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

fn texts<'a>(items: impl IntoIterator<Item = &'a PyStr>) -> Vec<PyValue> {
    items.into_iter().cloned().map(PyValue::Str).collect()
}

impl<S: MembershipLog> Membership<S> {
    /// `_asked_late(k, loc, tenant, p)`: `p`, new when first seen, holds the
    /// commits and names the remote of another project from this sighting
    /// on, so the checkout is asked about it, once, and never joined unasked.
    pub(super) fn asked_late(
        &mut self,
        k: &Checkout,
        loc: &Location,
        tenant: Option<&[u32]>,
        p: &Project,
        reads: SightReads<'_, S::Error>,
    ) -> Result2<(), S::Error> {
        let remotes = &loc.remote_keys;
        if !loc.born() || remotes.is_empty() || reads.history.is_none() {
            return Ok(());
        }
        let last: BTreeSet<&PyStr> = k.remotes.iter().collect();
        if loc.head == k.last_head && remotes.iter().eq(last) {
            return Ok(());
        }
        let truthy = |v: &Option<PyStr>| v.as_ref().is_some_and(|t| !t.is_empty());
        if truthy(&p.provisional)
            || p.tenant.as_deref() != tenant
            || truthy(&p.parent)
            || p.folder
            || p.boundary
        {
            return Ok(());
        }
        let mut others: BTreeSet<PyStr> = BTreeSet::new();
        let query = Query {
            column_in: Some((cps("remote_key"), texts(remotes))),
            ..Query::default()
        };
        for row in self.read("project_remotes", &query)? {
            others.insert(self.canon(&str_of(column(&row, "project")?)?)?);
        }
        others.remove(&p.id);
        if others.is_empty() {
            return Ok(());
        }
        let mut named = self.remotes_of(&p.id)?;
        named.extend(remotes.iter().cloned());
        let mut whole = false;
        for q in &others {
            if self.names_all(q, &named)? {
                whole = true;
                break;
            }
        }
        if !whole {
            return Ok(());
        }
        let store = self.of_store(loc)?;
        if !self.open_proposals(Some(&k.id))?.is_empty() || !self.repositorys(&p.id, &store)? {
            return Ok(());
        }
        let ids: BTreeSet<PyStr> = store.into_iter().map(|c| c.id).collect();
        if self.settled_by_hand(&p.id, &ids)? {
            return Ok(());
        }
        let t = tally_in_order(
            self,
            loc,
            reads.history,
            tenant,
            std::slice::from_ref(&p.id),
            reads.remote_order,
            reads.order,
        )?;
        let mut found = Vec::new();
        for (q, codes) in &t.cands {
            if codes.contains(&cps(R))
                && HISTORY.iter().any(|h| codes.contains(&cps(h)))
                && !truthy(&self.project(q)?.provisional)
                && self.names_all(q, &named)?
            {
                found.push((q.clone(), codes.iter().cloned().collect::<Vec<PyStr>>()));
            }
        }
        if found.len() != 1 || !t.contradictions.is_empty() {
            return Ok(());
        }
        let (q, codes) = found.remove(0);
        let candidate = [Candidate {
            name: self.project(&q)?.name,
            id: q.clone(),
        }];
        let mut evidence = words(&codes);
        evidence.extend(cps(", both only since it was first seen"));
        let at = root_or_cwd(loc);
        let line = |x: &[u32]| line_first_sight(at, &candidate, &evidence, None, false, Some(x));
        let opening = Opening {
            checkout: Some(k.id.clone()),
            kind: cps(FIRST_SIGHT),
            candidates: vec![q.clone()],
            evidence: vec![(PyValue::Str(q), PyValue::List(texts(&codes)))],
            reason: cps(CONNECTED_LATER),
            line: Line::Of(&line),
            distinct: None,
        };
        self.open_proposal_with(&opening, Some(signature_items(loc)))?;
        Ok(())
    }

    /// `named <= self._remotes_of(q)`.
    fn names_all(&mut self, q: &[u32], named: &BTreeSet<PyStr>) -> Result2<bool, S::Error> {
        Ok(named.is_subset(&self.remotes_of(q)?))
    }

    /// `_settled_by_hand(project_id, checkouts)`: whether anything but the
    /// repository's own first sight says what the project is.
    fn settled_by_hand(
        &mut self,
        project_id: &PyStr,
        checkouts: &BTreeSet<PyStr>,
    ) -> Result2<bool, S::Error> {
        let equals = |name: &str, value: PyValue| Some(vec![(cps(name), value)]);
        let files = Query {
            where_: equals("project", PyValue::Str(project_id.clone())),
            ..Query::default()
        };
        if !self.read("project_files", &files)?.is_empty() {
            return Ok(true);
        }
        let asked = Query {
            where_: equals("kind", PyValue::str(FIRST_SIGHT)),
            column_in: Some((cps("checkout"), texts(checkouts))),
            ..Query::default()
        };
        if !self.read("proposals", &asked)?.is_empty() {
            return Ok(true);
        }
        let (mut minted, mut by_hand) = (false, false);
        let log = Rc::clone(&self.store);
        let kinds = ["project_minted", "project_unmerged"];
        log_each(&*log, Some(&kinds), None, |row| {
            let payload = payload_of(&row.payload)?;
            if !matches!(payload.get("project"), Some(PyValue::Str(p)) if p == project_id) {
                return Ok(ControlFlow::Continue(()));
            }
            let new = matches!(payload.get("reason"), Some(PyValue::Str(r)) if *r == cps("new"));
            if row.kind == "project_unmerged" || !new {
                by_hand = true;
                return Ok(ControlFlow::Break(()));
            }
            minted = true;
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(by_hand || !minted)
    }
}
