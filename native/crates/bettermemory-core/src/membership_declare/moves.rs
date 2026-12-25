//! The declared checkout moves of `membership_declare.py` (517-679):
//! `_rehome_checkout`, `_move_checkout`, `_join_checkout`, `_split`,
//! `parts_in`, `_reparent_parts` and `_move_record`.
//!
//! `parts_in` walks `Store.membership_log(["project_file_bound"])` row by
//! row where the store provides it (`membership_log_each`), as the
//! reference's `for` walks the store's generator, so a raise at a row (a
//! payload the decoder refuses, a bound project `project` cannot find)
//! comes before the store's error at a later row; a store that reads its
//! log only whole is read through `membership_log`. A payload `json.loads`
//! refuses raises, by the class the reference raises (`JSONDecodeError`
//! for malformed text, ValueError for an integer past 4300 digits,
//! RecursionError past the decoder's depth), as the reference has no
//! `try` there.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::rc::Rc;

use super::{joined, lit};
use crate::events::truthy;
use crate::json;
use crate::membership::shared_heal::{log_each, MembershipLog};
use crate::membership::vocab::{GLOBAL, GONE, REPLACED};
use crate::membership::{
    column, key_error, raise, str_of, Error, Membership, MembershipStore, Query, Result2,
};
use crate::membership_lines::Raised;
use crate::membership_records::records::{Checkout, Project, UNRESOLVED};
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::{cps, to_string};

/// One part `parts_in` answers: the project, its file id and its folder.
pub type Part = (Project, PyStr, Option<PyStr>);

fn s(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn opt(v: Option<&[u32]>) -> PyValue {
    v.map_or(PyValue::None, s)
}

/// `{**row, "project": project, "rule": rule}`: a key the row holds keeps
/// its place, a new one goes at the end.
fn rehomed(row: &PyValue, project: &[u32], rule: PyStr) -> PyValue {
    let mut items = match row {
        PyValue::Dict(items) => items.clone(),
        _ => Vec::new(),
    };
    for (key, value) in [("project", s(project)), ("rule", PyValue::Str(rule))] {
        let key = PyValue::str(key);
        match items.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => items.push((key, value)),
        }
    }
    PyValue::Dict(items)
}

/// `f"{row['rule']}|{suffix}"`.
fn rule<E>(row: &PyValue, suffix: &[u32]) -> Result2<PyStr, E> {
    let was = str_of(column(row, "rule")?)?;
    Ok(joined(&[&was, &lit("|"), suffix]))
}

fn ids(parts: &[Part]) -> BTreeSet<PyStr> {
    parts.iter().map(|(p, _, _)| p.id.clone()).collect()
}

impl<S: MembershipStore> Membership<S> {
    /// `_rehome_checkout(k, target, by, *, parts)` (517-529): the
    /// checkout row and its records' homes name the target, each home's
    /// rule extended with `|by`; a home whose project (merges followed)
    /// is one of `parts`, or that left the checkout's project
    /// (`_moved_away`), stays.
    pub fn rehome_checkout(
        &mut self,
        k: &Checkout,
        target: &[u32],
        by: &[u32],
        parts: &BTreeSet<PyStr>,
    ) -> Result2<(), S::Error> {
        let mine = self.canon(&k.project)?;
        self.put_checkout(Checkout {
            project: target.to_vec(),
            ..k.clone()
        })?;
        let homes = self.read(
            "homes",
            &Query {
                where_: Some(vec![(cps("checkout"), s(&k.id))]),
                ..Query::default()
            },
        )?;
        for row in homes {
            let pid = str_of(column(&row, "project")?)?;
            let home = self.canon(&pid)?;
            if parts.contains(&home) || self.moved_away(&row, &home, &mine)? {
                continue;
            }
            let rule = rule(&row, by)?;
            self.put("home", &rehomed(&row, target, rule))?;
        }
        Ok(())
    }

    /// `_moved_away(row, home, mine)`: whether the record of the home
    /// row has left project `mine`, whose checkout it was written in, for
    /// no project, another one, or (by a move) a part.
    fn moved_away(&mut self, row: &PyValue, home: &[u32], mine: &PyStr) -> Result2<bool, S::Error> {
        if home == mine.as_slice() {
            return Ok(false);
        }
        if home == cps(GLOBAL).as_slice() || !self.chain_of(Some(home))?.contains(mine) {
            return Ok(true);
        }
        Ok(str_of(column(row, "rule")?)?.ends_with(&lit(":move")))
    }

