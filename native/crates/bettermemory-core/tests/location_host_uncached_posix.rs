//! `location_host::uncached_live` (POSIX): the uncached capture over the
//! live steps, bound as the capture cache takes it. Over a scratch
//! repository, a capture through the cache is the one `capture_uncached`
//! gives directly, the budget asked reaches the steps, and a second
//! capture is answered from the cache without the steps.
//!
//! The steps themselves are pinned by `location_steps_posix.jsonl` and
//! the cache by `location_host.jsonl`; this is their joint.

#![cfg(unix)]

mod common;
mod location_steps_support;

use std::cell::Cell;
use std::os::unix::ffi::OsStrExt;
use std::sync::Mutex;

use bettermemory_core::capture::{Capture, State};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::Env as DiscoveryEnv;
use bettermemory_core::location::capture::{
    capture_uncached, AboveCache, Options, Remotes, CACHE_CAP, MODE_T_BITS,
};
use bettermemory_core::location_cache::{Asked, Cache};
use bettermemory_core::location_host::{capture_in, uncached_live, Caller, Live};
use bettermemory_core::location_stamps::MOUNTINFO;
use location_steps_support::{cps, stamps_platform, with_live, Scratch, FACTS};

fn token() -> [u8; 6] {
    *b"abcdef"
}

