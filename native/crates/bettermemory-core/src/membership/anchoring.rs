//! The membership model as `verify_anchoring.Anchoring` reads it (unit
//! mqmodel): [`ModelView`] is the trait
//! [`MembershipModel`](crate::verify_anchoring::anchor::MembershipModel)
//! over a [`Membership`] shared with the caller that resolved against it,
//! as the reference builds `Anchoring(caller.model, caller.resolution)`.
//!
//! The trait's calls answer plain values, and the model's raise: the
//! first raise is kept and every later call answers empty without
//! reaching the model, so whoever built the anchoring takes the raise
//! with [`settle`] where the reference would have raised.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::queries::{HomeRow, ScopeReader};
use super::{Error, Membership};
use crate::gitfile_rule::hostpath::text::Process;
use crate::membership_lines::Raised;
use crate::membership_records::records;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::caller::{Resolution, Val};
use crate::unicode::{cps, to_string};
use crate::verify_anchoring::anchor::{
    AnchorPaths, Anchoring, CallerView, Checkout, ExpandFn, HoldsFn, Home, MembershipModel,
    UnknownCheckout, View,
};

/// The first raise of the model, shared with whoever settles it.
pub type Kept<E> = Rc<RefCell<Option<Error<E>>>>;

/// `Anchoring`'s model: the caller's own model and resolution.
pub struct ModelView<S: ScopeReader> {
    model: Rc<RefCell<Membership<S>>>,
    /// `Anchoring.caller`, whole: `anchor` and `translate` read its
    /// project, which the anchoring's own view of it does not hold.
    caller: Option<Resolution>,
    process: Rc<dyn Process>,
    kept: Kept<S::Error>,
    /// The checkouts last answered, by id: the reference hands
    /// `live_view` the object `checkout` or `checkouts` answered.
    seen: RefCell<HashMap<String, records::Checkout>>,
}

fn not_ported<E>(what: &str) -> Error<E> {
    Error::Raised(Raised {
        class: "NotPorted",
        message: what.into(),
    })
}

/// Text the anchoring holds as a `String`: a lone surrogate is declined.
fn plain<E>(text: &[u32]) -> Result<String, Error<E>> {
    to_string(text).ok_or_else(|| not_ported("a lone surrogate in a membership row"))
}

fn home_of<E>(row: &HomeRow) -> Result<Home, Error<E>> {
    let project = match &row.home.project {
        Val::Text(project) => plain(project)?,
        _ => return Err(not_ported("a home's project that is not a str")),
    };
    let checkout = match &row.checkout {
        PyValue::None => None,
        PyValue::Str(id) => Some(plain(id)?),
        _ => return Err(not_ported("a home's checkout that is not a str")),
    };
    Ok(Home { project, checkout })
}

/// The raise kept since the last call, taken.
pub fn settle<E>(kept: &Kept<E>) -> Result<(), Error<E>> {
    match kept.borrow_mut().take() {
        Some(raised) => Err(raised),
        None => Ok(()),
    }
}

impl<S: ScopeReader> ModelView<S> {
    pub fn new(
        model: Rc<RefCell<Membership<S>>>,
        caller: Option<Resolution>,
        process: Rc<dyn Process>,
    ) -> ModelView<S> {
        ModelView {
            model,
            caller,
            process,
            kept: Rc::new(RefCell::new(None)),
            seen: RefCell::new(HashMap::new()),
        }
    }

    /// The slot the first raise is kept in.
    pub fn kept(&self) -> Kept<S::Error> {
        Rc::clone(&self.kept)
    }

    /// `ask` of the model, or `empty` once a raise is kept.
    fn ask<T>(
        &self,
        empty: T,
        ask: impl FnOnce(&mut Membership<S>) -> Result<T, Error<S::Error>>,
    ) -> T {
        if self.kept.borrow().is_some() {
            return empty;
        }
        let answer = ask(&mut self.model.borrow_mut());
        match answer {
            Ok(answer) => answer,
            Err(raised) => {
                *self.kept.borrow_mut() = Some(raised);
                empty
            }
        }
    }

    fn keep(&self, k: records::Checkout) -> Result<Checkout, Error<S::Error>> {
        let slim = Checkout {
            id: plain(&k.id)?,
            project: plain(&k.project)?,
            remotes: k
                .remotes
                .iter()
                .map(|r| plain(r))
                .collect::<Result<_, _>>()?,
            views: k
                .views
                .iter()
                .map(|v| {
                    Ok(View {
                        machine: plain(&v.machine)?,
                        path: plain(&v.path)?,
                    })
                })
                .collect::<Result<_, Error<S::Error>>>()?,
        };
        self.seen.borrow_mut().insert(slim.id.clone(), k);
        Ok(slim)
    }
}

