//! `admission.Admission` (`admission.py` 166-385): one surface's
//! admission for one caller, for one request, as a stateful handle.
//!
//! The decision is `store::caller`'s (`Admission::project_home`,
//! `admitted`, `relation`, `Membership::named`); this handle adds what
//! the reference's object keeps between calls: the homes rows read so far
//! (`_record_homes`), the homes of recorded projects (`_project_homes`),
//! the projects a scope list names (`_named`), and this surface's answers
//! by project (`_by_project`). `_by_home` is not kept: `admitted` is a
//! pure function of the home and costs less than a key over the home's
//! chain and names would. A clone is the same object (it shares every
//! memo); [`AdmissionHandle::on`] is the reference's `on`, sharing the
//! three homes memos and starting its own answers.
//!
//! The homes rows are read through [`HomesSource`] (an effect the caller
//! hands in: `membership::Membership::homes` over the store binding, or a
//! test double); the projects through a read the caller hands in, made
//! when first needed and again after each homes read, as the reference's
//! `Membership.homes` drops `_projects`. A record with no row is
//! remembered as having none, so each id is read at most once across
//! clones and `on`.
//!
//! The crate's `RecordView` and `DriftScope` have infallible `prime` and
//! answers. There the first error ends the request, as the reference's
//! raise does: the handle keeps it for every clone and every `on` of the
//! request, answers False from then on without reading, and
//! [`AdmissionHandle::checked`] turns a computation over those views into
//! the error. The fallible inherent methods (`try_prime`,
//! `try_admits_id`, ...) raise where the reference raises.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Debug;
use std::rc::Rc;

use crate::admission::{CountedRecords, DriftScope};
use crate::in_force::RecordView;
use crate::membership::queries::{HomeRow, ScopeReader};
use crate::membership::{Error, Membership as Model};
use crate::pyvalue::PyStr;
use crate::search::outer::{self, EffectError};
use crate::standing::Admission as StandingAdmission;
use crate::store::caller::{
    self, admitted, relation, Home, Membership, ModelError, Relation, Resolution, Surface, Val,
    GLOBAL, NO_RESOLUTION, UNRESOLVED_STATES,
};
use crate::store::pool;
use crate::unicode::cps;

/// `Membership.homes(record_ids)`: the homes rows of the ids asked, one
/// read, keyed by record id; an id with no row is absent.
pub trait HomesSource {
    fn homes(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, HomeRow)>, EffectError>;
}

impl<S: ScopeReader> HomesSource for Model<S>
where
    S::Error: Debug,
{
    fn homes(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, HomeRow)>, EffectError> {
        Model::homes(self, ids).map_err(|e| match e {
            Error::Raised(r) => EffectError(r.class.to_owned()),
            Error::Store(e) => EffectError(format!("{e:?}")),
        })
    }
}

/// `Membership._all_projects`'s read: the project table as it stands.
pub type ProjectsRead = Box<dyn FnMut() -> Membership>;

/// The reference's `model`: the projects and the homes rows.
pub struct Sources {
    read_projects: RefCell<ProjectsRead>,
    /// `_projects`: the last read that succeeded, until the next homes
    /// read.
    projects: RefCell<Option<Rc<Membership>>>,
    homes: RefCell<Box<dyn HomesSource>>,
}

impl Sources {
    pub fn new(read_projects: ProjectsRead, homes: Box<dyn HomesSource>) -> Rc<Sources> {
        Rc::new(Sources {
            read_projects: RefCell::new(read_projects),
            projects: RefCell::new(None),
            homes: RefCell::new(homes),
        })
    }

    /// `_all_projects()`: read when first asked after the last homes
    /// read; a read that raised is not kept, so the next asks again.
    pub fn projects(&self) -> Rc<Membership> {
        if let Some(found) = self.projects.borrow().as_ref() {
            return Rc::clone(found);
        }
        let read = Rc::new((self.read_projects.borrow_mut())());
        if read.projects().is_ok() {
            *self.projects.borrow_mut() = Some(Rc::clone(&read));
        }
        read
    }

    /// `Membership.homes`: `_projects = None`, then the rows.
    fn homes(&self, ids: &[PyStr]) -> Result<Vec<(PyStr, HomeRow)>, EffectError> {
        *self.projects.borrow_mut() = None;
        self.homes.borrow_mut().homes(ids)
    }
}

/// What a handle's read raised: the projects' read or the homes rows'.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandleError {
    Model(ModelError),
    Homes(EffectError),
}

