//! The ladder's entry (`membership_resolve.py`), unit mresrepo: one
//! location's resolution in one store transaction with its retry on
//! `NeedIndependent` (`resolve`, 332-395), the order of the rungs
//! (`_resolve`, 657-719), the caller's resolution at a checkout
//! (`_caller`, 786-847) and a repository's rungs past the folders
//! (`_resolve_repository`, 850-893), with [`Rungs`], the binding through
//! which `_first_sight`, `_join` and `_resolve_folder` reach `_ask`,
//! `_new`, `_content_candidates`, `_observe` and `_caller`.
//!
//! Effects are arguments, held by a [`Resolver`]: `loc.history` (with the
//! same reader where it can ask git) and the iteration orders the tally
//! reads, `_shared_remint`, `_token_read`, `membership_alias.planned` and
//! `membership_alias.rejoin`, the root project file a restated question
//! reads, and three methods other units build: `_subproject` (lane
//! mressub), `prefetch_declared` (lane mresprefetch) and the declared
//! spellings `prefetch_declared` kept in the open liveness span, read
//! once right after it (`declared_snapshot`).

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::capture::location::Location;
use crate::capture::paths::inside;
use crate::capture::{Kind, State};
use crate::fsdata::Flavour;
use crate::membership::ladder::{enclosing_files, main_file, Planned, Unread};
use crate::membership::queries::ProjectFileId;
use crate::membership::rung::TokenNow;
use crate::membership::shared_heal::MembershipLog;
use crate::membership::sight::{Ask, Call, Sight, SightReads, SightResult, SightRungs, Witnesses};
use crate::membership::views::Remint;
use crate::membership::vocab::{
    ASK, DEFERRED, F as FILE, GLOBAL, GLOBAL_OUTCOME, INDETERMINATE, O as OBJECT, S as SHARED,
    SILENT,
};
use crate::membership::{Error, Membership, MembershipStore, Result2};
use crate::membership_folder::{Declared, FolderReads};
use crate::membership_lines::{
    line_asked_there, line_came_inside, line_deferred, line_outside_wall, line_unreadable, Raised,
};
use crate::membership_records::records::{
    Checkout, NeedIndependent, FIRST_SIGHT, LINKED, WITHDRAWN,
};
use crate::membership_resolve::observe::Rejoin;
use crate::membership_rows::root_file;
use crate::membership_shared::HEAL;
use crate::pyvalue::{PyStr, PyValue};
use crate::session::OrderedMap;
use crate::store::caller::Resolution;
use crate::unicode::cps;

/// `self._subproject(loc, k, pid)`: the sub-project a nested file names
/// and the lines it adds.
pub type Subproject<'a, S> =
    &'a mut dyn FnMut(
        &mut Membership<S>,
        &Location,
        &Checkout,
        &[u32],
    ) -> Result2<(Option<PyStr>, Vec<PyStr>), <S as MembershipStore>::Error>;

/// `beside`: what `prefetch_declared` runs beside its own reads.
pub type Beside<'a, S> = &'a mut dyn FnMut(&mut Membership<S>) -> Result<(), Unread>;

/// `self.prefetch_declared([loc], beside=..., kept=declared)`, which runs
/// `beside` itself.
pub type Prefetch<'a, S> = &'a mut dyn FnMut(
    &mut Membership<S>,
    &Location,
    Beside<'_, S>,
    Option<&mut OrderedMap<PyStr, Option<PyStr>>>,
) -> Result<(), Unread>;

/// The spellings `prefetch_declared` kept for the declared folders in the
/// open liveness span (`self._live[(_DECLARED, folder)]`).
pub type DeclaredSnapshot<'a, S> = &'a mut dyn FnMut(&Membership<S>) -> HashMap<PyStr, PyStr>;

