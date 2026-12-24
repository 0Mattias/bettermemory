//! The migration's machine and ladder in a live process
//! (`membership_migrate::{MigrationMachine, MigrationLadder}`), and the run
//! over them ([`Host::migrate`]): the probes read this machine's files on a
//! board of the run's own, the histories read its repositories, and the
//! ladder is the one a request resolves through (`membership::live`).
//!
//! A read this build does not port ends the run, so its transaction is
//! rolled back whole: no record is homed on less than the reference reads.

use std::rc::Rc;
use std::sync::Arc;

use super::host::{Host, OwnedRun, FLAVOUR};
use crate::capture::location::Location;
use crate::capture::Capture;
use crate::fsdata::realpath::{realpath, Unresolved};
use crate::fsdata::{Fs, StdFs};
use crate::git_read_budget::Scope;
use crate::gitfile_rule::follow::fsencode;
use crate::gitfile_rule::format::GitFacts;
use crate::gitfile_rule::gitdir::Failure;
use crate::gitfile_rule::probe::Raised as StatError;
use crate::gitobjects::files::ObjectReader;
use crate::gitsystem::record::surrogateescape;
use crate::handler_host::NOT_PORTED;
use crate::location_cache::Asked as Capturing;
use crate::location_host::{capture_on, CaptureError};
use crate::location_reads::Clock;
use crate::machine::MachineIdentity;
use crate::membership::caller::Machine;
use crate::membership::ladder::Unread;
use crate::membership::live::{Live, Unspelled};
use crate::membership::sight::{Sight, SightReads};
use crate::membership::{Error, Membership, Result2};
use crate::membership_lines::Raised;
use crate::membership_migrate::{
    migrate, read_probe, Asked, Found, Gone, Ground, History, MigrationHistory, MigrationLadder,
    MigrationMachine, MigrationReport, Now, Plan, ProbeBoard, ProbeRead, ProbeReads,
};
use crate::membership_records::records::{Checkout, HistoryReader, IndependentReader, View};
use crate::membership_resolve::resolve::{ResolveError, Resolver};
use crate::membership_resolve::wired;
use crate::membership_resolve::HistoryOrder;
use crate::origin_capture::{std_getcwd, std_monotonic};
use crate::pyvalue::PyStr;
use crate::repository_history::RepositoryHistory;
use crate::store::caller::Resolution;
use crate::store::membership_binding::MembershipBinding;
use crate::store::write::WriteError;
use crate::unicode::to_string;

type Files = Live<'static, StdFs, OwnedRun>;
type Model = Membership<MembershipBinding>;

fn raised(class: &'static str) -> Raised {
    Raised {
        class,
        message: String::new(),
    }
}

fn not_ported(what: &str) -> Raised {
    Raised {
        class: NOT_PORTED,
        message: what.to_owned(),
    }
}

/// The machine the probes read: this process's host at one working
/// directory.
struct Probed {
    host: Arc<Host>,
    git: GitFacts,
    cwd: &'static [u8],
}

struct Reads {
    host: Arc<Host>,
    git: GitFacts,
    cwd: &'static [u8],
}

impl ProbeReads for Reads {
    fn stat(&self, path: &[u32]) -> Result<(), StatError> {
        let path = fsencode(path).ok_or(StatError::Value)?;
        StdFs.stat(&path).map(drop).map_err(StatError::from)
    }

    fn capture(&self, path: &[u32]) -> Result<Capture, Raised> {
        let path = fsencode(path).ok_or_else(|| raised("ValueError"))?;
        let asked = Capturing {
            use_cache: false,
            record_tree: false,
            ..Capturing::new(false)
        };
        let scope = Scope::default();
        self.host
            .capturing(&scope, self.cwd, self.git, |on| {
                capture_on(on, &path, asked)
            })
            .map_err(|e| match e {
                CaptureError::Failure(Failure::Raised(class)) => raised(class),
                CaptureError::Failure(Failure::Os(e)) => raised(e.class.name()),
                CaptureError::Failure(Failure::Value) => raised("ValueError"),
                CaptureError::Failure(Failure::Unsettled) => raised("_Unsettled"),
                CaptureError::Failure(Failure::NotPorted) => not_ported("a capture's read"),
                CaptureError::Declined(e) => not_ported(&format!("a capture: {e:?}")),
                CaptureError::Uncached(e) => not_ported(&format!("a capture: {}", e.0)),
            })
    }

    fn realpath(&self, path: &[u32]) -> Result<PyStr, Raised> {
        let path = fsencode(path).ok_or_else(|| raised("ValueError"))?;
        match realpath(&StdFs, FLAVOUR, &path, self.cwd) {
            Ok(real) => Ok(surrogateescape(&real)),
            Err(Unresolved::Raised(e)) => Err(raised(e.name())),
            Err(Unresolved::NotPorted) => Err(not_ported("a real path under Windows")),
        }
    }
}

impl MigrationMachine<WriteError> for Probed {
    fn probe_read(&self, path: &[u32], at_root: bool) -> ProbeRead {
        let reads = Reads {
            host: Arc::clone(&self.host),
            git: self.git,
            cwd: self.cwd,
        };
        let path = path.to_vec();
        Box::new(move || read_probe(&reads, &path, at_root))
    }

    /// The reader of a common directory no `str` spells declines each
    /// question, which ends the run.
    fn history(&self, common_dir: &[u32]) -> Option<History<WriteError>> {
        let Some(common) = to_string(common_dir) else {
            return Some(Rc::new(Unspelled));
        };
        let (cwd, git) = (self.cwd, self.git);
        let make = move |at: &str| Ok(ObjectReader::new(&StdFs, FLAVOUR, cwd, git, at.as_bytes()));
        let run = OwnedRun::unbounded(&self.host);
        Some(Rc::new(RepositoryHistory::new(&common, make, run)))
    }
}

