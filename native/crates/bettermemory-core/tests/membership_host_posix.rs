//! `membership::hands::resolve_caller_on` (POSIX): a caller's resolution
//! over one host, end to end in this build. A scratch repository on the
//! machine's file system is captured by the live steps under the cache,
//! resolved by the model over the recording store of the membership
//! fixtures, and read by `membership::live::Live`.
//!
//! There is no fixture of the reference here: the parts are pinned by
//! their own (`location_steps_posix.jsonl`, `location_host.jsonl`,
//! `membership_wired.jsonl`, `membership_live_posix.jsonl`). This checks
//! their joint: the location resolved is the capture's, the store is
//! asked, and a capture that raises is the answer with the store unasked.

#![cfg(unix)]

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod location_steps_support;
mod membership_observe_cases;
mod membership_resolve_cases;
#[path = "common/membership_rung.rs"]
mod rung;
#[path = "membership_sight_cases/mod.rs"]
mod sight;

use std::cell::{Cell, RefCell};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bettermemory_core::capture::location::to_location;
use bettermemory_core::capture::{Capture, State};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::{Flavour, PyErr, StdFs};
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::gitdir_pin::Store;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::gitfile_rule::hostpath::text::Process as PathProcess;
use bettermemory_core::githead::discovery::Env as DiscoveryEnv;
use bettermemory_core::location::capture::{AboveCache, Remotes, CACHE_CAP, MODE_T_BITS};
use bettermemory_core::location::leaves::HOST_PLATFORM;
use bettermemory_core::location_cache::Cache;
use bettermemory_core::location_host::{CaptureHost, Stopped};
use bettermemory_core::location_reads::Board;
use bettermemory_core::location_resolve::{Policy, Process, Request};
use bettermemory_core::location_stamps::MOUNTINFO;
use bettermemory_core::machine::{MachineFacts, MachineIdentity};
use bettermemory_core::membership::caller::never;
use bettermemory_core::membership::hands::{resolve_caller_on, Parts, Stop};
use bettermemory_core::membership::live::Live;
use bettermemory_core::membership::LivenessSeam;
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::repository_history::{Done, GitRun};
use location_steps_support::{cps, stamps_platform, HostA, Scratch, Tokens, FACTS};
use sight::{model, SightStore};

/// A git that does not run: `run_git` answers None.
struct NoGit;

impl GitRun for NoGit {
    fn run(
        &mut self,
        _: &[String],
        _: &str,
        _: Option<&[u8]>,
        _: f64,
        _: &[(String, String)],
        _: bool,
    ) -> Result<Option<Done>, RunRaised> {
        Ok(None)
    }
    fn log_nonzero_exit(&mut self, _: &[String], _: &Done, _: &str) {}
}

struct NoCwd;

impl PathProcess for NoCwd {
    fn getcwd(&self) -> Result<PyStr, PyErr> {
        panic!("no path here is relative")
    }
}

fn token() -> [u8; 6] {
    *b"abcdef"
}

/// What one run answers: the caller's location and outcome or the stop,
/// the capture taken directly, and how many calls the store saw.
struct Ran {
    got: Result<(bettermemory_core::capture::location::Location, PyStr), Stop<PyStr>>,
    store_calls: usize,
    remotes_read: usize,
}

