//! The answers a declaration gives, unit mdecl3 of
//! `membership_declare.py` (188-202 and 320-516): the settling of a
//! checkout's part questions (`_settle_part_questions`), the init below
//! a checkout's root (`_declare_below_root`, `_declare_subproject`) and
//! the join and separate answers to every proposal kind (`_answer_join`,
//! `_answer_new`), as methods of [`Membership`].
//!
//! Each runs inside the declaration's call and opens none. Every row is
//! written through the model's own writers, so the rows are the
//! reference's byte for byte. The stored evidence a question holds is
//! iterated as the reference's `set()` iterates it: a list item by item,
//! a str by code point, a dict by key. One stated difference (D1): a
//! remote list holding an item that is not a str raises TypeError before
//! any write, where the reference sorts it after reading the project's
//! remotes (a TypeError of its own, or an int `remote_key` put, which the
//! real store refuses with ValueError).

use std::collections::BTreeSet;

use super::{joined, lit};
use crate::events::truthy;
use crate::membership::shared_heal::MembershipLog;
use crate::membership::vocab::{F, GLOBAL, H, HB, HF, R};
use crate::membership::{key_error, raise, Error, Membership, MembershipStore, Result2};
use crate::membership_lines::Raised;
use crate::membership_records::outcomes::Declaration;
use crate::membership_records::paths::basename;
use crate::membership_records::records::{
    Checkout, Project, Proposal, DUPLICATE_CHECKOUT, FILE_CONTRADICTION, FIRST_SIGHT, FOLDER,
    IMPORT, LEGACY, REMOTE_DIVERGED, SUBPROJECT_CONTRADICTION,
};
use crate::pyvalue::{py_str_limited, PyStr, PyValue};
use crate::unicode::cps;

/// `_COMMANDS` (`membership_records.py` 1007-1011): the command each
/// init declaration names in its evidence.
pub const COMMANDS: [(&str, &str); 3] = [
    ("init", "init"),
    ("init_new", "init --new"),
    ("init_rebind", "init --rebind"),
];

/// The project init's ValueError without a file id (`_answer_new`).
pub const NO_FILE_ID: &str = "project init --new names the file id it wrote";

fn is(text: &[u32], word: &str) -> bool {
    text.iter().copied().eq(word.chars().map(u32::from))
}

fn s(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

/// `value or default`, by Python's truthiness.
fn or<'a>(value: Option<&'a [u32]>, default: &'a [u32]) -> &'a [u32] {
    value.filter(|v| !v.is_empty()).unwrap_or(default)
}

/// `str(value)` of an optional text: None is `None`.
fn shown(value: Option<&[u32]>) -> PyStr {
    value.map_or_else(|| cps("None"), <[u32]>::to_vec)
}

/// `evidence.get(key)` for a key given as code points (the last of equal
/// keys, as the decoder keeps it).
fn get_key<'a>(evidence: &'a PyValue, key: &[u32]) -> Option<&'a PyValue> {
    let PyValue::Dict(items) = evidence else {
        return None;
    };
    items.iter().rev().find_map(|(k, v)| match k {
        PyValue::Str(t) if t == key => Some(v),
        _ => None,
    })
}

/// `str(value)` of stored evidence, with CPython's limits: ValueError for
/// an int past 4,300 digits, RecursionError past `repr`'s depth.
fn str_of<E>(value: &PyValue) -> Result2<PyStr, E> {
    py_str_limited(value).map_err(|e| {
        Error::Raised(Raised {
            class: e.name(),
            message: String::new(),
        })
    })
}

/// `str(evidence.get(key) or "")`.
fn text_or_empty<E>(evidence: &PyValue, key: &str) -> Result2<PyStr, E> {
    match evidence.get(key) {
        Some(v) if truthy(v) => str_of(v),
        _ => Ok(PyStr::new()),
    }
}

fn type_error<T, E>() -> Result2<T, E> {
    raise("TypeError", String::new())
}

