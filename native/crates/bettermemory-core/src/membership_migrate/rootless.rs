//! The records with no recorded root (`membership_migrate.py`), unit
//! membership_migrate-3b: `_Run._rootless`, `_by_remote`,
//! `_recorded_root_of`, `_d4_home`, `_own_below`, `_root_at`, `_finer_at`,
//! `_finer_files`, `_same_repository`, `_part_of`, `_resolved_at` and
//! `_view_path`.
//!
//! What they read of the machine is an argument ([`Ground`]): unit 3a's
//! [`Gone`], the ladder and the project file a question's line reads.

use std::collections::BTreeSet;

use super::helpers::{id_order, repository_name, text};
use super::leaves::{Live, Record};
use super::probe::MigrationLadder;
use super::report::RootlessHome;
use super::roots::{declined, dict, is, raised, s, Gone};
use super::run::{FinerKey, Run};
use super::{LIVE, RULE_PREFIX};
use crate::capture::location::{Location, ObjectKey, Sameness};
use crate::capture::paths::{inside, norm};
use crate::capture::remote::{remote_key, RemoteKey};
use crate::capture::Kind;
use crate::fsdata::realpath::Unresolved;
use crate::fsdata::Fs;
use crate::location::leaves::local_key;
use crate::membership::ladder::enclosing_files;
use crate::membership::queries::ProjectFileId;
use crate::membership::vocab::GLOBAL;
use crate::membership::{column, str_of, Error, MembershipStore, Query, Result2};
use crate::membership_records::records::{Checkout, FOLDER, UNRESOLVED};
use crate::membership_rows::root_file;
use crate::membership_subproject::nested_files;
use crate::pyvalue::{PyStr, PyValue};
use crate::session::OrderedMap;
use crate::store::caller::Resolution;
use crate::unicode::cps;

/// What the run reads of the machine, whole.
pub struct Ground<'a, F: ?Sized, S: MembershipStore> {
    pub gone: Gone<'a, F, S::Error>,
    pub ladder: &'a mut dyn MigrationLadder<S>,
    pub file: ProjectFileId<'a>,
}

/// A recorded root, its project and its checkout.
type Root = FinerKey;
/// `_prior()`'s decisions.
pub(super) type Prior = OrderedMap<PyStr, PyValue>;

fn ruled(rule: &[u32]) -> PyStr {
    let mut full = cps(RULE_PREFIX);
    full.extend_from_slice(rule);
    full
}

/// `location.remote_key(url, base)`.
fn key_at<F: Fs + ?Sized, E>(
    at: &Gone<'_, F, E>,
    url: &[u32],
    base: Option<&[u32]>,
) -> Result2<Option<PyStr>, E> {
    match remote_key(Some(url)) {
        None => Ok(None),
        Some(RemoteKey::Hosted(key)) => Ok(Some(key)),
        Some(local) => local_key(at.fs, at.flavour, at.cwd, &local, base).map_err(|e| match e {
            Unresolved::Raised(e) => raised(e.name()),
            Unresolved::NotPorted => declined("a local remote key under the Windows flavour"),
        }),
    }
}

/// `newest_view.path`, or the checkout's id where it has no view.
pub(super) fn view_path(k: &Checkout) -> PyStr {
    k.newest_view().map_or(&k.id, |v| &v.path).clone()
}

impl<S: MembershipStore> Run<S> {
    /// The live checkouts of `_live_set()`, in their order.
    pub(super) fn lives<F: Fs + ?Sized>(
        &mut self,
        at: &Gone<'_, F, S::Error>,
    ) -> Result2<Vec<Live<S::Error>>, S::Error> {
        let live = self.live_set(at.board, at.machine)?;
        Ok(live.iter().map(|(_, x)| x.clone()).collect())
    }

    /// `_rootless(rec, prior)`: a record with no recorded root homed by its
    /// remote, by the recorded root its cwd lies in (`_d4_home`), by the
    /// ladder at its cwd, else in no project.
    pub fn rootless_record<F: Fs + ?Sized>(
        &mut self,
        on: &mut Ground<'_, F, S>,
        rec: &Record,
        prior: &Prior,
    ) -> Result2<(), S::Error> {
        let global = cps(GLOBAL);
        let Some(origin) = rec.origin.as_deref() else {
            return self.home(rec, &global, None, &cps("global:no_origin"));
        };
        let cwd = text(Some(origin), &cps("cwd"));
        if let Some(repo) = text(Some(origin), &cps("repo")) {
            if let Some(key) = key_at(&on.gone, &repo, cwd.as_deref())? {
                return self.by_remote(&on.gone, rec, &key);
            }
        }
        if let Some(cwd) = cwd {
            if let Some((root, project, checkout)) = self.d4_home(on, &cwd, prior)? {
                let rule = cps("cwd_in_root");
                return self.at_cwd(rec, cwd, root, project, checkout, &rule);
            }
            if let Some(res) = self.resolved_at(on, &cwd)? {
                if let Some(project) = res.project {
                    let mut rule = cps("cwd:");
                    rule.extend_from_slice(&res.rule);
                    let place = match res.checkout.as_deref().filter(|k| !k.is_empty()) {
                        Some(k) => view_path(&self.model.checkout(k)?),
                        None => cwd.clone(),
                    };
                    return self.at_cwd(rec, cwd, place, project, res.checkout, &rule);
                }
            }
        }
        self.home(rec, &global, None, &cps("global:outside_repository"))
    }

