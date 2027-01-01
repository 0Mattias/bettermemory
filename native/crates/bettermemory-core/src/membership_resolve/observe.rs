//! What a sighting adds (`membership_resolve.py` 1307-1453, `_observe`):
//! the head as a witness, the remotes, the root file's binding, the
//! remote-diverged and file-contradiction questions, an open first-sight
//! question re-tallied and answered by evidence, the alias rejoin's
//! lines, the checkout refreshed and a superseded token reminted.
//!
//! Effects are arguments. `loc.history` is [`SightReads::history`] and the
//! iteration orders the re-tally reads are the caller's, as `_first_sight`
//! takes them. `membership_alias.rejoin(self, k, loc)` is the
//! `rejoin` argument: the binding passes [`Membership::rejoin`] with the
//! same reader, which keeps the bound here at [`MembershipLog`].

use std::collections::BTreeSet;

use crate::capture::location::{Location, ProjectFileRef};
use crate::capture::Kind;
use crate::location_witness::py_eq;
use crate::membership::proposals::{Line, Opening};
use crate::membership::shared_heal::MembershipLog;
use crate::membership::sight::SightReads;
use crate::membership::vocab::{F, H, HISTORY, R};
use crate::membership::{Error, Membership, Result2};
use crate::membership_lines::{line_file_contradiction, line_joined, line_remote_diverged};
use crate::membership_records::records::{
    Checkout, Proposal, FILE_CONTRADICTION, FIRST_SIGHT, REMOTE_DIVERGED, SUPERSEDED, WITHDRAWN,
};
use crate::membership_resolve::tally::{strength, tally_in_order};
use crate::membership_rows::{root_file, signature};
use crate::origin_remote::spelled_now;
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

/// `membership_alias.rejoin(self, k, loc)`: the lines of an alias
/// clone's project joined, or of the questions that hold the join.
pub type Rejoin<'a, S> = dyn FnMut(
        &mut Membership<S>,
        &Checkout,
        &Location,
    ) -> Result2<Vec<PyStr>, <S as crate::membership::MembershipStore>::Error>
    + 'a;

/// Python truthiness of an optional text.
fn truthy(v: Option<&PyStr>) -> bool {
    v.is_some_and(|t| !t.is_empty())
}

/// `loc.root or loc.cwd`.
pub(super) fn root_or_cwd(loc: &Location) -> &PyStr {
    match &loc.root {
        Some(r) if !r.is_empty() => r,
        _ => &loc.cwd,
    }
}

/// `str(loc.root)`: `None` for no root.
fn root_text(loc: &Location) -> PyStr {
    loc.root.clone().unwrap_or_else(|| cps("None"))
}

fn with(head: &str, tail: &[u32]) -> PyStr {
    let mut out = cps(head);
    out.extend_from_slice(tail);
    out
}

/// The items of `_signature(loc)`'s tuple.
pub(super) fn signature_items(loc: &Location) -> Vec<PyValue> {
    match &signature(loc) {
        PyValue::Tuple(items) => items.clone(),
        other => vec![other.clone()],
    }
}

/// `tuple(dict.fromkeys(...))`: the first of each, in order.
fn first_of_each(items: Vec<PyStr>) -> Vec<PyStr> {
    let mut seen: BTreeSet<PyStr> = BTreeSet::new();
    items
        .into_iter()
        .filter(|c| seen.insert(c.clone()))
        .collect()
}

