//! `origin_dates_paths_posix.jsonl` has no Windows case: its generator
//! makes repositories with the host's git and finds their shallow files
//! through the owner's check, which declines off POSIX.
//! `golden_origin_dates_paths_posix.rs` runs on POSIX only; here the gap
//! is recorded, with what the Windows flavour answers. Discovery and
//! `cuts_in` are not ported for it (ENG-124): the files decline to name a
//! shallow file with `Failure::NotPorted`, so each pathspec reader
//! declines with `Error::NotPorted` before git runs, the hold is a stamp
//! not read (None) and `shallow_held` reads as not held; a shallow file's
//! cut declines with `Failure::NotPorted`, and a stat with no change time
//! cannot be held.

#![cfg(not(unix))]

mod common;

use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::OsError;
use bettermemory_core::fsdata::{Flavour, MemFs, Node};
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::git_run::{GitProcess, Spawned};
use bettermemory_core::gitfile_rule::bounded::Hung;
use bettermemory_core::gitfile_rule::discovery::{Reading, Rule};
use bettermemory_core::gitfile_rule::follow::NoRecords;
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitfile_rule::gitdir::{Ctx, Failure};
use bettermemory_core::githead::discovery::{Env, Found, Host, Owners};
use bettermemory_core::githead::signature::CtxRefs;
use bettermemory_core::githead::GitDir;
use bettermemory_core::gitsystem::ask;
use bettermemory_core::origin_dates::memo::{Place, ShallowHold};
use bettermemory_core::origin_dates::paths::{self as p, Asks, HostFiles, ShallowFiles};
use bettermemory_core::origin_git::{self, Context, Counts, Files, OriginRunner};
use bettermemory_core::origin_gitfiles::facts::{Held, HoldFault};
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_history::{Cut, TimestampsMemo};
use bettermemory_core::origin_reach::{Error, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use std::sync::atomic::AtomicI64;

/// Every path is the running user's.
struct Mine;
impl Owners for Mine {
    fn owner_uid(&self, _: &[u8], _: bool) -> Result<u32, OsError> {
        Ok(0)
    }
}

const GIT: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

#[test]
fn the_posix_path_log_fixture_has_no_case_here() {
    common::parity::record(
        "golden_origin_dates_paths_posix",
        "origin_dates_paths_posix.jsonl",
        "os",
        0,
        &["every case of the fixture".to_owned()],
        &[
            "the fixture makes repositories with the host's git and finds their \
           shallow files through the owner's check; the Windows flavour declines \
           cuts_in and a hold with no change time (not ported)"
                .to_owned(),
        ],
    );
}

#[test]
fn the_windows_flavour_declines_the_cut_and_the_hold() {
    let mut fs = MemFs::new(Flavour::Windows);
    fs.insert(b"C:\\r", Node::Dir);
    fs.insert(b"C:\\r\\.git", Node::Dir);
    fs.insert(b"C:\\r\\.git\\shallow", Node::File(b"a\n".to_vec()));
    let ctx = Ctx {
        fs: &fs,
        flavour: Flavour::Windows,
        cwd: b"C:\\",
    };
    let rule = Rule {
        ctx: &ctx,
        answers: &Hung::default(),
        records: &NoRecords,
        env: None,
        git: &GIT,
    };
    let host = Host {
        euid: 0,
        owners: &Mine,
    };
    let env = Env::default();
    let refs = CtxRefs(&ctx);
    let mut files = HostFiles {
        rule: &rule,
        host: &host,
        env: &env,
        refs: &refs,
    };
    assert_eq!(
        files.cuts_in(b"C:\\r\\.git\\shallow"),
        Err(Failure::NotPorted)
    );
    let mut held = Held::new();
    assert_eq!(
        files.hold_directory(b"C:\\r\\.git\\shallow", &mut held),
        Err(HoldFault::NotPorted)
    );
    assert!(held.is_empty());
}

/// No process may start: every reader declines first.
struct NoGit;
impl GitProcess for NoGit {
    fn run(
        &mut self,
        _: &[PyStr],
        _: Option<&[u32]>,
        _: &ask::Env,
        _: Option<&[u8]>,
        _: f64,
    ) -> Spawned {
        panic!("git ran under the Windows flavour")
    }
}

struct Agree;
impl Files for Agree {
    fn reading(&mut self, _: &[u8]) -> Result<Option<Reading>, origin_git::Error> {
        Ok(None)
    }
    fn stat_dir(&self, _: &[u8]) -> Result<bool, Failure> {
        Ok(true)
    }
    fn refused_root(&mut self, _: &[u8]) -> Result<(Option<Vec<u8>>, bool), origin_git::Error> {
        unreachable!()
    }
    fn agrees(&mut self, _: &[u8], _: &[u8]) -> Result<bool, origin_git::Error> {
        Ok(true)
    }
    fn resolve(&mut self, _: &[u8]) -> Result<Vec<u8>, Unresolved> {
        unreachable!()
    }
}

/// The Windows flavour's reads; none is asked before the decline.
struct WindowsReads;
impl Reads for WindowsReads {
    fn flavour(&self) -> Flavour {
        Flavour::Windows
    }
    fn find_gitdir(&mut self, _: &[u8]) -> Option<Found> {
        unreachable!()
    }
    fn head_sha(&mut self, _: &GitDir) -> Option<String> {
        unreachable!()
    }
    fn config_moves_worktree(&mut self, _: &GitDir) -> Result<bool, Error> {
        unreachable!()
    }
    fn machine_config_dies(&mut self, _: &[u8]) -> Result<bool, Error> {
        unreachable!()
    }
    fn spelled_as_git(&mut self, _: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        unreachable!()
    }
    fn resolve(&mut self, _: &[u8]) -> Result<Vec<u8>, Unresolved> {
        unreachable!()
    }
    fn cuts(&mut self, _: &[u8]) -> Result<Option<Cut>, Error> {
        unreachable!()
    }
}

#[test]
fn every_pathspec_reader_declines_under_the_windows_flavour() {
    // The reference on Windows finds `C:\r\.git\shallow`, reads its cut
    // and, with no whole history checked against it, declines the
    // counting readers. Here discovery is not ported, so no reader may
    // read "no shallow file" from it and answer the log unchecked: each
    // declines before git runs.
    let a = "a".repeat(40);
    let mut fs = MemFs::new(Flavour::Windows);
    fs.insert(b"C:\\", Node::Dir);
    for dir in [
        "C:\\r",
        "C:\\r\\.git",
        "C:\\r\\.git\\objects",
        "C:\\r\\.git\\refs",
        "C:\\r\\.git\\refs\\heads",
    ] {
        fs.insert(dir.as_bytes(), Node::Dir);
    }
    fs.insert(
        b"C:\\r\\.git\\HEAD",
        Node::File(b"ref: refs/heads/main\n".to_vec()),
    );
    fs.insert(
        b"C:\\r\\.git\\refs\\heads\\main",
        Node::File(format!("{a}\n").into_bytes()),
    );
    fs.insert(
        b"C:\\r\\.git\\config",
        Node::File(b"[core]\n\trepositoryformatversion = 0\n".to_vec()),
    );
    fs.insert(
        b"C:\\r\\.git\\shallow",
        Node::File(format!("{a}\n").into_bytes()),
    );
    let ctx = Ctx {
        fs: &fs,
        flavour: Flavour::Windows,
        cwd: b"C:\\",
    };
    let rule = Rule {
        ctx: &ctx,
        answers: &Hung::default(),
        records: &NoRecords,
        env: None,
        git: &GIT,
    };
    let host = Host {
        euid: 0,
        owners: &Mine,
    };
    let env = Env::default();
    let refs = CtxRefs(&ctx);
    let mut files = HostFiles {
        rule: &rule,
        host: &host,
        env: &env,
        refs: &refs,
    };
    let root: &[u8] = b"C:\\r";
    assert_eq!(files.shallow_file(root, false), Err(Failure::NotPorted));
    assert_eq!(files.hold(Place::Cwd(root), false), None);
    let cut: Cut = [cps(&a)].into_iter().collect();
    assert!(!files.shallow_held(Place::Cwd(root), &cut, Some(&Held::new()), false));

    let mut process = NoGit;
    let mut agree = Agree;
    let mut counts = Counts::default();
    let mut seen = NotADirectorySeen::new();
    let (scope, global, git_env) = (Scope::default(), AtomicI64::new(0), ask::Env::new());
    let mut runner = OriginRunner::new(
        Context {
            flavour: Flavour::Windows,
            scope: &scope,
            clock: &|| 0.,
            env: &git_env,
            global_unanswered: &global,
            first_not_a_directory: &mut seen,
        },
        &mut process,
        &mut agree,
        &mut counts,
    );
    let mut reads = WindowsReads;
    let memo: TimestampsMemo<()> = TimestampsMemo::new();
    let mut asks = Asks {
        runner: &mut runner,
        reads: &mut reads,
        files: &mut files,
        memo: &memo,
    };
    let (cwd, specs, top) = (Some(&b"R"[..]), [cps("a.txt")], cps("C:\\r"));
    assert_eq!(
        p::commit_author_timestamps_touching_pathspecs(&mut asks, cwd, &specs, Some(&top)),
        Err(Error::NotPorted)
    );
    assert_eq!(
        p::commit_author_sha_pairs_touching_pathspecs(&mut asks, cwd, &specs, Some(&top)),
        Err(Error::NotPorted)
    );
    assert_eq!(
        p::paths_in_history(&mut asks, cwd, &specs, Some(&top)),
        Err(Error::NotPorted)
    );
    assert_eq!(runner.failed_git_calls(), 0);
}
