//! The ladder's plan and leaves (`membership_resolve.py`): the liveness
//! plan read before the resolution's transaction (`_liveness_plan`,
//! 519-595), its prefetch into the model's live map
//! (`prefetch_liveness`, 598-651), the folder projects above a
//! repository (`_enclosing`, 722-770), the tenant a root file names
//! (`_filed_tenant`, 773-783) and the folder checkout `git init` turned
//! into a repository (`_folder_became_repository`, 896-951), with
//! `Location.enclosing_files`, `Location.main_root` and
//! `Location.main_file` (`membership_records.py`).
//!
//! Effects are arguments. `_rung_two`'s `loc.history` and
//! `_shared_remint` are the caller's, as in `rung`; `membership_alias.
//! planned` is the caller's [`Planned`]; a view's liveness is read
//! through [`ReadLiveness`], which the model's own seam and the witness
//! exchange's [`AnsweredLiveness`] implement.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::ControlFlow;
use std::rc::Rc;
use std::sync::Arc;

use super::shared_heal::{log_each, MembershipLog};
use super::views::{is, Remint};
use super::{column, Error, Membership, MembershipStore, Query, Result2};
use crate::capture::location::{Location, ObjectKey, ProjectFileRef, Sameness};
use crate::capture::paths::{inside, norm};
use crate::capture::{Kind, State};
use crate::fsdata::Flavour;
use crate::json;
use crate::location_witness::NeedWitnesses;
use crate::membership_lines::{line_folder_project, Raised};
use crate::membership_records::paths::{self, basename, same_path};
use crate::membership_records::records::{
    live_key, Checkout, HistoryReader, LiveKey, View, FOLDER, PRIMARY, UNRESOLVED,
};
use crate::membership_records::same_number;
use crate::membership_rows::root_file;
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::{cps, to_string};
use crate::witness_questions::AnsweredLiveness;

/// A view whose liveness the ladder may read, with its checkout. The
/// checkout is shared by the pairs of its views, as the reference's one
/// `Checkout` object is: a checkout of many views is not copied per view.
pub type Pair = (Arc<Checkout>, View);

/// `membership_alias.planned(self, projects, loc, k)`, which the caller
/// supplies: the projects one of `projects` may merge into, and the
/// checkouts whose views the alias rule reads.
pub type Planned<'a, S> =
    &'a mut dyn FnMut(
        &mut Membership<S>,
        &[PyStr],
        &Location,
        Option<&Checkout>,
    ) -> Result2<(Vec<PyStr>, Vec<Checkout>), <S as MembershipStore>::Error>;

/// `_enclosing`'s answer: the chain nearest first, the tenant, the lines.
pub type Enclosing = (Vec<PyStr>, Option<PyStr>, Vec<PyStr>);

/// What one read of a view's liveness gives: its state, the question a
/// client must answer first, or another raise (left to the transaction).
#[derive(Clone, Debug, PartialEq)]
pub enum LiveRead {
    State(PyStr),
    Need(NeedWitnesses),
    Raised,
}

/// A liveness read one view at a time that may raise.
pub trait ReadLiveness {
    fn read_liveness(&self, k: &Checkout, v: &View) -> LiveRead;
}

/// The model's own seam (`Liveness`) answers a state and never raises.
impl<F: Fn(&Checkout, &View) -> PyStr + ?Sized> ReadLiveness for F {
    fn read_liveness(&self, k: &Checkout, v: &View) -> LiveRead {
        LiveRead::State(self(k, v))
    }
}

/// The witness exchange's liveness: a view the client did not answer
/// raises the question naming it.
impl ReadLiveness for AnsweredLiveness {
    fn read_liveness(&self, k: &Checkout, v: &View) -> LiveRead {
        match self.call(k, v) {
            Ok(state) => LiveRead::State(state),
            Err(question) => LiveRead::Need(NeedWitnesses { question }),
        }
    }
}

/// What `prefetch_liveness` raises after keeping every state it read:
/// the joined question, or the raise of joining or of the batch reader's
/// answer (`zip(..., strict=True)`).
#[derive(Clone, Debug, PartialEq)]
pub enum Unread {
    Need(NeedWitnesses),
    Raised(Raised),
}

/// `Location.enclosing_files`: the project files above the repository's
/// root, or above a folder checkout's own file.
pub fn enclosing_files(loc: &Location) -> Vec<&ProjectFileRef> {
    if loc.kind == Some(Kind::Folder) {
        return loc.files.iter().skip(1).collect();
    }
    match &loc.root {
        None => loc.files.iter().collect(),
        Some(root) => loc.files.iter().filter(|f| !inside(&f.dir, root)).collect(),
    }
}

