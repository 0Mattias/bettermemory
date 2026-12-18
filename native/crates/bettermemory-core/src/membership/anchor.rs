//! Where a record's claims are read (`membership_queries.py` 359-449,
//! unit mqanchor): `anchor`, `_view_is_live_here` and `translate`, the
//! two reads `verify_anchoring.Anchoring` makes of the model beyond its
//! rows.
//!
//! One effect is an argument: the process `_rebase` asks for the working
//! directory when it rebases a relative path
//! (`membership_records::paths::rebase`). The liveness is the model's.

use super::queries::ScopeReader;
use super::vocab::LIVE_STATES;
use super::{raise, Error, Membership, MembershipStore, Result2};
use crate::capture::paths::inside;
use crate::gitfile_rule::hostpath::text::{Process, Raised as PathRaised};
use crate::membership_records::paths::rebase;
use crate::membership_records::records::{Checkout, View, PRIMARY, UNRESOLVED};
use crate::pyvalue::{PyStr, PyValue};
use crate::store::caller::{Resolution, Val, GLOBAL};
use crate::unicode::to_string;

/// The rules `anchor` and `translate` answer.
pub const HOME_CHECKOUT: &str = "home_checkout";
pub const CALLER_CHECKOUT: &str = "caller_checkout_same_project";
pub const PROJECT_CHECKOUT: &str = "project_checkout";
pub const NO_LIVE_CHECKOUT: &str = "no_live_checkout";
pub const GLOBAL_RECORD: &str = "global_record";
pub const CHECKOUT: &str = "checkout";
pub const ABSOLUTE: &str = "absolute";
pub const UNANCHORED: &str = "unanchored";

fn is(text: &[u32], word: &str) -> bool {
    text.len() == word.len() && word.chars().map(u32::from).eq(text.iter().copied())
}

fn not_ported<E>(what: &str) -> Error<E> {
    Error::Raised(crate::membership_lines::Raised {
        class: "NotPorted",
        message: what.into(),
    })
}

/// `sorted(ks, key=lambda k: (k.kind != PRIMARY, k.id))`.
fn primary_first(mut ks: Vec<Checkout>) -> Vec<Checkout> {
    ks.sort_by(|a, b| (!is(&a.kind, PRIMARY), &a.id).cmp(&(!is(&b.kind, PRIMARY), &b.id)));
    ks
}

impl<S: MembershipStore> Membership<S> {
    /// The caller's checkout where the caller stands in `project`
    /// (merges followed): `caller is not None and caller.checkout is not
    /// None and caller.project is not None and
    /// self.canonical(caller.project) == project`.
    fn callers_checkout<'c>(
        &mut self,
        caller: Option<&'c Resolution>,
        project: &[u32],
    ) -> Result2<Option<&'c PyStr>, S::Error> {
        let Some(caller) = caller else {
            return Ok(None);
        };
        let (Some(checkout), Some(theirs)) = (&caller.checkout, &caller.project) else {
            return Ok(None);
        };
        let same = self.canonical(Some(theirs))?.as_deref() == Some(project);
        Ok(same.then_some(checkout))
    }

    /// `_view_is_live_here(self, checkout, view)`.
    fn view_is_live_here(&mut self, checkout: &Checkout, view: &View) -> bool {
        if checkout.machine != self.machine {
            return false;
        }
        let state = self.view_state(checkout, Some(view));
        LIVE_STATES.iter().any(|s| is(&state, s))
    }

    /// `translate(path, caller)` (400-449): the path at the live view
    /// its checkout (or a stand-in of its project) has here, and how.
    pub fn translate(
        &mut self,
        path: &[u32],
        caller: Option<&Resolution>,
        process: &dyn Process,
    ) -> Result2<(PyStr, &'static str), S::Error> {
        self.forget_projects();
        let mut best: Option<(Checkout, View)> = None;
        for k in self.checkouts_where(None, None)? {
            if is(&k.kind, UNRESOLVED) {
                continue;
            }
            for v in &k.views {
                if !inside(path, &v.path) {
                    continue;
                }
                let take = match &best {
                    None => true,
                    Some((_, held)) if v.path.len() > held.path.len() => true,
                    Some((of, held)) if v.path.len() == held.path.len() => {
                        let (of, held) = (of.clone(), held.clone());
                        !self.view_is_live_here(&of, &held) && self.view_is_live_here(&k, v)
                    }
                    Some(_) => false,
                };
                if take {
                    best = Some((k.clone(), v.clone()));
                }
            }
        }
        let Some((k, v)) = best else {
            return Ok((path.to_vec(), ABSOLUTE));
        };
        let mut found: Option<(PyStr, &'static str)> = None;
        if k.machine == self.machine {
            found = self.live_view(&k).map(|live| (live, CHECKOUT));
        }
        if found.is_none() {
            let project = self.canon(&k.project)?;
            if let Some(checkout) = self.callers_checkout(caller, &project)? {
                let theirs = self.checkout(checkout)?;
                found = self.live_view(&theirs).map(|live| (live, CALLER_CHECKOUT));
            }
            if found.is_none() {
                for kk in primary_first(self.checkouts_of(&project)?) {
                    if kk.machine != self.machine {
                        continue;
                    }
                    if let Some(live) = self.live_view(&kk) {
                        found = Some((live, PROJECT_CHECKOUT));
                        break;
                    }
                }
            }
        }
        let Some((target, how)) = found else {
            return Ok((path.to_vec(), UNANCHORED));
        };
        match rebase(path, &v.path, &target, process) {
            Ok(placed) => Ok((placed, how)),
            Err(PathRaised::Value(message)) => {
                raise("ValueError", to_string(&message).unwrap_or_default())
            }
            // The message is the host's own.
            Err(PathRaised::Os(_)) => raise("OSError", String::new()),
        }
    }
}

impl<S: ScopeReader> Membership<S> {
    /// `anchor(record_id, caller)` (359-389): the live view a record's
    /// relative claims resolve at, and the rule that chose it.
    pub fn anchor(
        &mut self,
        record_id: &[u32],
        caller: Option<&Resolution>,
    ) -> Result2<(Option<PyStr>, &'static str), S::Error> {
        let Some(home) = self.home(record_id)? else {
            return Ok((None, GLOBAL_RECORD));
        };
        let project = match &home.home.project {
            Val::Text(project) if is(project, GLOBAL) => return Ok((None, GLOBAL_RECORD)),
            Val::Text(project) => project.clone(),
            // No writer stores a project that is not a str.
            _ => return Err(not_ported("a home's project that is not a str")),
        };
        match &home.checkout {
            PyValue::None => {}
            PyValue::Str(id) => {
                let k = self.checkout(id)?;
                if let Some(live) = self.live_view(&k) {
                    return Ok((Some(live), HOME_CHECKOUT));
                }
            }
            // The store compares the id as SQLite compares a value of
            // another type with a text column, which is not ported.
            _ => return Err(not_ported("a home's checkout that is not a str")),
        }
        if let Some(checkout) = self.callers_checkout(caller, &project)? {
            let theirs = self.checkout(checkout)?;
            if let Some(live) = self.live_view(&theirs) {
                return Ok((Some(live), CALLER_CHECKOUT));
            }
        }
        for k in primary_first(self.checkouts_of(&project)?) {
            if let Some(live) = self.live_view(&k) {
                return Ok((Some(live), PROJECT_CHECKOUT));
            }
        }
        Ok((None, NO_LIVE_CHECKOUT))
    }
}
