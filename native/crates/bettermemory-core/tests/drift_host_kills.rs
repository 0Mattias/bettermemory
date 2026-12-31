//! Cases a plausible wrong `drift_host` fails: the walk bound to
//! `commits_since_anchor` with the located root and head (never asking
//! git for them again), its git run under the budget scope of the hit
//! (a spent budget answers the deadline, which the hit answers as
//! CALL_BUDGET, and a live one is the budget the git spends), the pass's
//! walked map kept between walks, the walk's own error kept (the first)
//! and answered as the stand-in, never as the deadline a budget would
//! catch, and `settle` putting the kept error back and only in the
//! stand-in's place. The walk reads through `common::origin_reach_walk`'s
//! scripted git and readers. POSIX only, as the module is;
//! `handler_show_not_posix` records the gap.
#![cfg(unix)]

mod common;
mod response_drift_script;
mod verify_count_script;
mod verify_weak_script;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::AtomicI64;

use bettermemory_core::attestation_paths::Record;
use bettermemory_core::claims::Claim;
use bettermemory_core::commit_legs::LegError;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::drift_host::{
    settle, HostError, HostResolver, HostWalk, Kept, RunnerParts, ScopedCountGit, STAND_IN,
};
use bettermemory_core::fsdata::realpath::Unresolved;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::{self, ReadBudget, Root, Scope, READ_SECONDS};
use bettermemory_core::githead::discovery::Found;
use bettermemory_core::githead::GitDir;
use bettermemory_core::gitsystem::ask::Env;
use bettermemory_core::origin_git::{self, Counts};
use bettermemory_core::origin_gitfiles::facts::Held;
use bettermemory_core::origin_gitfiles::root::NotADirectorySeen;
use bettermemory_core::origin_gitfiles::walk::WalkFiles;
use bettermemory_core::origin_history::{Cut, HistoryUnread, Unwalked, Walked};
use bettermemory_core::origin_reach::{Error, Reads};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::response_drift::{DriftPass, LookupError, Memo, Row};
use bettermemory_core::unicode::cps;
use bettermemory_core::verify::count::CountGit;
use bettermemory_core::verify::hit::HitDrift;
use bettermemory_core::verify::literal_lines::LiteralReader;
use bettermemory_core::verify::weak::{
    DriftGit, LiteralFloor, PatchWindow, Place, Spelling, WeakError,
};
use common::origin_reach_walk::{ok, Leaves, Process, Scripted, World};
use serde_json::{json, Value};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const ANCHOR: &str = "1123456789abcdef0123456789abcdef01234567";

/// The scripted reads, but the walk files raise each error in turn.
struct Raising(Scripted, VecDeque<Error>);

impl Reads for Raising {
    fn flavour(&self) -> Flavour {
        self.0.flavour()
    }
    fn find_gitdir(&mut self, cwd: &[u8]) -> Option<Found> {
        self.0.find_gitdir(cwd)
    }
    fn head_sha(&mut self, gd: &GitDir) -> Option<String> {
        self.0.head_sha(gd)
    }
    fn config_moves_worktree(&mut self, gd: &GitDir) -> Result<bool, Error> {
        self.0.config_moves_worktree(gd)
    }
    fn machine_config_dies(&mut self, git_dir: &[u8]) -> Result<bool, Error> {
        self.0.machine_config_dies(git_dir)
    }
    fn spelled_as_git(&mut self, root: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        self.0.spelled_as_git(root)
    }
    fn resolve(&mut self, path: &[u8]) -> Result<Vec<u8>, Unresolved> {
        self.0.resolve(path)
    }
    fn cuts(&mut self, toplevel: &[u8]) -> Result<Option<Cut>, Error> {
        self.0.cuts(toplevel)
    }
    fn walk_files(&mut self, _: &[u8], _: Option<&mut Held>) -> Result<Option<WalkFiles>, Error> {
        Err(self.1.pop_front().unwrap_or(Error::NotPorted))
    }
}

/// What a walk's runner is built from, owned by the test.
struct Host {
    world: Rc<RefCell<World>>,
    env: Env,
    seen: NotADirectorySeen,
    global: AtomicI64,
    counts: Counts,
    process: Process,
    files: Leaves,
}