/// `Location.main_root`: the main working tree of a linked worktree's
/// repository.
pub fn main_root(loc: &Location) -> Option<PyStr> {
    let kind = loc.kind.map(|k| cps(k.as_str()));
    paths::main_root(
        Flavour::host(),
        kind.as_deref(),
        loc.git_dir.as_deref(),
        loc.main_tree,
    )
}

/// `Location.main_file`: the project file at the main working tree's
/// root, for a linked worktree inside that tree (ENG-441).
pub fn main_file(loc: &Location) -> Option<&ProjectFileRef> {
    let main = main_root(loc)?;
    enclosing_files(loc)
        .into_iter()
        .find(|f| same_path(&f.dir, &main))
}

/// The repository's own project files (`_declares_boundary`): the one at
/// its root, then the one at the main working tree's around a linked
/// worktree, each where it says ``boundary = true``. None for a folder.
pub fn boundary_files(loc: &Location) -> impl Iterator<Item = &ProjectFileRef> {
    let of_repository = loc.kind != Some(Kind::Folder);
    let own = root_file(loc).filter(|_| of_repository);
    let main = main_file(loc).filter(|_| of_repository);
    own.into_iter().chain(main).filter(|f| f.boundary)
}

/// `json.loads(row.payload)` of a membership log row.
pub(crate) fn payload_of<E>(payload: &str) -> Result2<PyValue, E> {
    json::loads_detailed(&cps(payload)).map_err(|e| {
        Error::Raised(Raised {
            class: e.name(),
            message: String::new(),
        })
    })
}

/// `dataclasses.asdict(key)`.
pub(crate) fn key_dict(k: &ObjectKey) -> PyValue {
    let birth = k.birth.clone().map_or(PyValue::None, PyValue::Str);
    PyValue::Dict(vec![
        (PyValue::str("device"), PyValue::Str(k.device.clone())),
        (PyValue::str("inode"), PyValue::Str(k.inode.clone())),
        (PyValue::str("birth"), birth),
    ])
}

fn opt(v: Option<&PyStr>) -> PyValue {
    v.map_or(PyValue::None, |s| PyValue::Str(s.clone()))
}