/// The ladder over this machine's files.
struct Ladder<'a>(&'a Files);

impl Ladder<'_> {
    /// `run` with the resolver of `history` over the model's own rungs. A
    /// read this build does not port, there or in an earlier one, ends it.
    fn on<T>(
        &self,
        model: &mut Model,
        history: Option<&dyn MigrationHistory<WriteError>>,
        run: impl FnOnce(&mut Model, &mut Resolver<'_, MembershipBinding>) -> T,
    ) -> Result2<T, WriteError> {
        let files = self.0;
        let order = HistoryOrder::default();
        let file = |view: &[u32]| Machine::<WriteError>::file(files, view);
        let mut token_read = |git_dir: &PyStr| files.token_read(git_dir);
        let mut declared = || Machine::<WriteError>::declared(files);
        let host = wired::Host {
            reads: SightReads {
                history: history.map(|h| h as &dyn HistoryReader<WriteError>),
                git: history.map(|h| h as &dyn IndependentReader<WriteError>),
                remote_order: &[],
                order: &order,
            },
            file: &file,
            token_read: &mut token_read,
            declared: &mut declared,
            dir_paths: FLAVOUR,
        };
        let out = model.on_host(host, run);
        if files.declined.get() {
            return Err(Error::Raised(not_ported("a read of the ladder's")));
        }
        Ok(out)
    }
}

/// What a resolution raised, as the run passes it out.
fn stopped(e: ResolveError<WriteError>) -> Error<WriteError> {
    let need = |class| Error::Raised(raised(class));
    match e {
        ResolveError::Sight(Sight::Model(e)) => e,
        ResolveError::Sight(Sight::Need(_)) => need("NeedIndependent"),
        ResolveError::Unread(Unread::Raised(e)) => Error::Raised(e),
        ResolveError::Unread(Unread::Need(_)) => need("NeedWitnesses"),
        ResolveError::Host(stop) => Error::Raised(not_ported(&format!("{stop:?}"))),
    }
}

impl MigrationLadder<MembershipBinding> for Ladder<'_> {
    fn resolve(
        &mut self,
        model: &mut Model,
        loc: &Location,
        history: Option<&dyn MigrationHistory<WriteError>>,
        strict: bool,
    ) -> Result2<Resolution, WriteError> {
        self.on(model, history, |m, r| m.resolve(r, loc, strict, None))?
            .map_err(stopped)
    }

    fn liveness_plan(
        &mut self,
        model: &mut Model,
        loc: &Location,
        history: Option<&dyn MigrationHistory<WriteError>>,
    ) -> Result2<Plan, WriteError> {
        let pairs = self.on(model, history, |m, r| {
            let history = r.rungs.reads.history;
            m.liveness_plan(loc, history, &mut *r.remint, &mut *r.planned)
        })?;
        Ok(pairs.into_iter().map(|(k, v)| ((*k).clone(), v)).collect())
    }

    fn prefetch(
        &mut self,
        model: &mut Model,
        found: &[Found<WriteError>],
        plan: &[(Checkout, View)],
    ) -> Result2<(), WriteError> {
        let locations: Vec<Location> = found.iter().map(|(loc, _)| loc.clone()).collect();
        let pairs: Vec<_> = plan
            .iter()
            .map(|(k, v)| (Arc::new(k.clone()), v.clone()))
            .collect();
        let mut beside = |m: &mut Model| m.prefetch_liveness(&pairs);
        let batch = Machine::<WriteError>::declared(self.0);
        model
            .prefetch_declared_in(FLAVOUR, &locations, Some(&mut beside), None, batch)
            .map_err(|e| stopped(ResolveError::Unread(e)))
    }
}

/// `migrate`'s keywords for a run on this machine.
#[derive(Clone)]
pub struct Switches {
    pub dry_run: bool,
    pub write_token: bool,
    pub strict: bool,
    pub now: Now,
}

impl Host {
    /// `migrate(store, identity, ...)` on this machine: see
    /// [`membership_migrate::migrate`](crate::membership_migrate::migrate).
    /// The working directory is kept for the process's life: the readers a
    /// run makes outlive the frame that asks for them, and a process makes
    /// one run, at its open.
    pub fn migrate(
        self: &Arc<Self>,
        store: MembershipBinding,
        identity: &MachineIdentity,
        switches: Switches,
    ) -> Result2<MigrationReport, WriteError> {
        let cwd = std_getcwd()
            .as_deref()
            .and_then(fsencode)
            .ok_or_else(|| Error::Raised(not_ported("no working directory")))?;
        let cwd: &'static [u8] = Vec::leak(cwd);
        let scope = Scope::default();
        let (git, _) = self.facts(&scope, cwd);
        let parts = self.parts(&scope, store, git, cwd);
        let files: Files = parts.machine;
        let machine = Probed {
            host: Arc::clone(self),
            git,
            cwd,
        };
        let clock: Clock = Arc::new(std_monotonic);
        let board = ProbeBoard::new(clock);
        let file = |view: &[u32]| Machine::<WriteError>::file(&files, view);
        let mut ground = Ground {
            gone: Gone {
                board: &board,
                machine: &machine,
                fs: &StdFs,
                flavour: FLAVOUR,
                cwd,
            },
            ladder: &mut Ladder(&files),
            file: &file,
        };
        let asked = Asked {
            dry_run: switches.dry_run,
            now: switches.now,
            write_token: switches.write_token,
            strict: switches.strict,
            liveness: parts.liveness,
        };
        migrate(parts.store, identity, asked, &mut ground)
    }
}
