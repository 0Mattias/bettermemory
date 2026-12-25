//! Export and import of the model (`membership_portable.py`, design 8.7,
//! E27). [`Membership::portable_identity`] and
//! [`Membership::export_document`] describe this store's projects as
//! another store can recognise them. [`Membership::import_identity`] maps
//! an imported identity to a local project, the one place an import decides
//! membership, and opens an `import` question (L10) where the evidence falls
//! short. [`Membership::import_home`] homes an imported record by that.
//!
//! `Store.membership_store_id` is not on [`MembershipStore`]:
//! `export_document` is given it.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

use super::proposals::{Line, Opening};
use super::shared_heal::{log_each, MembershipLog};
use super::vocab::GLOBAL;
use super::{column, raise, str_of, Membership, MembershipStore, Query, Result2};
use crate::json;
use crate::log::LogRow;
use crate::membership_lines::{line_import, ImportCandidate};
use crate::membership_records::identity::{
    ImportedProject, PortableIdentity, EXPORT_WITNESSES, IMPORT_CONTRADICTION, IMPORT_ONE_WITNESS,
    IMPORT_SEVERAL,
};
use crate::membership_records::records::{Checkout, Project, Proposal, FIRST_SIGHT, IMPORT};
use crate::membership_rows::proposal_from;
use crate::pyvalue::{repr_str, PyError, PyStr, PyValue};
use crate::store::caller::UNRESOLVED_STATES;
use crate::store::projects::{is_sync_name, told_elsewhere, waits_as};
use crate::unicode::{cps, lower, to_string, upper};

/// The witness codes an import weighs, in code point order.
const F: &str = "F";
const H: &str = "H";
const R: &str = "R";

fn s(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn opt(v: Option<&[u32]>) -> PyValue {
    v.map_or(PyValue::None, s)
}

fn strs(v: &[PyStr]) -> PyValue {
    PyValue::List(v.iter().map(|one| s(one)).collect())
}

fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        items
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

fn is(id: &[u32], what: &str) -> bool {
    id.iter().copied().eq(what.chars().map(u32::from))
}

fn within(column: &str, values: impl IntoIterator<Item = PyStr>) -> Query {
    let values = values.into_iter().map(PyValue::Str).collect();
    Query {
        column_in: Some((cps(column), values)),
        ..Query::default()
    }
}

/// The texts that a row of the log says under `names`.
fn fields_of<const N: usize>(row: &LogRow, names: [&str; N]) -> [Option<PyStr>; N] {
    let payload = json::loads(&cps(&row.payload)).ok();
    names.map(|name| match payload.as_ref()?.get(name) {
        Some(PyValue::Str(text)) => Some(text.clone()),
        _ => None,
    })
}

/// What the local projects show of an imported identity: the witness codes
/// of each, in the order they were found.
#[derive(Default)]
struct Shown(Vec<(PyStr, BTreeSet<&'static str>)>);

impl Shown {
    fn add(&mut self, project: PyStr, code: &'static str) {
        match self.0.iter_mut().find(|(known, _)| *known == project) {
            Some((_, codes)) => {
                codes.insert(code);
            }
            None => self.0.push((project, BTreeSet::from([code]))),
        }
    }

    /// The projects that show all of `codes`, by id.
    fn with(&self, codes: &[&str]) -> Vec<PyStr> {
        let all = self
            .0
            .iter()
            .filter(|(_, has)| codes.iter().all(|code| has.contains(code)));
        let mut out: Vec<PyStr> = all.map(|(id, _)| id.clone()).collect();
        out.sort();
        out
    }
}

/// The projects placed in a document so far.
#[derive(Default)]
struct Placed {
    position: BTreeMap<PyStr, usize>,
    projects: Vec<(PyStr, PortableIdentity)>,
}

/// What [`Membership::exported`] answers.
#[derive(Clone, Debug, Default)]
pub struct Exported {
    /// Each project by its id here, parents first.
    pub projects: Vec<(PyStr, PortableIdentity)>,
    /// The position of the boundary around each project, where it is in one
    /// and is none itself. Only [`Membership::exported_with_walls`] says it.
    pub walls: Vec<Option<usize>>,
    pub homes: Vec<ExportedHome>,
}

/// Where a record of this store is.
#[derive(Clone, Debug)]
pub struct ExportedHome {
    pub record: PyStr,
    pub kind: PyStr,
    /// The position of its project, or None for global.
    pub project: Option<usize>,
}

/// What tells a project from those that show the same, and that the owner
/// said are others: a fork and what it was forked from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Apart {
    /// The remotes that it shows and none of the others does.
    pub alone: Vec<PyStr>,
    /// Those that one of the others shows and it does not.
    pub beside: Vec<PyStr>,
}

impl Apart {
    /// Does nothing tell it from the others?
    fn is_untold(&self) -> bool {
        self.alone.is_empty() && self.beside.is_empty()
    }

    /// Can a project that shows `remotes` be this one, and none of the others?
    fn takes(&self, remotes: &[PyStr]) -> bool {
        let shows = |some: &[PyStr]| some.iter().any(|one| remotes.contains(one));
        !self.is_untold() && !shows(&self.beside) && (self.alone.is_empty() || shows(&self.alone))
    }
}

/// Where a project that comes from another store stands there.
#[derive(Clone, Copy, Debug, Default)]
pub struct Around<'a> {
    /// The project here that it is in.
    pub parent: Option<&'a [u32]>,
    /// The boundary here that it is in, or None for its parent's.
    pub wall: Option<&'a [u32]>,
    /// The owner said there that it is another one than some that show the
    /// same commits and remotes, and this is what tells it from those.
    pub apart: Option<&'a Apart>,
    /// Is a boundary here whose parent is gone in none? The reference refuses
    /// the import then, but it is no reason to stop a sync.
    pub skips_gone: bool,
    /// The caller looked for it here: what shows the same is asked about, and
    /// not taken for it. The id in its file is left to what the owner has here.
    pub is_asked: bool,
    /// What waited here is not looked for, only what it waited for.
    pub has_come: bool,
}

/// What [`Membership::import_identity`] was told of the source.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    /// The import's name, as a line gives it.
    pub source: &'a [u32],
    /// The store it came from.
    pub store: Option<&'a [u32]>,
}