/// One attempt of the ladder inside the transaction (`self._resolve`).
pub type Attempt<'a, S> =
    &'a mut dyn FnMut(
        &mut Membership<S>,
        &mut Resolver<'_, S>,
        &Location,
        bool,
        Declared<'_>,
    ) -> SightResult<Resolution, <S as MembershipStore>::Error>;

/// What `resolve` fails with: what the ladder raised, or what
/// `prefetch_declared` raised before the transaction; and what a caller's
/// resolution raised around it.
#[derive(Clone, Debug, PartialEq)]
pub enum ResolveError<E> {
    Sight(Sight<E>),
    Unread(Unread),
    /// Raised around the ladder by a caller's resolution
    /// (`membership::hands`); the ladder itself never gives it.
    Host(HostStop),
}

impl<E> From<Sight<E>> for ResolveError<E> {
    fn from(e: Sight<E>) -> Self {
        ResolveError::Sight(e)
    }
}

/// What a caller's resolution raises past the model: `_earlier_tree`'s
/// reads of the pin record, and `view_path`'s decline in `_machineless`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostStop {
    Failure(crate::gitfile_rule::gitdir::Failure),
    Declined(crate::location_probe::Declined),
    /// The capture raised, and what the capture cache answered is a
    /// placeholder (`location_host::Captures`): nothing is resolved and
    /// the store is not asked. The raise is in the cache's slot.
    Capture,
}

impl<E> From<crate::gitfile_rule::gitdir::Failure> for ResolveError<E> {
    fn from(f: crate::gitfile_rule::gitdir::Failure) -> Self {
        ResolveError::Host(HostStop::Failure(f))
    }
}

impl<E> From<crate::location_probe::Declined> for ResolveError<E> {
    fn from(d: crate::location_probe::Declined) -> Self {
        ResolveError::Host(HostStop::Declined(d))
    }
}

impl<E> From<Error<E>> for ResolveError<E> {
    fn from(e: Error<E>) -> Self {
        ResolveError::Sight(Sight::Model(e))
    }
}

/// The rungs a sighting reaches through [`SightRungs`]: `_ask`, `_new`
/// and `_content_candidates` of `membership::ask`, `_observe` with
/// `rejoin`, and this unit's `_caller`.
pub struct Rungs<'a, S: MembershipLog> {
    pub reads: SightReads<'a, S::Error>,
    pub rejoin: &'a mut Rejoin<'a, S>,
    pub file: ProjectFileId<'a>,
    pub subproject: Subproject<'a, S>,
}

/// The effects one resolution reads: the rungs, and what the ladder
/// reads past them.
pub struct Resolver<'a, S: MembershipLog> {
    pub rungs: Rungs<'a, S>,
    pub remint: Remint<'a, S::Error>,
    pub token_read: TokenNow<'a, S::Error>,
    pub planned: Planned<'a, S>,
    pub prefetch: Prefetch<'a, S>,
    pub declared_snapshot: DeclaredSnapshot<'a, S>,
    /// `membership_records._DIR_PATHS`: the host's in the product.
    pub dir_paths: Flavour,
}

