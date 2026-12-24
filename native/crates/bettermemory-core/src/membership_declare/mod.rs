//! The declarations of the membership model (`membership_declare.py`),
//! unit mdecl1: the project merge with its tenant carry (`_merge`,
//! `_merging_projects`, and `Membership.merge` of `membership.py`
//! 579-585), the absorb and its undoing (`_absorb`, `_unmerge`), and in
//! [`moves`] the declared checkout moves, splits, part reparenting and
//! record moves.
//!
//! Each function is a method of [`Membership`] over the model's
//! `pub(crate)` state, as the reference binds each one on the class by
//! name. Every row is written through the model's own writers
//! (`put_project`, `put_checkout`, `put`, `event`, `mint_project`,
//! `make_boundary`, `give_token`), so the rows are the reference's byte
//! for byte. The functions that read the membership log (`parts_in` and
//! its callers) are bound on [`MembershipLog`](crate::membership::shared_heal::MembershipLog).
//!
//! In [`unresolved`] (unit mdecl2) the B6 writes where nothing could be
//! read (`unresolved_home` and its checkout), the session-held
//! resolution (`session_resolution`), the settling of unresolved writes
//! (`_settle_unresolved`) and the answers to the legacy and import
//! questions.
//!
//! In [`answers`] (unit mdecl3) the settling of a checkout's part
//! questions (`_settle_part_questions`), the init below a checkout's root
//! (`_declare_below_root`, `_declare_subproject`) and the join and
//! separate answers to every proposal kind (`_answer_join`,
//! `_answer_new`).
//!
//! In [`declare`] (unit mdecl4) the declaring functions themselves:
//! `declare`, `_declared`, `_join_question`, `_question_of` and
//! `_declare`, with the view a directory is read as taken as an argument.

pub mod answers;
pub mod declare;
pub mod moves;
pub mod unresolved;

use crate::membership::{raise, Membership, MembershipStore, Result2};
use crate::membership_records::records::Project;
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::{cps, to_string};

fn s(v: &[u32]) -> PyValue {
    PyValue::Str(v.to_vec())
}

fn opt(v: Option<&[u32]>) -> PyValue {
    v.map_or(PyValue::None, s)
}

impl<S: MembershipStore> Membership<S> {
    /// `merge(source, target, *, evidence)` (`membership.py` 579-585):
    /// [`Membership::merge_in`] inside one call.
    pub fn merge(
        &mut self,
        source: &[u32],
        target: &[u32],
        evidence: &[u32],
    ) -> Result2<(), S::Error> {
        self.call(|m| m.merge_in(source, target, evidence))
    }

    /// `_merge(source, target, *, evidence)` (73-96): the source's row
    /// merged into the target, the moving projects chosen before any
    /// write, and each given the target's tenant as read after a boundary
    /// source made the target a boundary.
    pub fn merge_in(
        &mut self,
        source: &[u32],
        target: &[u32],
        evidence: &[u32],
    ) -> Result2<(), S::Error> {
        let src = self.canon(source)?;
        let dst = self.canon(target)?;
        if src == dst {
            return Ok(());
        }
        let project = self.project(&src)?;
        let moving = self.merging_projects(&project)?;
        let boundary = project.boundary;
        self.put_project(Project {
            merged_into: Some(dst.clone()),
            provisional: None,
            ..project
        })?;
        self.event(
            "project_merged",
            vec![
                ("project", s(&src)),
                ("into", s(&dst)),
                ("evidence", s(evidence)),
            ],
        )?;
        let joined = self.project(&dst)?;
        if boundary && !joined.boundary {
            // What was used in its folders here goes inside, as where the file
            // that says so is read.
            self.make_boundary(&dst, None)?;
            let machine = self.machine.clone();
            for k in self.checkouts_of(&dst)? {
                let last = k.views_on(&machine).last().map(|v| v.path.clone());
                if let Some(path) = last.filter(|_| !k.retired) {
                    self.take_inside(&dst, Some(&path), joined.tenant.as_deref())?;
                }
            }
        }
        let tenant = self.project(&dst)?.tenant;
        for pid in moving {
            let current = self.project(&pid)?;
            if current.tenant != tenant {
                self.put_project(Project {
                    tenant: tenant.clone(),
                    ..current
                })?;
            }
        }
        Ok(())
    }

    /// `_merging_projects(source)` (97-120): the projects not merged, the
    /// source aside, in the store's row order, whose tenant (merges
    /// followed) is the source's own id for a boundary source and the
    /// source's tenant otherwise; for a non-boundary source only those
    /// whose chain holds the source with no boundary before it.
    pub fn merging_projects(&mut self, source: &Project) -> Result2<Vec<PyStr>, S::Error> {
        let previous = if source.boundary {
            Some(source.id.clone())
        } else {
            self.canonical(source.tenant.as_deref())?
        };
        let all: Vec<Project> = self.all_projects()?.values().cloned().collect();
        let mut out = Vec::new();
        for project in all {
            if project.merged_into.is_some() || project.id == source.id {
                continue;
            }
            if self.canonical(project.tenant.as_deref())? != previous {
                continue;
            }
            let chain = self.chain_of(Some(&project.id))?;
            if source.boundary {
                out.push(project.id);
                continue;
            }
            let Some(at) = chain.iter().position(|pid| *pid == source.id) else {
                continue;
            };
            let mut walled = false;
            for pid in &chain[..at] {
                if self.project(pid)?.boundary {
                    walled = true;
                    break;
                }
            }
            if !walled {
                out.push(project.id);
            }
        }
        Ok(out)
    }

    /// `_absorb(k, target, by, *, said)` (554-576): project `target`
    /// merged into the checkout's, with one `project_absorbed` row.
    pub fn absorb(
        &mut self,
        k: &crate::membership_records::records::Checkout,
        target: &[u32],
        by: &[u32],
        said: Option<&[u32]>,
    ) -> Result2<PyStr, S::Error> {
        let mine = self.canon(&k.project)?;
        let src = self.canon(target)?;
        if src == mine {
            return Ok(mine);
        }
        self.merge_in(&src, &mine, by)?;
        self.event(
            "project_absorbed",
            vec![
                ("project", s(&src)),
                ("into", s(&mine)),
                ("checkout", s(&k.id)),
                ("evidence", s(by)),
                ("said", opt(said)),
            ],
        )?;
        Ok(mine)
    }

    /// `_unmerge(target, by)` (578-590): the merge of project `target`
    /// undone; ValueError for a project not merged into another.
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
        Ok(id)
    }
}

/// `f"{a}{b}..."` over code points.
pub(crate) fn joined(parts: &[&[u32]]) -> PyStr {
    parts.concat()
}

/// A literal piece of a formatted text.
pub(crate) fn lit(text: &str) -> PyStr {
    cps(text)
}