impl From<ModelError> for HandleError {
    fn from(e: ModelError) -> Self {
        HandleError::Model(e)
    }
}

impl From<HandleError> for EffectError {
    fn from(e: HandleError) -> Self {
        match e {
            HandleError::Model(m) => EffectError(m.name().to_owned()),
            HandleError::Homes(h) => h,
        }
    }
}

/// The memos `on` shares, and the error that ended the request.
#[derive(Default)]
struct Homes {
    records: HashMap<String, Option<Rc<HomeRow>>>,
    projects: HashMap<PyStr, Home>,
    named: HashMap<Vec<PyStr>, Vec<Val>>,
    /// The first error an infallible view met, on any surface.
    error: Option<HandleError>,
}

/// One surface's own answers.
#[derive(Default)]
struct Own {
    by_project: HashMap<PyStr, bool>,
}

/// `admission.Admission`.
#[derive(Clone)]
pub struct AdmissionHandle {
    pub surface: Surface,
    caller: Option<Rc<Resolution>>,
    model: Option<Rc<Sources>>,
    homes: Rc<RefCell<Homes>>,
    own: Rc<RefCell<Own>>,
}

impl AdmissionHandle {
    /// `Admission(surface, caller, model)`; `of` is this over a caller's
    /// `resolution` and `model`.
    pub fn new(
        surface: Surface,
        caller: Option<Resolution>,
        model: Option<Rc<Sources>>,
    ) -> AdmissionHandle {
        AdmissionHandle {
            surface,
            caller: caller.map(Rc::new),
            model,
            homes: Rc::default(),
            own: Rc::default(),
        }
    }

    /// `on(surface)`: the same caller on another surface, sharing the
    /// homes read.
    pub fn on(&self, surface: Surface) -> AdmissionHandle {
        AdmissionHandle {
            surface,
            caller: self.caller.clone(),
            model: self.model.clone(),
            homes: Rc::clone(&self.homes),
            own: Rc::default(),
        }
    }

    pub fn caller(&self) -> Option<&Resolution> {
        self.caller.as_deref()
    }

    /// The error that ended the request: the first an infallible view
    /// met, on this handle, a clone or any `on` of it. It stays.
    pub fn error(&self) -> Option<HandleError> {
        self.homes.borrow().error.clone()
    }

