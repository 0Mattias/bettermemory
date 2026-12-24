//! `memory_verify` and `memory_update(id, verified=True)`
//! (`memory_confirm`) over the live store and host: the handler's steps
//! ([`Bound`]) with the drift reads of this machine, and the seams it
//! leaves to its caller.
//!
//! A claim in a source whose parse this build declines
//! (`pysyntax::names`) is refused as unavailable, with nothing written; a
//! symbol the body cites there is reported `unresolved`, as one in a file
//! that does not parse is.

use std::cell::RefCell;

use super::caller::{resolve_failure, settled, Resolved};
use super::host::{LiveModel, FLAVOUR};
use super::{failure, not_ported, Call};
use crate::datetime::DateTime;
use crate::fsdata::StdFs;
use crate::git_read_budget::Scope;
use crate::handlers::verify::confirm;
use crate::handlers::verify::handler::Refusal;
use crate::handlers::verify::steps::{Bound, Seams};
use crate::handlers::verify::tool::{self, IdType};
use crate::handlers::verify::{Machine, Refused};
use crate::location_resolve::Caller;
use crate::membership::anchoring::Kept;
use crate::membership_lines::Raised;
use crate::membership_resolve::resolve::ResolveError;
use crate::origin_capture::std_getcwd;
use crate::origin_model::CapturedOrigin;
use crate::pysyntax::literal::LiteralError;
use crate::pysyntax::names::ParsedModules;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::record_reads::ReadError;
use crate::store::write::WriteError;
use crate::store::writers::RecordWriteError;
use crate::symbols::extract::ExtractError;
use crate::tool_handlers::forwarders::VerifyArgs;
use crate::tool_handlers::Failure;
use crate::unicode::cps;
use crate::use_tokens::Row;
use crate::verify_anchoring::anchor::Anchoring;
use crate::verify_anchoring::detect::DriftError;

/// What the handler raises: the failure, and the two errors
/// `_stamp_or_stale` catches told apart from it.
struct Raise {
    failure: Failure,
    concurrent: Option<(PyStr, DateTime)>,
    os: Option<PyStr>,
}

impl From<Failure> for Raise {
    fn from(failure: Failure) -> Self {
        Raise {
            failure,
            concurrent: None,
            os: None,
        }
    }
}

impl From<Refusal> for Raise {
    fn from(e: Refusal) -> Self {
        Failure::Value(e.0).into()
    }
}

impl From<Refused> for Raise {
    fn from(e: Refused) -> Self {
        match e {
            Refused::ValueError(text) => Failure::Value(text),
            Refused::NotPorted => not_ported("this verify's path"),
        }
        .into()
    }
}

impl From<IdType> for Raise {
    fn from(e: IdType) -> Self {
        failure::raised("TypeError", &e.0).into()
    }
}

impl From<ReadError> for Raise {
    fn from(e: ReadError) -> Self {
        failure::read(e).into()
    }
}

impl From<WriteError> for Raise {
    fn from(e: WriteError) -> Self {
        failure::write(e).into()
    }
}

impl From<RecordWriteError> for Raise {
    fn from(e: RecordWriteError) -> Self {
        let concurrent = match &e {
            RecordWriteError::Concurrent {
                memory_id,
                current_updated,
            } => Some((memory_id.clone(), *current_updated)),
            _ => None,
        };
        let os = (e.class() == "OSError").then(|| e.text().unwrap_or_default());
        Raise {
            failure: failure::record_write(e),
            concurrent,
            os,
        }
    }
}

impl From<ResolveError<WriteError>> for Raise {
    fn from(e: ResolveError<WriteError>) -> Self {
        resolve_failure(e).into()
    }
}

impl From<Raised> for Raise {
    fn from(e: Raised) -> Self {
        failure::raised(e.class, &cps(&e.message)).into()
    }
}

impl From<DriftError> for Raise {
    fn from(e: DriftError) -> Self {
        failure::drift(e).into()
    }
}

impl From<LiteralError> for Raise {
    fn from(_: LiteralError) -> Self {
        not_ported("checking a claim").into()
    }
}

impl From<ExtractError> for Raise {
    fn from(e: ExtractError) -> Self {
        Failure::Other(cps(&format!("{e:?}"))).into()
    }
}

