//! The writes made where nothing could be read (decision B6) and the
//! session-held resolution (decision B24), unit mdecl2 of
//! `membership_declare.py` (680-1005): `unresolved_home`,
//! `_register_unresolved`, `_unresolved_at`, `_unresolved_of`,
//! `session_resolution`, `_settle_unresolved` (with `_unresolved_line`),
//! `_answer_unresolved` and `_answer_import`, as methods of
//! [`Membership`].
//!
//! `unresolved_home` and `session_resolution` open their own call;
//! `_settle_unresolved` runs inside `resolve`'s call and the two answers
//! inside the declaration's, so they open none. Every row is written
//! through the model's own writers, so the rows are the reference's byte
//! for byte.

use std::collections::{HashMap, HashSet};

use super::{joined, lit};
use crate::capture::location::Location;
use crate::capture::paths::{inside, norm};
use crate::capture::State;
use crate::events::truthy;
use crate::location_hook::NO_MACHINE;
use crate::location_resolve::RecordHome;
use crate::location_witness::py_eq;
use crate::membership::proposals::{Line, Opening};
use crate::membership::queries::UNRESOLVED_LOCATION;
use crate::membership::vocab::{ASK, DEFERRED, GLOBAL, INDETERMINATE, SILENT};
use crate::membership::{
    column, raise, str_of, Error, Membership, MembershipStore, Query, Result2,
};
use crate::membership_lines::line_unresolved;
use crate::membership_records::outcomes::Declaration;
use crate::membership_records::paths::basename;
use crate::membership_records::records::{
    Checkout, Project, Proposal, View, FOLDER, IMPORT, LEGACY, UNRESOLVED,
};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::caller::Resolution;
use crate::unicode::{cps, to_string};

/// The evidence of the merge a resolving session makes of its own
/// unresolved writes (`_settle_unresolved`, 893-896).
pub const SETTLED_BY_SESSION: &str =
    "written while the path could not be read; the same session resolved it at the next prompt";