fn run(repo: &std::path::Path, here: &[u8], remotes_fail: bool) -> Ran {
    let fs = StdFs;
    let ctx = Ctx {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: here,
    };
    let env = DiscoveryEnv {
        ceilings: Some(here.to_vec()),
        ..DiscoveryEnv::default()
    };
    let start = Instant::now();
    let clock = Arc::new(move || start.elapsed().as_secs_f64());
    let board = Board::new(clock.clone());
    let owner = std::fs::metadata(repo).unwrap().uid();
    let mut tokens = Tokens { euid: owner, start };
    let reads = Cell::new(0);
    let mut remotes = |_: &[u32], _: &[u32], _: &[u32]| {
        reads.set(reads.get() + 1);
        if remotes_fail {
            return Err(bettermemory_core::location::capture::Declined(
                "no remotes".into(),
            ));
        }
        Ok(Remotes {
            keys: Vec::new(),
            aliases: Vec::new(),
            sources: Vec::new(),
            files: Vec::new(),
            declined: None,
        })
    };
    let mut unchanged = |_: &Capture| Ok(true);
    let above = AboveCache::new(CACHE_CAP);
    let cache = Mutex::new(Cache::default());
    let mut capture = CaptureHost {
        ctx: &ctx,
        answers: &fs,
        git: &FACTS,
        env: &env,
        state_dir: None,
        pin_token: &token,
        host: &HostA,
        board: &board,
        report: true,
        platform: HOST_PLATFORM,
        stamps: (stamps_platform(), MOUNTINFO),
        token: &mut tokens,
        clock: &|| (10.0, 1000.0),
        remotes: &mut remotes,
        config_unchanged: &mut unchanged,
        darwin: cfg!(target_os = "macos"),
        mode_bits: MODE_T_BITS,
        above: &above,
        cache: &cache,
    };

    let built = model(&PyValue::Dict(Vec::new()));
    let fake = Rc::clone(&built.store().inner);
    let store = SightStore {
        inner: Rc::clone(&fake),
        log: built.store().log.clone(),
    };
    drop(built);
    let process_paths = NoCwd;
    let machine = Live {
        fs: StdFs,
        flavour: Flavour::Posix,
        cwd: here.to_vec(),
        git: FACTS,
        run: RefCell::new(NoGit),
        process: &process_paths,
        darwin: cfg!(target_os = "macos"),
        tokens: Board::new(clock.clone()),
        folders: Board::new(clock),
        pause: Arc::new(|_| {}),
        declined: Cell::new(false),
    };
    let dt = DateTime::from_isoformat(&cps("2026-03-04T05:06:07+00:00")).expect("a datetime");
    let parts = Parts {
        store,
        machine,
        liveness: LivenessSeam::Given(Box::new(|_: &Checkout, _: &View| cps("live"))),
        now: Box::new(move || dt),
        halt: never(),
    };
    let identity = MachineIdentity {
        id: cps("M1"),
        facts: MachineFacts {
            hardware: None,
            hostname: None,
            id_file: None,
        },
        predecessor: None,
        minted: false,
        cloned: false,
        facts_updated: false,
        recorded: None,
    };
    let req = Request {
        store_path: cps("/s/store.db"),
        policy: Policy {
            write_token: false,
            strict: false,
        },
        cwd: Some(cps(repo.to_str().unwrap())),
        session: None,
        identity: Some(identity.clone()),
        budget: 1.0,
    };
    let process = Process::default();
    process
        .machine
        .recorded(&req.store_path, &identity, |_| Ok::<(), ()>(()))
        .expect("recorded");
    let pins = Store::new(
        Ctx {
            fs: &fs,
            flavour: Flavour::Posix,
            cwd: here,
        },
        None,
        token as fn() -> [u8; 6],
    );
    let open = || -> Result<MachineIdentity, ()> { panic!("the identity is given") };
    let got = resolve_caller_on(
        &process,
        &req,
        &mut capture,
        parts,
        open,
        Box::new(Tokens { euid: owner, start }),
        &pins,
        &|_: &()| PyStr::new(),
    );
    let store_calls = fake.0.borrow().log.len();
    Ran {
        got: got.map(|c| (c.location, c.resolution.outcome)),
        store_calls,
        remotes_read: reads.get(),
    }
}

fn scratch(tag: &str) -> (Scratch, std::path::PathBuf, Vec<u8>) {
    let top = Scratch::new(tag);
    let repo = top.0.join("r");
    for dir in ["objects", "refs/heads", "info"] {
        std::fs::create_dir_all(repo.join(".git").join(dir)).unwrap();
    }
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(repo.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
    let here = top.0.as_os_str().as_bytes().to_vec();
    (top, repo, here)
}

#[test]
fn a_caller_resolves_over_one_host() {
    let (top, repo, here) = scratch("host");
    let (direct, _) = location_steps_support::capture_in(
        &top.0,
        &here,
        &cps(repo.to_str().unwrap()),
        false,
        true,
        Some(Remotes {
            keys: Vec::new(),
            aliases: Vec::new(),
            sources: Vec::new(),
            files: Vec::new(),
            declined: None,
        }),
    );
    let direct = direct.expect("the steps capture the repository");
    assert_eq!(direct.state, State::Repo);
    let ran = run(&repo, &here, false);
    let (location, outcome) = ran.got.expect("the caller resolves");
    assert_eq!(location, to_location(&direct, &cps("M1"), None));
    assert!(!outcome.is_empty());
    assert!(ran.store_calls > 0, "the model asked the store");
    assert_eq!(ran.remotes_read, 1);
}

#[test]
fn a_capture_that_raises_is_the_answer_and_the_store_is_not_asked() {
    let (_top, repo, here) = scratch("host-stop");
    let ran = run(&repo, &here, true);
    match ran.got {
        Err(Stop::Capture(Stopped::Capture(_))) => {}
        other => panic!("not the capture's raise: {other:?}"),
    }
    assert_eq!(ran.store_calls, 0);
}
