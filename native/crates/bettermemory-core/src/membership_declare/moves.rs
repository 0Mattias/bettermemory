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
use crate::membership::ladder::payload_of;
use crate::membership::shared_heal::{log_each, MembershipLog};
use crate::membership::vocab::GLOBAL;
use crate::membership::{
    column, key_error, str_of, Error, Membership, MembershipStore, Query, Result2,
};
use crate::membership_lines::Raised;
use crate::membership_records::records::{Checkout, Project};
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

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
    /// is one of `parts` stays.
    pub fn rehome_checkout(
        &mut self,
        k: &Checkout,
        target: &[u32],
        by: &[u32],
        parts: &BTreeSet<PyStr>,
    ) -> Result2<(), S::Error> {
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
            if parts.contains(&self.canon(&pid)?) {
                continue;
            }
            let rule = rule(&row, by)?;
            self.put("home", &rehomed(&row, target, rule))?;
        }
        Ok(())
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

    /// `_join_checkout(k, target, by)` (540-552): the checkout's project
    /// merged into the target when every checkout of it is this one (none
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
        let alone = self.checkouts_of(&mine)?.iter().all(|x| x.id == k.id);
        if alone || self.kept_apart(&mine, &dst)? {
            self.merge_in(&mine, &dst, by)?;
        } else {
            self.move_checkout(k, &dst, by)?;
        }
        Ok(dst)
    }

    /// `_kept_apart(project_id, target)`: whether the project's first line
    /// offered the join with `target`.
    fn kept_apart(&mut self, project_id: &[u32], target: &[u32]) -> Result2<bool, S::Error> {
        let mut apart: Vec<PyStr> = Vec::new();
        let log = Rc::clone(&self.store);
        log_each(&*log, Some(&["resolution_new"]), None, |row| {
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
        for p in &apart {
            if self.canon(p)? == target {
                return Ok(true);
            }
        }
        Ok(false)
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