impl<S: MembershipLog> Membership<S> {
    /// `_observe(k, loc, first=, strict=)` (1307-1453): the
    /// checkout as this sighting leaves it and the lines it adds.
    #[allow(clippy::too_many_arguments)]
    pub fn observe(
        &mut self,
        k: Checkout,
        loc: &Location,
        first: bool,
        strict: bool,
        reads: SightReads<'_, S::Error>,
        rejoin: &mut Rejoin<'_, S>,
    ) -> Result2<(Checkout, Vec<PyStr>), S::Error> {
        let mut lines: Vec<PyStr> = Vec::new();
        let pid = self.canon(&k.project)?;
        let p = self.project(&pid)?;
        let mut updated = k.clone();
        let token = if truthy(loc.token.as_ref()) {
            loc.token.clone()
        } else {
            loc.token_written.clone()
        };
        // `token in (None, k.token)`: an empty token is the same only as
        // an empty one, never as no token.
        let remint = k.token_status == cps(SUPERSEDED)
            && (token.is_none() || token.as_ref() == k.token.as_ref());
        if truthy(token.as_ref()) && token != k.token {
            updated.token = token.clone();
        }
        if !remint && loc.token_status != k.token_status && loc.token_status != cps("n/a") {
            updated.token_status = loc.token_status.clone();
        }
        if let Some(head) = loc.head.as_ref().filter(|h| !h.is_empty()) {
            if !self.has_witness(&pid, head)? {
                let source = with("head@", &k.id);
                self.add_witness_in(&pid, head, &source, reads.history)?;
            }
        }
        let remotes: &BTreeSet<PyStr> = &loc.remote_keys;
        let last: BTreeSet<PyStr> = k.remotes.iter().cloned().collect();
        let rf = root_file(loc);
        if !first
            && !remotes.is_empty()
            && !last.is_empty()
            && remotes.is_disjoint(&last)
            && remotes.is_disjoint(&self.remotes_of(&pid)?)
            // An address the store keyed otherwise before is no other address.
            && !last.iter().any(|key| remotes.contains(&spelled_now(key)))
        {
            // Any other repository of the project that has an address, the
            // old one or another.
            let others: BTreeSet<PyStr> = self
                .checkouts_of(&pid)?
                .into_iter()
                .filter(|o| o.id != k.id && o.common_object_key != k.common_object_key)
                .flat_map(|o| o.remotes)
                .collect();
            let filed = match rf {
                Some(f) => self.file_binding_read(&f.id)?.as_deref() == Some(pid.as_slice()),
                None => false,
            };
            if !others.is_empty() && !filed && self.open_proposals(Some(&k.id))?.is_empty() {
                let old_all: Vec<PyStr> = last.iter().cloned().collect();
                let new_all: Vec<PyStr> = remotes.iter().cloned().collect();
                let kept = others.intersection(&last).next();
                let old = kept.or_else(|| others.first()).expect("a remote").clone();
                let new = new_all[0].clone();
                let list =
                    |v: &[PyStr]| PyValue::List(v.iter().cloned().map(PyValue::Str).collect());
                let at = root_or_cwd(loc);
                let line = |q: &[u32]| line_remote_diverged(at, &new, &p.name, &pid, &old, Some(q));
                let o = Opening {
                    checkout: Some(k.id.clone()),
                    kind: cps(REMOTE_DIVERGED),
                    candidates: vec![pid.clone()],
                    evidence: vec![
                        (PyValue::str("old"), list(&old_all)),
                        (PyValue::str("new"), list(&new_all)),
                    ],
                    reason: cps(REMOTE_DIVERGED),
                    line: Line::Of(&line),
                    distinct: None,
                };
                self.open_proposal_with(&o, Some(signature_items(loc)))?;
            }
        }
        let asked = self.open_proposals(Some(&k.id))?;
        let mut diverged: Vec<&Proposal> = asked
            .iter()
            .filter(|x| x.kind == cps(REMOTE_DIVERGED))
            .collect();
        if !diverged.is_empty()
            && !first
            && !remotes.is_empty()
            && !remotes.is_disjoint(&self.remotes_of(&pid)?)
        {
            // Changed back, or the project got the new address since.
            for x in diverged.drain(..) {
                self.close(x, &cps("join"), &cps("evidence:R"), None)?;
            }
        }
        let diverged = !diverged.is_empty();
        if !remotes.is_empty() && !diverged {
            let sorted: Vec<PyStr> = remotes.iter().cloned().collect();
            self.add_remotes(&pid, &sorted)?;
            if sorted != updated.remotes {
                updated.remotes = sorted;
            }
        }
        if (&loc.head, &loc.branch) != (&updated.last_head, &updated.branch) {
            updated.last_head = loc.head.clone();
            updated.branch = loc.branch.clone();
        }
        let provisional = truthy(p.provisional.as_ref());
        if !first {
            self.withdraw_file_question(&asked, &pid, rf)?;
        }
        if let Some(f) = rf {
            match self.file_binding_read(&f.id)? {
                None => {
                    if !provisional || first {
                        let mut evidence = with("checkout ", &k.id);
                        evidence.extend(cps(" at "));
                        evidence.extend(root_text(loc));
                        if loc.file_tracked == Some(true) {
                            evidence.extend(cps(" (tracked at HEAD)"));
                        }
                        self.bind_file(&f.id, &pid, &evidence, None, Some(&f.dir))?;
                    }
                }
                Some(bound) if bound != pid && !provisional => {
                    if self.held_by_placeholder(&bound, &pid)? {
                        let mut evidence = with("checkout ", &k.id);
                        evidence.extend(cps(" at "));
                        evidence.extend(root_text(loc));
                        evidence.extend(cps(", first seen at a clone still asked about"));
                        self.bind_file(&f.id, &pid, &evidence, None, Some(&f.dir))?;
                    } else if !self
                        .open_proposals(Some(&k.id))?
                        .iter()
                        .any(|x| x.kind == cps(FILE_CONTRADICTION))
                    {
                        self.observed_contradiction(&k, loc, &p.name, &pid, &bound, &f.id)?;
                    }
                }
                Some(_) => {}
            }
        }
        self.bind_main_file(&k, loc, &pid, first)?;
        if !first {
            for pr in self.open_proposals(Some(&k.id))? {
                if pr.kind == cps(REMOTE_DIVERGED) {
                    if let Some(f) = rf {
                        if self.file_binding_read(&f.id)?.as_deref() == Some(pid.as_slice()) {
                            self.close(&pr, &cps("join"), &cps("project_file"), None)?;
                            continue;
                        }
                    }
                }
                let sig = signature_items(loc);
                let mut named = Vec::with_capacity(pr.candidates.len());
                for c in &pr.candidates {
                    named.push(self.canon(c)?);
                }
                let named = first_of_each(named);
                let collapsed = named.len() < pr.candidates.len();
                // `pr.signature == sig`: a tuple against a tuple, item by
                // item; no stored signature equals one.
                let same = pr.signature.as_ref().is_some_and(|had| {
                    had.len() == sig.len() && had.iter().zip(&sig).all(|(a, b)| py_eq(a, b))
                });
                if pr.kind != cps(FIRST_SIGHT) {
                    continue;
                }
                if named.contains(&pid) {
                    self.close(&pr, &with("join:", &pid), &cps("rule:merged"), None)?;
                    continue;
                }
                if !provisional {
                    continue; // `asked_late`: only an answer moves it
                }
                let learned = self.learned(&pr, &named, loc)?;
                if same && !collapsed && learned.is_none() {
                    continue;
                }
                self.put_proposal(&Proposal {
                    signature: Some(sig),
                    candidates: named,
                    evidence: learned.unwrap_or_else(|| pr.evidence.clone()),
                    ..pr.clone()
                })?;
                if let Some(line) = self.observed_answer(&pr, loc, &pid, strict, reads)? {
                    lines.push(line);
                }
            }
        }
        if !first {
            self.asked_late(&k, loc, &p, reads)?;
        }
        if !first && !strict {
            lines.extend(rejoin(self, &k, loc)?);
        }
        if (!loc.born() && !truthy(updated.token.as_ref())) || loc.kind == Some(Kind::Folder) {
            if let Some(m) = &loc.manifest {
                if updated.manifest.as_ref() != Some(m) {
                    updated.manifest = Some(m.clone());
                }
            }
        }
        if updated != k {
            updated = self.put_checkout(updated)?;
        }
        if !first && updated.remotes != k.remotes {
            self.tell_left(&updated, loc)?;
        }
        if remint {
            self.give_token(&updated)?;
            updated = self.checkout(&k.id)?;
        }
        Ok((updated, lines))
    }

