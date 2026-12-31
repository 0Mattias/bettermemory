//! The declaring functions, unit mdecl4 of `membership_declare.py`
//! (121-185 and 204-317): `declare`, `_declared`, `_join_question`,
//! `_question_of` and `_declare`, as methods of [`Membership`].
//!
//! Two effects are arguments. The view a declaration's directory is read
//! as (`location.view_path`, which `_location_probe.view_path` answers)
//! is a closure `declare` calls before its transaction, once, and only
//! for a directory that is not None; an error it answers passes out with
//! nothing read. `_DIR_PATHS` is a [`Flavour`]: the host's in
//! [`Membership::declare`], any in [`Membership::declare_in`], and the
//! same flavour reaches `_declared_below` (`declared_below_in`).
//!
//! Every row is written through the built writers (`move_record`,
//! `unmerge`, `absorb`, `answer_join`, `answer_new`, `join_checkout`,
//! `split`, `declare_below_root`, `bind_file`, `close`,
//! `event`), so the rows are the reference's byte for byte. The
//! ValueError texts are the reference's, raised at the reference's point.

use super::{joined, lit};
use crate::events::truthy;
use crate::fsdata::Flavour;
use crate::membership::legacy::INITS;
use crate::membership::shared_heal::MembershipLog;
use crate::membership::{raise, Error, Membership, Result2};
use crate::membership_lines::Raised;
use crate::membership_records::outcomes::{Declaration, Declared};
use crate::membership_records::paths::dir_key;
use crate::membership_records::records::{
    Checkout, Proposal, FILE_CONTRADICTION, OPEN, SUBPROJECT_CONTRADICTION,
};
use crate::membership_shared::{ABOUT_ELSE, SUBJECT};
use crate::pyvalue::{py_str_limited, repr_str, PyError, PyStr, PyValue};
use crate::toml::INT_STR_LIMIT_MESSAGE;

fn is(text: &[u32], word: &str) -> bool {
    text.iter().copied().eq(word.chars().map(u32::from))
}

/// Whether the question is about another thing than the checkout's project.
fn about_else(question: &Proposal) -> bool {
    ABOUT_ELSE.iter().any(|kind| is(&question.kind, kind))
}