fn s(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

/// The payload of `resolution_indeterminate` and `resolution_deferred`.
fn where_(loc: &Location) -> Vec<(&'static str, PyValue)> {
    vec![
        ("cwd", s(&loc.cwd)),
        ("machine", s(&loc.machine)),
        ("detail", s(&loc.detail)),
    ]
}

/// `loc.root or loc.cwd`.
fn here(loc: &Location) -> &PyStr {
    match &loc.root {
        Some(r) if !r.is_empty() => r,
        _ => &loc.cwd,
    }
}

/// `Resolution(outcome, project, None, rule)` with its other fields at
/// their defaults.
fn bare(outcome: &str, project: Option<&str>, rule: &str) -> Resolution {
    Resolution {
        outcome: cps(outcome),
        project: project.map(cps),
        checkout: None,
        rule: cps(rule),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain: Vec::new(),
        tenant: None,
        lines: Vec::new(),
        rows: Vec::new(),
        remint_token: false,
    }
}

/// `_across_the_wall(loc, k, caller, wall)`: a checkout in the folder of a
/// boundary its project is not in. The project goes inside where every other
/// checkout of it seen here is in that folder too, or is a worktree of this
/// one; the line says so, or that what is saved here is not found here.
fn across_the_wall<S: MembershipLog>(
    m: &mut Membership<S>,
    loc: &Location,
    k: &Checkout,
    caller: &PyStr,
    wall: &PyStr,
) -> Result2<PyStr, S::Error> {
    let pid = m.canon(&k.project)?;
    let mut at = None;
    for f in enclosing_files(loc) {
        if m.file_binding_read(&f.id)?.as_ref() == Some(wall) {
            at = Some(f.dir.clone());
            break;
        }
    }
    let machine = m.machine.clone();
    let linked = cps(LINKED);
    let within = m.checkouts_of(&pid)?.iter().all(|x| {
        x.id == k.id
            || x.retired
            || (k.kind != linked && x.kind == linked && x.common_object_key == k.common_object_key)
            || x.views_on(&machine)
                .last()
                .is_none_or(|v| at.as_ref().is_some_and(|at| inside(&v.path, at)))
    });
    if at.is_some() && within {
        m.to_tenant(&pid, Some(wall))?;
    }
    let (p, w) = (m.project(caller)?, m.project(wall)?);
    let line = if p.tenant.as_ref() == Some(wall) {
        line_came_inside
    } else {
        line_outside_wall
    };
    Ok(line(here(loc), &p.name, caller, &w.name, wall))
}

impl<'a, S: MembershipLog> Rungs<'a, S> {
    /// `_caller(k, loc, rule, outcome, enclosing, tenant, lines, ...)`
    /// (786-847): the caller's resolution at checkout `k`.
    pub fn caller_at(
        &mut self,
        m: &mut Membership<S>,
        k: &Checkout,
        loc: &Location,
        c: Call<'_>,
    ) -> Result2<Resolution, S::Error> {
        m.asked_here(k)?;
        m.settle_part_questions(k)?;
        let pid = m.canon(&k.project)?;
        let mut sub_lines: Vec<PyStr> = Vec::new();
        if let Some(rf) = root_file(loc) {
            if m.file_binding_read(&rf.id)?.as_ref() == Some(&pid) {
                sub_lines = m.file_flag(rf, &pid)?;
            }
        }
        if let Some(mf) = main_file(loc) {
            let shown = root_file(loc).is_none_or(|rf| rf.id != mf.id || mf.boundary);
            if shown && m.file_binding_read(&mf.id)?.as_ref() == Some(&pid) {
                sub_lines.extend(m.file_flag(mf, &pid)?);
            }
        }
        let (sub, more) = (self.subproject)(m, loc, k, &pid)?;
        sub_lines.extend(more);
        let caller = sub.filter(|p| !p.is_empty()).unwrap_or_else(|| pid.clone());
        let own_line = m.chain_of(Some(&caller))?;
        let mut chain = own_line.clone();
        if let Some(split) = m.split_before(loc, &pid)? {
            if !chain.contains(&split) {
                chain.push(split);
            }
        }
        let own = chain.clone();
        chain.extend(c.enclosing.iter().filter(|e| !own.contains(e)).cloned());
        // The one the repository's own file names (`filed_tenant`) is not the
        // caller's where the checkout was moved out of it (ENG-441).
        let mut tenant = None;
        for p in &chain {
            if m.project(p)?.boundary {
                tenant = Some(p.clone());
                break;
            }
        }
        if tenant.as_ref().is_some_and(|t| !own_line.contains(t)) {
            if let Some(wall) = m.passed_wall(loc, &caller)? {
                tenant = Some(wall);
            }
            if let Some(wall) = tenant.clone() {
                if caller != cps(GLOBAL) && m.project(&caller)?.tenant.as_ref() != Some(&wall) {
                    sub_lines.push(across_the_wall(m, loc, k, &caller, &wall)?);
                }
            }
        }
        if tenant.is_none() && caller != cps(GLOBAL) {
            tenant = m.project(&caller)?.tenant;
        }
        let mut out: Vec<PyStr> = c.lines.to_vec();
        out.extend(sub_lines);
        // `shown not in out`, read through a set of the lines held.
        let mut held: HashSet<PyStr> = out.iter().cloned().collect();
        let mut outcome = c.outcome;
        let mut proposal = c.proposal.map(<[u32]>::to_vec);
        for pr in m.open_proposals(Some(&k.id))? {
            if m.copy_is_gone(&pr, self.file) {
                m.close(&pr, &cps(WITHDRAWN), &cps("evidence:project_file"), None)?;
                continue;
            }
            if m.copy_is_one_part(&pr)? {
                let part = pr.candidates.first().cloned().unwrap_or_default();
                let answer = [cps("join:"), part].concat();
                m.close(&pr, &answer, &cps("rule:subproject_joined"), None)?;
                continue;
            }
            let shown = m.restated(&pr, self.file)?.line;
            if held.insert(shown.clone()) {
                out.push(shown);
            }
            if outcome == SILENT {
                outcome = ASK;
            }
            // `proposal = proposal or pr.id`.
            if proposal.as_ref().is_none_or(|p| p.is_empty()) {
                proposal = Some(pr.id.clone());
            }
        }
        for (id, line) in self.asked_there(m, k, loc, &pid)? {
            out.push(line);
            if outcome == SILENT {
                outcome = ASK;
            }
            if proposal.as_ref().is_none_or(|p| p.is_empty()) {
                proposal = Some(id);
            }
        }
        let witnesses = c.witnesses.map_or_else(Vec::new, |w| {
            w.iter()
                .map(|(p, codes)| {
                    let mut codes = codes.clone();
                    codes.sort();
                    (p.clone(), codes)
                })
                .collect()
        });
        Ok(Resolution {
            outcome: cps(outcome),
            project: Some(caller),
            checkout: Some(k.id.clone()),
            rule: c.rule.to_vec(),
            proposal,
            candidates: c.candidates.to_vec(),
            witnesses,
            chain,
            tenant,
            lines: out,
            rows: Vec::new(),
            remint_token: false,
        })
    }

    /// `_asked_there(k, loc, pid)`: the first-sight questions open on the
    /// other checkouts of `k`'s placeholder, by id, with the line that
    /// names each here.
    fn asked_there(
        &mut self,
        m: &mut Membership<S>,
        k: &Checkout,
        loc: &Location,
        pid: &[u32],
    ) -> Result2<Vec<(PyStr, PyStr)>, S::Error> {
        let p = m.project(pid)?;
        if !p.placeholder() {
            return Ok(Vec::new());
        }
        let others: HashMap<PyStr, Checkout> = m
            .checkouts_of(pid)?
            .into_iter()
            .filter(|c| c.id != k.id)
            .map(|c| (c.id.clone(), c))
            .collect();
        if others.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for pr in m.open_proposals(None)? {
            let Some(c) = pr.checkout.as_ref().and_then(|id| others.get(id)) else {
                continue;
            };
            if pr.kind != cps(FIRST_SIGHT) {
                continue;
            }
            let path = c
                .newest_view()
                .map_or_else(|| c.id.clone(), |v| v.path.clone());
            let shown = m.restatement(&pr, Some(&path), self.file)?;
            let line = line_asked_there(here(loc), &p.name, pid, &pr.id, &path, &shown);
            out.push((pr.id.clone(), line));
        }
        Ok(out)
    }
}

impl<'a, S: MembershipLog> SightRungs<S> for Rungs<'a, S> {
    fn ask(
        &mut self,
        m: &mut Membership<S>,
        loc: &Location,
        ask: Ask<'_>,
    ) -> SightResult<Resolution, S::Error> {
        m.ask(self, loc, ask)
    }

    fn new_project(
        &mut self,
        m: &mut Membership<S>,
        loc: &Location,
        enclosing: &[PyStr],
        tenant: Option<&[u32]>,
        lines: &[PyStr],
        apart: &[PyStr],
    ) -> SightResult<Resolution, S::Error> {
        m.new_project(self, loc, enclosing, tenant, lines, apart)
    }

    fn content_candidates(
        &mut self,
        m: &mut Membership<S>,
        loc: &Location,
        tenant: Option<&[u32]>,
    ) -> SightResult<Vec<PyStr>, S::Error> {
        Ok(m.content_candidates(loc, tenant)?)
    }

    fn observe(
        &mut self,
        m: &mut Membership<S>,
        k: Checkout,
        loc: &Location,
        tenant: Option<&[u32]>,
        first: bool,
        strict: bool,
    ) -> SightResult<(Checkout, Vec<PyStr>), S::Error> {
        let reads = self.reads;
        Ok(m.observe(k, loc, tenant, first, strict, reads, &mut *self.rejoin)?)
    }

    fn caller(
        &mut self,
        m: &mut Membership<S>,
        k: &Checkout,
        loc: &Location,
        call: Call<'_>,
    ) -> SightResult<Resolution, S::Error> {
        Ok(self.caller_at(m, k, loc, call)?)
    }
}

/// `_caller`'s arguments with no proposal, candidates or witnesses.
fn plain<'c>(
    rule: &'c [u32],
    enclosing: &'c [PyStr],
    tenant: Option<&'c [u32]>,
    lines: &'c [PyStr],
) -> Call<'c> {
    Call {
        rule,
        outcome: SILENT,
        enclosing,
        tenant,
        lines,
        proposal: None,
        candidates: &[],
        witnesses: None,
    }
}

