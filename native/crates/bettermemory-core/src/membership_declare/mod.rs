//! The declarations of the membership model (`membership_declare.py`),
//! unit mdecl1: the project merge (`_merge`, and `Membership.merge` of
//! `membership.py`), the absorb and its undoing (`_absorb`, `_unmerge`), and in
//! [`moves`] the declared checkout moves, splits, part reparenting and
//! record moves.
//!
//! Each function is a method of [`Membership`] over the model's
//! `pub(crate)` state, as the reference binds each one on the class by
//! name. Every row is written through the model's own writers
//! (`put_project`, `put_checkout`, `put`, `event`, `mint_project`,
//! `give_token`), so the rows are the reference's byte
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

use crate::membership::{Membership, MembershipStore, Result2};
use crate::membership_records::records::Project;
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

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

    /// `_merge(source, target, *, evidence)`: the source's row merged into
    /// the target.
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
        )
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
}

/// `f"{a}{b}..."` over code points.
pub(crate) fn joined(parts: &[&[u32]]) -> PyStr {
    parts.concat()
}

/// A literal piece of a formatted text.
pub(crate) fn lit(text: &str) -> PyStr {
    cps(text)
}
