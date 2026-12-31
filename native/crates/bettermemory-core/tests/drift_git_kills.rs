//! Cases a plausible wrong count git over the host fails: a read's error
//! kept (the first, whether the walk's or the count's) and answered as
//! the read's fallback with no further git, the hit's resolution replaced
//! by the stand-in before the pass can keep it for the memo, `settle`
//! putting back the first error kept; the budget's deadline answered
//! through `DriftGit::deadline`, never kept; one tally and one `Reads`
//! shared with the walk; every read under its hit's scope; `spelled` and
//! `literal_floor` keeping a refusal that is no error class of the
//! reference. The git and the readers are `common::origin_reach_walk`'s
//! scripts. POSIX only, as `drift_host` is; `drift_git_not_posix` records
//! the gap.
#![cfg(unix)]

mod common;
mod response_drift_script;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::AtomicI64;

use bettermemory_core::attestation_paths::Record;
use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::commit_legs::LegError;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::drift_host::{
    settle, CountError, HostCountGit, HostError, HostParts, HostResolver, HostWalk, Kept,
    PathInputs, RunnerParts, ScopedCountGit, SharedCell, STAND_IN,
};
use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::git_read_budget::{ReadBudget, Scope, READ_SECONDS};
use bettermemory_core::gitfile_rule::discovery::Rule;
use bettermemory_core::gitfile_rule::follow::NoRecords;
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::{Env as HeadEnv, Found, Host as Owner};
use bettermemory_core::githead::signature::CtxRefs;
use bettermemory_core::githead::GitDir;
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::origin_git::{self, Counts};
use bettermemory_core::origin_gitfiles::facts::Held;
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_gitfiles::walk::WalkFiles;
use bettermemory_core::origin_history::{Cut, Unwalked, Walked};
use bettermemory_core::origin_reach::{Error, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::response_drift::{DriftPass, LookupError, Memo, Row};
use bettermemory_core::unicode::cps;
use bettermemory_core::verify::literal_lines::LiteralReader;
use bettermemory_core::verify::weak::{Own, Place, WeakError};
use bettermemory_core::verify_candidates::scan::UserHome;
use common::origin_reach_walk::{Leaves, Process, Scripted, World};
use serde_json::{json, Value};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

const GIT: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

/// The scripted reads, but `resolve` declines while `refuse` is set and
/// the walk files raise each queued error.
struct Faulty {
    inner: Scripted,
    refuse: Rc<RefCell<bool>>,
    walk_errors: VecDeque<Error>,
}

impl Reads for Faulty {
    fn flavour(&self) -> Flavour {
        self.inner.flavour()
    }
    fn find_gitdir(&mut self, cwd: &[u8]) -> Option<Found> {
        self.inner.find_gitdir(cwd)
    }
    fn head_sha(&mut self, gd: &GitDir) -> Option<String> {
        self.inner.head_sha(gd)
    }
    fn config_moves_worktree(&mut self, gd: &GitDir) -> Result<bool, Error> {
        self.inner.config_moves_worktree(gd)
    }
    fn machine_config_dies(&mut self, git_dir: &[u8]) -> Result<bool, Error> {
        self.inner.machine_config_dies(git_dir)
    }
    fn spelled_as_git(&mut self, root: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        self.inner.spelled_as_git(root)
    }
    fn resolve(&mut self, path: &[u8]) -> Result<Vec<u8>, Unresolved> {
        if *self.refuse.borrow() {
            return Err(Unresolved::NotPorted);
        }
        self.inner.resolve(path)
    }
    fn cuts(&mut self, toplevel: &[u8]) -> Result<Option<Cut>, Error> {
        self.inner.cuts(toplevel)
    }
    fn walk_files(&mut self, _: &[u8], _: Option<&mut Held>) -> Result<Option<WalkFiles>, Error> {
        Err(self.walk_errors.pop_front().unwrap_or(Error::NotPorted))
    }
}

/// What the host's parts are built from, owned by the test.
struct Bench {
    world: Rc<RefCell<World>>,
    refuse: Rc<RefCell<bool>>,
    env: Env,
    seen: NotADirectorySeen,
    global: AtomicI64,
    counts: Counts,
    process: Process,
    files: Leaves,
}

impl Bench {
    fn new(script: Value) -> Bench {
        let world = Rc::new(RefCell::new(World::default()));
        world.borrow_mut().begin(&json!({
            "script": script, "leaves": {}, "sig": null, "held": true, "now": 0.0, "cuts": null
        }));
        Bench {
            world: world.clone(),
            refuse: Rc::new(RefCell::new(false)),
            env: Env::new(),
            seen: NotADirectorySeen::new(),
            global: AtomicI64::new(0),
            counts: Counts::default(),
            process: Process(world.clone()),
            files: Leaves(world),
        }
    }

    fn reads(&self, walk_errors: &[Error]) -> Faulty {
        Faulty {
            inner: Scripted(self.world.clone()),
            refuse: self.refuse.clone(),
            walk_errors: walk_errors.iter().copied().collect(),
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

    fn calls(&self) -> usize {
        self.world.borrow().calls.len()
    }
}

/// `body` over the count git sharing `walk`'s cell; the file reads are
/// `flavour`'s over a folder that does not exist.
fn with_git<T>(
    shared: &SharedCell<'_, '_>,
    flavour: Flavour,
    body: impl FnOnce(&HostCountGit<'_, '_, '_, '_, StdFs, StdFs, NoRecords, StdFs>) -> T,
) -> T {
    let ctx = Ctx {
        fs: &StdFs,
        flavour,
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

fn top_reply() -> Value {
    json!([[0, "/w/r\n", ""], [0, "/w/r\n", ""]])
}

fn cwd() -> PyStr {
    cps("/w/c")
}

#[test]
fn a_count_error_is_kept_answered_as_the_fallback_and_ends_the_git() {
    let mut bench = Bench::new(top_reply());
    *bench.refuse.borrow_mut() = true;
    let mut reads = bench.reads(&[]);
    let calls = {
        let mut walk = HostWalk::new(bench.parts(), &mut reads);
        let calls = with_git(walk.shared(), Flavour::Posix, |git| {
            let scope = Scope::default();
            let g = git.under(&scope);
            assert_eq!(g.repo_toplevel(&cwd()), None);
            assert!(git.kept(), "the declined resolution is kept");
            assert!(!g.deadline(), "a kept error is not the deadline");
            // No further git once an error is kept, in this hit or the next.
            assert_eq!(g.repo_toplevel(&cwd()), None);
            let next = git.under(&scope);
            assert_eq!(next.repo_toplevel(&cwd()), None);
            git.kept()
        });
        assert!(calls);
        assert_eq!(
            walk.take_error(),
            Some(Kept::Count(CountError::Reach(Error::NotPorted)))
        );
        assert_eq!(walk.take_error(), None, "taken once");
        drop(walk);
        bench.calls()
    };
    assert_eq!(calls, 1, "one git process: the first read's");
}

#[test]
fn a_good_read_keeps_nothing_and_answers() {
    let mut bench = Bench::new(top_reply());
    let mut reads = bench.reads(&[]);
    let mut walk = HostWalk::new(bench.parts(), &mut reads);
    with_git(walk.shared(), Flavour::Posix, |git| {
        let scope = Scope::default();
        let g = git.under(&scope);
        assert_eq!(g.repo_toplevel(&cwd()), Some(cps("/w/r~r")));
        assert!(!git.kept());
    });
    assert_eq!(walk.take_error(), None);
}

fn stand_in() -> LegError<LookupError<()>> {
    LegError::Pass(LookupError::Drift(STAND_IN))
}

fn walk_once(walk: &mut HostWalk<'_, '_>) -> Result<(), WeakError> {
    let (mut walked, mut unwalked) = (Walked::new(), Unwalked::new());
    let (c, top) = (cps("/w/c"), cps("/w/r"));
    let at = Place {
        cwd: &c,
        toplevel: Some(&top),
    };
    let scope = Scope::default();
    walk.walk(&scope, &mut walked, at, &cps(SHA), &cps(SHA), &mut unwalked)
        .map(|_| ())
}

#[test]
fn settle_puts_back_the_count_error_kept() {
    let mut bench = Bench::new(top_reply());
    *bench.refuse.borrow_mut() = true;
    let mut reads = bench.reads(&[]);
    let mut walk = HostWalk::new(bench.parts(), &mut reads);
    with_git(walk.shared(), Flavour::Posix, |git| {
        git.under(&Scope::default()).repo_toplevel(&cwd());
    });
    assert_eq!(
        settle(&mut walk, stand_in()),
        HostError::Count(CountError::Reach(Error::NotPorted))
    );
    assert_eq!(settle(&mut walk, stand_in()), HostError::Legs(stand_in()));
}

#[test]
fn the_count_error_kept_first_is_settled_before_the_walks() {
    let mut bench = Bench::new(top_reply());
    *bench.refuse.borrow_mut() = true;
    let walk_error = Error::Git(origin_git::Error::UnicodeEncode);
    let mut reads = bench.reads(&[walk_error]);
    let mut walk = HostWalk::new(bench.parts(), &mut reads);
    with_git(walk.shared(), Flavour::Posix, |git| {
        git.under(&Scope::default()).repo_toplevel(&cwd());
    });
    assert_eq!(walk_once(&mut walk), Err(STAND_IN));
    assert_eq!(
        settle(&mut walk, stand_in()),
        HostError::Count(CountError::Reach(Error::NotPorted))
    );
}

#[test]
fn the_walk_error_kept_first_is_settled_before_the_counts() {
    let mut bench = Bench::new(top_reply());
    let walk_error = Error::Git(origin_git::Error::UnicodeEncode);
    let mut reads = bench.reads(&[walk_error]);
    let refuse = bench.refuse.clone();
    let mut walk = HostWalk::new(bench.parts(), &mut reads);
    assert_eq!(walk_once(&mut walk), Err(STAND_IN));
    *refuse.borrow_mut() = true;
    with_git(walk.shared(), Flavour::Posix, |git| {
        let scope = Scope::default();
        let g = git.under(&scope);
        assert_eq!(g.repo_toplevel(&cwd()), None, "no git after a kept error");
        assert!(git.kept());
    });
    assert_eq!(settle(&mut walk, stand_in()), HostError::Walk(walk_error));
}

fn bound(budget: ReadBudget) -> (Scope, Rc<RefCell<ReadBudget>>) {
    let shared = Rc::new(RefCell::new(budget));
    let scope = Scope {
        active: Some(shared.clone()),
        root: Some((cps("/w/h"), false)),
        ..Scope::default()
    };
    (scope, shared)
}

#[test]
fn a_spent_budget_answers_the_deadline_through_drift_git_and_keeps_nothing() {
    let mut bench = Bench::new(top_reply());
    let mut reads = bench.reads(&[]);
    let calls = {
        let mut walk = HostWalk::new(bench.parts(), &mut reads);
        let (scope, _) = bound(ReadBudget {
            deadline: Some(-1.0),
            ..ReadBudget::default()
        });
        with_git(walk.shared(), Flavour::Posix, |git| {
            let g = git.under(&scope);
            assert!(!g.deadline());
            assert_eq!(g.repo_toplevel(&cwd()), None);
            assert!(g.deadline(), "the deadline is reported");
            assert!(!git.kept(), "the deadline is never kept");
            // Another hit under a live scope reads on.
            let live = Scope::default();
            let next = git.under(&live);
            assert!(!next.deadline(), "each hit's deadline is its own");
            assert_eq!(next.repo_toplevel(&cwd()), Some(cps("/w/r~r")));
        });
        assert_eq!(walk.take_error(), None);
        drop(walk);
        bench.calls()
    };
    assert_eq!(calls, 1, "no git process past the deadline");
}

#[test]
fn every_count_read_spends_the_budget_of_its_hit() {
    let mut bench = Bench::new(top_reply());
    let mut reads = bench.reads(&[]);
    let walk = HostWalk::new(bench.parts(), &mut reads);
    let (scope, budget) = bound(ReadBudget::default());
    with_git(walk.shared(), Flavour::Posix, |git| {
        git.under(&scope).repo_toplevel(&cwd());
    });
    let budget = budget.borrow();
    assert_eq!(budget.deadline, Some(READ_SECONDS));
    assert_eq!(budget.last_root, Some((cps("/w/h"), false)));
}

#[test]
fn the_count_and_the_walk_share_one_tally_one_reads_and_one_log() {
    let mut bench = Bench::new(json!([[128, "", "fatal: not a git repository\n"]]));
    let mut reads = bench.reads(&[]);
    let walk = HostWalk::new(bench.parts(), &mut reads);
    let before = walk.shared().borrow().parts.counts.tally.failed;
    with_git(walk.shared(), Flavour::Posix, |git| {
        assert_eq!(git.under(&Scope::default()).repo_toplevel(&cwd()), None);
    });
    let shared = walk.shared().borrow();
    assert_eq!(
        shared.parts.counts.tally.failed,
        before + 1,
        "the count's failure is on the walk's tally"
    );
    assert!(
        !shared.lines.is_empty(),
        "the count's lines are in the walk's log"
    );
    drop(shared);
    drop(walk);
    assert_eq!(
        bench.counts.tally.failed,
        before + 1,
        "the one Counts given"
    );
}

#[test]
fn the_reads_given_to_the_walk_are_the_counts() {
    let mut bench = Bench::new(top_reply());
    let mut reads = bench.reads(&[]);
    let walk = HostWalk::new(bench.parts(), &mut reads);
    with_git(walk.shared(), Flavour::Posix, |git| {
        git.under(&Scope::default()).repo_toplevel(&cwd());
    });
    drop(walk);
    let world = bench.world.borrow();
    assert!(
        world.reads.iter().any(|r| r.starts_with("resolve")),
        "{:?}",
        world.reads
    );
}

#[test]
fn spelled_and_literal_floor_keep_a_refusal_no_reference_class() {
    for leg in ["spelled", "literal_floor"] {
        let mut bench = Bench::new(json!([]));
        let mut reads = bench.reads(&[]);
        let mut walk = HostWalk::new(bench.parts(), &mut reads);
        with_git(walk.shared(), Flavour::Posix, |git| {
            let scope = Scope::default();
            let g = git.under(&scope);
            let (c, top) = (cwd(), cps("/w/r"));
            let at = Place {
                cwd: &c,
                toplevel: Some(&top),
            };
            let spec = cps("caf\u{e9}.py");
            if leg == "spelled" {
                let plain = cps("a.py");
                let own = g.spelled(at, std::slice::from_ref(&plain), None, None);
                assert_eq!(own.of(&plain), vec![plain.clone()]);
                assert!(!git.kept(), "one spelling each: `Spelled()`, no refusal");
                let spelling = g.spelled(at, &[plain, spec.clone()], None, None);
                assert_eq!(spelling.of(&spec), vec![spec.clone()], "its own spelling");
            } else {
                let floor = g.literal_floor(at, &[], &[], &[], &[], &Own);
                assert_eq!(floor, None);
            }
            assert!(git.kept());
        });
        let kept = walk.take_error();
        assert_eq!(kept, Some(Kept::Count(CountError::NotPorted(leg))));
        assert!(!matches!(
            kept,
            Some(Kept::Count(CountError::Reach(_) | CountError::Patch(_)))
        ));
        drop(walk);
        assert_eq!(bench.calls(), 0, "no git");
    }
}

/// A count read that keeps an error (here the Windows flavour's shallow
/// file, which declines) answers its fallback, so the resolution would be
/// a count; `HostResolver` answers the stand-in in its place, the pass
/// keeps nothing for the memo, and the kept error is the count's.
#[test]
fn a_kept_count_error_leaves_the_pass_nothing_to_memoize() {
    let cell = response_drift_script::shared(&json!({
        "files": SHA, "git": SHA, "moved": false, "head": SHA, "dates": [2, 3],
        "sig": "s1", "attrs": 1, "chains": {}, "walk": 1, "held": true,
        "deny": [], "now": 100.0, "raise": "", "error": "RuntimeError"
    }));
    let mut drift_reads = response_drift_script::Reads(cell.clone());
    let memo = Memo::new();
    let mut scope = Scope {
        owner: Some(Rc::new(RefCell::new(ReadBudget::default()))),
        ..Scope::default()
    };
    let mut pass = DriftPass::open(
        &mut drift_reads,
        &mut scope,
        cps("/r/s"),
        false,
        response_drift_script::Admit(cell.clone()),
        &memo,
    )
    .unwrap();
    let mut bench = Bench::new(json!([]));
    let mut reads = bench.reads(&[]);
    let walk = HostWalk::new(bench.parts(), &mut reads);
    let shared = walk.shared().clone();
    let (got, kept) = with_git(&shared, Flavour::Windows, |git| {
        let lit = LiteralReader::default();
        let literal = |names: &[PyStr]| git.literal_pathspecs(names);
        let mut unwalked = Unwalked::new();
        let mut resolver = HostResolver {
            git,
            literal_pathspecs: &literal,
            lit: &lit,
            unwalked: &mut unwalked,
            walk,
        };
        let record = Record {
            verified_paths: vec![cps("src/a.py")],
            ..Record::default()
        };
        let stamp = DateTime::from_isoformat(&cps(response_drift_script::SINCE)).unwrap();
        let row = Row {
            id: "m1",
            origin_repo: true,
            body: &[],
            paths: &record,
            claims: &[],
            verified_head: None,
            verified_blobs: None,
        };
        let got = pass.lookup(
            &mut drift_reads,
            &mut scope,
            &row,
            Some(&stamp),
            true,
            None,
            &mut resolver,
        );
        (got, resolver.walk.take_error())
    });
    assert!(
        matches!(&got, Err(LookupError::Drift(e)) if *e == STAND_IN),
        "{got:?}"
    );
    assert_eq!(kept, Some(Kept::Count(CountError::Reach(Error::NotPorted))));
    let [resolved, timed_out] = pass.kept();
    assert!(
        resolved.is_empty() && timed_out.is_empty(),
        "nothing to memoize"
    );
    assert!(memo.memo_keys().is_empty());
}