impl Host {
    fn new(script: Value) -> Host {
        let world = Rc::new(RefCell::new(World::default()));
        world.borrow_mut().begin(&json!({
            "script": script,
            "leaves": {},
            "sig": null,
            "held": true,
            "now": 0.0,
            "cuts": null
        }));
        Host {
            world: world.clone(),
            env: Env::new(),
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

    fn calls(&self) -> usize {
        self.world.borrow().calls.len()
    }
}

fn place() -> (Vec<u32>, Vec<u32>) {
    (cps("/w/c"), cps("/w/r"))
}

/// A scope whose active budget is `budget`, bound at `root`.
fn bound(budget: ReadBudget) -> (Scope, Rc<RefCell<ReadBudget>>) {
    let shared = Rc::new(RefCell::new(budget));
    let scope = Scope {
        active: Some(shared.clone()),
        root: Some((cps("/w/h"), false)),
        ..Scope::default()
    };
    (scope, shared)
}

/// One walk through `HostWalk` over the scripted world under `scope`;
/// answers the walk, the git calls made and the kept error.
fn walk_once(
    raising: bool,
    scope: &Scope,
    script: Value,
    anchor: &str,
    head: &str,
) -> (Result<Option<usize>, WeakError>, usize, Option<Kept>) {
    let mut host = Host::new(script);
    let mut plain = Scripted(host.world.clone());
    let mut raised = Raising(Scripted(host.world.clone()), VecDeque::new());
    let reads: &mut dyn Reads = if raising { &mut raised } else { &mut plain };
    let (answer, kept) = {
        let mut walk = HostWalk::new(host.parts(), reads);
        let (mut walked, mut unwalked) = (Walked::new(), Unwalked::new());
        let (cwd, top) = place();
        let at = Place {
            cwd: &cwd,
            toplevel: Some(&top),
        };
        let answer = walk
            .walk(
                scope,
                &mut walked,
                at,
                &cps(anchor),
                &cps(head),
                &mut unwalked,
            )
            .map(|w| w.map(|w| w.commits.len()));
        (answer, walk.take_error())
    };
    (answer, host.calls(), kept)
}

#[test]
fn the_anchor_at_the_head_is_the_empty_walk_with_no_git() {
    let (answer, calls, kept) = walk_once(false, &Scope::default(), json!([]), SHA, SHA);
    assert_eq!(answer, Ok(Some(0)));
    assert_eq!(calls, 0, "the located root and head are not asked again");
    assert_eq!(kept, None);
}

#[test]
fn an_anchor_that_is_no_full_sha_walks_nothing() {
    let (answer, calls, _) = walk_once(false, &Scope::default(), json!([]), "abc", SHA);
    assert_eq!(answer, Ok(None));
    assert_eq!(calls, 0);
}

#[test]
fn a_walk_error_is_kept_and_answered_as_the_stand_in() {
    let (answer, _, kept) = walk_once(true, &Scope::default(), json!([]), SHA, SHA);
    assert_eq!(answer, Err(STAND_IN));
    assert_ne!(STAND_IN, WeakError::ReadDeadline, "a budget would catch it");
    assert_eq!(kept, Some(Kept::Walk(Error::NotPorted)));
}

/// `origin.commits_since_anchor` lets the runner's `ReadDeadline` out,
/// and `git_read_budget.hit` on the pass's lookup catches it: the walk
/// answers the deadline, runs no git and keeps nothing.
#[test]
fn a_spent_budget_answers_the_deadline_and_runs_no_git() {
    let (scope, _) = bound(ReadBudget {
        deadline: Some(-1.0),
        ..ReadBudget::default()
    });
    let (answer, calls, kept) = walk_once(false, &scope, json!([]), ANCHOR, SHA);
    assert_eq!(answer, Err(WeakError::ReadDeadline));
    assert_eq!(calls, 0, "no git process past the deadline");
    assert_eq!(kept, None, "the deadline is not the walk's own error");
}

/// The walk's git reads the scope it is given: the hit's budget sets its
/// deadline and records the hit's root.
#[test]
fn the_walk_spends_the_budget_it_is_given() {
    let (scope, budget) = bound(ReadBudget::default());
    let script = json!([ok(ANCHOR, SHA, true), ok(ANCHOR, SHA, false), [0, "", ""]]);
    let (answer, calls, kept) = walk_once(false, &scope, script, ANCHOR, SHA);
    assert!(answer.is_ok(), "{answer:?}");
    assert!(calls >= 1, "git ran under the live budget");
    assert_eq!(kept, None);
    let budget = budget.borrow();
    assert_eq!(budget.deadline, Some(READ_SECONDS));
    assert_eq!(budget.last_root, Some((cps("/w/h"), false)));
}

/// A walk that failed is remembered in the pass's walked map: the next
/// walk of the same range runs no git and counts the failure again.
#[test]
fn a_failed_walk_is_replayed_from_the_walked_map() {
    let failed = json!([128, "", "fatal: bad revision\n"]);
    let script = json!([failed, failed, [1, "", ""]]);
    let mut host = Host::new(script);
    let mut reads = Scripted(host.world.clone());
    let mut walk = HostWalk::new(host.parts(), &mut reads);
    let (mut walked, mut unwalked) = (Walked::new(), Unwalked::new());
    let (cwd, top) = place();
    let at = Place {
        cwd: &cwd,
        toplevel: Some(&top),
    };
    let scope = Scope::default();
    let (anchor, head) = (cps(ANCHOR), cps(SHA));
    let first = walk.walk(&scope, &mut walked, at, &anchor, &head, &mut unwalked);
    assert_eq!(first.map(|w| w.is_none()), Ok(true));
    assert_eq!(walked.len(), 1, "the failed walk is remembered");
    let failed_once = walk.shared().borrow().parts.counts.tally.failed;
    let second = walk.walk(&scope, &mut walked, at, &anchor, &head, &mut unwalked);
    assert_eq!(second.map(|w| w.is_none()), Ok(true));
    assert_eq!(
        walk.shared().borrow().parts.counts.tally.failed,
        failed_once + 1
    );
    drop(walk);
    assert_eq!(host.calls(), 3, "the second walk runs no git");
}

#[test]
fn the_first_walk_error_is_the_one_kept() {
    let mut host = Host::new(json!([]));
    let errors = VecDeque::from([
        Error::NotPorted,
        Error::Git(origin_git::Error::UnicodeEncode),
    ]);
    let mut reads = Raising(Scripted(host.world.clone()), errors);
    let mut walk = HostWalk::new(host.parts(), &mut reads);
    let (cwd, top) = place();
    let at = Place {
        cwd: &cwd,
        toplevel: Some(&top),
    };
    let scope = Scope::default();
    for _ in 0..2 {
        let (mut walked, mut unwalked) = (Walked::new(), Unwalked::new());
        let answer = walk.walk(&scope, &mut walked, at, &cps(SHA), &cps(SHA), &mut unwalked);
        assert_eq!(answer.map(|_| ()), Err(STAND_IN));
    }
    assert_eq!(walk.take_error(), Some(Kept::Walk(Error::NotPorted)));
    assert_eq!(walk.take_error(), None, "taken once");
}

#[test]
fn settle_puts_the_kept_error_back() {
    let mut host = Host::new(json!([]));
    let mut reads = Raising(Scripted(host.world.clone()), VecDeque::new());
    let mut walk = HostWalk::new(host.parts(), &mut reads);
    let (cwd, top) = place();
    let at = Place {
        cwd: &cwd,
        toplevel: Some(&top),
    };
    let scope = Scope::default();
    let once = |walk: &mut HostWalk<'_, '_>| {
        let (mut walked, mut unwalked) = (Walked::new(), Unwalked::new());
        let _ = walk.walk(&scope, &mut walked, at, &cps(SHA), &cps(SHA), &mut unwalked);
    };
    once(&mut walk);
    let stand_in: LegError<LookupError<()>> = LegError::Pass(LookupError::Drift(STAND_IN));
    assert_eq!(
        settle(&mut walk, stand_in),
        HostError::Walk(Error::NotPorted)
    );
    // Taken once: a later stand-in is the legs' own.
    let again: LegError<LookupError<()>> = LegError::Pass(LookupError::Drift(STAND_IN));
    assert_eq!(settle(&mut walk, again.clone()), HostError::Legs(again));
    let other: LegError<LookupError<()>> = LegError::Deadline;
    assert_eq!(settle(&mut walk, other.clone()), HostError::Legs(other));
    // A kept error is put back only in the stand-in's place: another
    // weak error that escapes is the legs' own.
    once(&mut walk);
    let weak: LegError<LookupError<()>> = LegError::Pass(LookupError::Drift(WeakError::IntTooLong));
    assert_eq!(settle(&mut walk, weak.clone()), HostError::Legs(weak));
}

/// The count leg's git under one hit's scope, as a host's would be: each
/// read asks the scope's allowance first (`origin._git` under the hit's
/// `_ACTIVE` budget and `_ROOT`), and a read past the deadline reports it
/// through `deadline()`. It records the root and budget of every scope it
/// is built under.
struct ScopedScript {
    git: verify_count_script::Counted,
    seen: RefCell<Vec<(Option<Root>, bool)>>,
}

struct Under<'s> {
    git: &'s verify_count_script::Counted,
    scope: &'s Scope,
    met: Cell<bool>,
}

impl Under<'_> {
    fn ask(&self, at: &Place) {
        if git_read_budget::allowance(self.scope, &|| 0.0, 10.0, Some(at.cwd), None).is_err() {
            self.met.set(true);
        }
    }
}

