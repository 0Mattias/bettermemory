//! `membership::caller::Machine` over a live host (unit callermodel-3):
//! [`Live`] reads the history through `RepositoryHistory` over the
//! object reader and the host's git, the root project file through
//! `project_file::parse`, the checkout token through `_token_read`'s
//! bounded read, and the declared folders through `view_path` on a
//! board of their own.
//!
//! Two reads have no place to say that this build does not port them:
//! the project file's (`project_file::Fault::NotPorted`) and a declared
//! folder's under the Windows flavour. Either sets [`Live::declined`],
//! which the caller reads after the resolution and declines whole. The
//! history's and the token's reads decline through the model's error
//! (`ReaderDeclined`).

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use super::caller::Machine;
use super::rung::{token_file, token_read, TokenBoard};
use super::{Error, Result2};
use crate::checkout_token::read::Fault as TokenFault;
use crate::checkout_token::token_path;
use crate::fsdata::{Flavour, Fs, Kind};
use crate::git_calls::RunRaised;
use crate::gitfile_rule::follow::fsencode;
use crate::gitfile_rule::format::GitFacts;
use crate::gitfile_rule::gitdir::Ctx;
use crate::gitfile_rule::hostpath::text::{join, Process};
use crate::gitobjects::files::ObjectReader;
use crate::gitsystem::record::surrogateescape;
use crate::location::leaves::evicted;
use crate::location_early::view_path_live;
use crate::location_probe::Declined;
use crate::location_reads::Board;
use crate::location_view::project_file_path;
use crate::membership_folder::{declared_batch, DeclaredBatch, ViewRead};
use crate::membership_lines::Raised;
use crate::membership_records::records::{HistoryReader, IndependentReader, ReachRead};
use crate::project_file::{self, ErrorReason, Found};
use crate::pyvalue::PyStr;
use crate::repository_history::{Done, GitRun, RepositoryHistory};
use crate::repository_history_readers::ReaderDeclined;
use crate::unicode::{cps, to_string};

/// `os.stat`'s ValueError for a path holding a NUL.
pub const STAT_NUL_TEXT: &str = "stat: embedded null character in path";

/// The board the declared folders are read on.
pub type FolderBoard = Board<String, PyStr, Declined>;

/// The machine a request runs on. `cwd` is what `os.getcwd()` returned,
/// absolute and physical (`gitdir::Ctx`'s contract): a caller whose
/// `getcwd` fails builds none and declines whole.
pub struct Live<'a, F, G> {
    pub fs: F,
    pub flavour: Flavour,
    pub cwd: Vec<u8>,
    pub git: GitFacts,
    /// `_git.run_git`, lent to each history reader in turn.
    pub run: RefCell<G>,
    /// `os.getcwd` as `project_file.parse` asks it.
    pub process: &'a dyn Process,
    /// `sys.platform == "darwin"`.
    pub darwin: bool,
    pub tokens: TokenBoard,
    pub folders: FolderBoard,
    /// `time.sleep`, as the token's second read waits.
    pub pause: Arc<dyn Fn(f64) + Send + Sync>,
    /// Whether a read this build does not port was asked: see the module
    /// text.
    pub declined: Cell<bool>,
}

/// A runner lent out of its cell for one call at a time.
struct Lent<'a, G>(&'a RefCell<G>);

impl<G: GitRun> GitRun for Lent<'_, G> {
    fn run(
        &mut self,
        args: &[String],
        git_dir: &str,
        stdin: Option<&[u8]>,
        timeout: f64,
        env: &[(String, String)],
        text: bool,
    ) -> Result<Option<Done>, RunRaised> {
        self.0
            .borrow_mut()
            .run(args, git_dir, stdin, timeout, env, text)
    }
    fn log_nonzero_exit(&mut self, args: &[String], done: &Done, at: &str) {
        self.0.borrow_mut().log_nonzero_exit(args, done, at);
    }
}

/// The reader of a common directory no `str` of this build spells: each
/// question declines.
struct Unspelled;

fn decline<T, E: From<ReaderDeclined>>() -> Result2<T, E> {
    Err(Error::Store(E::from(ReaderDeclined)))
}

impl<E: From<ReaderDeclined>> HistoryReader<E> for Unspelled {
    fn holds(&self, _: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        decline()
    }
    fn holds_objects(&self, _: &[PyStr]) -> Result2<BTreeSet<PyStr>, E> {
        decline()
    }
    fn fingerprint(&self, _: &[u32]) -> Result2<Option<PyStr>, E> {
        decline()
    }
    fn parents(&self, _: &[u32]) -> Result2<Vec<PyStr>, E> {
        decline()
    }
    fn reachable_among(&self, _: &[PyStr]) -> Result2<ReachRead, E> {
        decline()
    }
    fn blobs(&self, _: &[u32]) -> Result2<Vec<PyStr>, E> {
        decline()
    }
}

impl<E: From<ReaderDeclined>> IndependentReader<E> for Unspelled {
    fn independent(&self, _: &[PyStr]) -> Result2<Option<BTreeSet<PyStr>>, E> {
        decline()
    }
}