/// The handler's module, over one live call.
struct Live<'a> {
    call: Call<'a>,
    /// `capture_origin()` of the call, once it was asked.
    origin: Option<CapturedOrigin>,
    /// What the anchoring's model raised.
    kept: Option<Kept<WriteError>>,
    raised: RefCell<Option<Failure>>,
}

impl Live<'_> {
    fn origin(&mut self) -> Result<CapturedOrigin, Failure> {
        if let Some(origin) = &self.origin {
            return Ok(origin.clone());
        }
        let origin = self.call.capture_origin()?;
        self.origin = Some(origin.clone());
        Ok(origin)
    }
}

impl Seams for Live<'_> {
    type Model = LiveModel;
    type Error = Raise;

    fn advance_turn(&mut self) -> Result<(), Raise> {
        let state = self.call.state();
        Ok(self.call.advance(&state, None)?)
    }

    fn request_cwd(&mut self) -> Option<PyStr> {
        match self.origin() {
            Ok(origin) => origin.origin.cwd,
            Err(e) => {
                self.raised.borrow_mut().get_or_insert(e);
                None
            }
        }
    }

    fn caller_anchoring(&mut self) -> Result<(Anchoring, Caller<LiveModel>), Raise> {
        let origin = self.origin()?;
        let Resolved {
            caller,
            anchoring,
            kept,
            ..
        } = self.call.resolve_caller(&origin)?;
        self.kept = Some(kept);
        Ok((anchoring, caller))
    }

    fn head_sha(&mut self, root: &[u32]) -> Option<PyStr> {
        self.call.tools.host.head_sha(&Scope::default(), root)
    }

    fn read(&mut self) -> Result<(), Raise> {
        if let Some(e) = self.raised.borrow_mut().take() {
            return Err(e.into());
        }
        if let Some(kept) = &self.kept {
            settled(kept)?;
        }
        Ok(())
    }

    fn record(&mut self, event: Row) -> Result<(), Raise> {
        self.call
            .deps
            .recorder
            .with_log(|log| log.record("verify", event))
            .map_err(|e| crate::handler_log::recorder_failure(e).into())
    }

    fn homeless(&mut self, model: &mut LiveModel, record_id: &[u32]) -> Result<bool, Raise> {
        let home = model.model.borrow_mut().home(record_id);
        Ok(home
            .map_err(|e| Raise::from(super::caller::model_failure(e)))?
            .is_none())
    }

    fn concurrent(error: &Raise) -> Option<(PyStr, DateTime)> {
        error.concurrent.clone()
    }

    fn os_error(error: &Raise) -> Option<PyStr> {
        error.os.clone()
    }
}

/// `memory_verify(deps, **arguments)`.
pub fn memory_verify(call: Call<'_>, args: &VerifyArgs) -> Result<PyValue, Failure> {
    run(call, Asked::Verify(args))
}

/// `memory_confirm(deps, id)`.
pub fn memory_confirm(call: Call<'_>, id: &[u32]) -> Result<PyValue, Failure> {
    run(call, Asked::Confirm(id))
}

enum Asked<'a> {
    Verify(&'a VerifyArgs),
    Confirm(&'a [u32]),
}

fn run(call: Call<'_>, asked: Asked<'_>) -> Result<PyValue, Failure> {
    let here = std_getcwd();
    let paths = super::drift::LivePaths::new(here);
    let host = &call.tools.host;
    host.with_drift_reads(&Scope::default(), &paths, |drift| {
        let (modules, names) = (ParsedModules::default(), ParsedModules::default());
        let cwd = drift.cwd.to_vec();
        let machine = Machine {
            fs: &StdFs,
            flavour: FLAVOUR,
            cwd: Some(&cwd),
        };
        let mut bound = Bound {
            m: &machine,
            store: &call.deps.store.binding,
            drift,
            modules: &modules,
            names: &names,
            seams: Live {
                call,
                origin: None,
                kept: None,
                raised: RefCell::new(None),
            },
        };
        let answer = match asked {
            Asked::Verify(args) => tool::memory_verify(&mut bound, args),
            Asked::Confirm(id) => confirm::memory_confirm(&mut bound, id),
        };
        answer.map_err(|e| {
            if modules.declined() {
                not_ported("a claim on this source")
            } else {
                e.failure
            }
        })
    })
}