macro_rules! scoped {
    ($($name:ident($at:ident: Place $(, $arg:ident: $t:ty)*) -> $r:ty;)*) => {$(
        fn $name(&self, $at: Place $(, $arg: $t)*) -> $r {
            self.ask(&$at);
            self.git.$name($at $(, $arg)*)
        }
    )*};
}

impl DriftGit for Under<'_> {
    fn deadline(&self) -> bool {
        self.met.get() || self.git.deadline()
    }
    scoped! {
        resolve_repo_pathspecs(at: Place, paths: &[PyStr]) -> Option<Vec<PyStr>>;
        commit_author_sha_pairs_touching_pathspecs(at: Place, p: &[PyStr]) -> Option<Vec<(DateTime, PyStr)>>;
        paths_in_history(at: Place, p: &[PyStr]) -> Option<bool>;
        too_large(at: Place, shas: &[PyStr], p: &[PyStr]) -> bool;
        commit_patch_stream(at: Place, shas: &[PyStr], p: &[PyStr]) -> Option<PyStr>;
        local_patch_window(at: Place, shas: &[PyStr], p: &[PyStr]) -> Option<PatchWindow>;
        literal_floor(at: Place, shas: &[PyStr], specs: &[PyStr], p: &[PyStr], claims: &[Claim], spell: &dyn Spelling) -> Option<LiteralFloor>;
        spelled(at: Place, specs: &[PyStr], anchor: Option<&[u32]>, since: Option<&DateTime>) -> Box<dyn Spelling>;
    }
}