fn s(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn opt(v: Option<&[u32]>) -> PyValue {
    v.map_or(PyValue::None, s)
}

fn is(text: &[u32], word: &str) -> bool {
    text.iter().copied().eq(word.chars().map(u32::from))
}

/// `str()` of a path in a message: a lone surrogate is replaced (T3, the
/// text reaches no stored value and no tool's answer).
fn lossy(text: &[u32]) -> String {
    to_string(text).unwrap_or_else(|| {
        text.iter()
            .map(|&c| char::from_u32(c).unwrap_or('\u{fffd}'))
            .collect()
    })
}

/// `except (classes...)`: the raise of a listed class is None, anything
/// else passes through.
fn caught<T, E>(got: Result2<T, E>, classes: &[&str]) -> Result2<Option<T>, E> {
    match got {
        Ok(v) => Ok(Some(v)),
        Err(Error::Raised(r)) if classes.contains(&r.class) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `list(dict.fromkeys(ids))`: each id once, where it was first seen.
fn first_seen(ids: impl IntoIterator<Item = PyStr>) -> Vec<PyStr> {
    let mut seen: HashSet<PyStr> = HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// `f"unresolved:{state}"`.
fn unresolved_rule(state: &str) -> PyStr {
    cps(&format!("unresolved:{state}"))
}

impl<S: MembershipStore> Membership<S> {
    /// `unresolved_home(loc, *, session)` (680-710): the provisional home
    /// of a write where the location was unreadable or evicted;
    /// ValueError, before any call, for a location that was read.
    pub fn unresolved_home(
        &mut self,
        loc: &Location,
        session: Option<&[u32]>,
    ) -> Result2<RecordHome, S::Error> {
        let state = if loc.state == State::Indeterminate {
            INDETERMINATE
        } else if loc.evicted {
            DEFERRED
        } else {
            return raise(
                "ValueError",
                format!(
                    "{} was read: a write there takes its resolution's home",
                    lossy(&loc.cwd)
                ),
            );
        };
        let who: Option<PyStr> = session.map(<[u32]>::to_vec).or_else(|| loc.session.clone());
        let k = self.call(|m| match m.unresolved_at(&loc.machine, &loc.cwd)? {
            None => {
                let p = m.mint_project(
                    &basename(&loc.cwd),
                    &cps(UNRESOLVED_LOCATION),
                    Some(cps(state)),
                    None,
                    None,
                    false,
                    false,
                )?;
                m.register_unresolved(loc, &p.id, state, who.as_deref())
            }
            Some(k) => match &who {
                Some(w) if !k.sessions.contains(w) => {
                    let mut sessions = k.sessions.clone();
                    sessions.push(w.clone());
                    m.put_checkout(Checkout { sessions, ..k })
                }
                _ => Ok(k),
            },
        })?;
        Ok(RecordHome {
            project: k.project,
            checkout: Some(k.id),
            rule: unresolved_rule(state),
        })
    }

    /// `_register_unresolved(loc, project_id, state, session)` (713-761):
    /// the checkout id before the view's number, then the checkout of
    /// kind `unresolved`, its one view and `checkout_registered`.
    pub fn register_unresolved(
        &mut self,
        loc: &Location,
        project_id: &[u32],
        state: &str,
        session: Option<&[u32]>,
    ) -> Result2<Checkout, S::Error> {
        let kid = self
            .store
            .next_membership_id("checkouts", "K")
            .map_err(Error::Store)?;
        let stamp = self.stamp()?;
        let path = norm(&loc.cwd);
        let order = self
            .store
            .next_membership_number("checkout_views", "seen_order")
            .map_err(Error::Store)?;
        let view = View {
            checkout: kid.clone(),
            machine: loc.machine.clone(),
            path,
            first_seen: stamp.clone(),
            last_seen: stamp.clone(),
            order,
        };
        let k = Checkout {
            id: kid.clone(),
            project: project_id.to_vec(),
            machine: loc.machine.clone(),
            kind: cps(UNRESOLVED),
            object_key: None,
            common_object_key: None,
            git_dir: None,
            token: None,
            token_status: cps("n/a"),
            stamps: Vec::new(),
            last_head: None,
            branch: None,
            remotes: Vec::new(),
            manifest: None,
            legacy: false,
            retired: false,
            registered: stamp,
            views: vec![view.clone()],
            sessions: session.map(<[u32]>::to_vec).into_iter().collect(),
            replaced_by: None,
            ticks: None,
        };
        let k = self.put_checkout(k)?;
        self.put_view(&view)?;
        self.event(
            "checkout_registered",
            vec![
                ("checkout", s(&kid)),
                ("project", s(project_id)),
                ("path", s(&view.path)),
                ("machine", s(&loc.machine)),
                ("checkout_kind", PyValue::str(UNRESOLVED)),
                ("rule", s(&unresolved_rule(state))),
                ("token", PyValue::str("n/a")),
                ("session", opt(session)),
                ("detail", s(&loc.detail)),
            ],
        )?;
        Ok(k)
    }

    /// The unsettled `unresolved` checkouts whose views the query reads,
    /// each read by `str()` of its `checkout` column, in the views' order.
    fn unsettled_viewed(&self, where_: Vec<(PyStr, PyValue)>) -> Result2<Vec<Checkout>, S::Error> {
        let views = self.read(
            "checkout_views",
            &Query {
                where_: Some(where_),
                ..Query::default()
            },
        )?;
        let mut out = Vec::new();
        for v in views {
            let k = self.checkout(&str_of(column(&v, "checkout")?)?)?;
            if is(&k.kind, UNRESOLVED) && k.replaced_by.is_none() {
                out.push(k);
            }
        }
        Ok(out)
    }

    /// `_unresolved_at(machine, path)` (764-776): the newest by
    /// `registered`, the first of equal stamps.
    pub fn unresolved_at(
        &self,
        machine: &[u32],
        path: &[u32],
    ) -> Result2<Option<Checkout>, S::Error> {
        let found = self.unsettled_viewed(vec![
            (cps("machine"), s(machine)),
            (cps("path"), s(&norm(path))),
        ])?;
        let mut best: Option<Checkout> = None;
        for k in found {
            if best.as_ref().is_none_or(|b| k.registered > b.registered) {
                best = Some(k);
            }
        }
        Ok(best)
    }

    /// `location._seen_as(model, folder, repository)`: whether
    /// `folder` is where this machine last saw a checkout, a repository's
    /// or else a folder project's.
    pub fn seen_as(&self, folder: &[u32], repository: bool) -> Result2<bool, S::Error> {
        let views = self.read(
            "checkout_views",
            &Query {
                where_: Some(vec![
                    (cps("machine"), s(&self.machine)),
                    (cps("path"), s(&norm(folder))),
                ]),
                ..Query::default()
            },
        )?;
        let mut seen = false;
        for view in &views {
            let k = self.checkout(&str_of(column(view, "checkout")?)?)?;
            if k.views_on(&self.machine)
                .last()
                .is_none_or(|v| v.path != norm(folder))
            {
                continue; // moved on since
            }
            seen |= if repository {
                !is(&k.kind, FOLDER) && !is(&k.kind, UNRESOLVED)
            } else {
                is(&k.kind, FOLDER)
            };
        }
        Ok(seen)
    }

    /// `_unresolved_of(session, path)` (779-791): on any machine, those
    /// `session` wrote at.
    pub fn unresolved_of(&self, session: &[u32], path: &[u32]) -> Result2<Vec<Checkout>, S::Error> {
        let found = self.unsettled_viewed(vec![(cps("path"), s(&norm(path)))])?;
        Ok(found
            .into_iter()
            .filter(|k| k.sessions.iter().any(|x| x == session))
            .collect())
    }

    /// `session_resolution(loc, prior, at)` (794-847): the resolution of
    /// the session's checkout for an unreadable location it holds, or
    /// None.
    pub fn session_resolution(
        &mut self,
        loc: &Location,
        prior: &Resolution,
        at: &[u32],
    ) -> Result2<Option<Resolution>, S::Error> {
        if loc.state != State::Indeterminate {
            return Ok(None);
        }
        let (Some(session), Some(kid)) = (&loc.session, &prior.checkout) else {
            return Ok(None);
        };
        let Some(hooked_project) = prior.project.as_ref().filter(|p| !is(p, GLOBAL)) else {
            return Ok(None);
        };
        self.call(|m| {
            let Some(k) = caught(m.checkout(kid), &["KeyError"])? else {
                return Ok(None);
            };
            let held = k
                .views_on(&k.machine)
                .iter()
                .any(|v| inside(&loc.cwd, &v.path));
            if is(&k.kind, UNRESOLVED) || !held {
                return Ok(None);
            }
            let mut hooked = Vec::with_capacity(prior.chain.len());
            for c in &prior.chain {
                hooked.push(m.canon(c)?);
            }
            let (project, chain) = if inside(&loc.cwd, at) {
                let project = m.canon(hooked_project)?;
                let chain = first_seen(std::iter::once(project.clone()).chain(hooked));
                (project, chain)
            } else {
                let project = m.canon(&k.project)?;
                let own = m.chain_of(Some(&project))?;
                let skip = m.chain_of(Some(hooked_project))?.len();
                let around = hooked.get(skip..).unwrap_or(&[]).to_vec();
                (project, first_seen(own.into_iter().chain(around)))
            };
            let mut tenant = prior.tenant.clone();
            for c in &chain {
                if m.project(c)?.boundary {
                    tenant = Some(c.clone());
                    break;
                }
            }
            m.event(
                "resolution_session",
                vec![
                    ("checkout", s(&k.id)),
                    ("project", s(&project)),
                    ("session", s(session)),
                    ("path", s(&loc.cwd)),
                ],
            )?;
            Ok(Some(Resolution {
                outcome: cps(SILENT),
                project: Some(project),
                checkout: Some(k.id),
                rule: cps("session_resolved"),
                proposal: None,
                candidates: Vec::new(),
                witnesses: Vec::new(),
                chain,
                tenant,
                lines: Vec::new(),
                rows: m.rows.iter().map(i64::to_string).collect(),
                remint_token: false,
            }))
        })
    }

    /// `_settle_unresolved(loc, res)` (850-924): the unresolved checkouts
    /// at the resolution's cwd or root merged (the same session, or the
    /// same project) or asked about with a `legacy` question.
    pub fn settle_unresolved(
        &mut self,
        loc: &Location,
        res: &Resolution,
    ) -> Result2<Resolution, S::Error> {
        let Some(kid) = &res.checkout else {
            return Ok(res.clone());
        };
        let mut paths = vec![norm(&loc.cwd)];
        if let Some(root) = loc.root.as_ref().filter(|r| !r.is_empty()) {
            paths.push(norm(root));
        }
        paths.sort();
        paths.dedup();
        let machines = first_seen([loc.machine.clone(), cps(NO_MACHINE)]);
        // `found[u.id] = u` replaces in place; `setdefault` only adds.
        let mut found: Vec<Checkout> = Vec::new();
        let mut at: HashMap<PyStr, usize> = HashMap::new();
        for path in &paths {
            for machine in &machines {
                if let Some(u) = self.unresolved_at(machine, path)? {
                    match at.get(&u.id) {
                        Some(&i) => found[i] = u,
                        None => {
                            at.insert(u.id.clone(), found.len());
                            found.push(u);
                        }
                    }
                }
            }
            if let Some(session) = &loc.session {
                for u in self.unresolved_of(session, path)? {
                    if !at.contains_key(&u.id) {
                        at.insert(u.id.clone(), found.len());
                        found.push(u);
                    }
                }
            }
        }
        if found.is_empty() {
            return Ok(res.clone());
        }
        let k = self.checkout(kid)?;
        let target = self.canon(&k.project)?;
        let mut lines = res.lines.clone();
        let (mut outcome, mut proposal) = (res.outcome.clone(), res.proposal.clone());
        for u in found {
            let mine = self.canon(&u.project)?;
            let same_session = loc.session.as_ref().is_some_and(|x| u.sessions.contains(x));
            if mine == target || same_session {
                self.merge_in(&mine, &target, &cps(SETTLED_BY_SESSION))?;
                self.put_checkout(Checkout {
                    replaced_by: Some(k.id.clone()),
                    ..u
                })?;
                continue;
            }
            let (memories, episodes) = self.record_counts(&mine)?;
            if memories + episodes == 0 {
                continue;
            }
            let opened: Vec<PyStr> = self
                .open_proposals(Some(&k.id))?
                .into_iter()
                .map(|x| x.id)
                .collect();
            let path = u
                .newest_view()
                .map_or_else(|| loc.cwd.clone(), |v| v.path.clone());
            let pr =
                self.open_unresolved(&k.id, &u, &mine, &target, &path, (memories, episodes))?;
            // A legacy question is restated through `_written_afresh`;
            // `_restatement` reads the project file only for a first
            // sight with no `at`, so the file reader is never asked here.
            let shown = self.restated(&pr, &|_: &[u32]| Ok(None))?.line;
            if !opened.contains(&pr.id) && !lines.contains(&shown) {
                lines.push(shown);
                if is(&outcome, SILENT) {
                    outcome = cps(ASK);
                }
                if proposal.as_ref().is_none_or(Vec::is_empty) {
                    proposal = Some(pr.id.clone());
                }
            }
        }
        Ok(Resolution {
            lines,
            outcome,
            proposal,
            ..res.clone()
        })
    }

    /// `_open_proposal(...)` of the B6 question (897-916) with
    /// `_unresolved_line` (927-937) as its line. The line reads the
    /// target's name only when a new question is minted, after its id:
    /// the name is read first and kept, and where that read failed the
    /// open questions are read as `_open_proposal` reads them, a match
    /// returned, else the id minted and the read's error raised.
    fn open_unresolved(
        &mut self,
        kid: &[u32],
        u: &Checkout,
        mine: &[u32],
        target: &[u32],
        path: &[u32],
        (memories, episodes): (i64, i64),
    ) -> Result2<Proposal, S::Error> {
        let name = match self.project(target) {
            Ok(p) => p.name,
            Err(e) => {
                for existing in self.open_proposals(Some(kid))? {
                    let had = existing.evidence.get("unresolved_project");
                    if is(&existing.kind, LEGACY) && py_eq(had.unwrap_or(&PyValue::None), &s(mine))
                    {
                        return Ok(existing);
                    }
                }
                self.store
                    .next_membership_id("proposals", "Q")
                    .map_err(Error::Store)?;
                return Err(e);
            }
        };
        let int = |n: i64| PyValue::int(i128::from(n));
        let evidence = vec![
            (PyValue::str("unresolved_project"), s(mine)),
            (PyValue::str("unresolved_checkout"), s(&u.id)),
            (PyValue::str("path"), s(path)),
            (PyValue::str("memories"), int(memories)),
            (PyValue::str("episodes"), int(episodes)),
            (
                PyValue::str("sessions"),
                PyValue::List(u.sessions.iter().map(|x| s(x)).collect()),
            ),
        ];
        let line = |q: &[u32]| line_unresolved(path, memories, episodes, &name, target, Some(q));
        let o = Opening {
            checkout: Some(kid.to_vec()),
            kind: cps(LEGACY),
            candidates: vec![target.to_vec()],
            evidence,
            reason: cps(UNRESOLVED_LOCATION),
            line: Line::Of(&line),
            distinct: Some(cps("unresolved_project")),
        };
        self.open_proposal_with(&o, None)
    }

    /// `_answer_unresolved(pr, k, decl, by, *, join)` (940-968): `join`
    /// merges the writes' project into the one named (the checkout's by
    /// default), `new` makes it a project of its own; the unresolved
    /// checkout is settled and the question closed.
    pub fn answer_unresolved(
        &mut self,
        pr: &Proposal,
        k: &Checkout,
        decl: &Declaration,
        by: &[u32],
        join: bool,
    ) -> Result2<PyStr, S::Error> {
        let unresolved = self.canon(&str_of(column(&pr.evidence, "unresolved_project")?)?)?;
        let (answer, result) = if join {
            let named = decl
                .target
                .as_ref()
                .filter(|t| !t.is_empty())
                .unwrap_or(&k.project);
            let target = self.canon(named)?;
            self.merge_in(&unresolved, &target, by)?;
            (joined(&[&lit("join:"), &target]), target)
        } else {
            let p = self.project(&unresolved)?;
            let name = decl
                .name
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| p.name.clone());
            self.put_project(Project {
                provisional: None,
                name,
                ..p
            })?;
            (lit("new"), unresolved)
        };
        // Records that name no folder have no checkout.
        let kid = column(&pr.evidence, "unresolved_checkout")?;
        if *kid != PyValue::None {
            let u = self.checkout(&str_of(kid)?)?;
            if u.replaced_by.is_none() {
                self.put_checkout(Checkout {
                    replaced_by: Some(k.id.clone()),
                    ..u
                })?;
            }
        }
        self.close(pr, &answer, by, decl.said.as_deref())?;
        Ok(result)
    }

    /// `_answer_import(pr, k, decl, by, *, join)` (971-1005): `join`
    /// merges the imported project into the one named (the checkout's
    /// when none is, or when the imported one is named); `new` keeps it
    /// apart. The other open import questions about the same imported
    /// project close with the same answer.
    pub fn answer_import(
        &mut self,
        pr: &Proposal,
        k: &Checkout,
        decl: &Declaration,
        by: &[u32],
        join: bool,
    ) -> Result2<PyStr, S::Error> {
        let imported_id = match pr.evidence.get("imported_project") {
            Some(v) if truthy(v) => str_of(v)?,
            _ => PyStr::new(),
        };
        let imported = self.canon(&imported_id)?;
        let mine = self.canon(&k.project)?;
        let (answer, result) = if join {
            let mut target = match decl.target.as_ref().filter(|t| !t.is_empty()) {
                Some(t) => self.canon(t)?,
                None => mine.clone(),
            };
            if target == imported {
                target = mine;
            }
            let evidence = joined(&[by, &lit(": import question "), &pr.id]);
            self.merge_in(&imported, &target, &evidence)?;
            // The file that says so may be read first in a folder further in.
            if let Some(PyValue::List(files)) = pr.evidence.get("file_ids") {
                for file in files {
                    let file = str_of(file)?;
                    if self.file_binding_read(&file)?.is_none() {
                        let evidence = joined(&[&lit("import question "), &pr.id]);
                        self.bind_file(&file, &target, &evidence, false, None, None)?;
                    }
                }
            }
            (joined(&[&lit("join:"), &target]), target)
        } else {
            let p = self.project(&imported)?;
            if p.provisional.is_some() {
                self.put_project(Project {
                    provisional: None,
                    ..p
                })?;
            }
            (lit("new"), mine)
        };
        self.close(pr, &answer, by, None)?;
        let again = joined(&[by, &lit(" (question "), &pr.id, &lit(")")]);
        let wanted = s(&imported_id);
        for other in self.open_proposals(None)? {
            if is(&other.kind, IMPORT)
                && py_eq(
                    other
                        .evidence
                        .get("imported_project")
                        .unwrap_or(&PyValue::None),
                    &wanted,
                )
            {
                self.close(&other, &answer, &again, None)?;
            }
        }
        Ok(result)
    }
}
