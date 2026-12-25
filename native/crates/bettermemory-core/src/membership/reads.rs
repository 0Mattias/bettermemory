//! The evidence and checkout reads of the model (`membership.py`
//! 513-534, 589-636, 721-730 and 843-884): the witness rows a full object
//! id carries, the projects with a witness, a project file's binding, and
//! the checkouts with their views.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::legacy::{FOLDERLESS_RULE, LEGACY_FOUND};
use super::queries::LEGACY_NO_LIVE_CHECKOUT;
use super::vocab::A;
use super::{column, key_error, str_of, Error, Membership, MembershipStore, Query, Result2};
use crate::capture::location::Location;
use crate::membership_records::records::{
    Checkout, Proposal, View, FIRST_SIGHT, LEGACY, UNRESOLVED,
};
use crate::membership_rows::{checkout_from, checkout_row, proposal_from, view_from};
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::{cps, lower};

/// `_FULL_SHA.fullmatch(text)` (`membership_records.py` 115,
/// `[0-9a-f]{40}(?:[0-9a-f]{24})?`): a fixed class, matched by hand as
/// the regex decision's rule 3 allows. 40 or 64 lowercase hex digits.
pub fn full_sha(text: &[u32]) -> bool {
    (text.len() == 40 || text.len() == 64)
        && text.iter().all(|&c| matches!(c, 0x30..=0x39 | 0x61..=0x66))
}