    /// `_reparent_parts(k, parts, new, by, command)` (638-663): each part
    /// a part of `new`, with its `project_reparented` row.
    pub fn reparent_parts(
        &mut self,
        k: &Checkout,
        parts: &[Part],
        new: &[u32],
        by: &[u32],
        command: &str,
    ) -> Result2<(), S::Error> {
        for (part, file_id, folder) in parts {
            let old = self.canonical(part.parent.as_deref())?;
            let current = self.project(&part.id)?;
            self.put_project(Project {
                parent: Some(new.to_vec()),
                ..current
            })?;
            let evidence = joined(&[
                by,
                &lit(": bettermemory "),
                &lit(command),
                &lit(" in checkout "),
                &k.id,
            ]);
            self.event(
                "project_reparented",
                vec![
                    ("project", s(&part.id)),
                    ("parent", s(new)),
                    ("previous", opt(old.as_deref())),
                    ("file_id", s(file_id)),
                    ("dir", opt(folder.as_deref())),
                    ("in_checkout", s(&k.id)),
                    ("evidence", PyValue::Str(evidence)),
                ],
            )?;
        }
        Ok(())
    }

    /// `_move_record(record_id, target, by)` (665-676): the record's home
    /// names the target (GLOBAL as it is, any other merges followed and
    /// required to exist), its rule extended with `|by:move`.
    pub fn move_record(
        &mut self,
        record_id: &[u32],
        target: &[u32],
        by: &[u32],
    ) -> Result2<PyStr, S::Error> {
        let rows = self.read(
            "homes",
            &Query {
                where_: Some(vec![(cps("record_id"), s(record_id))]),
                ..Query::default()
            },
        )?;
        let Some(row) = rows.first() else {
            return key_error(record_id);
        };
        let global = cps(GLOBAL);
        let dst = if target == global.as_slice() {
            target.to_vec()
        } else {
            self.canon(target)?
        };
        if dst != global {
            self.project(&dst)?;
        }
        let rule = rule(row, &joined(&[by, &lit(":move")]))?;
        self.put("home", &rehomed(row, &dst, rule))?;
        Ok(dst)
    }
}

