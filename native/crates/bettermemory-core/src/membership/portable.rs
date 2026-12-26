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

use sha2::{Digest, Sha256};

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
use crate::store::projects::{is_for_sync_only, is_sync_name, told_elsewhere, waits_as};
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
    /// Is each by itself, without those merged into it?
    is_each: bool,
}

/// What [`Membership::exported`] answers.
#[derive(Clone, Debug, Default)]
pub struct Exported {
    /// Each project by its id here, parents first.
    pub projects: Vec<(PyStr, PortableIdentity)>,
    /// The position of the boundary around each project, where it is in one
    /// and is none itself.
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

/// What tells one project of this store from any other it had or will have.
/// The id alone does not: a store put back from a backup gives the next
/// project one that another project had.
pub(crate) fn tag(id: &[u32], minted: &[u32]) -> PyStr {
    let mut hash = Sha256::new();
    hash.update("bettermemory project\0");
    for part in [id, minted] {
        for one in part {
            hash.update(one.to_be_bytes());
        }
        hash.update([0xff; 4]);
    }
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    cps(&hex[..TAG])
}

/// The length of a [`tag`].
pub(crate) const TAG: usize = 32;

/// The most projects that show the same as one that comes, for which it is
/// looked at what tells them apart.
const MOST_ALIKE: usize = 16;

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

    /// Can one that shows `remotes` be this one at all? It shows a remote that
    /// only this one does, if there is one, and none that it does not.
    fn is_like(&self, remotes: &BTreeSet<PyStr>) -> bool {
        !self.beside.iter().any(|one| remotes.contains(one)) && !self.rules_out(remotes)
    }

    /// Is one that shows `remotes` another one for sure? A clone of a fork has
    /// the fork's remote.
    fn rules_out(&self, remotes: &BTreeSet<PyStr>) -> bool {
        !self.alone.is_empty() && !self.alone.iter().any(|one| remotes.contains(one))
    }

    /// Is one that shows `remotes` this one, which shows `mine`, beyond doubt?
    /// A clone of a fork can have the remote of the original, and one of the
    /// original that of the fork. So one with both can be either.
    fn takes(&self, mine: &BTreeSet<PyStr>, remotes: &BTreeSet<PyStr>) -> bool {
        let is_shared = |one: &PyStr| mine.contains(one) && !self.alone.contains(one);
        let is_both = !self.alone.is_empty() && remotes.iter().any(is_shared);
        !self.is_untold() && self.is_like(remotes) && !is_both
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
    /// Another project there can show the same commits and remotes: the owner
    /// told the two apart, or one is a fork of the other. So they do not say
    /// that a project here is this one.
    pub is_split: bool,
    /// What the exports of its store know it by ([`tag`]). By one of these an
    /// import finds what an earlier one made, whatever it shows by now.
    pub tags: &'a [PyStr],
    /// Is this a sync? It takes what comes for no project that was split off here,
    /// looks itself for one that is no boundary by now, and keeps what it made
    /// before by names of its own.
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
        self.identity_of(p, members, parent)
    }

    /// The same of the project alone, whatever it is merged into and what into
    /// it.
    pub fn own_identity(
        &mut self,
        project_id: &[u32],
        parent: Option<usize>,
    ) -> Result2<PortableIdentity, S::Error> {
        let p = self.project(project_id)?;
        self.identity_of(p, vec![project_id.to_vec()], parent)
    }

