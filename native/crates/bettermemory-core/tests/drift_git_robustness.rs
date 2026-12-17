//! Hostile input for the count git over the host: a cwd no file name can
//! hold, reads asked many times after an error is kept (no git, time
//! linear in the reads asked), a pathspec list of 100,000 names through
//! the live `literal_pathspecs`, and many hits' scopes over one count
//! git. No panic in debug or release. The git and the readers are
//! `common::origin_reach_walk`'s scripts. POSIX only, as `drift_host` is.
#![cfg(unix)]

mod common;
mod timing;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::AtomicI64;

use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::drift_host::{
    CountError, HostCountGit, HostParts, HostWalk, Kept, PathInputs, RunnerParts, ScopedCountGit,
    SharedCell,
};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::gitfile_rule::discovery::Rule;
use bettermemory_core::gitfile_rule::follow::NoRecords;
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::{Env as HeadEnv, Host as Owner};
use bettermemory_core::githead::signature::CtxRefs;
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::origin_git::{self, Counts};
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_reach::Error;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify::weak::Place;
use bettermemory_core::verify_candidates::scan::UserHome;
use common::origin_reach_walk::{Leaves, Process, Scripted, World};
use serde_json::{json, Value};

const GIT: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

struct Bench {
    world: Rc<RefCell<World>>,
    env: Env,
    seen: NotADirectorySeen,
    global: AtomicI64,
    counts: Counts,
    process: Process,
    files: Leaves,
}

impl Bench {
    fn new(script: Value, env: Env) -> Bench {
        let world = Rc::new(RefCell::new(World::default()));
        world.borrow_mut().begin(&json!({
            "script": script, "leaves": {}, "sig": null, "held": true, "now": 0.0, "cuts": null
        }));
        Bench {
            world: world.clone(),
            env,
            seen: NotADirectorySeen::new(),
            global: AtomicI64::new(0),
            counts: Counts::default(),
            process: Process(world.clone()),
            files: Leaves(world),
        }
    }

    fn parts(&mut self) -> RunnerParts<'_> {
        RunnerParts {
            flavour: Flavour::Posix,
            clock: &|| 0.,
            env: &self.env,
            global_unanswered: &self.global,
            first_not_a_directory: &mut self.seen,
            process: &mut self.process,
            files: &mut self.files,
            counts: &mut self.counts,
        }
    }
}

fn with_git<T>(
    shared: &SharedCell<'_, '_>,
    body: impl FnOnce(&HostCountGit<'_, '_, '_, '_, StdFs, StdFs, NoRecords, StdFs>) -> T,
) -> T {
    let ctx = Ctx {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: b"/nonexistent-drift-git",
    };
    let rule = Rule {
        ctx: &ctx,
        answers: &StdFs,
        records: &NoRecords,
        env: None,
        git: &GIT,
    };
    let owner = Owner {
        euid: 0,
        owners: &StdFs,
    };
    let (head_env, history, refs) = (HeadEnv::default(), [None, None, None, None], CtxRefs(&ctx));
    let path_host = PathHost {
        nt: false,
        cwd: Ok(cps("/nonexistent-drift-git")),
    };
    let mut lookup = |_: &[u32]| UserHome::Unknown;
    let git = HostCountGit::new(
        shared,
        HostParts {
            rule: &rule,
            host: &owner,
            env: &head_env,
            history: &history,
            refs: &refs,
        },
        PathInputs {
            host: &path_host,
            home: None,
            lookup: &mut lookup,
        },
    );
    body(&git)
}

/// A cwd holding a lone surrogate no `surrogateescape` byte stands for:
/// with no root given the read keeps the encoding error and runs no git;
/// with a root given the cwd is never read, and nothing is kept.
#[test]
fn a_cwd_no_file_name_holds() {
    let lone: PyStr = [cps("/w/"), vec![0xD800], cps("x")].concat();
    let mut bench = Bench::new(json!([]), Env::new());
    let mut reads = Scripted(bench.world.clone());
    let mut walk = HostWalk::new(bench.parts(), &mut reads);
    let top = cps("/w/r");
    with_git(walk.shared(), |git| {
        let scope = Scope::default();
        let g = git.under(&scope);
        let given = Place {
            cwd: &lone,
            toplevel: Some(&top),
        };
        assert_eq!(g.resolve_repo_pathspecs(given, &[]), Some(Vec::new()));
        assert!(!git.kept());
        assert_eq!(g.repo_toplevel(&lone), None);
        assert!(git.kept());
    });
    let encode = Error::Git(origin_git::Error::UnicodeEncode);
    assert_eq!(
        walk.take_error(),
        Some(Kept::Count(CountError::Reach(encode)))
    );
    drop(walk);
    assert!(bench.world.borrow().calls.is_empty(), "no git");
}

/// After an error is kept every read answers its fallback with no git:
/// ten times the reads take about ten times as long.
#[test]
fn reads_after_a_kept_error_run_no_git_and_grow_linearly() {
    let lone: PyStr = [cps("/w/"), vec![0xD800]].concat();
    let mut bench = Bench::new(json!([]), Env::new());
    let mut reads = Scripted(bench.world.clone());
    let walk = HostWalk::new(bench.parts(), &mut reads);
    with_git(walk.shared(), |git| {
        let scope = Scope::default();
        let g = git.under(&scope);
        g.repo_toplevel(&lone);
        assert!(git.kept());
        let specs = [cps(":(literal)a")];
        let at = Place {
            cwd: &lone,
            toplevel: None,
        };
        let run = |n: usize| {
            for _ in 0..n {
                assert_eq!(g.repo_toplevel(&lone), None);
                assert_eq!(g.paths_in_history(at, &specs), None);
                assert!(!g.too_large(at, &specs, &specs));
            }
        };
        timing::grows_within(
            "reads after a kept error",
            timing::TENFOLD,
            &mut || timing::once(|| run(2_000)),
            &mut || timing::once(|| run(20_000)),
        );
    });
    drop(walk);
    assert!(bench.world.borrow().calls.is_empty(), "no git");
}

/// `literal_pathspecs` over 100,000 names, with and without
/// `GIT_LITERAL_PATHSPECS` in the runner's environment.
#[test]
fn a_hundred_thousand_pathspecs() {
    let names: Vec<PyStr> = (0..100_000).map(|n| cps(&format!("p{n}"))).collect();
    for (env, magic) in [
        (Env::new(), true),
        (vec![(cps("GIT_LITERAL_PATHSPECS"), cps("1"))], false),
    ] {
        let mut bench = Bench::new(json!([]), env);
        let mut reads = Scripted(bench.world.clone());
        let walk = HostWalk::new(bench.parts(), &mut reads);
        with_git(walk.shared(), |git| {
            let specs = git.literal_pathspecs(&names);
            assert_eq!(specs.len(), names.len());
            let expected = if magic {
                [cps(":(literal)"), names[99_999].clone()].concat()
            } else {
                names[99_999].clone()
            };
            assert_eq!(specs[99_999], expected);
        });
    }
}

/// Many hits' scopes over one count git, each with a deadline of its own.
#[test]
fn ten_thousand_hits_over_one_count_git() {
    let mut bench = Bench::new(json!([]), Env::new());
    let mut reads = Scripted(bench.world.clone());
    let walk = HostWalk::new(bench.parts(), &mut reads);
    with_git(walk.shared(), |git| {
        for _ in 0..10_000 {
            let scope = Scope::default();
            let g = git.under(&scope);
            assert!(!g.deadline());
        }
        assert!(!git.kept());
    });
}