impl<S: MembershipLog> Membership<S> {
    /// `resolve(loc, strict=..., declared=...)` (332-395): the ladder for
    /// one location in one store transaction, the views' liveness and the
    /// declared folders read first outside a caller's batch.
    pub fn resolve(
        &mut self,
        r: &mut Resolver<'_, S>,
        loc: &Location,
        strict: bool,
        declared: Option<&mut OrderedMap<PyStr, Option<PyStr>>>,
    ) -> Result<Resolution, ResolveError<S::Error>> {
        self.resolve_by(r, loc, strict, declared, &mut |m, r, loc, strict, kept| {
            m.resolve_ladder(r, loc, strict, kept)
        })
    }

    /// `resolve` with `attempt` as `self._resolve`.
    pub fn resolve_by(
        &mut self,
        r: &mut Resolver<'_, S>,
        loc: &Location,
        strict: bool,
        declared: Option<&mut OrderedMap<PyStr, Option<PyStr>>>,
        attempt: Attempt<'_, S>,
    ) -> Result<Resolution, ResolveError<S::Error>> {
        let outside = !self.store.in_batch();
        self.liveness_held(|m| {
            if outside {
                let Resolver {
                    rungs,
                    remint,
                    planned,
                    prefetch,
                    ..
                } = &mut *r;
                let history = rungs.reads.history;
                let mut beside = |m: &mut Membership<S>| {
                    let plan = m.liveness_plan(loc, history, &mut **remint, &mut **planned);
                    m.prefetch_liveness(&plan)
                };
                (prefetch)(m, loc, &mut beside, declared).map_err(ResolveError::Unread)?;
            }
            let snapshot = (r.declared_snapshot)(m);
            let kept = |folder: &[u32]| snapshot.get(folder).cloned();
            m.ancestry = if outside { Some(BTreeMap::new()) } else { None };
            let got = m.retrying(r, loc, strict, &kept, attempt);
            m.ancestry = None;
            got
        })
    }