    /// The home of a record placed by its cwd, and its line in the report.
    fn at_cwd(
        &mut self,
        rec: &Record,
        cwd: PyStr,
        root: PyStr,
        project: PyStr,
        checkout: Option<PyStr>,
        rule: &[u32],
    ) -> Result2<(), S::Error> {
        self.home(rec, &project, checkout.as_deref(), rule)?;
        self.rootless.push(RootlessHome {
            record: rec.id.clone(),
            kind: rec.kind.clone(),
            cwd,
            root,
            project,
            checkout,
            rule: ruled(rule),
            carriers: Vec::new(),
        });
        Ok(())
    }

    /// `_by_remote(rec, key)`: the one live project carrying the key, the
    /// one project carrying it, the first minted of several (named in the
    /// report), one an earlier run named ``remote:<key>``, else one minted
    /// for it and carrying it.
    fn by_remote<F: Fs + ?Sized>(
        &mut self,
        at: &Gone<'_, F, S::Error>,
        rec: &Record,
        key: &PyStr,
    ) -> Result2<(), S::Error> {
        let mut carriers: Vec<PyStr> = self
            .remotes()?
            .iter()
            .filter(|(_, keys)| keys.contains(key))
            .map(|(p, _)| p.clone())
            .collect();
        carriers.sort_by_cached_key(|p| id_order(p));
        let mut live = BTreeSet::new();
        for x in self.lives(at)? {
            live.insert(self.live_project(&x)?);
        }
        let mut live_carriers = carriers.iter().filter(|p| live.contains(*p));
        if let (Some(only), None) = (live_carriers.next(), live_carriers.next()) {
            return self.home(rec, only, None, &cps("remote_no_root"));
        }
        let not_live = cps("remote_no_live_checkout");
        if let [only] = &carriers[..] {
            return self.home(rec, only, None, &not_live);
        }
        if let Some(first) = carriers.first().cloned() {
            let rule = cps("remote_ambiguous");
            self.home(rec, &first, None, &rule)?;
            let mut root = cps("remote ");
            root.extend_from_slice(key);
            self.rootless.push(RootlessHome {
                record: rec.id.clone(),
                kind: rec.kind.clone(),
                cwd: text(rec.origin.as_deref(), &cps("cwd")).unwrap_or_default(),
                root,
                project: first,
                checkout: None,
                rule: ruled(&rule),
                carriers,
            });
            return Ok(());
        }
        let mut name = cps("remote:");
        name.extend_from_slice(key);
        let named = self
            .model
            .projects()?
            .into_iter()
            .filter(|p| p.name == name)
            .map(|p| p.id)
            .min_by_key(|id| id_order(id));
        let project = match named {
            Some(id) => self.canon(&id)?,
            None => self.mint(&repository_name(key), "migration_remote_no_checkout", None)?,
        };
        let row = dict(vec![("project", s(&project)), ("remote_key", s(key))]);
        self.put("project_remote", &row)?;
        self.home(rec, &project, None, &not_live)
    }