fn text(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

/// The plan's pairs by `(k.id, v.path)`, the first met kept, in the
/// order first met (`pairs.setdefault`).
#[derive(Default)]
struct Plan {
    seen: HashSet<(PyStr, PyStr)>,
    out: Vec<Pair>,
}

impl Plan {
    /// `add(ks)`: each checkout's views on `machine`, an unresolved
    /// checkout left out.
    fn add(&mut self, machine: &[u32], ks: impl IntoIterator<Item = Checkout>) {
        for k in ks {
            if is(&k.kind, UNRESOLVED) {
                continue;
            }
            let k = Arc::new(k);
            for v in k.views_on(machine) {
                if self.seen.insert((k.id.clone(), v.path.clone())) {
                    self.out.push((Arc::clone(&k), v.clone()));
                }
            }
        }
    }
}

impl<S: MembershipLog> Membership<S> {
    /// `_liveness_plan(self, loc)` (519-595): the recorded views on this
    /// machine whose liveness the ladder may read for `loc`. `history`
    /// and `remint` are `_rung_two`'s; `planned` stands for
    /// `membership_alias.planned`. Any error ends the plan with the pairs
    /// gathered so far (the reference's bare `except Exception`).
    pub fn liveness_plan(
        &mut self,
        loc: &Location,
        history: Option<&dyn HistoryReader<S::Error>>,
        remint: Remint<'_, S::Error>,
        planned: Planned<'_, S>,
    ) -> Vec<Pair> {
        if loc.state == State::Indeterminate {
            return Vec::new();
        }
        let mut plan = Plan::default();
        let _ = self.plan_into(&mut plan, loc, history, remint, planned);
        plan.out
    }

    fn plan_into(
        &mut self,
        plan: &mut Plan,
        loc: &Location,
        history: Option<&dyn HistoryReader<S::Error>>,
        remint: Remint<'_, S::Error>,
        planned: Planned<'_, S>,
    ) -> Result2<(), S::Error> {
        let machine = self.machine.clone();
        let path = match &loc.root {
            Some(r) if !r.is_empty() => r,
            _ => &loc.cwd,
        };
        self.forget_projects();
        let (k, _how, _first, settled) = self.rung_two(loc, history, remint)?;
        if let Some(k) = k {
            if !k
                .views_on(&loc.machine)
                .iter()
                .any(|v| same_path(&v.path, path))
            {
                plan.add(&machine, [k.clone()]);
            }
            let (also, held) = planned(self, std::slice::from_ref(&k.project), loc, Some(&k))?;
            plan.add(&machine, held);
            let mut asked = vec![k.project.clone()];
            asked.extend(also);
            plan.add(
                &machine,
                self.asked_plan(&asked, Some(&k), settled.as_ref())?,
            );
            return Ok(());
        }
        let at = |col: &str, key: &ObjectKey| {
            vec![
                (cps("machine"), text(&loc.machine)),
                (cps(&format!("{col}_device")), text(&key.device)),
                (cps(&format!("{col}_inode")), text(&key.inode)),
            ]
        };
        if let Some(common) = &loc.common_object_key {
            for col in ["common", "object"] {
                plan.add(&machine, self.checkouts_where(Some(at(col, common)), None)?);
            }
        }
        let query = Query {
            where_: Some(vec![
                (cps("machine"), text(&loc.machine)),
                (cps("path"), PyValue::Str(norm(path))),
            ]),
            ..Query::default()
        };
        let rows = self.read("checkout_views", &query)?;
        if !rows.is_empty() {
            let mut ids = Vec::with_capacity(rows.len());
            for r in &rows {
                ids.push(column(r, "checkout")?.clone());
            }
            plan.add(
                &machine,
                self.checkouts_where(None, Some((cps("id"), ids)))?,
            );
        }
        let token = loc.token.as_ref().filter(|t| !t.is_empty());
        if let Some(t) = token {
            plan.add(&machine, self.checkouts(Some(t))?);
        }
        let bound = match root_file(loc) {
            Some(rf) => self.file_binding_read(&rf.id)?,
            None => None,
        };
        if let Some(b) = &bound {
            plan.add(&machine, self.checkouts_of(b)?);
        }
        if !loc.born() && token.is_none() && loc.manifest.is_some() {
            let witnessed = self.witnessed()?;
            let bare: Vec<PyStr> = self
                .projects()?
                .into_iter()
                .map(|p| p.id)
                .filter(|id| !witnessed.contains(id))
                .collect();
            for ks in self
                .checkouts_by_project(&bare, Some(&loc.machine))?
                .into_values()
            {
                plan.add(&machine, ks);
            }
        }
        // The reference's set, in the order first met (`asked_plan` reads
        // it as a set; `planned` is given it in this order).
        let mut projects: Vec<PyStr> = Vec::new();
        let mut met: HashSet<&PyStr> = HashSet::new();
        for (k, _) in &plan.out {
            if met.insert(&k.project) {
                projects.push(k.project.clone());
            }
        }
        if let Some(b) = bound.filter(|b| !met.contains(b)) {
            projects.push(b);
        }
        let (also, held) = planned(self, &projects, loc, None)?;
        plan.add(&machine, held);
        projects.extend(also);
        plan.add(&machine, self.asked_plan(&projects, None, None)?);
        Ok(())
    }
}

impl<S: MembershipStore> Membership<S> {
    /// `prefetch_liveness(pairs)` (598-651) over the model's own liveness.
    pub fn prefetch_liveness(&mut self, pairs: &[Pair]) -> Result<(), Unread> {
        self.prefetch_with(pairs, None)
    }

    /// `prefetch_liveness(pairs)` read through `read`, a liveness that may
    /// raise (the witness exchange's), one view at a time. `read` is the
    /// reader in every case: a model built with the default liveness does
    /// not read through its batch reader here, since in the reference a
    /// model whose liveness is the exchange's has no batch reader.
    pub fn prefetch_liveness_with(
        &mut self,
        pairs: &[Pair],
        read: &dyn ReadLiveness,
    ) -> Result<(), Unread> {
        self.prefetch_with(pairs, Some(read))
    }

    fn prefetch_with(
        &mut self,
        pairs: &[Pair],
        read: Option<&dyn ReadLiveness>,
    ) -> Result<(), Unread> {
        let Some(live) = self.live.as_ref() else {
            return Ok(());
        };
        // `{_live_key(k, v): (k, v) for ...}`: a key keeps the place it
        // was first met and the pair met last.
        let mut at: HashMap<LiveKey, usize> = HashMap::new();
        let mut todo: Vec<(LiveKey, &Pair)> = Vec::new();
        for p in pairs {
            let key = live_key(&p.0, &p.1);
            if live.contains_key(&key) {
                continue;
            }
            match at.get(&key) {
                Some(&i) => todo[i].1 = p,
                None => {
                    at.insert(key.clone(), todo.len());
                    todo.push((key, p));
                }
            }
        }
        if todo.is_empty() {
            return Ok(());
        }
        let mut needs: Vec<NeedWitnesses> = Vec::new();
        let states: Vec<Option<PyStr>> = match (read, &self.liveness_many) {
            (None, Some(many)) => {
                let batch: Vec<(&Checkout, &View)> =
                    todo.iter().map(|(_, (k, v))| (&**k, v)).collect();
                let got = many(&batch);
                if got.len() != batch.len() {
                    return Err(Unread::Raised(Raised {
                        class: "ValueError",
                        message: "zip() arguments differ in length".into(),
                    }));
                }
                got
            }
            (read, _) => {
                let own: &dyn ReadLiveness = &self.liveness;
                let read = read.unwrap_or(own);
                todo.iter()
                    .map(|(_, (k, v))| match read.read_liveness(k, v) {
                        LiveRead::State(s) => Some(s),
                        LiveRead::Need(n) => {
                            needs.push(n);
                            None
                        }
                        LiveRead::Raised => None,
                    })
                    .collect()
            }
        };
        let keys: Vec<LiveKey> = todo.into_iter().map(|(key, _)| key).collect();
        if let Some(live) = self.live.as_mut() {
            for (key, state) in keys.into_iter().zip(states) {
                if let Some(state) = state {
                    live.insert(key, state);
                }
            }
        }
        if needs.is_empty() {
            return Ok(());
        }
        match NeedWitnesses::joined(&needs) {
            Ok(joined) => Err(Unread::Need(joined)),
            Err(e) => Err(Unread::Raised(Raised {
                class: e.name(),
                message: String::new(),
            })),
        }
    }

    /// `_keep_folder(loc, files, project_id)`: the folder of the last of
    /// `files`, those further out before it, is the project's checkout from
    /// here on.
    fn keep_folder(
        &mut self,
        loc: &Location,
        files: &[&ProjectFileRef],
        project_id: &[u32],
    ) -> Result2<(), S::Error> {
        let Some(f) = files.last().filter(|f| f.object_key.is_some()) else {
            return Ok(());
        };
        let files = files.iter().rev().map(|g| (*g).clone()).collect();
        let reason = cps("folder_file_first_sight");
        self.register(&folder_location(loc, f, files), project_id, &reason)?;
        Ok(())
    }

    /// `_enclosing(loc)` (722-770): the folder projects above the
    /// repository, nearest first, each bound from its file at first
    /// sight; the nearest boundary among them; and the lines shown.
    ///
    /// The files inside the main working tree around a linked worktree are
    /// no workspaces and are passed over, bound or not (ENG-441): the one at
    /// its root names the repository, whose worktrees have its project on
    /// their own chain, and one below the root a sub-project of the main
    /// checkout's.
    pub fn enclosing(&mut self, loc: &Location) -> Result2<Enclosing, S::Error> {
        let mut chain: Vec<PyStr> = Vec::new();
        let mut tenant: Option<PyStr> = None;
        let mut lines: Vec<PyStr> = Vec::new();
        let main = main_root(loc);
        let mut outer = enclosing_files(loc);
        outer.reverse();
        for (depth, f) in outer.iter().enumerate() {
            if main.as_ref().is_some_and(|m| inside(&f.dir, m)) {
                continue;
            }
            let pid = match self.bound_by(&f.id)? {
                Some((pid, imported)) => {
                    if imported && f.boundary && self.project(&pid)?.boundary {
                        // An import made the boundary before its file was here:
                        // what is in the folder goes inside now, as at a file's
                        // first sight, and the binding says so from here on.
                        self.take_inside(&pid, Some(&f.dir), tenant.as_deref())?;
                        let evidence = [&cps("first sight of "), &f.path[..]].concat();
                        self.bind_file(&f.id, &pid, &evidence, false, None, Some(&f.dir))?;
                        if self.checkouts_of(&pid)?.is_empty() {
                            self.keep_folder(loc, &outer[..=depth], &pid)?;
                        }
                    }
                    lines.extend(self.file_flag(f, &pid)?);
                    pid
                }
                None => {
                    let name = if f.name.is_empty() {
                        basename(&f.dir)
                    } else {
                        f.name.clone()
                    };
                    let reason = cps("folder_file_first_sight");
                    let p = self.mint_project(
                        &name,
                        &reason,
                        None,
                        chain.last().cloned(),
                        tenant.clone(),
                        true,
                        false,
                    )?;
                    let mut evidence = cps("first sight of ");
                    evidence.extend_from_slice(&f.path);
                    self.bind_file(&f.id, &p.id, &evidence, f.boundary, None, Some(&f.dir))?;
                    self.keep_folder(loc, &outer[..=depth], &p.id)?;
                    lines.push(line_folder_project(&f.dir, &p.name, f.boundary));
                    p.id
                }
            };
            let pid = self.canon(&pid)?;
            chain.push(pid.clone());
            if self.project(&pid)?.boundary {
                tenant = Some(pid);
            }
        }
        chain.reverse();
        Ok((chain, tenant, lines))
    }

    /// `_filed_tenant(loc, tenant)` (773-783): the boundary project a
    /// repository's root file is bound to, else `tenant`.
    pub fn filed_tenant(
        &mut self,
        loc: &Location,
        tenant: Option<PyStr>,
    ) -> Result2<Option<PyStr>, S::Error> {
        let rf = if loc.kind == Some(Kind::Folder) {
            None
        } else {
            root_file(loc)
        };
        let Some(rf) = rf else {
            return Ok(tenant);
        };
        match self.file_binding_read(&rf.id)? {
            Some(bound) if self.project(&bound)?.boundary => Ok(Some(bound)),
            _ => Ok(tenant),
        }
    }

    /// `_main_tenant(loc, tenant)`: `_filed_tenant` at the first sight of a
    /// linked worktree inside its main working tree, by the file at the main
    /// root, where no file of its own is bound (ENG-441).
    pub fn main_tenant(
        &mut self,
        loc: &Location,
        tenant: Option<&[u32]>,
    ) -> Result2<Option<PyStr>, S::Error> {
        let outer = tenant.map(<[u32]>::to_vec);
        let Some(mf) = main_file(loc) else {
            return Ok(outer);
        };
        if let Some(rf) = root_file(loc) {
            if self.file_binding_read(&rf.id)?.is_some() {
                return Ok(outer);
            }
        }
        match self.file_binding_read(&mf.id)? {
            Some(bound) if self.project(&bound)?.boundary => Ok(Some(bound)),
            _ => Ok(outer),
        }
    }

    /// `_declares_boundary(loc)`: whether one of the repository's own
    /// project files says ``boundary = true`` and is bound to no project
    /// yet. The project it will name is a tenant no known project sits in,
    /// so at first sight none is a candidate (ENG-441).
    pub fn declares_boundary(&mut self, loc: &Location) -> Result2<bool, S::Error> {
        let mut found = false;
        for f in boundary_files(loc) {
            found |= self.file_binding_read(&f.id)?.is_none();
        }
        Ok(found)
    }

    /// `_seen_in(project_id, folders)`: whether a checkout of the project was
    /// last seen here in one of `folders`, live or not. Its `git_dir` does not
    /// count: that is where it was first seen, and it may have moved since.
    pub fn seen_in(&mut self, project_id: &[u32], folders: &[PyStr]) -> Result2<bool, S::Error> {
        let machine = self.machine.clone();
        for k in self.checkouts_of(project_id)? {
            if let Some(v) = k.views_on(&machine).last() {
                if folders.iter().any(|d| inside(&v.path, d)) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// `_of_store(loc)`: this machine's checkouts recorded in `loc`'s
    /// object store, by id, none retired and none told apart from it by
    /// birth time.
    pub fn of_store(&mut self, loc: &Location) -> Result2<Vec<Checkout>, S::Error> {
        let Some(key) = loc.common_object_key.as_ref() else {
            return Ok(Vec::new());
        };
        let mut found: BTreeMap<PyStr, Checkout> = BTreeMap::new();
        for column in ["common", "object"] {
            let at = vec![
                (cps("machine"), text(&loc.machine)),
                (cps(&format!("{column}_device")), text(&key.device)),
                (cps(&format!("{column}_inode")), text(&key.inode)),
            ];
            for k in self.checkouts_where(Some(at), None)? {
                if !is(&k.kind, FOLDER) && !is(&k.kind, UNRESOLVED) && !k.retired {
                    found.insert(k.id.clone(), k);
                }
            }
        }
        let of_key = |k: &Checkout, verdict: Sameness| {
            [&k.common_object_key, &k.object_key]
                .into_iter()
                .flatten()
                .any(|o| o.compare(Some(key)) == verdict)
        };
        Ok(found
            .into_values()
            .filter(|k| {
                of_key(k, Sameness::Same)
                    || (of_key(k, Sameness::Unproven) && self.by_pointer(k, loc))
            })
            .collect())
    }

    /// `_main_checkout(loc)`: the main checkout of the linked worktree at
    /// `loc`, where the store holds it.
    pub fn main_checkout(&mut self, loc: &Location) -> Result2<Option<Checkout>, S::Error> {
        let Some(key) = loc.common_object_key.as_ref() else {
            return Ok(None);
        };
        for k in self.of_store(loc)? {
            let proven = k
                .object_key
                .as_ref()
                .is_some_and(|own| own.compare(Some(key)) != Sameness::Different);
            if is(&k.kind, PRIMARY) && proven {
                return Ok(Some(k));
            }
        }
        Ok(None)
    }

    /// `_main_folder(loc)`: the folder checkout of the main working tree
    /// around a linked worktree, which a repository nested in it, seen
    /// first, took for a workspace: the folder's own object and its project
    /// file name it (ENG-441).
    pub fn main_folder(&mut self, loc: &Location) -> Result2<Option<Checkout>, S::Error> {
        let Some(mf) = main_file(loc) else {
            return Ok(None);
        };
        let Some(key) = mf.object_key.as_ref() else {
            return Ok(None);
        };
        let Some(bound) = self.file_binding_read(&mf.id)? else {
            return Ok(None);
        };
        let at = vec![
            (cps("machine"), text(&loc.machine)),
            (cps("object_device"), text(&key.device)),
            (cps("object_inode"), text(&key.inode)),
        ];
        for k in self.checkouts_where(Some(at), None)? {
            let same = k
                .object_key
                .as_ref()
                .is_some_and(|own| own.compare(Some(key)) != Sameness::Different);
            if is(&k.kind, FOLDER) && same && self.canon(&k.project)? == bound {
                return Ok(Some(k));
            }
        }
        Ok(None)
    }

    /// `_folder_became_repository(loc)` (896-951): the folder checkout at
    /// the working tree's root object whose project the root file names,
    /// re-keyed to the git directory; a `checkout_rekeyed` row only where
    /// the device or the inode changed.
    pub fn folder_became_repository(
        &mut self,
        loc: &Location,
    ) -> Result2<Option<Checkout>, S::Error> {
        let (Some(rf), Some(key)) = (root_file(loc), loc.root_object_key.as_ref()) else {
            return Ok(None);
        };
        if loc.kind != Some(Kind::Primary) {
            return Ok(None);
        }
        let Some(bound) = self.file_binding_read(&rf.id)? else {
            return Ok(None);
        };
        let at = vec![
            (cps("machine"), text(&loc.machine)),
            (cps("object_device"), text(&key.device)),
            (cps("object_inode"), text(&key.inode)),
        ];
        for k in self.checkouts_where(Some(at), None)? {
            let Some(old) = k.object_key.clone() else {
                continue;
            };
            if !is(&k.kind, FOLDER)
                || old.compare(Some(key)) == Sameness::Different
                || self.canon(&k.project)? != bound
            {
                continue;
            }
            let k = self.put_checkout(Checkout {
                kind: cps(PRIMARY),
                object_key: loc.object_key.clone(),
                common_object_key: loc.common_object_key.clone(),
                git_dir: loc.git_dir.clone(),
                stamps: loc.stamps.clone(),
                ticks: loc.ticks,
                remotes: loc.remote_keys.iter().cloned().collect(),
                ..k
            })?;
            if !same_number(Some(&old), loc.object_key.as_ref()) {
                self.event(
                    "checkout_rekeyed",
                    vec![
                        ("checkout", text(&k.id)),
                        ("path", opt(loc.root.as_ref())),
                        ("old_object", key_dict(&old)),
                        (
                            "new_object",
                            loc.object_key.as_ref().map_or(PyValue::None, key_dict),
                        ),
                        (
                            "evidence",
                            PyValue::str(
                                "git init in a folder project: the folder's own object \
                                 and its project file",
                            ),
                        ),
                    ],
                )?;
            }
            return Ok(Some(k));
        }
        Ok(None)
    }
}

impl<S: MembershipLog> Membership<S> {
    /// `_bind_main_file(k, loc, pid, first)`: the project file at the main
    /// working tree's root, met from the linked worktree `k` inside that
    /// tree before the main checkout showed it, bound to that checkout's
    /// project where it is known, else to `k`'s: one still in question at
    /// first sight only, and none where `project new` split `k` or another
    /// of the store's checkouts off (ENG-441).
    pub fn bind_main_file(
        &mut self,
        k: &Checkout,
        loc: &Location,
        pid: &[u32],
        first: bool,
    ) -> Result2<(), S::Error> {
        let Some(mf) = main_file(loc) else {
            return Ok(());
        };
        if self.file_binding_read(&mf.id)?.is_some() {
            return Ok(());
        }
        let mut settled = None;
        if let Some(main) = self.main_checkout(loc)? {
            let theirs = self.canon(&main.project)?;
            let question = self.project(&theirs)?.provisional;
            if question.is_none_or(|q| q.is_empty()) {
                settled = Some((main, theirs));
            }
        }
        let (to, evidence) = if let Some((main, theirs)) = settled {
            let mut evidence = cps("checkout ");
            evidence.extend_from_slice(&main.id);
            evidence.extend(cps(" at "));
            evidence.extend_from_slice(&mf.dir);
            evidence.extend(cps(", seen from a linked worktree"));
            (theirs, evidence)
        } else {
            let question = self.project(pid)?.provisional;
            if question.is_some_and(|q| !q.is_empty()) && !first {
                return Ok(());
            }
            for c in self.of_store(loc)? {
                if self.canon(&c.project)? != pid {
                    return Ok(());
                }
            }
            if self.split_off(pid)? {
                return Ok(());
            }
            let mut evidence = cps("linked worktree ");
            evidence.extend_from_slice(&k.id);
            evidence.extend(cps(" inside "));
            evidence.extend_from_slice(&mf.dir);
            (pid.to_vec(), evidence)
        };
        self.bind_file(&mf.id, &to, &evidence, mf.boundary, None, Some(&mf.dir))
    }

    /// `_repositorys(project_id, store)`: whether the project is one
    /// repository's alone: no checkout in it but those of its object store,
    /// `store`, one of which is the first checkout logged in it.
    pub(crate) fn repositorys(
        &mut self,
        project_id: &[u32],
        store: &[Checkout],
    ) -> Result2<bool, S::Error> {
        let of_store = |id: &PyStr| store.iter().any(|c| c.id == *id);
        if !self
            .checkouts_of(project_id)?
            .iter()
            .all(|k| of_store(&k.id))
        {
            return Ok(false);
        }
        let mut found = false;
        let log = Rc::clone(&self.store);
        let quoted = to_string(project_id).map(|p| format!("\"{p}\""));
        log_each(&*log, Some(&["checkout_put"]), None, |row| {
            if !quoted.as_ref().is_some_and(|q| row.payload.contains(q)) {
                return Ok(ControlFlow::Continue(()));
            }
            let payload = payload_of(&row.payload)?;
            let Some(put) = payload.get("checkout") else {
                return Ok(ControlFlow::Continue(()));
            };
            if !matches!(put.get("project"), Some(PyValue::Str(p)) if p == project_id) {
                return Ok(ControlFlow::Continue(()));
            }
            found = matches!(put.get("id"), Some(PyValue::Str(id)) if of_store(id));
            Ok(ControlFlow::Break(()))
        })?;
        Ok(found)
    }

    /// `_passed_wall(loc, project_id)`: the tenant the project sits in, where
    /// a file inside the main working tree around a linked worktree, which
    /// `_enclosing` passes over, declares it.
    pub fn passed_wall(
        &mut self,
        loc: &Location,
        project_id: &[u32],
    ) -> Result2<Option<PyStr>, S::Error> {
        let Some(main) = main_root(loc) else {
            return Ok(None);
        };
        let Some(tenant) = self.project(project_id)?.tenant else {
            return Ok(None);
        };
        for f in enclosing_files(loc) {
            if inside(&f.dir, &main) && self.file_binding_read(&f.id)?.as_ref() == Some(&tenant) {
                return Ok(Some(tenant));
            }
        }
        Ok(None)
    }

    /// `_split_off(project_id)`: whether `project new` made the project (its
    /// ``project_minted`` row).
    pub fn split_off(&mut self, project_id: &[u32]) -> Result2<bool, S::Error> {
        let mut found = false;
        let log = Rc::clone(&self.store);
        log_each(&*log, Some(&["project_minted"]), None, |row| {
            let payload = payload_of(&row.payload)?;
            let split =
                matches!(payload.get("reason"), Some(PyValue::Str(r)) if is(r, "declared_split"));
            if split && matches!(payload.get("project"), Some(PyValue::Str(p)) if p == project_id) {
                found = true;
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(found)
    }

    /// `_store_project(loc, pid)`: the project a new checkout of a known
    /// object store joins (S), where `pid` is the one `_by_common`'s
    /// checkout is in: the main checkout's; with that one not known, the
    /// repository's own project (for the main checkout itself also one that
    /// every checkout known has left, or else a split of theirs), and `pid`
    /// where there is none (ENG-441).
    pub fn store_project(&mut self, loc: &Location, pid: &[u32]) -> Result2<PyStr, S::Error> {
        if let Some(main) = self.main_checkout(loc)? {
            return self.canon(&main.project);
        }
        let store = self.of_store(loc)?;
        let mf = main_file(loc);
        let f = root_file(loc).or(mf);
        let bound = match f {
            Some(f) => self.file_binding_read(&f.id)?,
            None => None,
        };
        if let (Some(f), Some(bound)) = (f, bound.filter(|b| b != pid)) {
            if self.repositorys(&bound, &store)? {
                return Ok(bound);
            }
            // A folder project is the workspace a nested repository made of the
            // file: the main checkout's own first sight turns the one at its
            // root into its project, so a worktree inside it goes there too.
            // Beside one that an older client put in a project of its own, it
            // stays with that one (`split_before`).
            let known_inside = store
                .iter()
                .flat_map(|c| &c.views)
                .any(|v| inside(&v.path, &f.dir));
            if Some(f) == mf
                && self.project(&bound)?.folder
                && self.main_folder(loc)?.is_some()
                && (self.split_off(pid)? || !known_inside)
            {
                return Ok(bound);
            }
        }
        if !self.split_off(pid)? && self.repositorys(pid, &store)? {
            return Ok(pid.to_vec());
        }
        let mut theirs: BTreeSet<PyStr> = BTreeSet::new();
        for c in &store {
            theirs.insert(self.canon(&c.project)?);
        }
        for q in &theirs {
            if !self.split_off(q)? && self.repositorys(q, &store)? {
                return Ok(q.clone());
            }
        }
        if loc.kind == Some(Kind::Primary) {
            let began = self.began_in(&store)?;
            for q in began.into_iter().chain([pid.to_vec()]).chain(theirs) {
                if self.repositorys(&q, &store)? {
                    return Ok(q);
                }
            }
        }
        Ok(pid.to_vec())
    }

    /// `_began_in(store)`: the projects the checkouts of `store` were first
    /// in, merges followed, but for one the store holds no row of.
    fn began_in(&mut self, store: &[Checkout]) -> Result2<BTreeSet<PyStr>, S::Error> {
        let mut first: BTreeMap<PyStr, PyStr> = BTreeMap::new();
        let log = Rc::clone(&self.store);
        log_each(&*log, Some(&["checkout_put"]), None, |row| {
            let payload = payload_of(&row.payload)?;
            if let Some(put) = payload.get("checkout") {
                if let (Some(PyValue::Str(id)), Some(PyValue::Str(project))) =
                    (put.get("id"), put.get("project"))
                {
                    if store.iter().any(|c| c.id == *id) {
                        first.entry(id.clone()).or_insert_with(|| project.clone());
                    }
                }
            }
            Ok(ControlFlow::Continue(()))
        })?;
        let mut found = BTreeSet::new();
        for q in first.values() {
            let q = self.canon(q)?;
            if self.all_projects()?.get(&q).is_some() {
                found.insert(q);
            }
        }
        Ok(found)
    }

    /// `_apart_from(project_id)`: the projects this one matched at its first
    /// sight, and only the boundary its own file declares kept it apart
    /// from, merges followed.
    pub fn apart_from(&mut self, project_id: &[u32]) -> Result2<BTreeSet<PyStr>, S::Error> {
        let mut apart: Vec<PyStr> = Vec::new();
        let log = Rc::clone(&self.store);
        log_each(&*log, Some(&["project_minted"]), None, |row| {
            let payload = payload_of(&row.payload)?;
            if !matches!(payload.get("project"), Some(PyValue::Str(p)) if p == project_id) {
                return Ok(ControlFlow::Continue(()));
            }
            if let Some(PyValue::List(pids)) = payload.get("apart") {
                apart.extend(pids.iter().filter_map(|p| match p {
                    PyValue::Str(p) => Some(p.clone()),
                    _ => None,
                }));
            }
            Ok(ControlFlow::Break(()))
        })?;
        apart.iter().map(|p| self.canon(p)).collect()
    }

    /// `_split_before(loc, pid)`: the main checkout's project, where a client
    /// from before ENG-441 took the file at the main root for a workspace's
    /// and so split it from the linked worktree's, `pid`. None where the
    /// split was asked for (`project new`) and where the two are in different
    /// tenants.
    pub fn split_before(
        &mut self,
        loc: &Location,
        pid: &[u32],
    ) -> Result2<Option<PyStr>, S::Error> {
        let Some(mf) = main_file(loc) else {
            return Ok(None);
        };
        let Some(bound) = self.file_binding_read(&mf.id)?.filter(|b| b != pid) else {
            return Ok(None);
        };
        let theirs = self.project(&bound)?;
        if !theirs.folder || theirs.tenant != self.project(pid)?.tenant {
            return Ok(None);
        }
        let mut held = false;
        for c in self.of_store(loc)? {
            if is(&c.kind, PRIMARY) && self.canon(&c.project)? == bound {
                held = true;
                break;
            }
        }
        if !held && self.main_folder(loc)?.is_none() {
            return Ok(None);
        }
        Ok(if self.split_off(pid)? {
            None
        } else {
            Some(bound)
        })
    }
}

/// The folder `_enclosing` registers: a FOLDER location at `f`'s
/// directory, its object `f`'s, with `files` nearest first.
fn folder_location(loc: &Location, f: &ProjectFileRef, files: Vec<ProjectFileRef>) -> Location {
    Location {
        machine: loc.machine.clone(),
        cwd: f.dir.clone(),
        state: State::Outside,
        root: Some(f.dir.clone()),
        kind: Some(Kind::Folder),
        git_dir: None,
        object_key: f.object_key.clone(),
        common_object_key: None,
        root_object_key: None,
        head: None,
        branch: None,
        ref_tips: Vec::new(),
        remote_keys: Default::default(),
        alias_keys: Default::default(),
        other_keys: Default::default(),
        shallow: false,
        token: None,
        token_written: None,
        token_status: cps("n/a"),
        stamps: Vec::new(),
        ticks: None,
        files,
        file_tracked: None,
        evicted: false,
        detail: Vec::new(),
        manifest: None,
        session: None,
        main_tree: false,
    }
}