    /// `resolve`'s loop: each attempt in `_call`, a `NeedIndependent`
    /// answered by git and the ladder run again where the model can
    /// leave its transaction and the history can ask git.
    fn retrying(
        &mut self,
        r: &mut Resolver<'_, S>,
        loc: &Location,
        strict: bool,
        kept: Declared<'_>,
        attempt: Attempt<'_, S>,
    ) -> Result<Resolution, ResolveError<S::Error>> {
        let mut at = loc.clone();
        loop {
            let mut need: Option<NeedIndependent> = None;
            let got = self.call(|m| {
                at = m.token_now(at.clone(), &mut *r.token_read)?;
                let res = match attempt(m, r, &at, strict, kept) {
                    Ok(res) => res,
                    Err(Sight::Model(e)) => return Err(e),
                    Err(Sight::Need(n)) => {
                        need = Some(n);
                        return Err(Error::Raised(Raised {
                            class: "NeedIndependent",
                            message: NeedIndependent::MESSAGE.into(),
                        }));
                    }
                };
                let res = m.settle_unresolved(&at, &res)?;
                let rows: Vec<String> = m.rows.iter().map(i64::to_string).collect();
                Ok((res, rows, m.remint.is_some()))
            });
            match got {
                Ok((res, rows, remint_token)) => {
                    return Ok(Resolution {
                        rows,
                        remint_token,
                        ..res
                    })
                }
                Err(e) => {
                    let Some(need) = need else {
                        return Err(e.into());
                    };
                    let git = r.rungs.reads.git.filter(|_| self.ancestry.is_some());
                    let Some(git) = git else {
                        return Err(Sight::Need(need).into());
                    };
                    let answer = git.independent(&need.commits)?;
                    if let Some(asked) = self.ancestry.as_mut() {
                        asked.insert(need.commits, answer);
                    }
                }
            }
        }
    }