/// `set(value)` of stored evidence: a list or tuple item by item, a str
/// by code point, a dict by key; anything else (None, a number, a bool)
/// is not iterable. `strict` refuses an item that is not a str (the
/// remotes, D1); otherwise such an item is kept out, as it can match no
/// code, and only an unhashable one (a list or a dict) raises. Each
/// member is kept once, in code point order, as the set holds it.
fn members<E>(value: &PyValue, strict: bool) -> Result2<Vec<PyStr>, E> {
    let items: &[PyValue] = match value {
        PyValue::Str(t) => {
            let mut distinct = t.clone();
            distinct.sort_unstable();
            distinct.dedup();
            return Ok(distinct.into_iter().map(|c| vec![c]).collect());
        }
        PyValue::List(v) | PyValue::Tuple(v) => v,
        PyValue::Dict(pairs) => {
            let mut out: BTreeSet<&PyStr> = BTreeSet::new();
            for (k, _) in pairs {
                match k {
                    PyValue::Str(t) => {
                        out.insert(t);
                    }
                    _ if strict => return type_error(),
                    _ => {}
                }
            }
            return Ok(out.into_iter().cloned().collect());
        }
        _ => return type_error(),
    };
    let mut out: BTreeSet<&PyStr> = BTreeSet::new();
    for item in items {
        match item {
            PyValue::Str(t) => {
                out.insert(t);
            }
            PyValue::List(_) | PyValue::Dict(_) => return type_error(),
            _ if strict => return type_error(),
            _ => {}
        }
    }
    Ok(out.into_iter().cloned().collect())
}

impl<S: MembershipStore> Membership<S> {
    /// `_settle_part_questions(checkout)` (188-202): each open part
    /// question whose file is now bound inside the checkout's chain is
    /// closed as joined to that binding.
    pub fn settle_part_questions(&mut self, k: &Checkout) -> Result2<(), S::Error> {
        let root = self.canon(&k.project)?;
        for question in self.open_proposals(Some(&k.id))? {
            if !is(&question.kind, SUBPROJECT_CONTRADICTION) {
                continue;
            }
            let bound = match question.evidence.get("file") {
                Some(PyValue::Str(file)) => self.file_binding_read(file)?,
                _ => None,
            };
            if let Some(bound) = bound {
                if self.chain_of(Some(&bound))?.contains(&root) {
                    let answer = joined(&[&lit("join:"), &bound]);
                    self.close(&question, &answer, &lit("rule:subproject_joined"), None)?;
                }
            }
        }
        Ok(())
    }
}

impl<S: MembershipLog> Membership<S> {
    /// `_declare_below_root(decl, k, by)` (320-350): an init below the
    /// checkout's root binds the fresh file to the part the replaced file
    /// named (a rebind) or makes a new part.
    pub fn declare_below_root(
        &mut self,
        decl: &Declaration,
        k: &Checkout,
        by: &[u32],
    ) -> Result2<PyStr, S::Error> {
        let Some(file_id) = decl.file_id.as_deref() else {
            return raise("AssertionError", String::new());
        };
        let part = match decl.replaced.as_deref() {
            Some(replaced) if is(&decl.action, "init_rebind") && !replaced.is_empty() => {
                self.file_binding_read(replaced)?
            }
            _ => None,
        };
        let Some(part) = part else {
            return self.declare_subproject(decl, k, by);
        };
        let evidence = joined(&[
            by,
            &lit(": bettermemory project init --rebind in "),
            &shown(decl.directory.as_deref()),
        ]);
        self.bind_file(
            file_id,
            &part,
            &evidence,
            decl.boundary,
            Some(&k.id),
            decl.directory.as_deref(),
        )?;
        if !decl.boundary {
            self.lift_boundary(&part, decl.outer_tenant.as_deref())?;
        }
        Ok(part)
    }

