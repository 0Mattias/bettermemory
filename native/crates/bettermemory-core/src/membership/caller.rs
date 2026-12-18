//! `Membership` as a caller's resolution asks it (unit callermodel-2):
//! [`OnMachine`] is `location_resolve::CallerModel` over a model shared
//! with whoever reads it after (`Anchoring`, through
//! `membership::anchoring::ModelView`), with the ladder run over its own
//! rungs (`membership_resolve::wired`).
//!
//! [`Machine`] is what stays the host's: the history reader of a common
//! directory, the root project file of a view's path, the checkout
//! token's read, the declared folders' reads and the path flavour.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use super::sight::SightReads;
use super::{Membership, Result2};
use crate::capture::location::Location;
use crate::fsdata::Flavour;
use crate::location_resolve::{CallerModel, RecordHome};
use crate::machine::MachineIdentity;
use crate::membership_alias::AliasLog;
use crate::membership_folder::DeclaredBatch;
use crate::membership_records::records::{HistoryReader, IndependentReader};
use crate::membership_resolve::resolve::ResolveError;
use crate::membership_resolve::wired::Host;
use crate::membership_resolve::HistoryOrder;
use crate::pyvalue::PyStr;
use crate::store::caller::Resolution;

/// The host's side of a resolution.
pub trait Machine<E> {
    /// `_history_of(cap)`'s reader: `RepositoryHistory(common_dir)`,
    /// which can ask git.
    fn history<'a>(&'a self, common_dir: &[u32]) -> Box<dyn IndependentReader<E> + 'a>;
    /// The root project file of a view's path
    /// (`membership::queries::ProjectFileId`).
    fn file(&self, view: &[u32]) -> Result<Option<PyStr>, io::Error>;
    /// `_token_read(git_dir)`.
    fn token_read(&self, git_dir: &PyStr) -> Result2<Option<PyStr>, E>;
    /// The batch of `view_path` reads one `prefetch_declared` runs.
    fn declared(&self) -> DeclaredBatch<'static>;
    /// `membership_records._DIR_PATHS`.
    fn dir_paths(&self) -> Flavour;
}

/// The model of one request on its machine.
pub struct OnMachine<S: AliasLog, H> {
    pub model: Rc<RefCell<Membership<S>>>,
    pub machine: H,
}

impl<S: AliasLog, H: Machine<S::Error>> CallerModel for OnMachine<S, H> {
    type Error = ResolveError<S::Error>;

    fn record_machine(&mut self, identity: &MachineIdentity) -> Result<(), Self::Error> {
        Ok(self.model.borrow_mut().record_machine(identity)?)
    }

    fn resolve(
        &mut self,
        loc: &Location,
        history: Option<&[u32]>,
        strict: bool,
    ) -> Result<Resolution, Self::Error> {
        let machine = &self.machine;
        let reader = history.map(|common| machine.history(common));
        let order = HistoryOrder::default();
        let file = |view: &[u32]| machine.file(view);
        let mut token_read = |git_dir: &PyStr| machine.token_read(git_dir);
        let mut declared = || machine.declared();
        let host = Host {
            reads: SightReads {
                history: reader.as_deref().map(|r| r as &dyn HistoryReader<S::Error>),
                git: reader.as_deref(),
                remote_order: &[],
                order: &order,
            },
            file: &file,
            token_read: &mut token_read,
            declared: &mut declared,
            dir_paths: machine.dir_paths(),
        };
        self.model.borrow_mut().resolve_on(host, loc, strict, None)
    }

    fn session_resolution(
        &mut self,
        loc: &Location,
        stand: &Resolution,
        path: &[u32],
    ) -> Result<Option<Resolution>, Self::Error> {
        Ok(self
            .model
            .borrow_mut()
            .session_resolution(loc, stand, path)?)
    }

    fn unresolved_home(
        &mut self,
        loc: &Location,
        session: Option<&[u32]>,
    ) -> Result<RecordHome, Self::Error> {
        Ok(self.model.borrow_mut().unresolved_home(loc, session)?)
    }

    fn add_witness(
        &mut self,
        project: &[u32],
        head: &[u32],
        source: &[u32],
        history: Option<&[u32]>,
    ) -> Result<(), Self::Error> {
        let reader = history.map(|common| self.machine.history(common));
        let reader = reader.as_deref().map(|r| r as &dyn HistoryReader<S::Error>);
        Ok(self
            .model
            .borrow_mut()
            .add_witness(project, head, source, reader)?)
    }
}