impl<S: ScopeReader> MembershipModel for ModelView<S> {
    fn homes(&self, record_ids: &[String]) -> HashMap<String, Home> {
        let ids: Vec<PyStr> = record_ids.iter().map(|r| cps(r)).collect();
        self.ask(HashMap::new(), |m| {
            m.homes(&ids)?
                .iter()
                .map(|(id, row)| Ok((plain(id)?, home_of(row)?)))
                .collect()
        })
    }

    fn home(&self, record_id: &str) -> Option<Home> {
        self.ask(None, |m| {
            m.home(&cps(record_id))?.as_ref().map(home_of).transpose()
        })
    }

    fn live_view(&self, checkout: &Checkout) -> Option<String> {
        let known = self.seen.borrow().get(&checkout.id).cloned()?;
        self.ask(None, |m| {
            m.live_view(&known).as_deref().map(plain).transpose()
        })
    }

    fn checkout(&self, checkout_id: &str) -> Result<Checkout, UnknownCheckout> {
        if self.kept.borrow().is_some() {
            return Err(UnknownCheckout);
        }
        let found = self.model.borrow().checkout(&cps(checkout_id));
        match found.and_then(|k| self.keep(k)) {
            Ok(k) => Ok(k),
            Err(Error::Raised(Raised {
                class: "KeyError", ..
            })) => Err(UnknownCheckout),
            Err(raised) => {
                *self.kept.borrow_mut() = Some(raised);
                Err(UnknownCheckout)
            }
        }
    }

    fn anchor(&self, record_id: &str, _: Option<&CallerView>) -> (Option<String>, String) {
        let empty = (None, String::new());
        self.ask(empty, |m| {
            let (root, rule) = m.anchor(&cps(record_id), self.caller.as_ref())?;
            Ok((root.as_deref().map(plain).transpose()?, rule.to_string()))
        })
    }

    fn checkouts(&self) -> Vec<Checkout> {
        self.ask(Vec::new(), |m| {
            m.checkouts(None)?
                .into_iter()
                .map(|k| self.keep(k))
                .collect()
        })
    }

    fn canonical(&self, project: Option<&str>) -> Option<String> {
        let project = project.map(cps);
        self.ask(None, |m| {
            m.canonical(project.as_deref())?
                .as_deref()
                .map(plain)
                .transpose()
        })
    }

    fn translate(&self, path: &str, _: Option<&CallerView>) -> (String, String) {
        let empty = (String::new(), String::new());
        self.ask(empty, |m| {
            let (placed, rule) =
                m.translate(&cps(path), self.caller.as_ref(), self.process.as_ref())?;
            Ok((plain(&placed)?, rule.to_string()))
        })
    }

    fn machine(&self) -> String {
        self.ask(String::new(), |m| plain(&m.machine))
    }
}

/// What `Anchoring` reads of the host.
pub struct AnchorHost {
    /// `os.getcwd` and Windows' full path, for the model's path rules.
    pub process: Rc<dyn Process>,
    /// `holds_commit(root, sha)`, or a memo of it.
    pub holds_commit: HoldsFn,
    pub paths: Rc<dyn AnchorPaths>,
    /// `os.path.expanduser`.
    pub expanduser: ExpandFn,
}

/// `Anchoring(caller.model, caller.resolution)` (`caller_anchoring`'s
/// last line) for a caller whose model is
/// [`super::caller::OnMachine`]: the anchoring reads the model the
/// resolution wrote through, with the slot its first raise is kept in
/// ([`settle`]). A checkout id this build cannot spell is kept as not
/// ported.
pub fn anchoring_of<S, H>(
    caller: &crate::location_resolve::Caller<super::caller::OnMachine<S, H>>,
    host: AnchorHost,
) -> (Anchoring, Kept<S::Error>)
where
    S: ScopeReader + crate::membership_alias::AliasLog + 'static,
{
    let view = ModelView::new(
        Rc::clone(&caller.model.model),
        Some(caller.resolution.clone()),
        host.process,
    );
    let kept = view.kept();
    let checkout = match &caller.resolution.checkout {
        None => None,
        Some(id) => {
            let spelled = to_string(id);
            if spelled.is_none() {
                kept.borrow_mut()
                    .get_or_insert(not_ported("a checkout id that is no text"));
            }
            spelled
        }
    };
    let anchoring = Anchoring::new(
        Rc::new(view),
        Some(CallerView { checkout }),
        host.holds_commit,
        host.paths,
        host.expanduser,
    );
    (anchoring, kept)
}
