//! Rungs 5 and 6 for a checkout seen for the first time
//! (`membership_resolve.py` 1147-1301): the content witness's candidate
//! projects (`_content_candidates`), the provisional project and its
//! first-sight question (`_ask`), the new project with its line
//! (`_new`), and the name a minted project takes (`_display_name`).
//!
//! `_observe` and `_caller` are the caller's [`SightRungs`]: `ask` and
//! `new_project` are given them as `rungs`, and the binding that
//! implements [`SightRungs`] for `_first_sight` delegates its `ask`,
//! `new_project` and `content_candidates` here, passing itself.

use std::collections::{HashMap, HashSet};

use super::ladder::main_file;
use super::proposals::{Line, Opening};
use super::shared_heal::MembershipLog;
use super::sight::{Ask, Call, SightResult, SightRungs, Witnesses};
use super::vocab::{ASK, CONTENT_MATCH, LIVE, NEW};
use super::{column, str_of, Membership, MembershipStore, Query, Result2};
use crate::capture::location::Location;
use crate::capture::paths::norm;
use crate::membership_lines::{line_first_sight, line_new, Candidate, Previous};
use crate::membership_records::paths::{basename, same_path};
use crate::membership_records::records::{manifest_match, FIRST_SIGHT, UNRESOLVED};
use crate::membership_rows::{root_file, signature, unwritten};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::caller::Resolution;
use crate::unicode::cps;

/// `loc.root or loc.cwd`.
fn root_or_cwd(loc: &Location) -> &PyStr {
    match &loc.root {
        Some(r) if !r.is_empty() => r,
        _ => &loc.cwd,
    }
}

fn with_head(head: &str, tail: &[u32]) -> PyStr {
    let mut out = cps(head);
    out.extend_from_slice(tail);
    out
}

/// The witnesses as the reference's mapping holds them: the pairs in
/// their order, a project given twice keeping its first place and its
/// last codes, as a dict built from those pairs does. The proposal's
/// evidence and `_caller` both read this one collapsed list.
fn collapsed(witnesses: &Witnesses) -> Witnesses {
    let mut at: HashMap<&[u32], usize> = HashMap::new();
    let mut out: Witnesses = Vec::with_capacity(witnesses.len());
    for (x, c) in witnesses {
        match at.get(x.as_slice()) {
            Some(&i) => out[i].1.clone_from(c),
            None => {
                at.insert(x, out.len());
                out.push((x.clone(), c.clone()));
            }
        }
    }
    out
}

/// `{x: sorted(c) for x, c in witnesses.items()}` over the collapsed
/// witnesses.
fn evidence_of(witnesses: &Witnesses) -> Vec<(PyValue, PyValue)> {
    witnesses
        .iter()
        .map(|(x, c)| {
            let mut codes = c.clone();
            codes.sort();
            (
                PyValue::Str(x.clone()),
                PyValue::List(codes.into_iter().map(PyValue::Str).collect()),
            )
        })
        .collect()
}