    /// `f` over this handle's infallible views, or the error that ended
    /// the request (before `f` or during it), where the reference raises.
    pub fn checked<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> Result<T, HandleError> {
        let out = f(self);
        match self.error() {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }

    /// An infallible view's answer: `or` once the request has failed,
    /// without a read; else `got`'s, its error kept as the request's.
    fn view<T>(&self, or: T, got: impl FnOnce(&Self) -> Result<T, HandleError>) -> T {
        if self.homes.borrow().error.is_some() {
            return or;
        }
        got(self).unwrap_or_else(|e| {
            self.homes.borrow_mut().error = Some(e);
            or
        })
    }

    /// `nothing`.
    pub fn nothing(&self) -> Option<PyStr> {
        let (Some(c), Some(_)) = (&self.caller, &self.model) else {
            return Some(cps(NO_RESOLUTION));
        };
        if UNRESOLVED_STATES.iter().any(|s| cps(s) == c.outcome) || c.project.is_none() {
            return Some(c.outcome.clone());
        }
        None
    }

    /// `in_project`.
    pub fn in_project(&self) -> bool {
        self.nothing().is_none()
            && self
                .caller
                .as_ref()
                .and_then(|c| c.project.as_ref())
                .is_some_and(|p| *p != cps(GLOBAL))
    }

    /// `project_home(recorded)`.
    pub fn project_home(&self, recorded: &[u32]) -> Result<Home, ModelError> {
        if let Some(found) = self.homes.borrow().projects.get(recorded) {
            return Ok(found.clone());
        }
        let home = match &self.model {
            Some(m) if recorded != &cps(GLOBAL)[..] => {
                caller::Admission::new(self.surface, self.caller(), &m.projects())
                    .project_home(recorded)?
            }
            _ => Home {
                project: Val::Text(recorded.to_vec()),
                chain: Vec::new(),
                tenant: Val::Null,
                unresolved: false,
                named: Vec::new(),
            },
        };
        let mut homes = self.homes.borrow_mut();
        homes.projects.insert(recorded.to_vec(), home.clone());
        Ok(home)
    }

    /// `prime(record_ids)`: the rows of the ids not read yet, in
    /// `dict.fromkeys` order, in one read.
    pub fn try_prime(&self, ids: &[String]) -> Result<(), HandleError> {
        let wanted: Vec<&String> = {
            let homes = self.homes.borrow();
            let mut seen = HashSet::new();
            ids.iter()
                .filter(|i| seen.insert(i.as_str()) && !homes.records.contains_key(i.as_str()))
                .collect()
        };
        if wanted.is_empty() {
            return Ok(());
        }
        let mut found: HashMap<PyStr, HomeRow> = HashMap::new();
        if let Some(m) = &self.model {
            let asked: Vec<PyStr> = wanted.iter().map(|i| cps(i)).collect();
            let rows = m.homes(&asked);
            found.extend(rows.map_err(HandleError::Homes)?);
        }
        let mut homes = self.homes.borrow_mut();
        for id in wanted {
            let row = found.remove(&cps(id)).map(Rc::new);
            homes.records.insert(id.clone(), row);
        }
        Ok(())
    }

    /// `home(record_id)`: None for a record with no homes row.
    pub fn home(&self, id: &str) -> Result<Option<Rc<HomeRow>>, HandleError> {
        self.try_prime(&[id.to_owned()])?;
        Ok(self.homes.borrow().records.get(id).cloned().flatten())
    }

    /// `admits(home)`.
    pub fn admits(&self, home: Option<&Home>) -> bool {
        let (Some(home), Some(c), Some(_)) = (home, &self.caller, &self.model) else {
            return false;
        };
        admitted(self.surface, home, c)
    }

    /// `admits_project(recorded)`: None is a record with no homes row.
    pub fn admits_project(&self, recorded: Option<&[u32]>) -> Result<bool, ModelError> {
        let Some(recorded) = recorded else {
            return Ok(false);
        };
        if let Some(&found) = self.own.borrow().by_project.get(recorded) {
            return Ok(found);
        }
        let found = self.admits(Some(&self.project_home(recorded)?));
        self.own
            .borrow_mut()
            .by_project
            .insert(recorded.to_vec(), found);
        Ok(found)
    }

    /// `admits_row(scopes, recorded)`: a global record is decided with the
    /// projects its scopes name.
    pub fn admits_row(
        &self,
        scopes: &[PyStr],
        recorded: Option<&[u32]>,
    ) -> Result<bool, ModelError> {
        let global = cps(GLOBAL);
        let named = if recorded == Some(&global[..]) {
            self.names(scopes)?
        } else {
            Vec::new()
        };
        if named.is_empty() {
            return self.admits_project(recorded);
        }
        let mut home = self.project_home(&global)?;
        home.named = named;
        Ok(self.admits(Some(&home)))
    }

    /// `_names(scopes)`: the projects `scopes` name, read once.
    fn names(&self, scopes: &[PyStr]) -> Result<Vec<Val>, ModelError> {
        let Some(m) = &self.model else {
            return Ok(Vec::new());
        };
        if let Some(known) = self.homes.borrow().named.get(scopes) {
            return Ok(known.clone());
        }
        let named = m.projects().named(scopes)?;
        self.homes
            .borrow_mut()
            .named
            .insert(scopes.to_vec(), named.clone());
        Ok(named)
    }

    /// `row_relation(scopes, recorded)`: the relation of a record with
    /// `scopes` whose homes row names `recorded`, read as `admits_row`
    /// reads it.
    pub fn row_relation(&self, scopes: &[PyStr], recorded: &[u32]) -> Result<Relation, ModelError> {
        let mut home = self.project_home(recorded)?;
        if recorded == &cps(GLOBAL)[..] {
            home.named = self.names(scopes)?;
        }
        Ok(self.relation(Some(&home)))
    }

    /// `admits_id(record_id)`.
    pub fn try_admits_id(&self, id: &str) -> Result<bool, HandleError> {
        let home = self.home(id)?;
        match home {
            Some(h) if !h.home.named.is_empty() => Ok(self.admits(Some(&h.home))),
            h => Ok(self.admits_project(h.as_ref().map(|h| &h.recorded_project[..]))?),
        }
    }

    /// `admitted_ids(record_ids)`: the admitted ones, in order.
    pub fn admitted_ids(&self, ids: &[String]) -> Result<Vec<String>, HandleError> {
        self.try_prime(ids)?;
        let mut out = Vec::new();
        for id in ids {
            if self.try_admits_id(id)? {
                out.push(id.clone());
            }
        }
        Ok(out)
    }

    /// `relation(home)`: unknown for no home or no caller.
    pub fn relation(&self, home: Option<&Home>) -> Relation {
        match (home, &self.caller) {
            (Some(h), Some(c)) => relation(h, c),
            _ => Relation::Unknown,
        }
    }

    /// `same_project(record_id)`.
    pub fn same_project(&self, id: &str) -> Result<bool, HandleError> {
        if self.nothing().is_some() {
            return Ok(false);
        }
        let Some(h) = self.home(id)? else {
            return Ok(false);
        };
        Ok(matches!(
            self.relation(Some(&h.home)),
            Relation::SameProject | Relation::SubProject
        ))
    }

    /// `drift_counts(record_id)`.
    pub fn try_drift_counts(&self, id: &str) -> Result<bool, HandleError> {
        let Some(h) = self.home(id)? else {
            return Ok(false);
        };
        if !self.admits_project(Some(&h.recorded_project))? {
            return Ok(false);
        }
        Ok(!h.home.project.is_text(&cps(GLOBAL)))
    }

    /// `counted(record_ids)`.
    pub fn counted(&self, ids: &[String]) -> Result<CountedRecords, HandleError> {
        self.try_prime(ids)?;
        let mut out = CountedRecords::default();
        for id in ids {
            if self.try_drift_counts(id)? {
                out.ids.insert(id.clone());
            }
        }
        Ok(out)
    }

    /// `admitted_projects()`: None when the caller is admitted nothing;
    /// else the admitted projects not merged away, by id.
    pub fn admitted_projects(&self) -> Result<Option<Vec<PyStr>>, ModelError> {
        let Some(m) = self.model.as_ref().filter(|_| self.nothing().is_none()) else {
            return Ok(None);
        };
        let model = m.projects();
        let mut out = Vec::new();
        for p in model.projects()? {
            if self.admits_project(Some(&p.id))? {
                out.push(p.id.clone());
            }
        }
        Ok(Some(out))
    }

    /// `admits_global()`.
    pub fn admits_global(&self) -> Result<bool, ModelError> {
        self.admits_project(Some(&cps(GLOBAL)))
    }
}

impl outer::Admission for AdmissionHandle {
    fn prime(&mut self, ids: &[String]) -> Result<(), EffectError> {
        Ok(self.try_prime(ids)?)
    }

