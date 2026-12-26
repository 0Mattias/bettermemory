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
use crate::capture::paths::{inside, norm};
use crate::capture::{Capture, State};
use crate::checkout_token::read::Fault;
use crate::checkout_token::remint::remint;
use crate::checkout_token::write::{Machine as TokenMachine, TokenFs};
use crate::checkout_token::Lineage;
use crate::fsdata::Flavour;
use crate::gitfile_rule::gitdir::Ctx;
use crate::gitfile_rule::hostpath::text::{dirname, join};
use crate::handler_host::NOT_PORTED;
use crate::location_resolve::{CallerModel, RecordHome};
use crate::machine::MachineIdentity;
use crate::membership_alias::AliasLog;
use crate::membership_folder::DeclaredBatch;
use crate::membership_lines::Raised;
use crate::membership_records::records::Checkout;
use crate::membership_records::records::{HistoryReader, IndependentReader};
use crate::membership_resolve::resolve::ResolveError;
use crate::membership_resolve::wired::Host;
use crate::membership_resolve::HistoryOrder;
use crate::pyvalue::PyStr;
use crate::store::caller::Resolution;
use crate::unicode::{cps, to_string};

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
    /// `os.path.lexists(path)`; False where no file system is asked.
    fn lexists(&self, _path: &[u32]) -> bool {
        false
    }
    /// `location._is_damaged(entry, repository)`, asked of an entry that is
    /// there.
    fn is_damaged(&self, _entry: &[u32], _repository: bool) -> bool {
        true
    }
}

/// The model of one request on its machine.
pub struct OnMachine<S: AliasLog, H> {
    pub model: Rc<RefCell<Membership<S>>>,
    pub machine: H,
    /// Whether the location to resolve is a placeholder for a capture
    /// that raised: then nothing is resolved and the store is not asked,
    /// as the reference's exception leaves before the model.
    pub halt: Halt,
}

/// See [`OnMachine::halt`].
pub type Halt = Rc<dyn Fn() -> bool>;

/// A capture that cannot raise.
pub fn never() -> Halt {
    Rc::new(|| false)
}

fn halted<E>() -> ResolveError<E> {
    ResolveError::Host(crate::membership_resolve::resolve::HostStop::Capture)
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
        if (self.halt)() {
            return Err(halted());
        }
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

    fn unreadable_checkout(&mut self, cap: &Capture) -> Result<Option<PyStr>, Self::Error> {
        if (self.halt)() {
            return Err(halted());
        }
        let root = cap.root.as_ref().filter(|r| !r.is_empty()).map(|r| norm(r));
        // In a repository only the folders below its root: git walked past those.
        let below = |root: &PyStr| cap.state == State::Repo && inside(&cap.cwd, root);
        if cap.state != State::Outside && !root.as_ref().is_some_and(below) {
            return Ok(None);
        }
        let flavour = self.machine.dir_paths();
        let mut folder = cap.cwd.clone();
        while root.as_ref() != Some(&norm(&folder)) {
            for (name, what) in [
                (".git", "repository"),
                ("bettermemory.toml", "project file"),
            ] {
                let entry = join(flavour, &folder, &[&cps(name)]);
                let repository = name == ".git";
                if self.machine.lexists(&entry)
                    && self.model.borrow().seen_as(&folder, repository)?
                    && self.machine.is_damaged(&entry, repository)
                {
                    let mut why = cps(what);
                    why.extend(cps(" unreadable: "));
                    why.extend(&entry);
                    return Ok(Some(why));
                }
            }
            let parent = dirname(flavour, &folder);
            if parent == folder {
                break;
            }
            folder = parent;
        }
        Ok(None)
    }

    fn session_resolution(
        &mut self,
        loc: &Location,
        stand: &Resolution,
        path: &[u32],
    ) -> Result<Option<Resolution>, Self::Error> {
        if (self.halt)() {
            return Err(halted());
        }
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
        if (self.halt)() {
            return Err(halted());
        }
        Ok(self.model.borrow_mut().unresolved_home(loc, session)?)
    }

    fn add_witness(
        &mut self,
        project: &[u32],
        head: &[u32],
        source: &[u32],
        history: Option<&[u32]>,
    ) -> Result<(), Self::Error> {
        if (self.halt)() {
            return Err(halted());
        }
        let reader = history.map(|common| self.machine.history(common));
        let reader = reader.as_deref().map(|r| r as &dyn HistoryReader<S::Error>);
        Ok(self
            .model
            .borrow_mut()
            .add_witness(project, head, source, reader)?)
    }
}

/// What a token's write raised, kept for the model call that asked it.
pub type WriteRaised = Rc<RefCell<Option<Raised>>>;

/// `checkout_token.remint(git_dir, policy=..., bare=..., replacing=...)`
/// as `_caller`'s `write_token` calls it (`location_resolve::Hands`'
/// `remint`): the token and the status. The hand cannot fail where the
/// reference's call raises, so a raise is kept in `raised`, with the
/// exception's class, and [`writer_of`] passes it out of the model call;
/// what this answers then is not read. A write this build does not port
/// is kept under the class [`NOT_PORTED`].
pub fn reminter<F: TokenFs + 'static>(
    fs: F,
    flavour: Flavour,
    cwd: Vec<u8>,
    mut machine: Box<dyn TokenMachine>,
    raised: WriteRaised,
) -> impl FnMut(&[u32], bool, bool, Option<Lineage>) -> (Option<PyStr>, PyStr) + 'static {
    move |git_dir, policy, bare, replacing| {
        let ctx = Ctx {
            fs: &fs,
            flavour,
            cwd: &cwd,
        };
        let made = match to_string(git_dir) {
            Some(g) => remint(
                &ctx,
                machine.as_mut(),
                &g,
                policy,
                bare,
                replacing.as_ref(),
                false,
            ),
            None => Err(Fault::NotPorted),
        };
        match made {
            Ok(made) => (made.token.map(|t| cps(&t)), cps(made.status.name())),
            Err(fault) => {
                let class = match fault {
                    Fault::Raised(e) => e.class.name(),
                    Fault::NotPorted => NOT_PORTED,
                };
                raised.borrow_mut().get_or_insert(Raised {
                    class,
                    message: String::new(),
                });
                (None, PyStr::new())
            }
        }
    }
}

/// The model's `TokenWriter` over the writer `_caller` makes:
/// `write_token(k)` asks it with `k.lineage`. A raise the write kept in
/// `raised` is the writer's `Err`, which passes out of the model call
/// that gave the token, as the reference's exception does.
pub fn writer_of(
    writer: crate::location_resolve::TokenWriter<'static>,
    raised: WriteRaised,
) -> super::TokenWriter {
    let writer = RefCell::new(writer);
    Box::new(move |k: &Checkout| {
        let got = (writer.borrow_mut())(k.lineage());
        match raised.borrow().clone() {
            Some(kept) => Err(kept),
            None => Ok(got),
        }
    })
}
