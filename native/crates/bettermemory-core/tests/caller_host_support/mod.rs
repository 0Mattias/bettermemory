//! What the POSIX tests of `membership::hands::resolve_caller_on` share:
//! one caller resolved over one host as `tests/contract/gen_caller_host.py`
//! runs the reference. The capture is the live steps' under the cache
//! (the host of `location_steps_support`: the git on PATH as data, no pin
//! records unless a state directory is given, the ceiling at `top`, the host `host-a`, the token's
//! randomness a fixed pattern, the remotes read answering what it is
//! given), the model is over the recording store of the membership
//! fixtures with no rows, and the machine is read by
//! `membership::live::Live`. The machine `M1` is given and already
//! recorded for the store; a path's liveness answers `live`; git does not
//! run.

#![cfg(unix)]
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::location_steps_support::{cps, st, stamps_platform, HostA, Tokens, FACTS};
use super::sight::{model, SightStore};
use bettermemory_core::capture::location::Location;
use bettermemory_core::capture::Capture;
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
use bettermemory_core::location_host::CaptureHost;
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
use bettermemory_core::store::caller::Resolution;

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

/// What one run answers: the caller's location and resolution or the
/// stop, the store's calls in order, and what the remotes read was asked
/// (common, git_dir).
pub struct Ran {
    pub got: Result<(Location, Resolution), Stop<PyStr>>,
    pub log: Vec<PyValue>,
    pub asked: Vec<(String, String)>,
}

pub fn run(
    top: &std::path::Path,
    here: &[u8],
    cwd: &str,
    state: Option<&[u8]>,
    write_token: bool,
    remotes: Option<Remotes>,
) -> Ran {
    let fs = StdFs;
    let ctx = Ctx {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: here,
    };
    let env = DiscoveryEnv {
        ceilings: Some(top.as_os_str().as_bytes().to_vec()),
        ..DiscoveryEnv::default()
    };
    let start = Instant::now();
    let clock = Arc::new(move || start.elapsed().as_secs_f64());
    let board = Board::new(clock.clone());
    let owner = std::fs::metadata(top).unwrap().uid();
    let mut tokens = Tokens { euid: owner, start };
    let asked = RefCell::new(Vec::new());
    let mut read = |c: &[u32], g: &[u32], _: &[u32]| {
        asked.borrow_mut().push((st(c), st(g)));
        remotes
            .clone()
            .ok_or_else(|| bettermemory_core::location::capture::Declined("no remotes".into()))
    };
    let mut unchanged = |_: &Capture| Ok(true);
    let above = AboveCache::new(CACHE_CAP);
    let cache = Mutex::new(Cache::default());
    let mut capture = CaptureHost {
        ctx: &ctx,
        answers: &fs,
        git: &FACTS,
        env: &env,
        state_dir: state,
        pin_token: &token,
        host: &HostA,
        board: &board,
        report: true,
        platform: HOST_PLATFORM,
        stamps: (stamps_platform(), MOUNTINFO),
        token: &mut tokens,
        clock: &|| (10.0, 1000.0),
        remotes: &mut read,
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
            write_token,
            strict: false,
        },
        cwd: Some(cps(cwd)),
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
        state.map(<[u8]>::to_vec),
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
    let got = got.map(|c| (c.location, c.resolution));
    let log = fake.0.borrow().log.clone();
    let asked = asked.borrow().clone();
    Ran { got, log, asked }
}