    /// `_declare_subproject(decl, k, by)` (352-385): a new part, a
    /// sub-project of the declared target (merges followed) or else of
    /// the checkout's project, in its tenant, with the file bound to it.
    pub fn declare_subproject(
        &mut self,
        decl: &Declaration,
        k: &Checkout,
        by: &[u32],
    ) -> Result2<PyStr, S::Error> {
        let named = match decl.target.as_deref() {
            Some(t) => self.canonical(Some(t))?,
            None => None,
        };
        let parent = match named {
            Some(p) if !is(&p, GLOBAL) && self.all_projects()?.get(&p).is_some() => p,
            _ => self.canon(&k.project)?,
        };
        let Some(file_id) = decl.file_id.as_deref() else {
            return raise("AssertionError", String::new());
        };
        let folder = basename(decl.directory.as_deref().unwrap_or(&[]));
        let name = or(
            decl.name.as_deref(),
            or(Some(&folder), &self.checkout_name(k)),
        )
        .to_vec();
        let tenant = self.project(&parent)?.tenant;
        let sp = self.mint_project(
            &name,
            &cps("declared_subproject"),
            None,
            Some(parent),
            tenant,
            is(&k.kind, FOLDER),
            false,
        )?;
        let Some(command) = COMMANDS
            .iter()
            .find(|(action, _)| is(&decl.action, action))
            .map(|(_, command)| *command)
        else {
            return key_error(&decl.action);
        };
        let evidence = joined(&[
            by,
            &cps(&format!(": bettermemory project {command} in ")),
            &shown(decl.directory.as_deref()),
        ]);
        self.bind_file(
            file_id,
            &sp.id,
            &evidence,
            decl.boundary,
            Some(&k.id),
            decl.directory.as_deref(),
        )?;
        Ok(sp.id)
    }

    /// `_answer_join(pr, k, decl, by)` (387-446): the join answer to a
    /// question of any kind, closed as `join:{target}`.
    pub fn answer_join(
        &mut self,
        pr: &Proposal,
        k: &Checkout,
        decl: &Declaration,
        by: &[u32],
    ) -> Result2<PyStr, S::Error> {
        if is(&pr.kind, LEGACY) && pr.evidence.get("unresolved_project").is_some_and(truthy) {
            return self.answer_unresolved(pr, k, decl, by, true);
        }
        if is(&pr.kind, IMPORT) {
            return self.answer_import(pr, k, decl, by, true);
        }
        let mine = self.canon(&k.project)?;
        let named = match decl.target.as_deref().filter(|t| !t.is_empty()) {
            Some(t) => t.to_vec(),
            None => match pr.candidates.first() {
                Some(c) => c.clone(),
                None => return raise("IndexError", "tuple index out of range".into()),
            },
        };
        let target = self.canon(&named)?;
        if is(&pr.kind, REMOTE_DIVERGED) && target == mine {
            let keys = match pr.evidence.get("new") {
                None => Vec::new(),
                Some(v) => members(v, true)?,
            };
            self.add_remotes(&mine, &keys)?;
        } else if is(&pr.kind, SUBPROJECT_CONTRADICTION) {
            // That folder is the other project: read by `_nested_answer`.
        } else if is(&pr.kind, FILE_CONTRADICTION) {
            self.move_checkout(k, &target, by)?;
        } else if is(&pr.kind, REMOTE_DIVERGED) {
            // A project it was not asked about: this one checkout goes there.
            self.join_checkout(k, &target, by)?;
        } else if is(&pr.kind, DUPLICATE_CHECKOUT) {
            if target != mine {
                self.move_checkout(k, &target, by)?;
                let first = text_or_empty(&pr.evidence, "first")?;
                if !first.is_empty() {
                    let idle = self.checkout(&first)?;
                    if self.canon(&idle.project)? == target {
                        let kept = self.checkout(&k.id)?;
                        self.retire_into(&idle, &kept, by)?;
                    }
                }
            }
        } else {
            let codes = match get_key(&pr.evidence, &target) {
                Some(v) if truthy(v) => members(v, false)?,
                _ => Vec::new(),
            };
            let held = |code: &str| codes.iter().any(|c| is(c, code));
            let shallow = pr
                .signature
                .as_ref()
                .and_then(|sig| sig.last())
                .is_some_and(truthy);
            if is(&pr.kind, FIRST_SIGHT)
                && shallow
                && held(R)
                && ![H, HF, HB, F].iter().any(|c| held(c))
            {
                for key in &k.remotes {
                    self.put(
                        "declared_remote",
                        &PyValue::Dict(vec![
                            (PyValue::str("remote_key"), s(key)),
                            (PyValue::str("project"), s(&target)),
                            (PyValue::str("principal"), s(&decl.principal)),
                        ]),
                    )?;
                    self.event(
                        "remote_declared",
                        vec![
                            ("remote", s(key)),
                            ("project", s(&target)),
                            ("principal", s(&decl.principal)),
                        ],
                    )?;
                }
            }
            self.merge_in(&mine, &target, by)?;
        }
        let answer = joined(&[&lit("join:"), &target]);
        self.close(pr, &answer, by, decl.said.as_deref())?;
        Ok(target)
    }