fn s(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn opt(v: Option<&[u32]>) -> PyValue {
    v.map_or(PyValue::None, s)
}

/// A text as an exception message spells it (a lone surrogate, which
/// no message the contract pins holds, as U+FFFD).
fn shown(text: &[u32]) -> String {
    text.iter()
        .map(|&c| char::from_u32(c).unwrap_or('\u{fffd}'))
        .collect()
}

fn value_error<T, E>(message: String) -> Result2<T, E> {
    raise("ValueError", message)
}

/// `str(evidence.get("dir") or "")`, with CPython's limits on `str()`
/// and the texts it raises them with: an int past 4,300 digits, and a
/// value nested past `repr`'s depth.
fn dir_text<E>(evidence: &PyValue) -> Result2<PyStr, E> {
    match evidence.get("dir") {
        Some(PyValue::Str(t)) => Ok(t.clone()),
        Some(v) if truthy(v) => py_str_limited(v).map_err(|e| {
            let message = match e {
                PyError::ValueError => INT_STR_LIMIT_MESSAGE,
                PyError::RecursionError => {
                    "maximum recursion depth exceeded while getting the repr of an object"
                }
                _ => "",
            };
            Error::Raised(Raised {
                class: e.name(),
                message: message.to_string(),
            })
        }),
        _ => Ok(PyStr::new()),
    }
}

/// The view a declaration's directory is read as (`view_path`).
pub type ViewPathFn<'a, E> = &'a mut dyn FnMut(&[u32]) -> Result2<PyStr, E>;

impl<S: MembershipLog> Membership<S> {
    /// `declare(decl)` (121-152) with the host's `_DIR_PATHS`.
    pub fn declare(
        &mut self,
        decl: &Declaration,
        view_path: ViewPathFn<'_, S::Error>,
    ) -> Result2<Declared, S::Error> {
        self.declare_in(Flavour::host(), decl, view_path)
    }

    /// `declare(decl)` with `dir_paths` as `_DIR_PATHS`: the directory
    /// read through `view_path` before the call; inside one call the ids
    /// of every open proposal read before and after `_declare`, the
    /// `_declared` row written only when none of them closed, the
    /// checkout's part questions settled, and the rows and remint read.
    pub fn declare_in(
        &mut self,
        dir_paths: Flavour,
        decl: &Declaration,
        view_path: ViewPathFn<'_, S::Error>,
    ) -> Result2<Declared, S::Error> {
        let mut decl = decl.clone();
        if let Some(directory) = decl.directory.take() {
            decl.directory = Some(view_path(&directory)?);
        }
        let (project, rows, remint) = self.call(|m| {
            let before: Vec<PyStr> = m.open_proposals(None)?.into_iter().map(|p| p.id).collect();
            let project = m.declare_one(dir_paths, &decl)?;
            let after: Vec<PyStr> = m.open_proposals(None)?.into_iter().map(|p| p.id).collect();
            if before.iter().all(|id| after.contains(id)) {
                m.declared_row(dir_paths, &decl, project.as_deref())?;
            }
            if let Some(checkout) = decl.checkout.as_deref() {
                let k = m.checkout(checkout)?;
                m.settle_part_questions(&k)?;
            }
            if let Some(project) = project.as_deref() {
                let project = m.canon(project)?;
                m.close_found(&project)?;
            }
            Ok((project, m.rows.clone(), m.remint.clone()))
        })?;
        Ok(Declared {
            action: decl.action,
            proposal: decl.proposal,
            project,
            rows,
            remint_checkout: remint,
        })
    }

    /// `_declared(decl, project)` (155-185): the `resolution_joined` row
    /// of a join, or the `resolution_new` row of a `new` or an
    /// `init_new`, that answered no question; nothing for an `init_new`
    /// below the checkout's root.
    pub fn declared_row(
        &mut self,
        dir_paths: Flavour,
        decl: &Declaration,
        project: Option<&[u32]>,
    ) -> Result2<(), S::Error> {
        if is(&decl.action, "init_new") {
            if let Some(checkout) = decl.checkout.as_deref() {
                let k = self.checkout(checkout)?;
                if self.declared_below_in(dir_paths, &decl.action, decl.directory.as_deref(), &k)? {
                    return Ok(());
                }
            }
        }
        if is(&decl.action, "join") {
            let mut payload = vec![
                ("checkout", opt(decl.checkout.as_deref())),
                ("project", opt(project)),
                (
                    "witnesses",
                    PyValue::List(vec![PyValue::str("declaration")]),
                ),
                ("principal", s(&decl.principal)),
                ("proposal", opt(decl.proposal.as_deref())),
            ];
            if let Some(said) = decl.said.as_deref() {
                payload.push(("said", s(said)));
            }
            self.event("resolution_joined", payload)?;
        } else if is(&decl.action, "new") || is(&decl.action, "init_new") {
            self.event(
                "resolution_new",
                vec![
                    ("checkout", opt(decl.checkout.as_deref())),
                    ("project", opt(project)),
                    ("principal", s(&decl.principal)),
                    ("proposal", opt(decl.proposal.as_deref())),
                    ("reused_path", PyValue::Bool(false)),
                ],
            )?;
        }
        Ok(())
    }

    /// `_join_question(opened, target)`: the first question naming the
    /// target (merges followed) among its candidates or as the project it
    /// is about (`_about`), else the first about the checkout's own project
    /// (none of [`ABOUT_ELSE`]), but where the target is that project.
    pub fn join_question(
        &mut self,
        opened: &[Proposal],
        target: &[u32],
    ) -> Result2<Option<Proposal>, S::Error> {
        let wanted = self.canonical(Some(target))?;
        for question in opened {
            let mut named = Vec::with_capacity(question.candidates.len());
            for candidate in &question.candidates {
                named.push(self.canonical(Some(candidate))?);
            }
            if named.contains(&wanted) || wanted == self.about(question)? {
                return Ok(Some(question.clone()));
            }
        }
        let Some(asked) = opened.iter().find(|q| !about_else(q)) else {
            return Ok(None);
        };
        if let Some(checkout) = asked.checkout.as_deref() {
            let project = self.checkout(checkout)?.project;
            if wanted == self.canonical(Some(&project))? {
                return Ok(None);
            }
        }
        Ok(Some(asked.clone()))
    }

    /// `_about(question)`: the other project an import's or a gone
    /// folder's question is about, where it is still one of its own.
    fn about(&mut self, question: &Proposal) -> Result2<Option<PyStr>, S::Error> {
        let key = SUBJECT.iter().find(|(kind, _)| is(&question.kind, kind));
        let Some(PyValue::Str(about)) = key.and_then(|(_, key)| question.evidence.get(key)) else {
            return Ok(None);
        };
        let now = self.canonical(Some(about))?;
        Ok(now.filter(|now| now == about))
    }

    /// `_question_of(decl, k, below)` (223-249): the checkout's open
    /// question a declaration naming none answers.
    pub fn question_of(
        &mut self,
        dir_paths: Flavour,
        decl: &Declaration,
        k: &Checkout,
        below: bool,
    ) -> Result2<Option<Proposal>, S::Error> {
        let opened = self.open_proposals(Some(&k.id))?;
        let action = &decl.action;
        if is(action, "join") {
            if let Some(target) = decl.target.as_deref() {
                return self.join_question(&opened, target);
            }
        }
        let init_new = is(action, "init_new");
        if is(action, "new")
            || is(action, "join")
            || (init_new && decl.directory.is_some() && !below)
        {
            return Ok(opened.into_iter().find(|x| !about_else(x)));
        }
        if init_new && below {
            let Some(directory) = decl.directory.as_deref() else {
                return raise("AssertionError", String::new());
            };
            let folder = dir_key(dir_paths, directory);
            // The reference's list is built in full: a later part
            // question whose folder `str()` refuses raises after a match.
            let mut first = None;
            for x in opened {
                if is(&x.kind, SUBPROJECT_CONTRADICTION)
                    && dir_key(dir_paths, &dir_text(&x.evidence)?) == folder
                    && first.is_none()
                {
                    first = Some(x);
                }
            }
            return Ok(first);
        }
        Ok(opened.into_iter().next())
    }

    /// `_declare(decl)` (252-317): the declaration applied, the project
    /// it names returned.
    pub fn declare_one(
        &mut self,
        dir_paths: Flavour,
        decl: &Declaration,
    ) -> Result2<Option<PyStr>, S::Error> {
        let by = joined(&[&lit("declaration:"), &decl.principal]);
        let action = &decl.action;
        if is(action, "move") {
            let (Some(record), Some(target)) = (decl.record.as_deref(), decl.target.as_deref())
            else {
                return value_error("memory move names a record and a project".into());
            };
            return self.move_record(record, target, &by).map(Some);
        }
        if is(action, "unjoin") {
            let Some(target) = decl.target.as_deref() else {
                return value_error("unjoin names a project".into());
            };
            return self.unmerge(target, &by).map(Some);
        }
        let Some(checkout) = decl.checkout.as_deref() else {
            return value_error(format!("{} is made in a checkout", shown(action)));
        };
        let k = self.checkout(checkout)?;
        if is(action, "absorb") {
            let Some(target) = decl.target.as_deref() else {
                return value_error("absorb names a project".into());
            };
            return self.absorb(&k, target, &by, decl.said.as_deref()).map(Some);
        }
        let below = self.declared_below_in(dir_paths, action, decl.directory.as_deref(), &k)?;
        let pr = if let Some(id) = decl.proposal.as_deref() {
            let pr = self.proposal(id)?;
            if !is(&pr.state, OPEN) {
                return value_error(format!("proposal {} is already answered", shown(&pr.id)));
            }
            Some(pr)
        } else if ["join", "new", "init_new"].iter().any(|w| is(action, w)) {
            self.question_of(dir_paths, decl, &k, below)?
        } else {
            None
        };
        if is(action, "join") {
            if let Some(pr) = &pr {
                return self.answer_join(pr, &k, decl, &by).map(Some);
            }
            let Some(target) = decl.target.as_deref() else {
                return value_error("project join names a project".into());
            };
            return self.join_checkout(&k, target, &by).map(Some);
        }
        if is(action, "new") {
            if let Some(pr) = &pr {
                return self.answer_new(pr, &k, decl, &by).map(Some);
            }
            let name = self.name_or_checkout(decl, &k);
            return self.split(&k, &name, &by).map(Some);
        }
        if !INITS.iter().any(|w| is(action, w)) {
            return value_error(format!("unknown declaration {}", shown(&repr_str(action))));
        }
        let Some(file_id) = decl.file_id.as_deref() else {
            return value_error(format!("{} names the file id it wrote", shown(action)));
        };
        let init_new = is(action, "init_new");
        if init_new {
            if let Some(pr) = &pr {
                return self.answer_new(pr, &k, decl, &by).map(Some);
            }
        }
        if below {
            return self.declare_below_root(decl, &k, &by).map(Some);
        }
        let mut pid = self.canon(&k.project)?;
        if init_new {
            let name = self.name_or_checkout(decl, &k);
            pid = self.split(&k, &name, &by)?;
        }
        let evidence = joined(&[&by, &lit(": bettermemory project "), action]);
        self.bind_file(file_id, &pid, &evidence, None, decl.directory.as_deref())?;
        if is(action, "init_rebind") {
            for x in self.open_proposals(Some(&k.id))? {
                if is(&x.kind, FILE_CONTRADICTION) {
                    self.close(&x, &lit("rebind"), &by, None)?;
                }
            }
        }
        Ok(Some(pid))
    }

    /// `decl.name or self._checkout_name(k)`.
    fn name_or_checkout(&self, decl: &Declaration, k: &Checkout) -> PyStr {
        match decl.name.as_deref() {
            Some(name) if !name.is_empty() => name.to_vec(),
            _ => self.checkout_name(k),
        }
    }
}