    /// `_learned(pr, named, loc)`: the question's evidence with what the
    /// projects it names hold of the checkout by now (its HEAD, a remote of
    /// its, its project file); None where that adds nothing.
    fn learned(
        &mut self,
        pr: &Proposal,
        named: &[PyStr],
        loc: &Location,
    ) -> Result2<Option<PyValue>, S::Error> {
        let mut had: Vec<(PyStr, BTreeSet<PyStr>)> =
            named.iter().map(|q| (q.clone(), BTreeSet::new())).collect();
        if let PyValue::Dict(pairs) = &pr.evidence {
            for (c, codes) in pairs {
                let (PyValue::Str(c), PyValue::List(codes)) = (c, codes) else {
                    continue;
                };
                let q = self.canon(c)?;
                let i = had.iter().position(|(p, _)| *p == q).unwrap_or_else(|| {
                    had.push((q, BTreeSet::new()));
                    had.len() - 1
                });
                had[i].1.extend(codes.iter().filter_map(|x| match x {
                    PyValue::Str(code) => Some(code.clone()),
                    _ => None,
                }));
            }
        }
        let bound = match root_file(loc) {
            Some(f) => self.file_binding_read(&f.id)?,
            None => None,
        };
        let mut learned = false;
        for (i, q) in named.iter().enumerate() {
            let mut now = Vec::new();
            let held = |code: &str| had[i].1.contains(&cps(code));
            let (r, f, h) = (held(R), held(F), HISTORY.iter().any(|c| held(c)));
            if !r && !loc.remote_keys.is_disjoint(&self.remotes_of(q)?) {
                now.push(cps(R));
            }
            if let Some(head) = loc.head.as_ref().filter(|x| !x.is_empty() && !h) {
                if self.has_witness(q, head)? {
                    now.push(cps(H));
                }
            }
            if !f && bound.as_ref() == Some(q) {
                now.push(cps(F));
            }
            learned = learned || !now.is_empty();
            had[i].1.extend(now);
        }
        let list =
            |codes: BTreeSet<PyStr>| PyValue::List(codes.into_iter().map(PyValue::Str).collect());
        Ok(learned.then(|| {
            let pairs = had.into_iter().map(|(q, c)| (PyValue::Str(q), list(c)));
            PyValue::Dict(pairs.collect())
        }))
    }