impl<S: MembershipStore> Membership<S> {
    /// `portable_identity(project_id, parent=)`: its bound file ids, the
    /// oldest and newest halves of its witness commits by arrival, its
    /// remote keys other than `local:` ones, with the projects merged into
    /// it. `parent` is the position of its parent in the document.
    pub fn portable_identity(
        &mut self,
        project_id: &[u32],
        parent: Option<usize>,
    ) -> Result2<PortableIdentity, S::Error> {
        let pid = self.canon(project_id)?;
        let p = self.project(&pid)?;
        let members = self.members(&pid)?;
        let mut files = BTreeSet::new();
        for r in self.read("project_files", &within("project", members))? {
            files.insert(str_of(column(&r, "file_id")?)?);
        }
        let mut seen = BTreeSet::new();
        let mut order = self.witness_commits(Some(&pid))?;
        order.retain(|commit| seen.insert(commit.clone()));
        let half = EXPORT_WITNESSES / 2;
        let oldest = order.len().min(half);
        // The newest half less what the oldest has.
        let newest = order.len().saturating_sub(half).max(oldest);
        let mut kept = order[..oldest].to_vec();
        kept.extend_from_slice(&order[newest..]);
        let local = cps("local:");
        let remotes = self.remotes_of(&pid)?;
        Ok(PortableIdentity {
            name: p.name,
            file_ids: files.into_iter().collect(),
            witnesses: kept,
            remotes: remotes
                .into_iter()
                .filter(|key| !key.starts_with(&local))
                .collect(),
            folder: p.folder,
            boundary: p.boundary,
            parent: parent.map(|at| at.to_string()),
        })
    }

    /// `place(pid, seen)`, `export_document`'s: the position of a project in
    /// the document, its parents placed before it.
    fn place(&mut self, pid: &[u32], placed: &mut Placed) -> Result2<usize, S::Error> {
        // The chain up to a project that is placed, has no parent here, or
        // would close a circle: the reference's recursion written out.
        let mut chain: Vec<PyStr> = vec![pid.to_vec()];
        let mut at = None;
        loop {
            let last = chain.last().expect("one at least").clone();
            if let Some(known) = placed.position.get(&last) {
                at = Some(*known);
                chain.pop();
                break;
            }
            let parent = self.project(&last)?.parent;
            let Some(parent) = self.canonical(parent.as_deref())? else {
                break;
            };
            // The reference has `last` itself in `seen` only below it.
            let below = &chain[..chain.len() - 1];
            if self.all_projects()?.get(&parent).is_none() || below.contains(&parent) {
                break;
            }
            chain.push(parent);
        }
        while let Some(one) = chain.pop() {
            // A project that is its own parent was placed just now.
            let position = placed.projects.len();
            placed.position.insert(one.clone(), position);
            let identity = self.portable_identity(&one, at)?;
            placed.projects.push((one, identity));
            at = Some(position);
        }
        Ok(at.expect("the project is placed"))
    }

    /// `export_document(record_ids)`: this store's id, the portable identity
    /// of every project, or of those of `record_ids` and the parents on
    /// their chains (parents first), and each record's home by its project's
    /// position there, None for global.
    pub fn export_document(
        &mut self,
        store_id: &[u32],
        record_ids: Option<&[PyStr]>,
    ) -> Result2<PyValue, S::Error> {
        let out = self.exported(record_ids)?;
        let homes = out.homes.into_iter().map(|home| {
            let at = home.project.map(|at| PyValue::int(at as i128));
            let said = vec![
                ("kind", PyValue::Str(home.kind)),
                ("project", at.unwrap_or(PyValue::None)),
            ];
            (PyValue::Str(home.record), dict(said))
        });
        let projects = out.projects.iter().map(|(_, identity)| identity.to_json());
        Ok(dict(vec![
            ("store_id", s(store_id)),
            ("projects", PyValue::List(projects.collect())),
            ("homes", PyValue::Dict(homes.collect())),
        ]))
    }

    /// What [`Membership::export_document`] says, with the id each project
    /// has here.
    pub fn exported(&mut self, record_ids: Option<&[PyStr]>) -> Result2<Exported, S::Error> {
        self.exported_in(record_ids, false)
    }