    /// `_resolve(loc, strict)` (657-719): the rungs in the reference's
    /// order, the enclosing folders' lines first.
    pub fn resolve_ladder(
        &mut self,
        r: &mut Resolver<'_, S>,
        loc: &Location,
        strict: bool,
        declared: Declared<'_>,
    ) -> SightResult<Resolution, S::Error> {
        if loc.state == State::Indeterminate {
            self.event("resolution_indeterminate", where_(loc))?;
            return Ok(Resolution {
                lines: vec![line_unreadable(&loc.cwd, &loc.detail)],
                ..bare(INDETERMINATE, None, "indeterminate")
            });
        }
        let (enclosing, tenant, lines) = self.enclosing(loc)?;
        let tenant = self.filed_tenant(loc, tenant)?;
        let history = r.rungs.reads.history;
        if loc.evicted {
            let (k, how) = self.by_object(loc, history, &mut *r.remint)?;
            if let Some(k) = k {
                let k = self.touch_view(k, loc)?;
                let rule = cps(&format!("object:{how}:file_evicted"));
                let call = plain(&rule, &enclosing, tenant.as_deref(), &lines);
                return r.rungs.caller(self, &k, loc, call);
            }
            self.event("resolution_deferred", where_(loc))?;
            let detail = if loc.detail.is_empty() {
                cps("HEAD")
            } else {
                loc.detail.clone()
            };
            let mut out = lines;
            out.push(line_deferred(here(loc), &detail));
            return Ok(Resolution {
                lines: out,
                ..bare(DEFERRED, None, "deferred:file_evicted")
            });
        }
        let folder = loc.kind == Some(Kind::Folder);
        if loc.state == State::Outside && !folder {
            return Ok(Resolution {
                chain: enclosing,
                tenant,
                lines,
                ..bare(GLOBAL_OUTCOME, Some(GLOBAL), "outside_repository")
            });
        }
        let res = if folder {
            let dir_paths = r.dir_paths;
            let Resolver { rungs, remint, .. } = &mut *r;
            let mut by_object = |m: &mut Self, loc: &Location| {
                m.by_object(loc, history, &mut **remint).map(|(k, _)| k)
            };
            let reads = FolderReads {
                by_object: &mut by_object,
                declared,
            };
            let t = tenant.as_deref();
            self.resolve_folder_in(dir_paths, rungs, loc, &enclosing, t, reads)?
        } else {
            self.resolve_repository(r, loc, &enclosing, tenant.as_deref(), strict)?
        };
        let mut all = lines;
        all.extend(res.lines);
        Ok(Resolution { lines: all, ..res })
    }