impl CountGit for Under<'_> {
    fn repo_toplevel(&self, cwd: &[u32]) -> Option<PyStr> {
        self.ask(&Place {
            cwd,
            toplevel: None,
        });
        self.git.repo_toplevel(cwd)
    }
    scoped! {
        commit_author_timestamps_touching_pathspecs(at: Place, p: &[PyStr]) -> Option<Vec<DateTime>>;
    }
}

impl ScopedCountGit for ScopedScript {
    fn under<'s>(&'s self, scope: &'s Scope) -> Box<dyn CountGit + 's> {
        self.seen
            .borrow_mut()
            .push((scope.root.clone(), scope.active.is_some()));
        Box::new(Under {
            git: &self.git,
            scope,
            met: Cell::new(false),
        })
    }
}

/// A lookup's answer, the walk's kept error and the git it ran.
type Looked = (
    Result<(bool, HitDrift), LookupError<&'static str>>,
    Option<Kept>,
    usize,
);

/// One lookup of the row through `HostResolver`, under `scope` (whose
/// owner budget `DriftPass::lookup` binds for the hit), with the walk's
/// host and the count leg's scoped git given.
fn look_up(scope: &mut Scope, git: &ScopedScript, verified_head: Option<&[u32]>) -> Looked {
    let cell = response_drift_script::shared(&json!({
        "files": SHA, "git": SHA, "moved": false, "head": SHA, "dates": [2, 3],
        "sig": "s1", "attrs": 1, "chains": {}, "walk": 1, "held": true,
        "deny": [], "now": 100.0, "raise": "", "error": "RuntimeError"
    }));
    let mut drift_reads = response_drift_script::Reads(cell.clone());
    let memo = Memo::new();
    let mut pass = DriftPass::open(
        &mut drift_reads,
        scope,
        cps("/r/s"),
        false,
        response_drift_script::Admit(cell.clone()),
        &memo,
    )
    .unwrap();
    let mut host = Host::new(json!([]));
    let mut walk_reads = Scripted(host.world.clone());
    let lit = LiteralReader::default();
    let mut unwalked = Unwalked::new();
    let mut resolver = HostResolver {
        git,
        literal_pathspecs: &verify_weak_script::literal,
        lit: &lit,
        unwalked: &mut unwalked,
        walk: HostWalk::new(host.parts(), &mut walk_reads),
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
        verified_head,
        verified_blobs: None,
    };
    let got = pass.lookup(
        &mut drift_reads,
        scope,
        &row,
        Some(&stamp),
        true,
        None,
        &mut resolver,
    );
    let kept = resolver.walk.take_error();
    drop(resolver);
    (got, kept, host.calls())
}