    /// The same for `record_ids`, with the boundary around each project. It
    /// is placed before what is in it, as a repository in a workspace has no
    /// parent to say so.
    pub fn exported_with_walls(&mut self, record_ids: &[PyStr]) -> Result2<Exported, S::Error> {
        let mut out = self.exported_in(Some(record_ids), true)?;
        for at in 0..out.projects.len() {
            let wall = self.wall_of(&out.projects[at].0)?;
            let place = wall.and_then(|wall| out.projects.iter().position(|(id, _)| *id == wall));
            out.walls.push(place.filter(|place| *place < at));
        }
        Ok(out)
    }

    /// The boundary that `project_id` is in, where it is none itself.
    fn wall_of(&mut self, project_id: &[u32]) -> Result2<Option<PyStr>, S::Error> {
        let known = self.project(project_id)?;
        if known.boundary {
            return Ok(None);
        }
        let Some(wall) = self.standing(known.tenant.as_deref())? else {
            return Ok(None);
        };
        Ok(self.project(&wall)?.boundary.then_some(wall))
    }

    /// The project that `project_id` is by now. None where a row names one
    /// that is not there: that is no reason to send nothing.
    fn standing(&mut self, project_id: Option<&[u32]>) -> Result2<Option<PyStr>, S::Error> {
        let id = self.canonical(project_id)?;
        let all = self.all_projects()?;
        Ok(id.filter(|id| all.get(id).is_some()))
    }

    /// The boundaries around `project_id`, and around those it is in, the
    /// outermost first.
    fn walls_around(&mut self, project_id: &[u32]) -> Result2<Vec<PyStr>, S::Error> {
        let mut all = vec![project_id.to_vec()];
        let mut at = 0;
        while let Some(one) = all.get(at).cloned() {
            at += 1;
            let known = self.project(&one)?;
            for next in [self.wall_of(&one)?, self.standing(known.parent.as_deref())?] {
                all.extend(next.filter(|next| !all.contains(next)));
            }
        }
        let mut walls = Vec::new();
        for one in all.into_iter().skip(1).rev() {
            if self.project(&one)?.boundary {
                walls.push(one);
            }
        }
        Ok(walls)
    }

    fn exported_in(
        &mut self,
        record_ids: Option<&[PyStr]>,
        with_walls: bool,
    ) -> Result2<Exported, S::Error> {
        self.forget_projects();
        self.all_projects()?;
        let (rows, wanted) = match record_ids {
            None => {
                let rows = self.read("homes", &Query::default())?;
                let all = self.projects()?.into_iter().map(|p| p.id).collect();
                (rows, all)
            }
            Some(ids) => {
                let ids: BTreeSet<PyStr> = ids.iter().cloned().collect();
                let rows = self.read("homes", &within("record_id", ids))?;
                let mut wanted = BTreeSet::new();
                for r in &rows {
                    let project = str_of(column(r, "project")?)?;
                    if !is(&project, GLOBAL) && self.all_projects()?.get(&project).is_some() {
                        wanted.insert(self.canon(&project)?);
                    }
                }
                (rows, wanted.into_iter().collect::<Vec<PyStr>>())
            }
        };
        let mut placed = Placed::default();
        for pid in wanted {
            let pid = self.canon(&pid)?;
            if with_walls {
                for wall in self.walls_around(&pid)? {
                    self.place(&wall, &mut placed)?;
                }
            }
            self.place(&pid, &mut placed)?;
        }
        let mut named = Vec::with_capacity(rows.len());
        for r in &rows {
            named.push((str_of(column(r, "record_id")?)?, r));
        }
        named.sort_by(|a, b| a.0.cmp(&b.0));
        let mut homes: Vec<ExportedHome> = Vec::new();
        for (record, r) in named {
            let recorded = str_of(column(r, "project")?)?;
            let is_global = is(&recorded, GLOBAL);
            if !is_global && self.all_projects()?.get(&recorded).is_none() {
                continue;
            }
            let kind = str_of(column(r, "kind")?)?;
            let project = if is_global {
                None
            } else {
                let pid = self.canon(&recorded)?;
                Some(self.place(&pid, &mut placed)?)
            };
            let home = ExportedHome {
                record,
                kind,
                project,
            };
            // A dict's: a key written twice stays where it was.
            match homes.last_mut() {
                Some(last) if last.record == home.record => *last = home,
                _ => homes.push(home),
            }
        }
        Ok(Exported {
            projects: placed.projects,
            walls: Vec::new(),
            homes,
        })
    }

    /// `_evidence_checkout(project_id)`: the checkout an `import` question
    /// about the project is asked in. One of this machine's that is live
    /// comes first, then this machine's, then the others, retired ones last.
    fn evidence_checkout(&mut self, project_id: &[u32]) -> Result2<Option<Checkout>, S::Error> {
        let mut ranked = Vec::new();
        for k in self.checkouts_of(project_id)? {
            let away = k.machine != self.machine;
            let dead = away || self.live_view(&k).is_none();
            ranked.push(((k.retired, away, dead, k.id.clone()), k));
        }
        let first = ranked.into_iter().min_by(|a, b| a.0.cmp(&b.0));
        Ok(first.map(|(_, k)| k))
    }

