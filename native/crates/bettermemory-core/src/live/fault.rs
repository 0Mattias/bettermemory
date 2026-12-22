//! What a body's own transaction raised, as the call's failure: the
//! errors the store, the model and the resolution give, gathered so that
//! one batch may hold all three.

use super::caller::{model_failure, resolve_failure};
use super::failure;
use crate::membership::Error as ModelRaised;
use crate::membership_lines::Raised;
use crate::membership_resolve::resolve::ResolveError;
use crate::store::write::WriteError;
use crate::store::writers::RecordWriteError;
use crate::tool_handlers::Failure;
use crate::unicode::cps;

/// The failure that ended a batch.
pub struct Fault(pub Failure);

impl From<WriteError> for Fault {
    fn from(e: WriteError) -> Self {
        Fault(failure::write(e))
    }
}

impl From<RecordWriteError> for Fault {
    fn from(e: RecordWriteError) -> Self {
        Fault(failure::record_write(e))
    }
}

impl From<Raised> for Fault {
    fn from(e: Raised) -> Self {
        Fault(failure::raised(e.class, &cps(&e.message)))
    }
}

impl From<ResolveError<WriteError>> for Fault {
    fn from(e: ResolveError<WriteError>) -> Self {
        Fault(resolve_failure(e))
    }
}

impl From<ModelRaised<WriteError>> for Fault {
    fn from(e: ModelRaised<WriteError>) -> Self {
        Fault(model_failure(e))
    }
}
