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
use crate::membership_lines::{line_import, ImportCandidate};
use crate::membership_records::identity::{
    ImportedProject, PortableIdentity, EXPORT_WITNESSES, IMPORT_CONTRADICTION, IMPORT_ONE_WITNESS,
    IMPORT_SEVERAL,
};
use crate::membership_records::records::{Checkout, IMPORT};
use crate::pyvalue::{repr_str, PyError, PyStr, PyValue};
use crate::store::caller::UNRESOLVED_STATES;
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
    fn imported_before(&mut self, marker: &[u32]) -> Result2<Option<PyStr>, S::Error> {
        let store = std::rc::Rc::clone(&self.store);
        let mut found = None;
        log_each(&*store, Some(&["project_minted"]), None, |row| {
            let payload = match json::loads(&cps(&row.payload)) {
                Ok(payload) => payload,
                Err(PyError::ValueError) => return Ok(ControlFlow::Continue(())),
                Err(e) => return raise("RecursionError", format!("{e:?}")),
            };
            if matches!(payload.get("reason"), Some(PyValue::Str(reason)) if reason == marker) {
                found = Some(str_of(payload.get("project").unwrap_or(&PyValue::None))?);
            }
            Ok(ControlFlow::Continue(()))
        })?;
        match found {
            Some(id) if self.all_projects()?.get(&id).is_some() => Ok(Some(self.canon(&id)?)),
            _ => Ok(None),
        }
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
        self.call(|m| m.import_identity_in(identity, from, parent))
    }

    fn import_identity_in(
        &mut self,
        identity: &PortableIdentity,
        from: Source<'_>,
        parent: Option<&[u32]>,
    ) -> Result2<ImportedProject, S::Error> {
        let unknown = cps("unknown");
        let store = from.store.filter(|id| !id.is_empty()).unwrap_or(&unknown);
        let digest = cps(&identity.digest());
        let marker = [&cps("import:"), store, &cps(":"), &digest].concat();
        if let Some(earlier) = self.imported_before(&marker)? {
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
        let parent = match parent {
            Some(parent) => self.canonical(Some(parent))?,
            None => None,
        };
        let tenant = match &parent {
            Some(parent) => self.project(parent)?.tenant,
            None => None,
        };
        let (codes, target, reason) = self.judged(identity, tenant.as_deref())?;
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
        let named = [&cps("import:"), from.source].concat();
        for commit in &identity.witnesses {
            self.add_witness_in(&p.id, commit, &named, None)?;
        }
        self.add_remotes(&p.id, &identity.remotes)?;
        let evidence = [&cps("import from "), from.source].concat();
        for fid in &identity.file_ids {
            if self.file_binding_read(fid)?.is_none() {
                self.bind_file(fid, &p.id, &evidence, false, None, None)?;
            }
        }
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

    /// The project that `identity` is of beyond doubt, if there is one: what
    /// [`Self::import_identity`] joins with no question. And every project
    /// that shows something it shows. Nothing is written.
    pub fn joined(
        &mut self,
        identity: &PortableIdentity,
        parent: Option<&[u32]>,
    ) -> Result2<Joined, S::Error> {
        self.call(|m| {
            let tenant = match parent {
                Some(parent) => {
                    let parent = m.canon(parent)?;
                    m.project(&parent)?.tenant
                }
                None => None,
            };
            let (codes, found, _) = m.judged(identity, tenant.as_deref())?;
            Ok((found, codes.into_iter().map(|(id, _)| id).collect()))
        })
    }

    /// The local projects that show something `identity` shows, by what, the
    /// one of them that it is, and why it is none where it is not.
    fn judged(
        &mut self,
        identity: &PortableIdentity,
        tenant: Option<&[u32]>,
    ) -> Result2<Judged, S::Error> {
        let mut shown = self.shown_of(identity)?;
        self.drop_apart(&mut shown, tenant)?;
        let mut codes: Vec<(PyStr, Vec<PyStr>)> = shown
            .0
            .iter()
            .map(|(id, codes)| (id.clone(), codes.iter().map(|code| cps(code)).collect()))
            .collect();
        codes.sort();
        let (filed, strong) = (shown.with(&[F]), shown.with(&[H, R]));
        // The file says one project and the commits say another.
        let seen = shown.with(&[H]);
        let contradiction = matches!(filed.as_slice(), [one]
            if !identity.witnesses.is_empty() && !seen.is_empty() && !seen.contains(one));
        let target = match (filed.as_slice(), strong.as_slice()) {
            ([one], _) if !contradiction => Some(one),
            ([], [one]) => Some(one),
            _ => None,
        };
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
        } else if filed.len() > 1 || strong.len() > 1 {
            IMPORT_SEVERAL
        } else {
            IMPORT_ONE_WITNESS
        };
        Ok((codes, found, reason))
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
    fn drop_apart(&mut self, shown: &mut Shown, tenant: Option<&[u32]>) -> Result2<(), S::Error> {
        let mut kept = Vec::new();
        for (pid, codes) in std::mem::take(&mut shown.0) {
            let known = self.project(&pid)?;
            let outside = match (known.boundary, &known.parent) {
                (false, _) => known.tenant,
                (true, Some(parent)) if !parent.is_empty() => {
                    let parent = self.canon(parent)?;
                    self.project(&parent)?.tenant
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