    /// `_answer_new(pr, k, decl, by)` (448-516): the separate answer to a
    /// question of any kind, closed as `new`.
    pub fn answer_new(
        &mut self,
        pr: &Proposal,
        k: &Checkout,
        decl: &Declaration,
        by: &[u32],
    ) -> Result2<PyStr, S::Error> {
        if is(&pr.kind, LEGACY) && pr.evidence.get("unresolved_project").is_some_and(truthy) {
            return self.answer_unresolved(pr, k, decl, by, false);
        }
        if is(&pr.kind, IMPORT) {
            return self.answer_import(pr, k, decl, by, false);
        }
        let mine = self.canon(&k.project)?;
        let init_new = joined(&[by, &lit(": bettermemory project init --new")]);
        if is(&pr.kind, SUBPROJECT_CONTRADICTION) {
            let Some(file_id) = decl.file_id.as_deref() else {
                return raise("ValueError", NO_FILE_ID.into());
            };
            let parent = match pr.evidence.get("parent") {
                Some(v) if truthy(v) => str_of(v)?,
                _ => mine,
            };
            let parent = self.canon(&parent)?;
            // `decl.name or str(name or "") or _basename(str(dir or ""))`:
            // each str() only where the `or` reaches it.
            let name = match decl.name.as_deref().filter(|n| !n.is_empty()) {
                Some(given) => given.to_vec(),
                None => {
                    let named = text_or_empty(&pr.evidence, "name")?;
                    if named.is_empty() {
                        basename(&text_or_empty(&pr.evidence, "dir")?)
                    } else {
                        named
                    }
                }
            };
            let tenant = self.project(&parent)?.tenant;
            let sp = self.mint_project(
                &name,
                &cps("declared_subproject"),
                None,
                Some(parent),
                tenant,
                false,
                false,
            )?;
            let raw = str_of(pr.evidence.get("dir").unwrap_or(&PyValue::None))?;
            let evidence = joined(&[&init_new, &lit(" in "), &raw]);
            let dir = text_or_empty(&pr.evidence, "dir")?;
            let directory = Some(&dir[..]).filter(|d| !d.is_empty());
            self.bind_file(
                file_id,
                &sp.id,
                &evidence,
                decl.boundary,
                Some(&k.id),
                directory,
            )?;
            self.close(pr, &lit("new"), by, None)?;
            return Ok(sp.id);
        }
        if is(&pr.kind, REMOTE_DIVERGED) || is(&pr.kind, DUPLICATE_CHECKOUT) {
            self.close(pr, &lit("new"), by, None)?;
            let name = or(decl.name.as_deref(), &self.checkout_name(k)).to_vec();
            let remotes = match pr.evidence.get("new") {
                Some(new) if is(&pr.kind, REMOTE_DIVERGED) => members(new, true)?,
                _ => k.remotes.clone(),
            };
            let own = self.split(k, &name, by, &remotes)?;
            if let Some(file_id) = decl.file_id.as_deref() {
                self.bind_file(
                    file_id,
                    &own,
                    &init_new,
                    decl.boundary,
                    None,
                    decl.directory.as_deref(),
                )?;
            }
            return Ok(own);
        }
        let p = self.project(&mine)?;
        if let Some(file_id) = decl.file_id.as_deref() {
            self.bind_file(
                file_id,
                &mine,
                &init_new,
                decl.boundary,
                None,
                decl.directory.as_deref(),
            )?;
        }
        self.close(pr, &lit("new"), by, None)?;
        if p.provisional.is_some() {
            let current = self.project(&mine)?;
            self.put_project(Project {
                provisional: None,
                ..current
            })?;
            self.give_token(k)?;
        }
        Ok(mine)
    }
}
