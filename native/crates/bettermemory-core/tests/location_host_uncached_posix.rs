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