impl<S: MembershipStore> Membership<S> {
    /// `_content_candidates(loc, tenant)` (1147-1188): for a location with
    /// no commit, no token and a manifest, the projects of the tenant with
    /// no witness and no live checkout whose recorded content matches,
    /// sorted. A checkout recorded at this path with init stamps none of
    /// which the location shares is another repository and never matches.
    pub fn content_candidates(
        &mut self,
        loc: &Location,
        tenant: Option<&[u32]>,
    ) -> Result2<Vec<PyStr>, S::Error> {
        let token = loc.token.as_ref().is_some_and(|t| !t.is_empty());
        let mine = match &loc.manifest {
            Some(m) if !loc.born() && !token => m,
            _ => return Ok(Vec::new()),
        };
        if self.declares_boundary(loc)? {
            return Ok(Vec::new());
        }
        let witnessed = self.witnessed()?;
        let bare: Vec<PyStr> = self
            .projects()?
            .into_iter()
            .filter(|p| p.tenant.as_deref() == tenant && !witnessed.contains(&p.id))
            .map(|p| p.id)
            .collect();
        let held = self.checkouts_by_project(&bare, Some(&loc.machine))?;
        let here = root_or_cwd(loc);
        let stamps: HashSet<_> = loc.stamps.iter().collect();
        let mut out: Vec<PyStr> = Vec::new();
        for pid in &bare {
            let ks = held.get(pid).map_or(&[][..], Vec::as_slice);
            if ks.is_empty() {
                continue;
            }
            let mut live = false;
            for k in ks {
                if self.view_state(k, None) == cps(LIVE) {
                    live = true;
                    break;
                }
            }
            if live {
                continue;
            }
            for k in ks {
                let Some(theirs) = &k.manifest else {
                    continue;
                };
                let at_own_path = k.views.iter().any(|v| same_path(&v.path, here));
                if at_own_path
                    && !k.stamps.is_empty()
                    && !stamps.is_empty()
                    && !k.stamps.iter().any(|s| stamps.contains(s))
                {
                    continue;
                }
                let score = manifest_match(Some(mine), Some(theirs));
                let both_empty = mine.entries.is_empty()
                    && theirs.entries.is_empty()
                    && mine.name == theirs.name;
                if score >= CONTENT_MATCH || both_empty {
                    out.push(pid.clone());
                    break;
                }
            }
        }
        out.sort();
        Ok(out)
    }

    /// `_display_name(loc)`: the name of the root file, or for a linked
    /// worktree with none of the main working tree's around it, where it
    /// has one, else the last component of `loc.root or loc.cwd`.
    pub fn display_name(&self, loc: &Location) -> PyStr {
        match root_file(loc).or_else(|| main_file(loc)) {
            Some(rf) if !rf.name.is_empty() => rf.name.clone(),
            _ => basename(root_or_cwd(loc)),
        }
    }
}

impl<S: MembershipLog> Membership<S> {
    /// `_ask(loc, pids, witnesses, reason, evidence, enclosing, tenant,
    /// lines)` (1191-1242), rung 5: a provisional project of the
    /// checkout's own, the checkout registered to it, `_observe`, one
    /// first-sight proposal naming the candidates, then `_caller`.
    ///
    /// `a.witnesses` stands for the reference's mapping, where a project
    /// cannot repeat. `_first_sight` builds it through a setdefault index,
    /// so no project repeats there, and a caller (the folder rung's among
    /// them) keeps that invariant. A project given twice all the same is
    /// collapsed once as a dict would hold it (first place, last codes),
    /// and the proposal's evidence and `_caller` read that one list.
    pub fn ask(
        &mut self,
        rungs: &mut dyn SightRungs<S>,
        loc: &Location,
        a: Ask<'_>,
    ) -> SightResult<Resolution, S::Error> {
        let witnesses = collapsed(a.witnesses);
        let name = self.display_name(loc);
        let p = self.mint_project(
            &name,
            &cps("pending"),
            Some(a.reason.to_vec()),
            None,
            a.tenant.map(<[u32]>::to_vec),
            false,
            false,
        )?;
        let rule = with_head("ask:", a.reason);
        let k = self.register(loc, &p.id, &rule)?;
        let (k, more) = rungs.observe(self, k, loc, a.tenant, true, false)?;
        let filed = match root_file(loc) {
            Some(rf) => self
                .file_binding_read(&rf.id)?
                .is_some_and(|bound| bound != p.id),
            None => false,
        };
        let mut candidates: Vec<PyStr> = Vec::with_capacity(a.pids.len());
        for x in a.pids {
            candidates.push(self.canon(x)?);
        }
        let mut named: Vec<Candidate> = Vec::with_capacity(candidates.len());
        for x in &candidates {
            named.push(Candidate {
                name: self.project(x)?.name,
                id: x.clone(),
            });
        }
        let unwritten = unwritten(loc);
        let here = root_or_cwd(loc);
        let line = |q: &[u32]| {
            line_first_sight(
                here,
                &named,
                a.evidence,
                unwritten.as_deref(),
                filed,
                Some(q),
            )
        };
        let items = match &signature(loc) {
            PyValue::Tuple(items) => items.clone(),
            _ => unreachable!("_signature answers a tuple"),
        };
        let opening = Opening {
            checkout: Some(k.id.clone()),
            kind: cps(FIRST_SIGHT),
            candidates: candidates.clone(),
            evidence: evidence_of(&witnesses),
            reason: a.reason.to_vec(),
            line: Line::Of(&line),
            distinct: None,
        };
        let pr = self.open_proposal_with(&opening, Some(items))?;
        self.tell_left(&k, loc)?;
        let lines: Vec<PyStr> = a.lines.iter().cloned().chain(more).collect();
        rungs.caller(
            self,
            &k,
            loc,
            Call {
                rule: &rule,
                outcome: ASK,
                enclosing: a.enclosing,
                tenant: a.tenant,
                lines: &lines,
                proposal: Some(&pr.id),
                candidates: &candidates,
                witnesses: Some(&witnesses),
            },
        )
    }