    fn home(&mut self, id: &str) -> Result<Option<PyStr>, EffectError> {
        Ok(AdmissionHandle::home(self, id)?.map(|h| h.recorded_project.clone()))
    }

    fn admits_row(
        &mut self,
        scopes: &[PyStr],
        recorded: Option<&[u32]>,
    ) -> Result<bool, EffectError> {
        AdmissionHandle::admits_row(self, scopes, recorded)
            .map_err(|e| HandleError::Model(e).into())
    }
}

impl RecordView for AdmissionHandle {
    fn prime(&mut self, ids: &[String]) {
        self.view((), |h| h.try_prime(ids));
    }

    fn admits_id(&mut self, id: &str) -> bool {
        self.view(false, |h| h.try_admits_id(id))
    }
}

impl StandingAdmission for AdmissionHandle {
    fn admits_row(
        &mut self,
        scopes: &[PyStr],
        recorded: Option<&[u32]>,
    ) -> Result<bool, ModelError> {
        AdmissionHandle::admits_row(self, scopes, recorded)
    }
}

impl DriftScope for AdmissionHandle {
    fn prime(&mut self, ids: &[String]) {
        self.view((), |h| h.try_prime(ids));
    }

    fn drift_counts(&mut self, id: &str) -> bool {
        self.view(false, |h| h.try_drift_counts(id))
    }
}

/// The [`pool::Admission`] the search pool's filters take: the handle's
/// `admits_project` for ``global`` and every project a homes row names,
/// and its `admits_row` of a global record for each scope list.
pub fn pool_admission(
    handle: &AdmissionHandle,
    homes_projects: &[String],
    global_scope_lists: &[Vec<String>],
) -> Result<pool::Admission, ModelError> {
    let mut out = pool::Admission::default();
    for key in std::iter::once(GLOBAL).chain(homes_projects.iter().map(String::as_str)) {
        if !out.projects.contains_key(key) {
            let admits = handle.admits_project(Some(&cps(key)))?;
            out.projects.insert(key.to_owned(), admits);
        }
    }
    for scopes in global_scope_lists {
        if !out.global_rows.contains_key(scopes) {
            let wide: Vec<PyStr> = scopes.iter().map(|s| cps(s)).collect();
            let admits = handle.admits_row(&wide, Some(&cps(GLOBAL)))?;
            out.global_rows.insert(scopes.clone(), admits);
        }
    }
    Ok(out)
}