fn s(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn is_unresolved(k: &Checkout) -> bool {
    k.kind == cps(UNRESOLVED)
}

impl<S: MembershipStore> Membership<S> {
    /// `_witness_query(**query)` (589-609): the rows whose commit,
    /// lowercased, is a full object id.
    pub fn witness_query(&self, query: &Query) -> Result2<Vec<PyValue>, S::Error> {
        let mut out = Vec::new();
        for r in self.read("project_witnesses", query)? {
            if full_sha(&lower(&str_of(column(&r, "commit_id")?)?)) {
                out.push(r);
            }
        }
        Ok(out)
    }

    /// `_witness_rows(project_id)` (610-616): oldest first.
    pub fn witness_rows(&mut self, project_id: Option<&[u32]>) -> Result2<Vec<PyValue>, S::Error> {
        let column_in = match project_id {
            None => None,
            Some(pid) => Some((
                cps("project"),
                self.members(pid)?.into_iter().map(PyValue::Str).collect(),
            )),
        };
        self.witness_query(&Query {
            where_: None,
            column_in,
            order_by: vec![cps("arrival")],
        })
    }

    /// `witness_commits(project_id)` (617-623): in lowercase.
    pub fn witness_commits(&mut self, project_id: Option<&[u32]>) -> Result2<Vec<PyStr>, S::Error> {
        let mut out = Vec::new();
        for r in self.witness_rows(project_id)? {
            out.push(lower(&str_of(column(&r, "commit_id")?)?));
        }
        Ok(out)
    }

    /// `_has_witness(project_id, commit)` (624-633): compared in lowercase.
    pub fn has_witness(&mut self, project_id: &[u32], commit: &[u32]) -> Result2<bool, S::Error> {
        let want = lower(commit);
        for r in self.witness_rows(Some(project_id))? {
            if lower(&str_of(column(&r, "commit_id")?)?) == want {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `_has_witnesses(project_id)` (634-636).
    pub fn has_witnesses(&mut self, project_id: &[u32]) -> Result2<bool, S::Error> {
        Ok(!self.witness_rows(Some(project_id))?.is_empty())
    }

    /// `_witnessed()` (513-517): the projects (merges followed) with a
    /// witness commit.
    pub fn witnessed(&mut self) -> Result2<BTreeSet<PyStr>, S::Error> {
        let mut out = BTreeSet::new();
        for r in self.witness_query(&Query::default())? {
            let pid = str_of(column(&r, "project")?)?;
            out.insert(self.canon(&pid)?);
        }
        Ok(out)
    }

    /// `file_binding(file_id)` (721-726): the projects read afresh.
    pub fn file_binding(&mut self, file_id: &[u32]) -> Result2<Option<PyStr>, S::Error> {
        self.forget_projects();
        self.file_binding_read(file_id)
    }

    /// `_file_binding(file_id)` (727-730).
    pub fn file_binding_read(&mut self, file_id: &[u32]) -> Result2<Option<PyStr>, S::Error> {
        match self.file_bound_to(file_id)? {
            None => Ok(None),
            Some(pid) => self.canonical(Some(&pid)),
        }
    }

    /// The same, and not what that project was merged into since.
    pub fn file_bound_to(&self, file_id: &[u32]) -> Result2<Option<PyStr>, S::Error> {
        self.file_row(file_id)?
            .map(|r| str_of(column(&r, "project")?))
            .transpose()
    }

    /// `_bound_by(file_id)`: the project, and whether an import bound the
    /// file, which nobody saw here since.
    pub fn bound_by(&mut self, file_id: &[u32]) -> Result2<Option<(PyStr, bool)>, S::Error> {
        let Some(row) = self.file_row(file_id)? else {
            return Ok(None);
        };
        let imported = match row.get("evidence") {
            Some(PyValue::Str(said)) => said.starts_with(&cps("import from ")),
            _ => false,
        };
        let pid = self.canonical(Some(&str_of(column(&row, "project")?)?))?;
        Ok(pid.map(|pid| (pid, imported)))
    }

    fn file_row(&self, file_id: &[u32]) -> Result2<Option<PyValue>, S::Error> {
        let rows = self.read(
            "project_files",
            &Query {
                where_: Some(vec![(cps("file_id"), s(file_id))]),
                ..Query::default()
            },
        )?;
        Ok(rows.into_iter().next())
    }

    /// `_checkouts(where=..., column_in=...)` (843-860): the rows with
    /// their views, in one read of each table.
    pub fn checkouts_where(
        &self,
        where_: Option<Vec<(PyStr, PyValue)>>,
        column_in: Option<(PyStr, Vec<PyValue>)>,
    ) -> Result2<Vec<Checkout>, S::Error> {
        let rows = self.read(
            "checkouts",
            &Query {
                where_,
                column_in,
                order_by: Vec::new(),
            },
        )?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::with_capacity(rows.len());
        for r in &rows {
            ids.push(column(r, "id")?.clone());
        }
        let query = Query {
            column_in: Some((cps("checkout"), ids)),
            ..Query::default()
        };
        let mut views: HashMap<PyStr, Vec<View>> = HashMap::new();
        for v in self.read("checkout_views", &query)? {
            let key = str_of(column(&v, "checkout")?)?;
            let view = view_from(&v).map_err(Error::Raised)?;
            views.entry(key).or_default().push(view);
        }
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let key = str_of(column(r, "id")?)?;
            let mine = views.get(&key).map_or(&[][..], Vec::as_slice);
            out.push(checkout_from(r, mine).map_err(Error::Raised)?);
        }
        Ok(out)
    }

    /// `checkout(checkout_id)` (861-866): KeyError when absent.
    pub fn checkout(&self, checkout_id: &[u32]) -> Result2<Checkout, S::Error> {
        let found = self.checkouts_where(Some(vec![(cps("id"), s(checkout_id))]), None)?;
        match found.into_iter().next() {
            Some(k) => Ok(k),
            None => key_error(checkout_id),
        }
    }

    /// `checkouts(token=...)` (867-871).
    pub fn checkouts(&self, token: Option<&[u32]>) -> Result2<Vec<Checkout>, S::Error> {
        self.checkouts_where(token.map(|t| vec![(cps("token"), s(t))]), None)
    }

    /// `_checkouts_of(project_id)` (872-880): merges followed, the
    /// unresolved paths left out.
    pub fn checkouts_of(&mut self, project_id: &[u32]) -> Result2<Vec<Checkout>, S::Error> {
        let members = self
            .members(project_id)?
            .into_iter()
            .map(PyValue::Str)
            .collect();
        let all = self.checkouts_where(None, Some((cps("project"), members)))?;
        Ok(all.into_iter().filter(|k| !is_unresolved(k)).collect())
    }

    /// `left_at(keys)`: the projects 8.x left at one of `keys`.
    pub fn left_at(&mut self, keys: &BTreeSet<PyStr>) -> Result2<Vec<PyStr>, S::Error> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self.left_addresses(Some(keys))?.into_keys().collect())
    }

    /// `left_addresses(keys)`: the projects 8.x left, each with the addresses
    /// its records name, those at one of `keys` where given: every checkout
    /// of one is a folder a migration found gone, or it has none, its records
    /// naming no folder.
    pub fn left_addresses(
        &mut self,
        keys: Option<&BTreeSet<PyStr>>,
    ) -> Result2<BTreeMap<PyStr, BTreeSet<PyStr>>, S::Error> {
        let gone = Some(vec![(cps("legacy"), PyValue::int(1))]);
        let mut named: BTreeMap<PyStr, BTreeSet<PyStr>> = BTreeMap::new();
        for k in self.checkouts_where(gone, None)? {
            if keys.is_none_or(|keys| k.remotes.iter().any(|r| keys.contains(r))) {
                let pid = self.canon(&k.project)?;
                named.entry(pid).or_default().extend(k.remotes);
            }
        }
        let mut found = BTreeMap::new();
        for (p, keys) in &named {
            if self.left(p)? {
                found.insert(p.clone(), keys.clone());
            }
        }
        let query = Query {
            column_in: keys.map(|keys| {
                let keys = keys.iter().cloned().map(PyValue::Str).collect();
                (cps("remote_key"), keys)
            }),
            ..Query::default()
        };
        let mut folderless: BTreeMap<PyStr, BTreeSet<PyStr>> = BTreeMap::new();
        for r in self.read("project_remotes", &query)? {
            let pid = self.canon(&str_of(column(&r, "project")?)?)?;
            let key = str_of(column(&r, "remote_key")?)?;
            folderless.entry(pid).or_default().insert(key);
        }
        folderless.retain(|p, _| !named.contains_key(p));
        for (p, keys) in folderless {
            if self.left_folderless(&p)? {
                found.insert(p, keys);
            }
        }
        Ok(found)
    }

    /// `_left(project_id)`: whether every checkout of it is a folder a
    /// migration found gone.
    pub fn left(&mut self, project_id: &[u32]) -> Result2<bool, S::Error> {
        let found = self.checkouts_of(project_id)?;
        Ok(!found.is_empty() && found.iter().all(|k| k.legacy))
    }

    /// `_left_elsewhere(project_id, loc)`: whether it holds what 8.x left at
    /// an address that isn't the caller's main one, and no live checkout of it
    /// shows that the two are one repository.
    pub fn left_elsewhere(
        &mut self,
        project_id: &[u32],
        loc: &Location,
    ) -> Result2<bool, S::Error> {
        let found = self.checkouts_of(project_id)?;
        let keys = loc.main_keys();
        let one = |k: &Checkout| {
            if k.legacy {
                return k.remotes.iter().any(|r| keys.contains(r));
            }
            let had: BTreeSet<PyStr> = k.remotes.iter().cloned().collect();
            had == keys || had == loc.remote_keys
        };
        let named = || found.iter().filter(|k| !k.remotes.is_empty());
        Ok(named().any(|k| k.legacy) && !named().any(one))
    }

    /// `at_address(project_id, keys)`: whether one of the project's
    /// own checkouts, as last read, names one of `keys` and no other remote. A
    /// folder a migration found gone is none of them.
    pub fn at_address(
        &mut self,
        project_id: &[u32],
        keys: &BTreeSet<PyStr>,
    ) -> Result2<bool, S::Error> {
        let found = self.checkouts_of(project_id)?;
        Ok(found.iter().any(|k| {
            !k.legacy && !k.remotes.is_empty() && k.remotes.iter().all(|r| keys.contains(r))
        }))
    }

    /// `_away_from(project_id, keys)`: whether its checkouts name remotes, and
    /// none of `keys`.
    pub fn away_from(
        &mut self,
        project_id: &[u32],
        keys: &BTreeSet<PyStr>,
    ) -> Result2<bool, S::Error> {
        let found = self.checkouts_of(project_id)?;
        let mut named = found.iter().flat_map(|k| &k.remotes).peekable();
        Ok(named.peek().is_some() && !named.any(|r| keys.contains(r)))
    }

    /// `_asked_between(project_id, left)`: the questions, open or answered,
    /// between a project and one 8.x left, but those the rules closed when
    /// the records had a live project.
    pub fn asked_between(
        &mut self,
        project_id: &[u32],
        left: &[u32],
    ) -> Result2<Vec<Proposal>, S::Error> {
        let mut found = Vec::new();
        for row in self.read("proposals", &Query::default())? {
            let pr = proposal_from(&row).map_err(Error::Raised)?;
            let (about, theirs) =
                if pr.kind == cps(LEGACY) && pr.reason == cps(LEGACY_NO_LIVE_CHECKOUT) {
                    if pr.answered_by.as_deref() == Some(cps(LEGACY_FOUND).as_slice()) {
                        continue;
                    }
                    let about = match &pr.evidence {
                        PyValue::Dict(_) => pr.evidence.get("unresolved_project"),
                        _ => None,
                    };
                    let about = match about {
                        Some(PyValue::Str(t)) => vec![t.clone()],
                        _ => Vec::new(),
                    };
                    (about, pr.candidates.clone())
                } else if let (true, Some(k)) = (pr.kind == cps(FIRST_SIGHT), &pr.checkout) {
                    (pr.candidates.clone(), vec![self.checkout(k)?.project])
                } else {
                    continue;
                };
            let mut is_left = false;
            for a in &about {
                is_left = is_left || self.canon(a)? == left;
            }
            let mut is_theirs = false;
            for c in &theirs {
                is_theirs = is_theirs || self.canon(c)? == project_id;
            }
            if is_left && is_theirs {
                found.push(pr);
            }
        }
        Ok(found)
    }

    /// `_told_apart_from(project_id, left)`: whether a question between a
    /// project and one 8.x left was asked of a repository read at another
    /// address than that one's.
    pub fn told_apart_from(&mut self, project_id: &[u32], left: &[u32]) -> Result2<bool, S::Error> {
        for pr in self.asked_between(project_id, left)? {
            let PyValue::Dict(evidence) = &pr.evidence else {
                continue;
            };
            if pr.kind == cps(LEGACY) {
                if pr.evidence.get("beside") == Some(&PyValue::Bool(true)) {
                    return Ok(true);
                }
                continue;
            }
            let (mut seen, mut at) = (false, false);
            for (p, codes) in evidence {
                if let (PyValue::Str(p), PyValue::List(codes)) = (p, codes) {
                    if self.canon(p)? == left {
                        seen = true;
                        at = at || codes.contains(&PyValue::str(A));
                    }
                }
            }
            if seen && !at {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `_left_folderless(project_id)`: whether a migration minted it for
    /// records that name a repository and no folder, still with no checkout.
    fn left_folderless(&mut self, project_id: &[u32]) -> Result2<bool, S::Error> {
        if !self.checkouts_of(project_id)?.is_empty() {
            return Ok(false);
        }
        let query = Query {
            where_: Some(vec![
                (cps("project"), s(project_id)),
                (cps("rule"), PyValue::str(FOLDERLESS_RULE)),
            ]),
            ..Query::default()
        };
        Ok(!self.read("homes", &query)?.is_empty())
    }

    /// `_checkouts_by_project(project_ids, machine=...)` (518-534): one
    /// read for every project. A map by id: the reference's dict is built
    /// in the order of a set, which no caller iterates unsorted.
    pub fn checkouts_by_project(
        &mut self,
        project_ids: &[PyStr],
        machine: Option<&[u32]>,
    ) -> Result2<BTreeMap<PyStr, Vec<Checkout>>, S::Error> {
        let index = self.members_index()?.clone();
        let mut wanted = BTreeSet::new();
        for pid in project_ids {
            wanted.insert(self.canon(pid)?);
        }
        let members: Vec<PyValue> = wanted
            .iter()
            .flat_map(|pid| index.get(pid).into_iter().flatten())
            .map(|m| PyValue::Str(m.clone()))
            .collect();
        let mut out: BTreeMap<PyStr, Vec<Checkout>> =
            wanted.iter().map(|pid| (pid.clone(), Vec::new())).collect();
        if members.is_empty() {
            return Ok(out);
        }
        for k in self.checkouts_where(None, Some((cps("project"), members)))? {
            if is_unresolved(&k) || machine.is_some_and(|m| k.machine != m) {
                continue;
            }
            let canon = self.canon(&k.project)?;
            out.entry(canon).or_default().push(k);
        }
        Ok(out)
    }

    /// `_put_checkout(k)` (881-884).
    pub fn put_checkout(&mut self, k: Checkout) -> Result2<Checkout, S::Error> {
        self.put("checkout", &checkout_row(&k))?;
        Ok(k)
    }
}