    /// What `members` show, under the name of `p`.
    fn identity_of(
        &mut self,
        p: Project,
        members: Vec<PyStr>,
        parent: Option<usize>,
    ) -> Result2<PortableIdentity, S::Error> {
        let of = within("project", members);
        let mut files = BTreeSet::new();
        for r in self.read("project_files", &of)? {
            files.insert(str_of(column(&r, "file_id")?)?);
        }
        let mut seen = BTreeSet::new();
        let mut order = Vec::new();
        for r in self.witness_query(&Query {
            order_by: vec![cps("arrival")],
            ..of.clone()
        })? {
            order.push(lower(&str_of(column(&r, "commit_id")?)?));
        }
        order.retain(|commit| seen.insert(commit.clone()));
        let half = EXPORT_WITNESSES / 2;
        let oldest = order.len().min(half);
        // The newest half less what the oldest has.
        let newest = order.len().saturating_sub(half).max(oldest);
        let mut kept = order[..oldest].to_vec();
        kept.extend_from_slice(&order[newest..]);
        let local = cps("local:");
        let mut remotes = BTreeSet::new();
        for r in self.read("project_remotes", &of)? {
            remotes.insert(str_of(column(&r, "remote_key")?)?);
        }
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
            let identity = match placed.is_each {
                true => self.own_identity(&one, at)?,
                false => self.portable_identity(&one, at)?,
            };
            placed.projects.push((one, identity));
            at = Some(position);
        }
        Ok(at.expect("the project is placed"))
    }

    /// What [`Membership::export_document`] says, with the id each project
    /// has here. The boundary around a project is placed before it, as a
    /// repository in a workspace has no parent to say so.
    pub fn exported(&mut self, record_ids: Option<&[PyStr]>) -> Result2<Exported, S::Error> {
        self.walled(record_ids, None)
    }

    /// The same for a sync, with the projects `also`: each project by itself, as
    /// a memory's home names it. What it is merged into goes another way
    /// ([`crate::store::joined`]).
    pub fn exported_each(
        &mut self,
        record_ids: &[PyStr],
        also: &[PyStr],
    ) -> Result2<Exported, S::Error> {
        self.walled(Some(record_ids), Some(also))
    }

    fn walled(
        &mut self,
        record_ids: Option<&[PyStr]>,
        also: Option<&[PyStr]>,
    ) -> Result2<Exported, S::Error> {
        let mut out = self.exported_in(record_ids, also)?;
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
        also: Option<&[PyStr]>,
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
                let mut wanted: BTreeSet<PyStr> =
                    also.unwrap_or_default().iter().cloned().collect();
                for r in &rows {
                    let project = str_of(column(r, "project")?)?;
                    if !is(&project, GLOBAL) && self.all_projects()?.get(&project).is_some() {
                        wanted.insert(match also {
                            Some(_) => project,
                            None => self.canon(&project)?,
                        });
                    }
                }
                (rows, wanted.into_iter().collect::<Vec<PyStr>>())
            }
        };
        let mut placed = Placed {
            is_each: also.is_some(),
            ..Placed::default()
        };
        for pid in wanted {
            for wall in self.walls_around(&pid)? {
                self.place(&wall, &mut placed)?;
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
                let pid = match also {
                    Some(_) => recorded,
                    None => self.canon(&recorded)?,
                };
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
        self.homed(record_id, kind, (imported, false), from)
    }

    /// The same, in the project that is named, also where that is merged into
    /// another.
    pub fn import_home_in(
        &mut self,
        record_id: &[u32],
        kind: &[u32],
        imported: Option<&ImportedProject>,
        from: Source<'_>,
    ) -> Result2<bool, S::Error> {
        self.homed(record_id, kind, (imported, true), from)
    }

    fn homed(
        &mut self,
        record_id: &[u32],
        kind: &[u32],
        (imported, is_each): (Option<&ImportedProject>, bool),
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
                Some(imported) if is_each => (imported.project.clone(), imported.rule.clone()),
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

/// Does `identity` show nothing that another project could show as well?
pub(crate) fn shows_nothing(identity: &PortableIdentity) -> bool {
    identity.file_ids.is_empty() && identity.witnesses.is_empty() && identity.remotes.is_empty()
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
    /// `export_document(record_ids)`: this store's id, the portable identity
    /// of every project, or of those of `record_ids` and the parents on
    /// their chains (parents first), and each record's home by its project's
    /// position there, None for global. Each project says what boundary it is
    /// in (`wall`), whether another project here shows one of its remotes
    /// (`split`), and its [`tag`] with those of the projects merged into it
    /// (`tags`).
    pub fn export_document(
        &mut self,
        store_id: &[u32],
        record_ids: Option<&[PyStr]>,
    ) -> Result2<PyValue, S::Error> {
        let mut out = self.exported(record_ids)?;
        for (_, identity) in &mut out.projects {
            // Only a sync knows what to do with these.
            identity.file_ids.retain(|name| !is_for_sync_only(name));
        }
        let homes = out.homes.into_iter().map(|home| {
            let at = home.project.map(|at| PyValue::int(at as i128));
            let said = vec![
                ("kind", PyValue::Str(home.kind)),
                ("project", at.unwrap_or(PyValue::None)),
            ];
            (PyValue::Str(home.record), dict(said))
        });
        let mut projects = Vec::with_capacity(out.projects.len());
        for ((id, identity), wall) in out.projects.iter().zip(&out.walls) {
            let mut said = identity.to_json();
            let wall = wall.map_or(PyValue::None, |at| PyValue::int(at as i128));
            if let PyValue::Dict(fields) = &mut said {
                fields.push((PyValue::str("wall"), wall));
                let is_split = self.is_shown_twice(id, identity)?;
                fields.push((PyValue::str("split"), PyValue::Bool(is_split)));
                let mut known = vec![id.clone()];
                known.extend(self.members(id)?.into_iter().filter(|one| one != id));
                let all = self.all_projects()?;
                let known = known.iter().filter_map(|one| all.get(one));
                let tags = known.map(|p| PyValue::Str(tag(&p.id, &p.minted)));
                fields.push((PyValue::str("tags"), PyValue::List(tags.collect())));
            }
            projects.push(said);
        }
        Ok(dict(vec![
            ("store_id", s(store_id)),
            ("projects", PyValue::List(projects)),
            ("homes", PyValue::Dict(homes.collect())),
        ]))
    }

    /// Whether another project here has one of the remotes of `id`, on the
    /// same side of every boundary (`_is_shown_twice`).
    fn is_shown_twice(&mut self, id: &PyStr, is: &PortableIdentity) -> Result2<bool, S::Error> {
        let own = self.project(id)?;
        let outside = self.outside(&own)?;
        let keys = within("remote_key", is.remotes.iter().cloned());
        let mut others = BTreeSet::new();
        for row in self.read("project_remotes", &keys)? {
            others.insert(self.canon(&str_of(column(&row, "project")?)?)?);
        }
        others.remove(id);
        for other in others {
            let other = self.project(&other)?;
            if !other.boundary && other.tenant == outside {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The projects that earlier imports minted under one of `markers`, by the
    /// markers' order, the last minted first (`_imported_before`'s reading).
    fn imported_before(&mut self, markers: &[PyStr]) -> Result2<Vec<PyStr>, S::Error> {
        let store = std::rc::Rc::clone(&self.store);
        let mut minted = vec![Vec::new(); markers.len()];
        log_each(&*store, Some(&["project_minted"]), None, |row| {
            let payload = match json::loads(&cps(&row.payload)) {
                Ok(payload) => payload,
                Err(PyError::ValueError) => return Ok(ControlFlow::Continue(())),
                Err(e) => return raise("RecursionError", format!("{e:?}")),
            };
            if let Some(PyValue::Str(reason)) = payload.get("reason") {
                if let Some(at) = markers.iter().position(|marker| marker == reason) {
                    minted[at].push(str_of(payload.get("project").unwrap_or(&PyValue::None))?);
                }
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(minted
            .into_iter()
            .flat_map(|of| of.into_iter().rev())
            .collect())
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
    /// project for maps to that one again. One that another project there shows
    /// the same as, or whose boundary is a folder that is none here, is never
    /// mapped by H+R, and neither are two of which one is a boundary. A
    /// boundary whose file names a project here that is none is asked about.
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
        let marked = |by: &PyStr| [&cps("import:"), store, &cps(":"), by].concat();
        let mut markers: Vec<PyStr> = around.tags.iter().map(marked).collect();
        let merged = markers.split_off(markers.len().min(1));
        if markers.is_empty() || (!around.is_split && around.wall.is_none()) {
            // As a build that knew no tags marked it. Of a split-off or a walled
            // project it did not tell which of two that show the same it was.
            markers.push(marked(&cps(&identity.digest())));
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
        let is_none_here = match around.wall {
            Some(wall) => {
                let wall = self.canon(wall)?;
                !self.project(&wall)?.boundary
            }
            None => false,
        };
        let around = Around {
            is_split: around.is_split || is_none_here,
            ..around
        };
        // What is in no boundary there can have come into one here.
        let fits = |known: &Project| match identity.boundary {
            true => known.boundary,
            false => (tenant.is_none() && !around.skips_gone) || known.tenant == tenant,
        };
        let earlier = self.made_before(&markers, fits)?;
        // A repository with no commit yet shows nothing, and then its first
        // one. A sync brings that up itself.
        let is_filled = match &earlier {
            Some(id) if !around.skips_gone && !shows_nothing(identity) => {
                self.has_waited(id, &identity.file_ids)?
            }
            _ => false,
        };
        if let Some(earlier) = earlier.as_ref().filter(|_| !is_filled) {
            return self.known_again(earlier);
        }
        let (codes, target, reason) = self.judged(identity, tenant.as_deref(), around)?;
        if let Some(target) = target {
            return Ok(target);
        }
        if earlier.is_none() && !merged.is_empty() {
            let one = self.made_before(&merged, fits)?;
            if let Some(one) = one.filter(|one| codes.iter().all(|(q, _)| q == one)) {
                return self.known_again(&one);
            }
        }
        let mut holders = Vec::new();
        let here = match around.skips_gone && codes.len() <= MOST_ALIKE {
            true => {
                let ids: Vec<PyStr> = codes.iter().map(|(id, _)| id.clone()).collect();
                self.apart_here(&ids)?
            }
            false => BTreeMap::new(),
        };
        let known: BTreeSet<PyStr> = identity.remotes.iter().cloned().collect();
        for (q, has) in &codes {
            // What the owner said already tells them apart.
            if here.get(q).is_some_and(|is| is.rules_out(&known)) {
                continue;
            }
            if let Some(is) = around.apart {
                if is.rules_out(&self.shared_remotes(q)?) {
                    continue;
                }
            }
            if let Some(k) = self.evidence_checkout(q)? {
                holders.push((q.clone(), has.clone(), k.id));
            }
        }
        let p = match earlier {
            Some(earlier) => self.project(&earlier)?,
            None => self.mint_project(
                &identity.name,
                &markers[0],
                (!holders.is_empty()).then(|| cps(IMPORT)),
                parent,
                tenant,
                identity.folder,
                identity.boundary,
            )?,
        };
        // With the remote, the next that shows it would be taken for this one.
        let mut shown = identity.clone();
        if around.is_split {
            shown.remotes.clear();
        }
        // The id in the file of a boundary that is asked about is the clone's
        // here, which the file makes a boundary when it comes, or the answer.
        let is_left = match around.skips_gone {
            true => around.is_asked,
            false => identity.boundary && !holders.is_empty(),
        };
        let mut awaited = Vec::new();
        if is_left {
            (shown.file_ids, awaited) = std::mem::take(&mut shown.file_ids)
                .into_iter()
                .partition(|file| around.skips_gone && is_sync_name(file));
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
            let mut evidence = vec![
                (PyValue::str("imported_project"), s(&p.id)),
                (PyValue::str("source"), s(from.source)),
                (PyValue::str("source_store"), opt(from.store)),
                (PyValue::str("codes"), codes),
            ];
            if !awaited.is_empty() {
                evidence.push((PyValue::str("file_ids"), strs(&awaited)));
            }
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

    /// The project that an earlier import made under `markers`
    /// (`_imported_before`) and that `fits`.
    fn made_before(
        &mut self,
        markers: &[PyStr],
        fits: impl Fn(&Project) -> bool,
    ) -> Result2<Option<PyStr>, S::Error> {
        for id in self.imported_before(markers)? {
            if self.all_projects()?.get(&id).is_none() {
                continue;
            }
            let id = self.canon(&id)?;
            if fits(&self.project(&id)?) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// `_known_again(project_id)`: a project that an earlier import made `id`
    /// for, with the questions still open about it.
    fn known_again(&mut self, id: &PyStr) -> Result2<ImportedProject, S::Error> {
        let mut asked = Vec::new();
        for pr in self.open_proposals(None)? {
            if !is(&pr.kind, IMPORT) {
                continue;
            }
            let about = pr.evidence.get("imported_project");
            let about = str_of(about.unwrap_or(&PyValue::None))?;
            if self.canonical(Some(&about))?.as_ref() == Some(id) {
                asked.push(pr.id);
            }
        }
        Ok(ImportedProject {
            project: id.clone(),
            rule: cps("import:earlier"),
            codes: Vec::new(),
            proposals: asked,
        })
    }

    /// Whether what an earlier import made `id` for can be found by what it
    /// shows now (`_has_waited`): it showed nothing then, or it is a boundary
    /// whose file came to another one here since. Not where somebody was in
    /// `id`, or the owner said that it is none of those here, and not while
    /// they are asked and others wait inside it: those would be made a second
    /// time.
    fn has_waited(&mut self, id: &PyStr, file_ids: &[PyStr]) -> Result2<bool, S::Error> {
        if !self.checkouts_of(id)?.is_empty() {
            return Ok(false);
        }
        let shown = self.portable_identity(id, None)?;
        let mut has_come = false;
        for file in file_ids.iter().filter(|_| shown.boundary) {
            if let Some(bound) = self.file_binding_read(file)? {
                has_come = bound != *id && self.project(&bound)?.boundary;
            }
            if has_come {
                break;
            }
        }
        if !has_come && !shows_nothing(&shown) {
            return Ok(false);
        }
        let mut is_asked = false;
        for pr in self.asked_about(id)? {
            match pr.answer {
                Some(answer) if is(&answer, "new") => return Ok(false),
                Some(_) => {}
                None => is_asked = true,
            }
        }
        let is_in = |q: &Project| {
            q.merged_into.is_none() && q.id != *id && q.tenant.as_deref() == Some(&id[..])
        };
        Ok(!is_asked || !self.all_projects()?.values().any(is_in))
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

    /// Those of `ids` that are apart from others because the owner said so, and
    /// what tells each from those ([`Apart`]).
    ///
    /// One that was split off with `project new` or `project init --new` is
    /// apart from all here that show the same, and two they told apart by an
    /// answer ([`Self::told_apart`]) are from each other, where they show the
    /// same by now. What another device said is apart ([`told_elsewhere`]) is
    /// from what it cannot be.
    pub fn apart_here(&mut self, ids: &[PyStr]) -> Result2<BTreeMap<PyStr, Apart>, S::Error> {
        let store = std::rc::Rc::clone(&self.store);
        let (mut split, mut imported) = (Vec::new(), BTreeSet::new());
        log_each(&*store, Some(&["project_minted"]), None, |row| {
            let of = fields_of(&row, ["project", "reason"]);
            if let [Some(id), Some(reason)] = of {
                if is(&reason, "declared_split") {
                    split.push(id.clone());
                }
                if reason.starts_with(&cps("import:")) {
                    imported.insert(id);
                }
            }
            Ok(ControlFlow::Continue(()))
        })?;
        // Whether each still stands by itself: one that another project of
        // this device was joined with is none of two any more, unless one
        // here shows the same.
        let mut declared = BTreeMap::new();
        for one in split {
            if let Some(id) = self.canonical(Some(&one))? {
                let joined = |other: &PyStr| *other != one && !imported.contains(other);
                let stands = id == one && !self.members(&id)?.iter().any(joined);
                *declared.entry(id).or_insert(false) |= stands;
            }
        }
        let mut answered: BTreeMap<PyStr, BTreeSet<PyStr>> = BTreeMap::new();
        for (one, others) in self.told_apart()? {
            let Some(one) = self.canonical(Some(&one))? else {
                continue;
            };
            for other in others {
                let Some(other) = self.canonical(Some(&other))? else {
                    continue;
                };
                if one != other {
                    for (one, other) in [(&one, &other), (&other, &one)] {
                        answered
                            .entry(one.clone())
                            .or_default()
                            .insert(other.clone());
                    }
                }
            }
        }
        let told = told_elsewhere(self)?;
        let mut apart = BTreeMap::new();
        if declared.is_empty() && answered.is_empty() && told.is_empty() {
            return Ok(apart);
        }
        for id in ids {
            let id = self.canon(id)?;
            let shown = PortableIdentity {
                witnesses: self.witness_commits(Some(&id))?,
                remotes: self.shared_remotes(&id)?.into_iter().collect(),
                ..PortableIdentity::named(PyStr::new())
            };
            let mut mine = self.own_remotes(&id)?;
            let same = self.shown_of(&shown)?.with(&[H, R]);
            let is = told.get(&id);
            if let Some(is) = is {
                mine.extend(is.alone.iter().cloned());
                mine.retain(|one| !is.beside.contains(one));
            }
            let (mut others, mut theirs) = (false, BTreeSet::new());
            for other in same.iter().filter(|other| **other != id) {
                let mut remotes = self.own_remotes(other)?;
                let of = told.get(other);
                if let Some(of) = of {
                    remotes.extend(of.alone.iter().cloned());
                    remotes.retain(|one| !of.beside.contains(one));
                }
                let is_other = declared.contains_key(&id)
                    || declared.contains_key(other)
                    || answered.get(&id).is_some_and(|of| of.contains(other))
                    || is.is_some_and(|is| !is.is_like(&remotes))
                    || of.is_some_and(|of| !of.is_like(&mine));
                if is_other {
                    theirs.extend(remotes);
                    others = true;
                }
            }
            let stands = declared.get(&id).copied().unwrap_or(false);
            let mut found = Apart::default();
            if others {
                found.alone = mine.difference(&theirs).cloned().collect();
            } else if is.is_none() && !stands {
                continue;
            }
            if let Some(is) = is {
                match others {
                    true => found.alone.retain(|one| is.alone.contains(one)),
                    false => found.alone.clone_from(&is.alone),
                }
                theirs.extend(is.beside.iter().cloned());
            }
            found.beside = theirs.difference(&mine).cloned().collect();
            apart.insert(id, found);
        }
        Ok(apart)
    }

    /// Those of [`Self::shared_remotes`] that a clone of the project shows here,
    /// where there is one. A project keeps the remotes of a fork whose clone was
    /// in it before `project new` moved that out.
    fn own_remotes(&mut self, id: &[u32]) -> Result2<BTreeSet<PyStr>, S::Error> {
        let mut remotes = self.shared_remotes(id)?;
        let clones = self.checkouts_of(id)?;
        let shown: BTreeSet<&PyStr> = clones.iter().flat_map(|one| &one.remotes).collect();
        if !shown.is_empty() {
            remotes.retain(|one| shown.contains(one));
        }
        Ok(remotes)
    }

    /// The remotes that another device can hear of: none is a path here.
    fn shared_remotes(&mut self, id: &[u32]) -> Result2<BTreeSet<PyStr>, S::Error> {
        let mut remotes = self.remotes_of(id)?;
        remotes.retain(|one| !one.starts_with(&cps("local:")));
        Ok(remotes)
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
        self.drop_apart(&mut shown, tenant)?;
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
            // Of so many nobody can say which one it is.
            if shows_the_same > MOST_ALIKE {
                strong.clear();
            }
            let here = self.apart_here(&strong)?;
            let shown: BTreeSet<PyStr> = identity.remotes.iter().cloned().collect();
            let mut kept = Vec::new();
            for one in strong {
                let remotes = self.shared_remotes(&one)?;
                let is_it = here.get(&one).is_none_or(|is| is.takes(&remotes, &shown))
                    && around.apart.is_none_or(|is| is.takes(&shown, &remotes));
                if is_it {
                    kept.push(one);
                }
            }
            strong = kept;
        }
        // A boundary that shows the same is another, where one here is none.
        if !around.skips_gone && !identity.boundary {
            let mut open = Vec::new();
            for one in &strong {
                if !self.project(one)?.boundary {
                    open.push(one.clone());
                }
            }
            if !open.is_empty() {
                strong = open;
            }
        }
        // Its file id tells a boundary from any other.
        let is_apart = around.is_split || (identity.boundary && !around.skips_gone);
        // The file says one project and the commits say another.
        let seen = shown.with(&[H]);
        let contradiction = matches!(filed.as_slice(), [one]
            if !identity.witnesses.is_empty() && !seen.is_empty() && !seen.contains(one));
        let mut target = match (filed.as_slice(), strong.as_slice()) {
            ([one], _) if !contradiction => Some(one),
            ([], [one]) if !is_apart => Some(one),
            _ => None,
        };
        // A sync looks at this itself.
        if let Some(one) = target.filter(|_| !around.skips_gone) {
            let is_wall = self.project(one)?.boundary;
            let is_other = match (filed.is_empty(), identity.boundary) {
                (true, _) => is_wall,
                // Where nobody was in it here there is nobody to ask.
                (false, true) => !is_wall && !self.checkouts_of(one)?.is_empty(),
                (false, false) => false,
            };
            target = target.filter(|_| !is_other);
        }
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

    /// The tenant around `p`: for a boundary its parent's, and none where the
    /// store has no row for that one (`_outside`).
    fn outside(&mut self, p: &Project) -> Result2<Option<PyStr>, S::Error> {
        if !p.boundary {
            return Ok(p.tenant.clone());
        }
        match self.standing(p.parent.as_deref())? {
            Some(parent) => Ok(self.project(&parent)?.tenant),
            None => Ok(None),
        }
    }

    /// Take out the projects that witness nothing, since the writes in them
    /// were made where nothing could be read, and those across a boundary
    /// (D17).
    fn drop_apart(&mut self, shown: &mut Shown, tenant: Option<&[u32]>) -> Result2<(), S::Error> {
        let mut kept = Vec::new();
        for (pid, codes) in std::mem::take(&mut shown.0) {
            let known = self.project(&pid)?;
            let outside = self.outside(&known)?;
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