    /// `_recorded_root_of(cwd, prior, skip=skip)`: the longest recorded
    /// root `cwd` lies in, the first met of equals: one decided here or by
    /// an earlier run, else a view of one of this machine's checkouts but
    /// `skip`'s and an unresolved one's.
    fn recorded_root_of(
        &mut self,
        cwd: &[u32],
        prior: &Prior,
        skip: Option<&[u32]>,
    ) -> Result2<Option<Root>, S::Error> {
        let mut found: Vec<Root> = Vec::new();
        for (root, d) in self.decided.iter() {
            if inside(cwd, root) {
                found.push((root.clone(), d.project.clone(), d.checkout.clone()));
            }
        }
        for (root, earlier) in prior.iter() {
            let Some(PyValue::Str(project)) = earlier.get("project") else {
                continue;
            };
            if inside(cwd, root) && self.decided.get(root).is_none() {
                let checkout = match earlier.get("checkout") {
                    Some(PyValue::Str(k)) => Some(k.clone()),
                    _ => None,
                };
                found.push((root.clone(), project.clone(), checkout));
            }
        }
        if found.is_empty() {
            let query = Query {
                where_: Some(vec![(cps("machine"), s(&self.machine))]),
                ..Query::default()
            };
            for v in self.model.read("checkout_views", &query)? {
                let path = str_of(column(&v, "path")?)?;
                if !inside(cwd, &path) {
                    continue;
                }
                let kid = str_of(column(&v, "checkout")?)?;
                if skip == Some(kid.as_slice()) {
                    continue;
                }
                let k = self.model.checkout(&kid)?;
                if k.kind != cps(UNRESOLVED) {
                    found.push((path, k.project, Some(k.id)));
                }
            }
        }
        let mut longest: Option<(usize, Root)> = None;
        for root in found {
            let length = norm(&root.0).len();
            if longest.as_ref().is_none_or(|(l, _)| length > *l) {
                longest = Some((length, root));
            }
        }
        let Some((_, (root, project, checkout))) = longest else {
            return Ok(None);
        };
        Ok(Some((root, self.canon(&project)?, checkout)))
    }

    /// `_d4_home(cwd, prior)`: the recorded root `cwd` lies in, None where
    /// the ladder places it in a part or a sub-project of that root's
    /// project. A root that a resolution passed over added stands for the
    /// home it replaced (`passed_over`), at the location resolved without a
    /// second resolution, below it through the gate against that home; and
    /// below a root at a location of its own the gate reads the next root
    /// outside that checkout's views too.
    fn d4_home<F: Fs + ?Sized>(
        &mut self,
        on: &mut Ground<'_, F, S>,
        cwd: &[u32],
        prior: &Prior,
    ) -> Result2<Option<Root>, S::Error> {
        let Some(mut home) = self.recorded_root_of(cwd, prior, None)? else {
            return Ok(None);
        };
        let over = self.passed_over.get(&(norm(&home.0), home.2.clone()));
        if let Some((kept, place)) = over.cloned() {
            if self.root_at(on, cwd)? == place {
                return Ok(Some(kept));
            }
            home = kept;
        }
        if self.finer_at(on, cwd, &home.1, home.2.as_ref())?.is_some() {
            return Ok(None);
        }
        if self.own_below(on, cwd, &home)? {
            let outer = self.recorded_root_of(cwd, prior, home.2.as_deref())?;
            if let Some((_, project, checkout)) = outer {
                if self
                    .finer_at(on, cwd, &project, checkout.as_ref())?
                    .is_some()
                {
                    return Ok(None);
                }
            }
        }
        if let Some(Some(_)) = self.resolved_cwd.get(&norm(cwd)) {
            // The ladder ran here and D4 passed it over.
            if let Some(after) = self.recorded_root_of(cwd, prior, None)? {
                if (&after.0, &after.2) != (&home.0, &home.2) {
                    let key = (norm(&after.0), after.2);
                    let place = self.root_at(on, cwd)?;
                    if self.passed_over.get(&key).is_none() {
                        self.passed_over.insert(key, (home.clone(), place));
                    }
                }
            }
        }
        Ok(Some(home))
    }

    /// `_own_below(cwd, root, checkout)`: `cwd`'s probe found a root that
    /// is not `root`, a root of a checkout.
    fn own_below<F: Fs + ?Sized>(
        &mut self,
        on: &Ground<'_, F, S>,
        cwd: &[u32],
        (root, _, checkout): &Root,
    ) -> Result2<bool, S::Error> {
        let at = self.root_at(on, cwd)?;
        Ok(checkout.is_some() && at.is_some_and(|at| at != norm(root)))
    }

    /// `_root_at(cwd)`: the normalized root of what `cwd`'s probe captured.
    fn root_at<F: Fs + ?Sized>(
        &mut self,
        on: &Ground<'_, F, S>,
        cwd: &[u32],
    ) -> Result2<Option<PyStr>, S::Error> {
        let probe = self.probe(on.gone.board, on.gone.machine, cwd, false)?;
        Ok(probe.capture.and_then(|c| c.root).map(|r| norm(&r)))
    }