    /// `_new(loc, enclosing, tenant, lines, apart)`, rung 6: the
    /// checkouts seen at this path on this machine before (the unresolved
    /// left out) read first, then a new project, the checkout registered
    /// to it, `_observe`, the new-project line naming those checkouts (but
    /// for one in a project of `apart`, which `lines` names and the project's
    /// ``project_minted`` row keeps), a `resolution_new` row, and `_caller`.
    pub fn new_project(
        &mut self,
        rungs: &mut dyn SightRungs<S>,
        loc: &Location,
        enclosing: &[PyStr],
        tenant: Option<&[u32]>,
        lines: &[PyStr],
        apart: &[PyStr],
    ) -> SightResult<Resolution, S::Error> {
        let path = root_or_cwd(loc);
        let views = self.read(
            "checkout_views",
            &Query {
                where_: Some(vec![
                    (cps("machine"), PyValue::Str(loc.machine.clone())),
                    (cps("path"), PyValue::Str(norm(path))),
                ]),
                ..Query::default()
            },
        )?;
        let mut previous = Vec::new();
        for v in &views {
            let kid = str_of(column(v, "checkout")?)?;
            let x = self.checkout(&kid)?;
            if x.kind != cps(UNRESOLVED) {
                previous.push(x);
            }
        }
        // The latest last (`line_new`).
        previous.sort_by(|a, b| a.registered.cmp(&b.registered));
        let name = self.display_name(loc);
        let p = self.mint_apart(
            &name,
            &cps("new"),
            None,
            None,
            tenant.map(<[u32]>::to_vec),
            false,
            false,
            apart,
        )?;
        let k = self.register(loc, &p.id, &cps("new"))?;
        let (k, more) = rungs.observe(self, k, loc, tenant, true, false)?;
        let mut before = Vec::with_capacity(previous.len());
        for x in &previous {
            let id = self.canon(&x.project)?;
            if apart.contains(&id) {
                continue;
            }
            before.push(Previous {
                checkout: x.id.clone(),
                name: self.project(&id)?.name,
                id,
            });
        }
        let status = unwritten(loc).map(|_| loc.token_status.clone());
        let line = line_new(path, &p.name, &p.id, &before, status.as_deref());
        self.event(
            "resolution_new",
            vec![
                ("checkout", PyValue::Str(k.id.clone())),
                ("project", PyValue::Str(p.id.clone())),
                ("reused_path", PyValue::Bool(!previous.is_empty())),
            ],
        )?;
        let rule = cps(if previous.is_empty() {
            "new"
        } else {
            "new:reused_path"
        });
        let all: Vec<PyStr> = lines
            .iter()
            .cloned()
            .chain(more)
            .chain(std::iter::once(line))
            .collect();
        rungs.caller(
            self,
            &k,
            loc,
            Call {
                rule: &rule,
                outcome: NEW,
                enclosing,
                tenant,
                lines: &all,
                proposal: None,
                candidates: &[],
                witnesses: None,
            },
        )
    }
}