impl<S: MembershipLog> Membership<S> {
    /// `parts_in(checkout_id)` (608-636): the sub-projects of the
    /// checkout's project whose files were first bound inside the
    /// checkout, each once, with its file id and folder, in log order.
    pub fn parts_in(&mut self, checkout_id: &[u32]) -> Result2<Vec<Part>, S::Error> {
        let k = self.checkout(checkout_id)?;
        let mine = self.canon(&k.project)?;
        let mut out = Vec::new();
        let mut seen: BTreeSet<PyStr> = BTreeSet::new();
        let store = Rc::clone(&self.store);
        log_each(&*store, Some(&["project_file_bound"]), None, |row| {
            let payload = json::loads_detailed(&cps(&row.payload)).map_err(|e| {
                Error::Raised(Raised {
                    class: e.name(),
                    message: String::new(),
                })
            })?;
            if !matches!(payload, PyValue::Dict(_)) {
                return Ok(ControlFlow::Continue(()));
            }
            if !matches!(payload.get("checkout"), Some(PyValue::Str(c)) if *c == k.id) {
                return Ok(ControlFlow::Continue(()));
            }
            let file_id = match payload.get("file_id") {
                Some(v) if truthy(v) => str_of(v)?,
                _ => PyStr::new(),
            };
            if file_id.is_empty() {
                return Ok(ControlFlow::Continue(()));
            }
            let Some(bound) = self.file_binding_read(&file_id)? else {
                return Ok(ControlFlow::Continue(()));
            };
            if !seen.insert(bound.clone()) {
                return Ok(ControlFlow::Continue(()));
            }
            let part = self.project(&bound)?;
            if self.canonical(part.parent.as_deref())?.as_ref() == Some(&mine) {
                let folder = match payload.get("dir") {
                    Some(v) if truthy(v) => Some(str_of(v)?),
                    _ => None,
                };
                out.push((part, file_id, folder));
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(out)
    }

    /// `_unmerge(target, by)`: the merge of project `target` undone, and
    /// what was written meanwhile in its own checkouts its own again;
    /// ValueError for a project not merged into another.
    pub fn unmerge(&mut self, target: &[u32], by: &[u32]) -> Result2<PyStr, S::Error> {
        let p = self.project(target)?;
        let Some(was) = p.merged_into.clone() else {
            let name = to_string(target).unwrap_or_default();
            return raise(
                "ValueError",
                format!("project {name} is not merged into another"),
            );
        };
        let id = p.id.clone();
        let merge = self.last_merge(&id)?;
        let meanwhile = self.written_meanwhile(&p, merge.as_ref().map(|(m, _)| m))?;
        let before = p.clone();
        self.put_project(Project {
            merged_into: None,
            ..p
        })?;
        self.event(
            "project_unmerged",
            vec![
                ("project", s(&id)),
                ("was_into", s(&was)),
                ("evidence", s(by)),
            ],
        )?;
        for (k, parts, homes) in meanwhile {
            for row in homes {
                let rule = rule(&row, &joined(&[by, &lit(":unjoin")]))?;
                self.put("home", &rehomed(&row, &id, rule))?;
            }
            self.reparent_parts(&k, &parts, &id, by, "project unjoin")?;
        }
        self.walls_back(before, &was, merge)?;
        Ok(id)
    }

    /// `_last_merge(project_id)`: the payload of the project's last
    /// `project_merged` row, and whether its `outer` still holds: no file was
    /// bound to the merged project since.
    fn last_merge(&mut self, id: &PyStr) -> Result2<Option<(PyValue, bool)>, S::Error> {
        let mut last = None;
        let here = self.canon(id)?;
        let store = Rc::clone(&self.store);
        let kinds = ["project_merged", "project_file_bound"];
        log_each(&*store, Some(&kinds), None, |row| {
            let payload = json::loads_detailed(&cps(&row.payload)).map_err(|e| {
                Error::Raised(Raised {
                    class: e.name(),
                    message: String::new(),
                })
            })?;
            let of = match payload.get("project") {
                Some(PyValue::Str(x)) => x.clone(),
                _ => return Ok(ControlFlow::Continue(())),
            };
            if row.kind == "project_merged" {
                if of == *id {
                    last = Some((payload, true));
                }
            } else if let Some((_, holds)) = last.as_mut() {
                *holds = *holds && self.canon(&of)? != here;
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(last)
    }

    /// `_merged_through(at)`: the projects merged into `at`, by way of
    /// others included.
    fn merged_through(&mut self, at: &PyStr) -> Result2<Vec<PyStr>, S::Error> {
        let mut out = Vec::new();
        for pid in self.members(at)? {
            let mut up = self.project(&pid)?.merged_into;
            while let Some(x) = up.take() {
                if x == *at {
                    out.push(pid);
                    break;
                }
                up = self.project(&x)?.merged_into;
            }
        }
        Ok(out)
    }

    /// `_walls_back(p, was, merge)`: the tenants the undone merge of `p` into
    /// `was` moved, as they were before it.
    fn walls_back(
        &mut self,
        p: Project,
        was: &PyStr,
        mut merge: Option<(PyValue, bool)>,
    ) -> Result2<(), S::Error> {
        let mut next = Some(was.clone());
        while let (Some(at), Some((payload, true))) = (next.take(), merge.take()) {
            let outer = match payload.get("outer") {
                Some(PyValue::Str(x)) => Some(x.clone()),
                Some(_) => None,
                None => break,
            };
            let mut walled = false;
            for m in self.merged_through(&at)? {
                walled = walled || self.project(&m)?.boundary;
            }
            if walled {
                break;
            }
            let joined = self.project(&at)?;
            next = joined.merged_into.clone();
            if next.is_none() {
                self.lift_boundary(&at, outer.as_deref())?;
            } else {
                self.put_project(Project {
                    boundary: false,
                    tenant: outer,
                    ..joined
                })?;
                merge = self.last_merge(&at)?;
            }
        }
        let at = self.canon(was)?;
        let here = self.project(&at)?.tenant;
        if p.boundary {
            self.take_inside(&p.id, None, here.as_deref())?;
            for k in self.checkouts_of(&p.id)? {
                if k.retired {
                    continue;
                }
                if let Some(path) = self.live_view(&k) {
                    self.take_inside(&p.id, Some(&path), here.as_deref())?;
                }
            }
            return Ok(());
        }
        let tenant = p.tenant.clone();
        if here == tenant {
            return Ok(());
        }
        for pid in self.merging_projects(&Project { tenant: here, ..p })? {
            let current = self.project(&pid)?;
            self.put_project(Project {
                tenant: tenant.clone(),
                ..current
            })?;
        }
        Ok(())
    }

    /// `_written_meanwhile(p, merge)`: what a declared merge of `p` filed under
    /// the project it went into, by the checkouts of `p` it was written in.
    #[allow(clippy::type_complexity)]
    fn written_meanwhile(
        &mut self,
        p: &Project,
        merge: Option<&PyValue>,
    ) -> Result2<Vec<(Checkout, Vec<Part>, Vec<PyValue>)>, S::Error> {
        let evidence = match merge.and_then(|m| m.get("evidence")) {
            Some(v) => Some(str_of(v)?),
            None => None,
        };
        if !evidence.is_some_and(|e| e.starts_with(&lit("declaration:"))) {
            return Ok(Vec::new());
        }
        let mut over: Vec<PyStr> = Vec::new();
        let mut into = p.merged_into.clone();
        while let Some(at) = into.filter(|at| !over.contains(at)) {
            into = self.project(&at)?.merged_into;
            over.push(at);
        }
        let mut out = Vec::new();
        for k in self.checkouts(None)? {
            if k.kind == cps(UNRESOLVED) || !self.on_before_merges(&k.project, &p.id)? {
                continue;
            }
            let mut parts = self.parts_in(&k.id)?;
            parts.retain(|(part, _, _)| part.parent.as_ref().is_some_and(|x| over.contains(x)));
            let rows = self.read(
                "homes",
                &Query {
                    where_: Some(vec![(cps("checkout"), s(&k.id))]),
                    ..Query::default()
                },
            )?;
            let mut homes = Vec::new();
            for row in rows {
                if over.contains(&str_of(column(&row, "project")?)?)
                    && !str_of(column(&row, "rule")?)?.ends_with(&lit(":move"))
                {
                    homes.push(row);
                }
            }
            if !parts.is_empty() || !homes.is_empty() {
                out.push((k, parts, homes));
            }
        }
        Ok(out)
    }

    /// `_on_before_merges(project, pid)`: whether `project` is `pid`, or
    /// was merged into it.
    fn on_before_merges(&mut self, project: &[u32], pid: &PyStr) -> Result2<bool, S::Error> {
        let mut at = Some(project.to_vec());
        while let Some(x) = at.filter(|x| x != pid) {
            at = self.project(&x)?.merged_into;
            if at.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `_move_checkout(k, target, by)` (531-538): the checkout moved to
    /// the target (merges followed), its parts with it.
    pub fn move_checkout(
        &mut self,
        k: &Checkout,
        target: &[u32],
        by: &[u32],
    ) -> Result2<(), S::Error> {
        let parts = self.parts_in(&k.id)?;
        let dst = self.canon(target)?;
        self.rehome_checkout(k, &dst, by, &ids(&parts))?;
        self.reparent_parts(k, &parts, &dst, by, "project join")
    }

    /// `_left_there(k)`: whether a checkout of `k`'s project stays in it when
    /// `k` leaves, every other but one that is gone from this machine.
    fn left_there(&mut self, k: &Checkout) -> Result2<bool, S::Error> {
        for x in self.checkouts_of(&k.project)? {
            if x.id == k.id || x.retired {
                continue;
            }
            let state = self.view_state(&x, None);
            if state != cps(GONE) && state != cps(REPLACED) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `_join_checkout(k, target, by)` (540-552): the checkout's project
    /// merged into the target when no other checkout of it is left (none
    /// included), or when only the boundary its own file declares kept the
    /// two apart at first sight; else the checkout moved there.
    pub fn join_checkout(
        &mut self,
        k: &Checkout,
        target: &[u32],
        by: &[u32],
    ) -> Result2<PyStr, S::Error> {
        let mine = self.canon(&k.project)?;
        let dst = self.canon(target)?;
        if mine == dst {
            return Ok(dst);
        }
        if !self.left_there(k)? || self.apart_from(&mine)?.contains(&dst) {
            self.merge_in(&mine, &dst, by)?;
        } else {
            self.move_checkout(k, &dst, by)?;
        }
        Ok(dst)
    }

    /// `_split(k, name, by)` (592-606): a project of the checkout's own,
    /// minted in the old project's tenant, the checkout, its homes and its
    /// parts (read before the move) moved to it, a provisional old project
    /// left with no checkout merged into it, and a token given to the
    /// checkout as read anew.
    pub fn split(&mut self, k: &Checkout, name: &[u32], by: &[u32]) -> Result2<PyStr, S::Error> {
        let old = self.canon(&k.project)?;
        let parts = self.parts_in(&k.id)?;
        let tenant = self.project(&old)?.tenant;
        let p = self.mint_project(
            name,
            &cps("declared_split"),
            None,
            None,
            tenant,
            false,
            false,
        )?;
        self.rehome_checkout(k, &p.id, by, &ids(&parts))?;
        self.reparent_parts(k, &parts, &p.id, by, "project new")?;
        let provisional = self.project(&old)?.provisional;
        if provisional.is_some_and(|v| !v.is_empty()) && self.checkouts_of(&old)?.is_empty() {
            let evidence = joined(&[&lit("the placeholder of checkout "), &k.id, &lit(", "), by]);
            self.merge_in(&old, &p.id, &evidence)?;
        }
        let fresh = self.checkout(&k.id)?;
        self.give_token(&fresh)?;
        Ok(p.id)
    }
}