    /// `_finer_at(cwd, project, checkout)`: the ladder's resolution at
    /// `cwd` where it names a part or a sub-project of `project`, asked
    /// only where the project files found there can (`_finer_files`), once
    /// for each cwd and home.
    fn finer_at<F: Fs + ?Sized>(
        &mut self,
        on: &mut Ground<'_, F, S>,
        cwd: &[u32],
        project: &[u32],
        checkout: Option<&PyStr>,
    ) -> Result2<Option<Resolution>, S::Error> {
        let key = (norm(cwd), project.to_vec(), checkout.cloned());
        if let Some(kept) = self.finer.get(&key) {
            return Ok(kept.clone());
        }
        self.finer.insert(key.clone(), None);
        let probe = self.probe(on.gone.board, on.gone.machine, cwd, false)?;
        if let (true, Some(cap)) = (is(&probe.state, LIVE), &probe.capture) {
            let (loc, _) = self.location(on.gone.machine, cap);
            if self.finer_files(&loc, project, checkout)? {
                if let Some(res) = self.resolved_at(on, cwd)? {
                    if self.part_of(res.project.as_deref(), project, false)? {
                        self.finer.insert(key, Some(res.clone()));
                        return Ok(Some(res));
                    }
                }
            }
        }
        Ok(None)
    }

    /// `_finer_files(loc, project, checkout)`: whether the ladder may
    /// place `loc` in a part or a sub-project of `project`: its own file is
    /// bound to one; or it is a folder whose file is bound to none, below a
    /// file whose binding is `project` or a part; or it is `checkout`'s
    /// repository with a nested file unbound or bound to a part, and none
    /// bound outside `project`.
    fn finer_files(
        &mut self,
        loc: &Location,
        project: &[u32],
        checkout: Option<&PyStr>,
    ) -> Result2<bool, S::Error> {
        let own = root_file(loc);
        let mine = match own {
            Some(f) => self.model.file_binding_read(&f.id)?,
            None => None,
        };
        if self.part_of(mine.as_deref(), project, false)? {
            return Ok(true);
        }
        if loc.kind == Some(Kind::Folder) {
            if own.is_none() || mine.is_some() {
                return Ok(false);
            }
            for f in enclosing_files(loc) {
                let near = self.model.file_binding_read(&f.id)?;
                if near.is_some() {
                    return self.part_of(near.as_deref(), project, true);
                }
            }
            return Ok(false);
        }
        let mut nested = Vec::new();
        for f in nested_files(loc) {
            nested.push(self.model.file_binding_read(&f.id)?);
        }
        if nested.iter().all(|b| b.as_deref() == Some(project)) {
            return Ok(false);
        }
        for b in nested.iter().flatten() {
            if !self.part_of(Some(b), project, true)? {
                return Ok(false);
            }
        }
        self.same_repository(loc, checkout)
    }

    /// `_same_repository(loc, checkout)`: a checkout of this machine whose
    /// objects are not told apart from `loc`'s: its git directory, its
    /// object store with the checkout's or its git directory, or its root
    /// with a folder checkout's folder.
    fn same_repository(
        &mut self,
        loc: &Location,
        checkout: Option<&PyStr>,
    ) -> Result2<bool, S::Error> {
        let Some(kid) = checkout else {
            return Ok(false);
        };
        let k = match self.model.checkout(kid) {
            Ok(k) => k,
            Err(Error::Raised(e)) if e.class == "KeyError" => return Ok(false),
            Err(e) => return Err(e),
        };
        let near = |a: &Option<ObjectKey>, b: &Option<ObjectKey>| match (a, b) {
            (Some(a), Some(b)) => a.compare(Some(b)) != Sameness::Different,
            _ => false,
        };
        Ok(k.machine == self.machine
            && (near(&k.object_key, &loc.object_key)
                || near(&k.common_object_key, &loc.common_object_key)
                || near(&k.object_key, &loc.common_object_key)
                || (is(&k.kind, FOLDER) && near(&k.object_key, &loc.root_object_key))))
    }

    /// `_part_of(found, project, itself=itself)`: `found` lies in
    /// `project`'s tree, below it or with `itself` at its top.
    fn part_of(
        &mut self,
        found: Option<&[u32]>,
        project: &[u32],
        itself: bool,
    ) -> Result2<bool, S::Error> {
        let Some(found) = found else {
            return Ok(false);
        };
        let found = self.canon(found)?;
        if !itself && found == project {
            return Ok(false);
        }
        let chain = self.model.chain_of(Some(&found))?;
        Ok(chain.iter().any(|p| p == project))
    }

    /// `_resolved_at(cwd)`: the ladder's resolution at `cwd`, once.
    fn resolved_at<F: Fs + ?Sized>(
        &mut self,
        on: &mut Ground<'_, F, S>,
        cwd: &[u32],
    ) -> Result2<Option<Resolution>, S::Error> {
        let key = norm(cwd);
        if let Some(kept) = self.resolved_cwd.get(&key) {
            return Ok(kept.clone());
        }
        let probe = self.probe(on.gone.board, on.gone.machine, cwd, false)?;
        let res = match &probe.capture {
            Some(cap) if is(&probe.state, LIVE) => self.resolve(on.ladder, on.gone.machine, cap)?,
            _ => None,
        };
        self.resolved_cwd.insert(key, res.clone());
        Ok(res)
    }
}