impl<F, G, E> Machine<E> for Live<'_, F, G>
where
    F: Fs + Clone + Send + Sync + 'static,
    G: GitRun,
    E: From<ReaderDeclined>,
{
    /// `RepositoryHistory(common_dir)`: the object reader made on first
    /// use, git through the lent runner.
    fn history<'b>(&'b self, common_dir: &[u32]) -> Box<dyn IndependentReader<E> + 'b> {
        let Some(common) = to_string(common_dir) else {
            return Box::new(Unspelled);
        };
        let make = move |at: &str| {
            Ok(ObjectReader::new(
                &self.fs,
                self.flavour,
                &self.cwd,
                self.git,
                at.as_bytes(),
            ))
        };
        Box::new(RepositoryHistory::new(&common, make, Lent(&self.run)))
    }

    /// `project_file.parse(path) if path.exists() else None` of
    /// `Path(view) / PROJECT_FILE_NAME`, and the id of a `ProjectFile`.
    /// `exists` is false for a path whose stat raises (an OSError, or
    /// the ValueError of a text no `os.fsencode` takes or holding a NUL).
    fn file(&self, view: &[u32]) -> Result<Option<PyStr>, io::Error> {
        let Some(folder) = fsencode(view) else {
            return Ok(None);
        };
        let Ok(path) = project_file_path(self.flavour, &folder) else {
            self.declined.set(true);
            return Err(io::ErrorKind::Unsupported.into());
        };
        if self.fs.stat(&path).is_err() {
            return Ok(None);
        }
        let host = project_file::Host {
            fs: &self.fs,
            flavour: self.flavour,
            process: self.process,
            darwin: self.darwin,
        };
        match project_file::parse(&host, &surrogateescape(&path)) {
            Ok(Found::File(file)) => Ok(Some(file.id)),
            Ok(Found::Error(_)) => Ok(None),
            Err(project_file::Fault::Raised("ValueError")) => {
                Err(io::ErrorKind::InvalidData.into())
            }
            Err(project_file::Fault::Raised(class)) => Err(io::Error::other(class)),
            Err(project_file::Fault::NotPorted) => {
                self.declined.set(true);
                Err(io::ErrorKind::Unsupported.into())
            }
        }
    }

    /// `_token_read(git_dir)` on the token board: the stat of the
    /// token's path and `location._evicted` of it, then
    /// `checkout_token.read`.
    fn token_read(&self, git_dir: &PyStr) -> Result2<Option<PyStr>, E> {
        let Some(git_dir) = to_string(git_dir) else {
            return decline();
        };
        let path = token_path(&git_dir, self.flavour);
        let (fs, flavour, cwd) = (self.fs.clone(), self.flavour, self.cwd.clone());
        let pause = Arc::clone(&self.pause);
        let read = move || {
            let ctx = Ctx {
                fs: &fs,
                flavour,
                cwd: &cwd,
            };
            let test = |p: &[u8]| Ok(evicted(&fs.stat(p)?));
            token_file(&ctx, &git_dir, &test, &mut |seconds| pause(seconds))
        };
        match token_read(&self.tokens, &path, read) {
            Ok(got) => Ok(got),
            Err(TokenFault::Raised(_)) => Err(Error::Raised(Raised {
                class: "ValueError",
                message: STAT_NUL_TEXT.to_owned(),
            })),
            Err(TokenFault::NotPorted) => decline(),
        }
    }

    /// `bounded_reads` of `view_path(folder)` for each folder, on the
    /// folder board.
    fn declared(&self) -> DeclaredBatch<'static> {
        if self.flavour == Flavour::Windows {
            self.declined.set(true);
        }
        let (fs, flavour, cwd) = (self.fs.clone(), self.flavour, self.cwd.clone());
        let read: ViewRead<Declined> =
            Arc::new(move |folder: &[u32]| view_path_live(&fs, flavour, Some(&cwd), folder));
        declared_batch(&self.folders, read)
    }

    fn dir_paths(&self) -> Flavour {
        self.flavour
    }

    fn lexists(&self, path: &[u32]) -> bool {
        fsencode(path).is_some_and(|p| self.fs.lstat(&p).is_ok())
    }

    fn is_damaged(&self, entry: &[u32], repository: bool) -> bool {
        let Some(path) = fsencode(entry) else {
            return true;
        };
        let st = self.fs.stat(&path);
        if repository {
            let head = join(self.flavour, entry, &[&cps("HEAD")]);
            return !st.is_ok_and(|st| st.kind == Kind::Directory)
                || Machine::<E>::lexists(self, &head);
        }
        let host = project_file::Host {
            fs: &self.fs,
            flavour: self.flavour,
            process: self.process,
            darwin: self.darwin,
        };
        match project_file::parse(&host, entry) {
            Ok(Found::Error(e)) if e.reason == ErrorReason::NoProjectTable => {
                st.is_ok_and(|st| st.size == 0)
            }
            Err(project_file::Fault::NotPorted) => {
                self.declined.set(true);
                true
            }
            _ => true,
        }
    }
}
