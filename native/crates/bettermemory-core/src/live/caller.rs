//! The caller of a live request: `_shared.caller_anchoring(deps.store,
//! deps.config)` over the live host, its admission, and the origin
//! `_handlers.capture_origin()` answers.

use std::cell::RefCell;
use std::rc::Rc;

use super::host::{LiveCaller, Unresolved};
use super::{failure, Call};
use crate::admission_handle::{AdmissionHandle, HomesSource, Sources};
use crate::commit_legs::LegAnchoring;
use crate::git_read_budget::Scope;
use crate::location_resolve::Policy;
use crate::membership::anchoring::{anchoring_of, settle, Kept};
use crate::membership::hands::Stop;
use crate::membership::queries::HomeRow;
use crate::membership::sight::Sight;
use crate::membership::{Error as ModelRaised, Membership as Model};
use crate::membership_resolve::resolve::ResolveError;
use crate::origin_model::CapturedOrigin;
use crate::pyvalue::{PyStr, PyValue};
use crate::request_caller::{caller_anchoring, AnchoringError};
use crate::search::outer::EffectError;
use crate::store::caller::{Membership, Resolution, Surface};
use crate::store::home::Home;
use crate::store::membership_binding::MembershipBinding;
use crate::store::write::WriteError;
use crate::tool_handlers::Failure;
use crate::unicode::cps;
use crate::verdict::VerdictAnchoring;
use crate::verify_anchoring::anchor::{Anchoring, ClaimAnchor};

/// The homes a request's admission reads, through the caller's own model.
struct ModelHomes(Rc<RefCell<Model<MembershipBinding>>>);

impl HomesSource for ModelHomes {
    fn homes(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, HomeRow)>, EffectError> {
        HomesSource::homes(&mut *self.0.borrow_mut(), ids)
    }
}

/// One anchoring whose clones are the same object, as the reference hands
/// one to the legs and to the verdict.
#[derive(Clone)]
pub struct SharedAnchoring(pub Rc<RefCell<Anchoring>>);

impl VerdictAnchoring for SharedAnchoring {
    type Anchor = ClaimAnchor;
    fn prime(&mut self, ids: &[String]) {
        VerdictAnchoring::prime(&mut *self.0.borrow_mut(), ids);
    }
    fn for_record(&mut self, id: &str, origin_root: Option<&[u32]>) -> Option<ClaimAnchor> {
        VerdictAnchoring::for_record(&mut *self.0.borrow_mut(), id, origin_root)
    }
}

impl LegAnchoring for SharedAnchoring {
    fn commit_root(
        &mut self,
        anchor: &ClaimAnchor,
        commit: Option<&str>,
    ) -> (Option<String>, String) {
        self.0.borrow_mut().commit_root(anchor, commit)
    }
}

/// The caller as a tool body reads it.
pub struct Resolved {
    pub caller: LiveCaller,
    pub anchoring: Anchoring,
    /// The first raise the anchoring's model kept.
    pub kept: Kept<WriteError>,
    pub sources: Rc<Sources>,
}

impl Resolved {
    /// `caller.home()`, as a record writer takes it.
    pub fn stored_home(&mut self) -> Result<Home, ResolveError<WriteError>> {
        let home = self.caller.home()?;
        Ok(Home {
            project: PyValue::Str(home.project),
            checkout: home.checkout.map_or(PyValue::None, PyValue::Str),
            rule: PyValue::Str(home.rule),
        })
    }

    pub fn resolution(&self) -> &Resolution {
        &self.caller.resolution
    }

    /// `Admission.of(surface, caller)`.
    pub fn admission(&self, surface: Surface) -> AdmissionHandle {
        AdmissionHandle::new(
            surface,
            Some(self.resolution().clone()),
            Some(Rc::clone(&self.sources)),
        )
    }
}

/// What a read of the caller's model raised.
pub fn model_failure(e: ModelRaised<WriteError>) -> Failure {
    match e {
        ModelRaised::Raised(r) => failure::raised(r.class, &cps(&r.message)),
        ModelRaised::Store(e) => failure::write(e),
    }
}

/// What a caller's resolution raised, as the call's failure.
pub fn resolve_failure(e: ResolveError<WriteError>) -> Failure {
    match e {
        ResolveError::Sight(Sight::Model(e)) => model_failure(e),
        e => Failure::Other(cps(&format!("{e:?}"))),
    }
}

/// The raise `kept` holds, as the call's failure.
pub fn settled(kept: &Kept<WriteError>) -> Result<(), Failure> {
    settle(kept).map_err(model_failure)
}

fn unresolved(e: Unresolved) -> Failure {
    match e {
        Unresolved::Stop(Stop::Resolve(e)) => resolve_failure(e),
        Unresolved::Stop(stop) => Failure::Other(cps(&format!("{stop:?}"))),
    }
}

impl Call<'_> {
    /// `_handlers.capture_origin()`.
    pub fn capture_origin(&self) -> Result<CapturedOrigin, Failure> {
        self.tools
            .host
            .capture_origin(&Scope::default(), self.published)
            .map_err(|e| {
                let e = crate::handler_host::raised(&e);
                failure::raised(&e.class, &e.message)
            })
    }

    /// `caller_anchoring(deps.store, deps.config)`, the request's origin
    /// captured already.
    pub fn resolve_caller(&self, origin: &CapturedOrigin) -> Result<Resolved, Failure> {
        let store = &self.deps.store;
        let host = &self.tools.host;
        let flag = |key| self.deps.config.get("membership", key).as_bool();
        let ((anchoring, kept), caller) = caller_anchoring(
            &mut store.binding.clone(),
            &store.path,
            Policy {
                write_token: flag("write_token"),
                strict: flag("strict"),
            },
            || origin.clone(),
            || {
                self.published
                    .current_harness_session()
                    .map(<[u32]>::to_vec)
            },
            |req| host.resolve(&Scope::default(), store.binding.clone(), req),
            |caller| anchoring_of(caller, host.anchor_host()),
        )
        .map_err(|e| match e {
            AnchoringError::Store(e) => failure::write(e),
            AnchoringError::Resolve(e) => unresolved(e),
        })?;
        let binding = store.binding.clone();
        let sources = Sources::new(
            Box::new(move || binding.with_connection(Membership::read)),
            Box::new(ModelHomes(Rc::clone(&caller.model.model))),
        );
        Ok(Resolved {
            caller,
            anchoring,
            kept,
            sources,
        })
    }
}