    /// `import_home(record_id, kind, imported, source=, source_store=)`: a
    /// home for a record of this store that has none, by its imported
    /// identity's mapping, or global where that is None. Whether one was
    /// written.
    pub fn import_home(
        &mut self,
        record_id: &[u32],
        kind: &[u32],
        imported: Option<&ImportedProject>,
        from: Source<'_>,
    ) -> Result2<bool, S::Error> {
        if !is(kind, "memory") && !is(kind, "episode") {
            let shown = to_string(&repr_str(kind)).unwrap_or_default();
            return raise(
                "ValueError",
                format!("a home is a memory's or an episode's, not {shown}"),
            );
        }
        self.call(|m| {
            let query = Query {
                where_: Some(vec![(cps("record_id"), s(record_id))]),
                ..Query::default()
            };
            if !m.read("homes", &query)?.is_empty() {
                return Ok(false);
            }
            let (project, rule) = match imported {
                None => (cps(GLOBAL), cps("import:global")),
                Some(imported) => (m.canon(&imported.project)?, imported.rule.clone()),
            };
            let decided = m.stamp()?;
            m.put(
                "home",
                &dict(vec![
                    ("record_id", s(record_id)),
                    ("kind", s(kind)),
                    ("project", s(&project)),
                    ("checkout", PyValue::None),
                    ("rule", s(&rule)),
                    ("decided", PyValue::Str(decided)),
                ]),
            )?;
            m.event(
                "import_homed",
                vec![
                    ("record", s(record_id)),
                    ("kind", s(kind)),
                    ("project", s(&project)),
                    ("rule", s(&rule)),
                    ("source", s(from.source)),
                    ("source_store", opt(from.store)),
                ],
            )?;
            Ok(true)
        })
    }
}

/// What [`Membership::joined`] answers.
pub type Joined = (Option<ImportedProject>, Vec<PyStr>);

/// What each project shows of an identity, the one it is, and why it is none.
type Judged = (
    Vec<(PyStr, Vec<PyStr>)>,
    Option<ImportedProject>,
    &'static str,
);