    /// `_withdraw_file_question(asked, pid, rf)`: the question about a
    /// checkout's project file (L3), closed once the file is gone, names the
    /// checkout's own project or names another than the one asked about.
    fn withdraw_file_question(
        &mut self,
        asked: &[Proposal],
        pid: &[u32],
        rf: Option<&ProjectFileRef>,
    ) -> Result2<(), S::Error> {
        for pr in asked {
            if pr.kind != cps(FILE_CONTRADICTION) {
                continue;
            }
            let bound = match rf {
                Some(f) => self.file_binding_read(&f.id)?,
                None => None,
            };
            let mut named = BTreeSet::new();
            for c in &pr.candidates {
                named.insert(self.canon(c)?);
            }
            if bound.is_none_or(|b| b == pid || !named.contains(&b)) {
                self.close(pr, &cps(WITHDRAWN), &cps("evidence:project_file"), None)?;
            }
        }
        Ok(())
    }

    /// `_held_by_placeholder(bound, pid)`: whether `bound` is a placeholder
    /// with a first-sight question open that offers to join it to `pid`.
    fn held_by_placeholder(&mut self, bound: &[u32], pid: &[u32]) -> Result2<bool, S::Error> {
        if !self.project(bound)?.placeholder() {
            return Ok(false);
        }
        let ids: BTreeSet<PyStr> = self
            .checkouts_of(bound)?
            .into_iter()
            .map(|c| c.id)
            .collect();
        for pr in self.open_proposals(None)? {
            if pr.kind != cps(FIRST_SIGHT) || !pr.checkout.as_ref().is_some_and(|c| ids.contains(c))
            {
                continue;
            }
            for c in &pr.candidates {
                if self.canon(c)? == pid {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// The file-contradiction question (L3), as `_open_proposal` opens it
    /// with a line that reads the bound project's name after the id is
    /// minted. The name is read first (the project map is cached, so no
    /// store call moves); where that read fails, the open questions are
    /// read and the id minted as `_open_proposal` does before its line
    /// raises, and the read's error is raised.
    fn observed_contradiction(
        &mut self,
        k: &Checkout,
        loc: &Location,
        name: &[u32],
        pid: &[u32],
        bound: &[u32],
        file: &[u32],
    ) -> Result2<(), S::Error> {
        let bound_name = match self.project(bound) {
            Ok(q) => q.name,
            Err(e) => {
                let open = self.open_proposals(Some(&k.id))?;
                if open.iter().any(|x| x.kind == cps(FILE_CONTRADICTION)) {
                    return Ok(());
                }
                self.store
                    .next_membership_id("proposals", "Q")
                    .map_err(Error::Store)?;
                return Err(e);
            }
        };
        let at = root_or_cwd(loc);
        let line = |q: &[u32]| line_file_contradiction(at, name, pid, &bound_name, bound, Some(q));
        let o = Opening {
            checkout: Some(k.id.clone()),
            kind: cps(FILE_CONTRADICTION),
            candidates: vec![bound.to_vec()],
            evidence: vec![(PyValue::str("file"), PyValue::Str(file.to_vec()))],
            reason: cps(FILE_CONTRADICTION),
            line: Line::Of(&line),
            distinct: None,
        };
        self.open_proposal_with(&o, Some(signature_items(loc)))?;
        Ok(())
    }

    /// An open first-sight question re-tallied (L4): with exactly one
    /// strong project, no contradiction and not strict, the checkout's
    /// project is merged into it, the question closed and the joined line
    /// answered.
    fn observed_answer(
        &mut self,
        pr: &Proposal,
        loc: &Location,
        pid: &[u32],
        strict: bool,
        reads: SightReads<'_, S::Error>,
    ) -> Result2<Option<PyStr>, S::Error> {
        let t = tally_in_order(
            self,
            loc,
            reads.history,
            &[pid.to_vec()],
            reads.remote_order,
            reads.order,
        )?;
        let mut strong: Vec<usize> = Vec::new();
        for (i, (q, c)) in t.cands.iter().enumerate() {
            let codes: Vec<PyStr> = c.iter().cloned().collect();
            if strength(self, loc, q, &codes)? >= 2 {
                strong.push(i);
            }
        }
        if strong.len() != 1 || !t.contradictions.is_empty() || strict {
            return Ok(None);
        }
        let (target, codes) = &t.cands[strong[0]];
        let codes: Vec<PyStr> = codes.iter().cloned().collect();
        let by = if codes.contains(&cps(F)) {
            cps("project_file")
        } else {
            with("evidence:", &codes.join(cps("+").as_slice()))
        };
        let mut evidence = by.clone();
        evidence.extend(cps(" for proposal "));
        evidence.extend_from_slice(&pr.id);
        self.merge_in(pid, target, &evidence)?;
        self.close(pr, &with("join:", target), &by, None)?;
        let name = self.project(target)?.name;
        Ok(Some(line_joined(root_or_cwd(loc), &name, target, &codes)))
    }
}