    /// `_resolve_repository(loc, enclosing, tenant, strict)` (850-893):
    /// rung two, a folder `git init` turned into a repository, the shared
    /// object store, then first sight.
    pub fn resolve_repository(
        &mut self,
        r: &mut Resolver<'_, S>,
        loc: &Location,
        enclosing: &[PyStr],
        tenant: Option<&[u32]>,
        strict: bool,
    ) -> SightResult<Resolution, S::Error> {
        let history = r.rungs.reads.history;
        let (k, how, first, settled) = self.rung_two(loc, history, &mut *r.remint)?;
        if let Some(k) = k {
            let k = self.touch_view(k, loc)?;
            let k = self.restamped(k, loc, &cps(how))?;
            if let Some(first) = &first {
                self.ask_which(&k, first)?;
            }
            if let Some(settled) = &settled {
                self.retire_into(settled, &k, &cps(HEAL))?;
            }
            let (k, lines) = r.rungs.observe(self, k, loc, tenant, false, strict)?;
            let rule = if how == "birth" {
                cps("object")
            } else {
                cps(&format!("object+{how}"))
            };
            let call = plain(&rule, enclosing, tenant, &lines);
            return r.rungs.caller(self, &k, loc, call);
        }
        if let Some(k) = self.folder_became_repository(loc)? {
            let (k, lines) = r.rungs.observe(self, k, loc, tenant, false, strict)?;
            let rule = cps("rekeyed:F+O");
            let call = plain(&rule, enclosing, tenant, &lines);
            return r.rungs.caller(self, &k, loc, call);
        }
        let (mut base, mut rule) = self.by_common(loc, history, &mut *r.remint)?;
        let mut codes = vec![cps(SHARED)];
        if base.is_none() {
            (base, rule) = (self.main_folder(loc)?, "main_folder:F+O");
            codes = vec![cps(FILE), cps(OBJECT)];
        }
        let pid = match base {
            Some(base) => {
                let pid = self.canon(&base.project)?;
                if codes.contains(&cps(SHARED)) {
                    Some(self.store_project(loc, &pid)?)
                } else {
                    Some(pid)
                }
            }
            None => None,
        };
        if let Some(pid) = pid {
            let rule = cps(rule);
            let k = self.register(loc, &pid, &rule)?;
            let (k, lines) = r.rungs.observe(self, k, loc, tenant, false, strict)?;
            self.event(
                "resolution_joined",
                vec![
                    ("checkout", s(&k.id)),
                    ("project", s(&pid)),
                    (
                        "witnesses",
                        PyValue::List(codes.iter().map(|c| s(c)).collect()),
                    ),
                ],
            )?;
            let witnesses: Witnesses = vec![(pid, codes)];
            let call = Call {
                witnesses: Some(&witnesses),
                ..plain(&rule, enclosing, tenant, &lines)
            };
            return r.rungs.caller(self, &k, loc, call);
        }
        let reads = r.rungs.reads;
        let tenant = self.main_tenant(loc, tenant)?;
        let (res, superseded) = self.first_sight(
            &mut r.rungs,
            loc,
            enclosing,
            tenant.as_deref(),
            strict,
            reads,
        )?;
        if superseded {
            if let Some(kid) = &res.checkout {
                let k = self.checkout(kid)?;
                self.give_token(&k)?;
            }
        }
        Ok(res)
    }
}