impl<S: MembershipLog> Membership<S> {
    /// `_imported_before(marker)`: the project an earlier import minted
    /// under `marker`, merges followed.
    fn imported_before(&mut self, marker: &[u32]) -> Result2<Vec<PyStr>, S::Error> {
        let store = std::rc::Rc::clone(&self.store);
        let mut found = Vec::new();
        log_each(&*store, Some(&["project_minted"]), None, |row| {
            let payload = match json::loads(&cps(&row.payload)) {
                Ok(payload) => payload,
                Err(PyError::ValueError) => return Ok(ControlFlow::Continue(())),
                Err(e) => return raise("RecursionError", format!("{e:?}")),
            };
            if matches!(payload.get("reason"), Some(PyValue::Str(reason)) if reason == marker) {
                found.push(str_of(payload.get("project").unwrap_or(&PyValue::None))?);
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(found)
    }

    /// `import_identity(identity, source=, source_store=, parent=)` (T16).
    /// A file id bound here to one project maps there (F), unless the
    /// identity's commits are another project's and none of that one's.
    /// Else history and a remote together map to the one project that shows
    /// both (H+R). Both are silent. One witness, several projects or that
    /// contradiction mints a project of the identity's own, provisional,
    /// with a question in a checkout of each candidate. No witness mints a
    /// project with no live checkout. A candidate across a boundary is
    /// dropped. An identity an earlier import from the same store minted a
    /// project for maps to that one again.
    pub fn import_identity(
        &mut self,
        identity: &PortableIdentity,
        from: Source<'_>,
        parent: Option<&[u32]>,
    ) -> Result2<ImportedProject, S::Error> {
        let around = Around {
            parent,
            ..Around::default()
        };
        self.import_identity_around(identity, from, around)
    }

    /// The same for an identity that stands where `around` says.
    pub fn import_identity_around(
        &mut self,
        identity: &PortableIdentity,
        from: Source<'_>,
        around: Around<'_>,
    ) -> Result2<ImportedProject, S::Error> {
        self.call(|m| m.import_identity_in(identity, from, around))
    }

    fn import_identity_in(
        &mut self,
        identity: &PortableIdentity,
        from: Source<'_>,
        around: Around<'_>,
    ) -> Result2<ImportedProject, S::Error> {
        let unknown = cps("unknown");
        let store = from.store.filter(|id| !id.is_empty()).unwrap_or(&unknown);
        let digest = cps(&identity.digest());
        let marker = [&cps("import:"), store, &cps(":"), &digest].concat();
        let mut earlier = None;
        let is_wall = identity.boundary;
        let is_apart = around.skips_gone;
        let tenant = match is_apart {
            true => self.tenant_in(around)?,
            false => None,
        };
        for id in self.imported_before(&marker)?.into_iter().rev() {
            if self.all_projects()?.get(&id).is_some() {
                let id = self.canon(&id)?;
                // The marker does not say what boundary it was in.
                let known = self.project(&id)?;
                let is_there = match is_wall {
                    true => known.boundary,
                    false => known.tenant == tenant,
                };
                if !is_apart || is_there {
                    earlier = Some(id);
                }
            }
            if earlier.is_some() || !is_apart {
                break;
            }
        }
        if let Some(earlier) = earlier {
            let mut asked = Vec::new();
            for pr in self.open_proposals(None)? {
                if !is(&pr.kind, IMPORT) {
                    continue;
                }
                let about = pr.evidence.get("imported_project");
                let about = str_of(about.unwrap_or(&PyValue::None))?;
                if self.canonical(Some(&about))?.as_ref() == Some(&earlier) {
                    asked.push(pr.id);
                }
            }
            return Ok(ImportedProject {
                project: earlier,
                rule: cps("import:earlier"),
                codes: Vec::new(),
                proposals: asked,
            });
        }
        // What is not there is not looked for, as the reference does it.
        let parent = match around.parent {
            Some(parent) => self.canonical(Some(parent))?,
            None => None,
        };
        let tenant = self.tenant_in(Around {
            parent: parent.as_deref(),
            ..around
        })?;
        let (codes, target, reason) = self.judged(identity, tenant.as_deref(), around)?;
        if let Some(target) = target {
            return Ok(target);
        }
        let mut holders = Vec::new();
        for (q, has) in &codes {
            if let Some(k) = self.evidence_checkout(q)? {
                holders.push((q.clone(), has.clone(), k.id));
            }
        }
        let p = self.mint_project(
            &identity.name,
            &marker,
            (!holders.is_empty()).then(|| cps(IMPORT)),
            parent,
            tenant,
            identity.folder,
            identity.boundary,
        )?;
        // With a remote of the others, the next that shows it would be asked
        // about, where one of those is here. Where this shows no other, one of
        // them may be here as well, and the owner is to be asked.
        let mut shown = identity.clone();
        match around.apart {
            Some(apart) if apart.is_untold() => shown.remotes.clear(),
            Some(apart) if !apart.alone.is_empty() => {
                shown.remotes.retain(|one| apart.alone.contains(one));
            }
            _ => {}
        }
        if around.is_asked {
            shown.file_ids.retain(|file| is_sync_name(file));
        }
        self.shows(&p.id, &shown, from)?;
        let mut proposals = Vec::new();
        let asks = !holders.is_empty();
        for (q, has, k) in holders {
            let candidate = [ImportCandidate {
                name: self.project(&q)?.name,
                id: q.clone(),
                codes: has.clone(),
            }];
            let line = |id: &[u32]| line_import(&identity.name, from.source, &candidate, Some(id));
            let codes = PyValue::Dict(vec![(s(&q), strs(&has))]);
            let evidence = vec![
                (PyValue::str("imported_project"), s(&p.id)),
                (PyValue::str("source"), s(from.source)),
                (PyValue::str("source_store"), opt(from.store)),
                (PyValue::str("codes"), codes),
            ];
            let opening = Opening {
                checkout: Some(k),
                kind: cps(IMPORT),
                candidates: vec![q.clone()],
                evidence,
                reason: cps(reason),
                line: Line::Of(&line),
                distinct: Some(cps("imported_project")),
            };
            proposals.push(self.open_proposal_with(&opening, None)?.id);
        }
        let rule = if asks {
            format!("import:ask:{reason}")
        } else {
            "import:new:no_live_checkout".to_owned()
        };
        Ok(ImportedProject {
            project: p.id,
            rule: cps(&rule),
            codes,
            proposals,
        })
    }

    /// Keep what `identity` shows as shown by the project `id`.
    fn shows(
        &mut self,
        id: &[u32],
        identity: &PortableIdentity,
        from: Source<'_>,
    ) -> Result2<(), S::Error> {
        let named = [&cps("import:"), from.source].concat();
        for commit in &identity.witnesses {
            self.add_witness_in(id, commit, &named, None)?;
        }
        self.add_remotes(id, &identity.remotes)?;
        let evidence = [&cps("import from "), from.source].concat();
        for fid in &identity.file_ids {
            if self.file_binding_read(fid)?.is_none() {
                self.bind_file(fid, id, &evidence, false, None, None)?;
            }
        }
        Ok(())
    }

    /// The projects that are apart from others here because the owner said so,
    /// and what tells each from those ([`Apart`]): one split off with `project
    /// new` or `project init --new` from all that show the same, and two they
    /// told apart ([`Self::told_apart`]) from each other, where those show the
    /// same by now. And what another device said is apart ([`told_elsewhere`]),
    /// from what here shows one of the remotes that it does not.
    pub fn apart_here(&mut self) -> Result2<BTreeMap<PyStr, Apart>, S::Error> {
        let store = std::rc::Rc::clone(&self.store);
        let mut declared = Vec::new();
        log_each(&*store, Some(&["project_minted"]), None, |row| {
            let of = fields_of(&row, ["project", "reason"]);
            if let [Some(id), Some(reason)] = of {
                if is(&reason, "declared_split") {
                    declared.push(id);
                }
            }
            Ok(ControlFlow::Continue(()))
        })?;
        // Whom each one is apart from, and those the owner spoke of, which
        // are apart also where nothing tells them from the others.
        let mut others: BTreeMap<PyStr, BTreeSet<PyStr>> = BTreeMap::new();
        let mut named = BTreeSet::new();
        let told = told_elsewhere(self)?;
        let declared: BTreeSet<PyStr> = declared.into_iter().collect();
        for one in declared.iter().chain(told.keys()) {
            let Some(one) = self.canonical(Some(one))? else {
                continue;
            };
            let shown = PortableIdentity {
                witnesses: self.witness_commits(Some(&one))?,
                remotes: self.remotes_of(&one)?.into_iter().collect(),
                ..PortableIdentity::named(PyStr::new())
            };
            let mut same = self.shown_of(&shown)?.with(&[H, R]);
            same.retain(|other| *other != one);
            if let (Some(told), false) = (told.get(&one), declared.contains(&one)) {
                let mut from = Vec::new();
                for other in same {
                    let remotes = self.remotes_of(&other)?;
                    if told.beside.iter().any(|one| remotes.contains(one)) {
                        from.push(other);
                    }
                }
                same = from;
            }
            for other in &same {
                others.entry(other.clone()).or_default().insert(one.clone());
            }
            others.entry(one.clone()).or_default().extend(same);
            named.insert(one);
        }
        for (one, from) in self.told_apart()? {
            let Some(one) = self.canonical(Some(&one))? else {
                continue;
            };
            for other in from {
                let Some(other) = self.canonical(Some(&other))? else {
                    continue;
                };
                if one != other && self.shows_the_same(&one, &other)? {
                    for (one, other) in [(&one, &other), (&other, &one)] {
                        others.entry(one.clone()).or_default().insert(other.clone());
                        named.insert(one.clone());
                    }
                }
            }
        }
        let mut apart = BTreeMap::new();
        for (one, others) in others {
            let mine = self.remotes_of(&one)?;
            let mut theirs = BTreeSet::new();
            for other in &others {
                theirs.extend(self.remotes_of(other)?);
            }
            let none = Apart::default();
            let told = told.get(&one).unwrap_or(&none);
            theirs.extend(told.beside.iter().cloned());
            let mut alone: Vec<PyStr> = match others.is_empty() {
                true => told.alone.clone(),
                false => mine.difference(&theirs).cloned().collect(),
            };
            alone.retain(|one| {
                mine.contains(one) && (told.alone.is_empty() || told.alone.contains(one))
            });
            let is = Apart {
                alone,
                beside: theirs.difference(&mine).cloned().collect(),
            };
            // The owner joined it with what stood beside it.
            let is_joined = is.is_untold() && others.is_empty() && !told.beside.is_empty();
            if !is_joined && named.contains(&one) || !is.is_untold() {
                apart.insert(one, is);
            }
        }
        Ok(apart)
    }

    /// Each project that the owner said is none of some others, and those: a
    /// checkout they were asked about when it was first seen, a project that
    /// an import made, or one they took out again of the one it was joined
    /// with.
    fn told_apart(&mut self) -> Result2<Vec<(PyStr, Vec<PyStr>)>, S::Error> {
        let query = Query {
            where_: Some(vec![(cps("answer"), PyValue::str("new"))]),
            ..Query::default()
        };
        let (mut apart, mut seen) = (Vec::new(), BTreeMap::new());
        for row in self.read("proposals", &query)? {
            let one = proposal_from(&row).map_err(super::Error::Raised)?;
            if is(&one.kind, FIRST_SIGHT) {
                seen.insert(one.id, one.candidates);
            } else if let Some(PyValue::Str(id)) = one.evidence.get("imported_project") {
                apart.push((id.clone(), one.candidates));
            }
        }
        let store = std::rc::Rc::clone(&self.store);
        // The answer names the checkout, which can be in another one since.
        let kinds: &[&str] = match seen.is_empty() {
            true => &["project_unmerged"],
            false => &["project_unmerged", "resolution_new"],
        };
        log_each(&*store, Some(kinds), None, |row| {
            let of = fields_of(&row, ["project", "was_into", "proposal"]);
            let [Some(id), was_into, proposal] = of else {
                return Ok(ControlFlow::Continue(()));
            };
            let asked = proposal.and_then(|proposal| seen.remove(&proposal));
            let others = asked.or(was_into.map(|other| vec![other]));
            apart.extend(others.map(|others| (id, others)));
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(apart)
    }

    /// Do the projects show a commit and a remote that are the same? That is
    /// what makes one of two ([`Self::joined`]).
    fn shows_the_same(&mut self, one: &[u32], other: &[u32]) -> Result2<bool, S::Error> {
        let remotes = self.remotes_of(other)?;
        if !self
            .remotes_of(one)?
            .iter()
            .any(|one| remotes.contains(one))
        {
            return Ok(false);
        }
        let commits: BTreeSet<PyStr> = self.witness_commits(Some(other))?.into_iter().collect();
        let shown = self.witness_commits(Some(one))?;
        Ok(shown.iter().any(|one| commits.contains(one)))
    }

    /// Is the project `id` only known by an import? Nobody was in it here, and
    /// no file or folder of this machine made it, or put a memory in it.
    pub fn is_only_imported(&mut self, id: &[u32]) -> Result2<bool, S::Error> {
        if !self.checkouts_of(id)?.is_empty() {
            return Ok(false);
        }
        let mut members: BTreeSet<PyStr> = self.members(id)?.into_iter().collect();
        members.insert(id.to_vec());
        for home in self.read("homes", &within("project", members.iter().cloned()))? {
            if !str_of(column(&home, "rule")?)?.starts_with(&cps("import:")) {
                return Ok(false);
            }
        }
        let store = std::rc::Rc::clone(&self.store);
        log_each(&*store, Some(&["project_minted"]), None, |row| {
            let Ok(payload) = json::loads(&cps(&row.payload)) else {
                return Ok(ControlFlow::Continue(()));
            };
            let has = |field: &str| match payload.get(field) {
                Some(PyValue::Str(text)) => text.clone(),
                _ => PyStr::new(),
            };
            if has("reason").starts_with(&cps("import:")) {
                members.remove(&has("project"));
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(members.is_empty())
    }

    /// The questions about the project `id` that an import made.
    fn asked_about(&mut self, id: &[u32]) -> Result2<Vec<Proposal>, S::Error> {
        let query = Query {
            where_: Some(vec![(cps("kind"), PyValue::str(IMPORT))]),
            ..Query::default()
        };
        let mut asked = Vec::new();
        for row in self.read("proposals", &query)? {
            let one = proposal_from(&row).map_err(super::Error::Raised)?;
            if one.evidence.get("imported_project") == Some(&s(id)) {
                asked.push(one);
            }
        }
        Ok(asked)
    }

    /// Did the owner say that the imported project `id` is none here? They
    /// answered so, or took it out again of the one it was joined with.
    pub fn was_kept_apart(&mut self, id: &[u32]) -> Result2<bool, S::Error> {
        let is_new = |pr: &Proposal| pr.answer.as_deref() == Some(&cps("new"));
        if self.asked_about(id)?.iter().any(is_new) {
            return Ok(true);
        }
        let store = std::rc::Rc::clone(&self.store);
        let mut was = false;
        log_each(&*store, Some(&["project_unmerged"]), None, |row| {
            let payload = json::loads(&cps(&row.payload)).ok();
            let of = payload.as_ref().and_then(|payload| payload.get("project"));
            was |= of == Some(&s(id));
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(was)
    }

    /// Put the project `id` into the boundary it is in by now, or make it the
    /// one it became, which the projects `outside` stay out of. A boundary is
    /// never taken away.
    pub fn now_inside(
        &mut self,
        id: &[u32],
        is_boundary: bool,
        outside: &[PyStr],
        around: Around<'_>,
    ) -> Result2<(), S::Error> {
        self.call(|m| {
            if is_boundary {
                let mut stood = Vec::new();
                for one in outside {
                    stood.push(m.project(one)?);
                }
                m.make_boundary(id, None)?;
                for one in stood {
                    m.put_project(one)?;
                }
                return Ok(());
            }
            let tenant = m.tenant_in(around)?;
            let known = m.project(id)?;
            if known.tenant.is_none() && tenant.is_some() {
                m.put_project(Project { tenant, ..known })?;
            }
            Ok(())
        })
    }

    /// The same for a project that was imported when it showed nothing yet.
    pub fn now_shows(
        &mut self,
        id: &[u32],
        identity: &PortableIdentity,
        from: Source<'_>,
    ) -> Result2<(), S::Error> {
        self.call(|m| m.shows(id, identity, from))
    }
}

impl<S: MembershipLog> Membership<S> {
    /// The project that `identity` is of beyond doubt, if there is one: what
    /// [`Self::import_identity`] joins with no question. And every project
    /// that shows something it shows. Nothing is written.
    pub fn joined(
        &mut self,
        identity: &PortableIdentity,
        around: Around<'_>,
    ) -> Result2<Joined, S::Error> {
        self.call(|m| {
            let tenant = m.tenant_in(around)?;
            let (codes, found, _) = m.judged(identity, tenant.as_deref(), around)?;
            Ok((found, codes.into_iter().map(|(id, _)| id).collect()))
        })
    }

    /// The boundary that what stands where `around` says is in.
    pub fn tenant_in(&mut self, around: Around<'_>) -> Result2<Option<PyStr>, S::Error> {
        let Some(inside) = around.wall.or(around.parent) else {
            return Ok(None);
        };
        let inside = self.canon(inside)?;
        Ok(self.project(&inside)?.tenant)
    }

    /// The local projects that show something `identity` shows, by what, the
    /// one of them that it is, and why it is none where it is not.
    fn judged(
        &mut self,
        identity: &PortableIdentity,
        tenant: Option<&[u32]>,
        around: Around<'_>,
    ) -> Result2<Judged, S::Error> {
        let mut shown = self.shown_of(identity)?;
        self.drop_apart(&mut shown, tenant, around.skips_gone)?;
        // One that waits for its file is the same as nothing here so far, and
        // only another that is a boundary can be it.
        if around.skips_gone && (around.has_come || !identity.boundary) {
            let mut kept = Vec::new();
            for (id, codes) in std::mem::take(&mut shown.0) {
                let is_boundary = self.project(&id)?.boundary;
                if !(around.has_come || is_boundary) || !self.is_waiting(&id)? {
                    kept.push((id, codes));
                }
            }
            shown.0 = kept;
        }
        let mut codes: Vec<(PyStr, Vec<PyStr>)> = shown
            .0
            .iter()
            .map(|(id, codes)| (id.clone(), codes.iter().map(|code| cps(code)).collect()))
            .collect();
        codes.sort();
        let (filed, mut strong) = (shown.with(&[F]), shown.with(&[H, R]));
        // A fork shows what it was forked from shows, so where the owner told
        // two apart, here or there, only what tells them apart says which one
        // this is.
        let shows_the_same = strong.len();
        if around.skips_gone && !strong.is_empty() {
            let apart = self.apart_here()?;
            strong.retain(|one| {
                apart
                    .get(one)
                    .is_none_or(|one| one.takes(&identity.remotes))
            });
        }
        if let Some(apart) = around.apart {
            let mut kept = Vec::new();
            for one in strong {
                let remotes: Vec<PyStr> = self.remotes_of(&one)?.into_iter().collect();
                if apart.takes(&remotes) {
                    kept.push(one);
                }
            }
            strong = kept;
        }
        // The file says one project and the commits say another.
        let seen = shown.with(&[H]);
        let contradiction = matches!(filed.as_slice(), [one]
            if !identity.witnesses.is_empty() && !seen.is_empty() && !seen.contains(one));
        let target = match (filed.as_slice(), strong.as_slice()) {
            ([one], _) if !contradiction => Some(one),
            ([], [one]) => Some(one),
            _ => None,
        };
        let target = target.filter(|_| !around.is_asked);
        let found = target.map(|target| {
            let has = codes.iter().find(|(id, _)| id == target);
            let has = has.map(|(_, codes)| codes.join(&u32::from('+')));
            ImportedProject {
                project: target.clone(),
                rule: [cps("import:"), has.unwrap_or_default()].concat(),
                codes: codes.clone(),
                proposals: Vec::new(),
            }
        });
        let reason = if contradiction {
            IMPORT_CONTRADICTION
        } else if filed.len() > 1 || shows_the_same > 1 {
            IMPORT_SEVERAL
        } else {
            IMPORT_ONE_WITNESS
        };
        Ok((codes, found, reason))
    }

    /// What the project `id` waits for here: the ids of the files that make it
    /// a boundary ([`Around::is_asked`]), or nothing where it was made in one
    /// that waits. None where it does not wait.
    pub fn awaited_by(&self, id: &[u32]) -> Result2<Option<Vec<PyStr>>, S::Error> {
        let waits = waits_as(id, &[]);
        let mut awaited = None;
        for row in self.read("project_files", &within("project", [id.to_vec()]))? {
            if let Some(file) = str_of(column(&row, "file_id")?)?.strip_prefix(&waits[..]) {
                let files = awaited.get_or_insert_with(Vec::new);
                files.extend((!file.is_empty()).then(|| file.to_vec()));
            }
        }
        Ok(awaited)
    }

    fn is_waiting(&self, id: &[u32]) -> Result2<bool, S::Error> {
        Ok(self.awaited_by(id)?.is_some())
    }

    /// The ids of files that begin with `begins`, and the project each is
    /// bound to, whatever that was merged into since.
    pub fn names_from(&self, begins: &[u32]) -> Result2<Vec<(PyStr, PyStr)>, S::Error> {
        let mut names = Vec::new();
        for row in self.read("project_files", &Query::default())? {
            let name = str_of(column(&row, "file_id")?)?;
            if name.starts_with(begins) {
                names.push((name, str_of(column(&row, "project")?)?));
            }
        }
        Ok(names)
    }

    /// Which local projects have a file id, a commit or a remote of
    /// `identity`.
    fn shown_of(&mut self, identity: &PortableIdentity) -> Result2<Shown, S::Error> {
        let mut shown = Shown::default();
        for fid in &identity.file_ids {
            if let Some(bound) = self.file_binding_read(fid)? {
                shown.add(bound, F);
            }
        }
        if !identity.witnesses.is_empty() {
            // A row spells its commit in lower case, or in upper case where an
            // import before 9.0.0rc14 wrote it (ENG-193).
            let wanted: BTreeSet<PyStr> = identity.witnesses.iter().map(|c| lower(c)).collect();
            let upper = wanted.iter().map(|c| upper(c));
            let spellings: BTreeSet<PyStr> = wanted.iter().cloned().chain(upper).collect();
            for row in self.witness_query(&within("commit_id", spellings))? {
                if wanted.contains(&lower(&str_of(column(&row, "commit_id")?)?)) {
                    let project = str_of(column(&row, "project")?)?;
                    shown.add(self.canon(&project)?, H);
                }
            }
        }
        if !identity.remotes.is_empty() {
            let keys = within("remote_key", identity.remotes.iter().cloned());
            for row in self.read("project_remotes", &keys)? {
                let project = str_of(column(&row, "project")?)?;
                shown.add(self.canon(&project)?, R);
            }
        }
        Ok(shown)
    }

    /// Take out the projects that witness nothing, since the writes in them
    /// were made where nothing could be read, and those across a boundary
    /// (D17).
    fn drop_apart(
        &mut self,
        shown: &mut Shown,
        tenant: Option<&[u32]>,
        skips_gone: bool,
    ) -> Result2<(), S::Error> {
        let mut kept = Vec::new();
        for (pid, codes) in std::mem::take(&mut shown.0) {
            let known = self.project(&pid)?;
            let outside = match (known.boundary, &known.parent) {
                (false, _) => known.tenant,
                (true, Some(parent)) if !parent.is_empty() => {
                    let standing = self.standing(Some(parent))?;
                    if standing.is_none() && skips_gone {
                        None
                    } else {
                        let parent = self.canon(parent)?;
                        self.project(&parent)?.tenant
                    }
                }
                (true, _) => None,
            };
            let unread = known
                .provisional
                .is_some_and(|state| UNRESOLVED_STATES.iter().any(|one| is(&state, one)));
            if !unread && outside.as_deref() == tenant {
                kept.push((pid, codes));
            }
        }
        shown.0 = kept;
        Ok(())
    }
}