fn spent_scope() -> Scope {
    let spent = Rc::new(RefCell::new(ReadBudget {
        deadline: Some(-1.0),
        ..ReadBudget::default()
    }));
    Scope {
        owner: Some(spent),
        root: Some((cps("outside"), true)),
        ..Scope::default()
    }
}

/// The whole path: `DriftPass::lookup` binds the hit's budget, hands it
/// to `HostResolver`, whose walk meets the spent deadline; the hit
/// answers `(True, CALL_BUDGET)` as the reference's does, with no git
/// run and no error kept.
#[test]
fn a_walk_at_the_deadline_answers_call_budget_through_the_pass() {
    let git = ScopedScript {
        git: verify_count_script::Counted::new(&json!({})),
        seen: RefCell::new(Vec::new()),
    };
    let anchor = cps(ANCHOR);
    let (got, kept, calls) = look_up(&mut spent_scope(), &git, Some(&anchor));
    assert_eq!(got, Ok((true, Some(Err(HistoryUnread::CallBudget)))));
    assert_eq!(kept, None);
    assert_eq!(calls, 0, "no git past the deadline");
}

/// The count leg's git reads under the hit's scope too: with no walk to
/// run (no verified head), the resolution's first count read asks the
/// hit's active budget, meets the spent deadline, and the hit answers
/// `(True, CALL_BUDGET)`. A git bound to a scope fixed before the hit
/// (no active budget) would count on.
#[test]
fn a_count_read_at_the_deadline_answers_call_budget_through_the_pass() {
    let git = ScopedScript {
        git: verify_count_script::Counted::new(&json!({})),
        seen: RefCell::new(Vec::new()),
    };
    let (got, kept, _) = look_up(&mut spent_scope(), &git, None);
    assert_eq!(got, Ok((true, Some(Err(HistoryUnread::CallBudget)))));
    assert_eq!(kept, None);
    let seen = git.seen.borrow();
    assert_eq!(seen.len(), 1, "one git per hit");
    assert_eq!(
        seen[0],
        (Some((cps("/r/s"), false)), true),
        "the hit's root and budget"
    );
}

/// The same resolution under a live budget is not cut short: the scoped
/// git is the hit's, and only a spent deadline answers CALL_BUDGET.
#[test]
fn a_count_read_under_a_live_budget_counts() {
    let git = ScopedScript {
        git: verify_count_script::Counted::new(&json!({})),
        seen: RefCell::new(Vec::new()),
    };
    let mut scope = Scope {
        owner: Some(Rc::new(RefCell::new(ReadBudget::default()))),
        ..Scope::default()
    };
    let (got, _, _) = look_up(&mut scope, &git, None);
    assert_ne!(got, Ok((true, Some(Err(HistoryUnread::CallBudget)))));
    assert_eq!(git.seen.borrow().len(), 1);
}