#[test]
fn a_cached_capture_is_the_uncached_one_over_the_live_steps() {
    let top = Scratch::new("uncached");
    let repo = top.0.join("r");
    for dir in ["objects", "refs/heads", "info"] {
        std::fs::create_dir_all(repo.join(".git").join(dir)).unwrap();
    }
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(repo.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
    let here = top.0.as_os_str().as_bytes().to_vec();
    let at = repo.as_os_str().as_bytes().to_vec();
    let text = cps(repo.to_str().unwrap());
    let remotes = Remotes {
        keys: Vec::new(),
        aliases: Vec::new(),
        others: Vec::new(),
        sources: Vec::new(),
        files: Vec::new(),
        declined: None,
    };
    let stamps = (stamps_platform(), MOUNTINFO);
    let ((direct, first, second, ran, budget), _) = with_live(
        &top.0,
        &here,
        stamps,
        Some(remotes),
        |live, files, objects| {
            let opts = Options {
                write_token: false,
                manifest: true,
                mode_bits: MODE_T_BITS,
            };
            let above = AboveCache::new(CACHE_CAP);
            let direct = capture_uncached(live, files, &above, objects, &opts, &text);

            let fs = StdFs;
            let ctx = Ctx {
                fs: &fs,
                flavour: Flavour::Posix,
                cwd: &here,
            };
            let env = DiscoveryEnv {
                ceilings: Some(here.clone()),
                ..DiscoveryEnv::default()
            };
            let cache = Mutex::new(Cache::default());
            let above = AboveCache::new(CACHE_CAP);
            let ran = Cell::new(0);
            let (first, second) = {
                let mut bound = uncached_live(live, files, &above, objects, MODE_T_BITS);
                let mut uncached = |cwd: &[u8], wt: bool, budget: f64, mf: bool| {
                    ran.set(ran.get() + 1);
                    bound(cwd, wt, budget, mf)
                };
                let mut clocks = || (10.0, 1000.0);
                let mut unchanged = |_: &Capture| Ok(true);
                let mut mint = token;
                let mut once = |uncached: &mut dyn FnMut(&[u8], bool, f64, bool) -> _| {
                    capture_in(
                        &cache,
                        Live {
                            ctx: &ctx,
                            answers: &fs,
                            git: &FACTS,
                            env: &env,
                            state_dir: None,
                            token: &mut mint,
                        },
                        Caller {
                            clocks: &mut clocks,
                            config_unchanged: &mut unchanged,
                            uncached,
                        },
                        &at,
                        Asked {
                            budget: 0.25,
                            ..Asked::new(false)
                        },
                    )
                };
                let first = once(&mut uncached);
                let second = once(&mut uncached);
                (first, second)
            };
            (direct, first, second, ran.get(), live.budget)
        },
    );
    let direct = direct.expect("the steps capture the repository");
    assert_eq!(direct.state, State::Repo);
    assert_eq!(
        direct.git_dir,
        Some(cps(repo.join(".git").to_str().unwrap()))
    );
    let first = first.expect("the cache captures it");
    assert_eq!(first, direct);
    assert_eq!(second.expect("the cache answers"), direct);
    assert_eq!(ran, 1, "the second capture is the cache's");
    assert_eq!(budget, 0.25, "the budget asked is the steps'");
}

/// `capture_on`: the same capture over one host's readers, the remotes
/// read once for two captures.
#[test]
fn a_capture_over_one_host_is_the_steps_capture_cached() {
    use bettermemory_core::location::leaves::HOST_PLATFORM;
    use bettermemory_core::location_host::{capture_on, CaptureHost};
    use bettermemory_core::location_reads::Board;
    use location_steps_support::{HostA, Tokens};
    use std::os::unix::fs::MetadataExt;
    use std::sync::Arc;
    use std::time::Instant;

    let top = Scratch::new("onhost");
    let repo = top.0.join("r");
    for dir in ["objects", "refs/heads", "info"] {
        std::fs::create_dir_all(repo.join(".git").join(dir)).unwrap();
    }
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(repo.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
    let here = top.0.as_os_str().as_bytes().to_vec();
    let at = repo.as_os_str().as_bytes().to_vec();
    let empty = || Remotes {
        keys: Vec::new(),
        aliases: Vec::new(),
        others: Vec::new(),
        sources: Vec::new(),
        files: Vec::new(),
        declined: None,
    };
    let (direct, _) = location_steps_support::capture_in(
        &top.0,
        &here,
        &cps(repo.to_str().unwrap()),
        false,
        true,
        Some(empty()),
    );
    let direct = direct.expect("the steps capture the repository");

    let fs = StdFs;
    let ctx = Ctx {
        fs: &fs,
        flavour: Flavour::Posix,
        cwd: &here,
    };
    let env = DiscoveryEnv {
        ceilings: Some(here.clone()),
        ..DiscoveryEnv::default()
    };
    let start = Instant::now();
    let board = Board::new(Arc::new(move || start.elapsed().as_secs_f64()));
    let mut tokens = Tokens {
        euid: std::fs::metadata(&top.0).unwrap().uid(),
        start,
    };
    let reads = Cell::new(0);
    let mut remotes = |_: &[u32], _: &[u32], _: &[u32]| {
        reads.set(reads.get() + 1);
        Ok(empty())
    };
    let mut unchanged = |_: &Capture| Ok(true);
    let above = AboveCache::new(CACHE_CAP);
    let cache = Mutex::new(Cache::default());
    let mut host = CaptureHost {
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
    let first = capture_on(&mut host, &at, Asked::new(false)).expect("a capture");
    let second = capture_on(&mut host, &at, Asked::new(false)).expect("the cache's");
    assert_eq!(first, direct);
    assert_eq!(second, direct);
    assert_eq!(reads.get(), 1, "the second capture is the cache's");
    // Written by another process, above the repository: the walk kept for
    // its parent and the kept capture are both dropped.
    let id = format!("bm_{}", "a".repeat(26));
    let text = format!("[project]\nid = \"{id}\"\nname = \"above\"\n");
    std::fs::write(top.0.join("bettermemory.toml"), text).unwrap();
    let third = capture_on(&mut host, &at, Asked::new(false)).expect("read again");
    assert_eq!(reads.get(), 2);
    assert_eq!(third.files.len() + third.file_errors.len(), 1);
    capture_on(&mut host, &at, Asked::new(false)).expect("the cache's");
    assert_eq!(reads.get(), 2);
}
